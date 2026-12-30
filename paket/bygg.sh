#!/usr/bin/env bash
# Bygger det som sprids: ut/tunnelo-server_amd64.deb, ut/install.sh och SHA256SUMS.
# Behöver Go, Rust, makensis, unzip och Docker. Portalens program för datorerna
# (nat/paket och skarm/paket) byggs först och följer med i paketet.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/go-sdk/go/bin:$PATH"
V=$(cat nat/VERSION); UT="$PWD/ut"; CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/tunnelo-paket"
[ -n "${SNABBT:-}" ] || { nat/paket/bygg.sh; skarm/paket/bygg-linux.sh; }
[ -s server/static/nat/filer.json ] && [ -s server/static/vard/filer.json ]

D=$(mktemp -d); trap 'rm -rf "$D"' EXIT; chmod 755 "$D"
L="$D/usr/lib/tunnelo-server"; mkdir -p "$L/portal" "$L/python" "$D/etc/tunnelo-server" "$D/DEBIAN"

# Portalen: bara det som finns i Git, så att inga nycklar följer med, och programmen som byggdes nyss.
nya=$(git ls-files -o --exclude-standard server)
[ -z "$nya" ] || { echo "inte incheckat, och skulle saknas i paketet:"; echo "$nya"; exit 1; }
git ls-files server | grep -vE '/test_|/\.env|requirements\.txt' | while read -r f; do
  install -Dm644 "$f" "$L/portal/${f#server/}"
done
for k in nat vard; do mkdir -p "$L/portal/static/$k"; done
cp server/static/nat/{install.sh,filer.json} server/static/nat/tunnelo-"$V"-* "$L/portal/static/nat/"
cp server/static/vard/filer.json server/static/vard/tunnelo-vard[-_]"$V"* "$L/portal/static/vard/"

# Websocketbiblioteken finns inte i alla utgåvor. Versionerna är låsta.
python3 -m pip download -q --no-deps --only-binary=:all: --python-version 3.10 -d "$D/hjul" \
  $(grep == server/requirements.txt)
for h in "$D"/hjul/*.whl; do unzip -q "$h" -d "$L/python"; done; rm -r "$D/hjul"

(cd nat && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags "-s -w" -o "$L/tunnelo-nat" ./cmd/tunnelo-nat)
# Relät byggs i en gammal Debian, så att det går på äldre system.
R=$(rustc --print sysroot); mkdir -p "$CACHE/mal"
docker build -q -t tunnelo-paket skarm/paket >/dev/null
docker run --rm -u "$(id -u):$(id -g)" --cpus "${KARNOR:-6}" -e HOME=/tmp -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/ut/mal \
  -v "$R:/rust:ro" -v "$HOME/.cargo/registry:/cargo/registry" -v "$PWD:/kod:ro" -v "$CACHE:/ut" -w /kod/skarm \
  tunnelo-paket env PATH=/rust/bin:/usr/bin:/bin cargo build -q --release --locked -p tunnelo-rela
install -m755 "$CACHE/mal/release/tunnelo-rela" "$L/tunnelo-rela"; strip "$L/tunnelo-rela"

install -Dm755 paket/tunnelo-server "$D/usr/bin/tunnelo-server"
for f in paket/systemd/*.service; do install -Dm644 "$f" "$D/usr/lib/systemd/system/$(basename "$f")"; done
[ ! -f LICENSE ] || install -Dm644 LICENSE "$D/usr/share/doc/tunnelo-server/copyright"
cat > "$D/DEBIAN/control" <<K
Package: tunnelo-server
Version: $V
Architecture: amd64
Maintainer: Tunnelo <noreply@tunnelo.nattviken.com>
Section: net
Priority: optional
Installed-Size: $(du -sk "$D/usr" | cut -f1)
Depends: python3 (>= 3.10), python3-flask (>= 2.0), python3-paramiko, adduser, curl, libc6 (>= 2.34)
Recommends: caddy
Description: Tunnelo server, reach your computers from anywhere
 Puts your computers on one encrypted network, and opens terminals, files and
 remote desktops in the browser. After installing, run: tunnelo-server setup
K
cp paket/{postinst,prerm,postrm} "$D/DEBIAN/"; chmod 755 "$D"/DEBIAN/{postinst,prerm,postrm}
find "$D/usr" "$D/etc" -type d -exec chmod 755 {} +; find "$L/python" "$L/portal" -type f -exec chmod 644 {} +
(cd "$L/portal" && for m in $(sed -n "s/^import \(central\|nat\|sprak\)$/\1/p" webapp.py); do [ -f "$m.py" ]; done)
mkdir -p "$UT"
dpkg-deb --root-owner-group -Zxz -b "$D" "$UT/tunnelo-server_amd64.deb" >/dev/null
install -m755 install.sh "$UT/install.sh"
(cd "$UT" && sha256sum tunnelo-server_amd64.deb install.sh > SHA256SUMS)
ls -lh "$UT"
