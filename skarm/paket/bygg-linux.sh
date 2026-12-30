#!/usr/bin/env bash
# Bygger Tunnelo Värd för Linux i en gammal Debian, så att den även går på äldre
# system. Resultatet: ett .deb och en fristående fil i $UT.
set -euo pipefail
cd "$(dirname "$0")/.."
UT=${UT:-$HOME/.cache/tunnelo-paket}
mkdir -p "$UT/mal"
docker build -q -t tunnelo-paket paket >/dev/null
R=$(rustc --print sysroot)
docker run --rm -u "$(id -u):$(id -g)" --cpus "${KARNOR:-6}" -e HOME=/tmp -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/ut/mal \
  -v "$R:/rust:ro" -v "$HOME/.cargo/registry:/cargo/registry" -v "$PWD/..:/kod:ro" -v "$UT:/ut" -w /kod/skarm \
  tunnelo-paket env PATH=/rust/bin:/usr/bin:/bin cargo build --release --locked -p tunnelo-vard
V=$(sed -n 's/^version = "\(.*\)"/\1/p' vard/Cargo.toml | head -1)
D=$(mktemp -d); trap 'rm -rf "$D"' EXIT; chmod 755 "$D"
install -Dm755 "$UT/mal/release/tunnelo-vard" "$D/usr/bin/tunnelo-vard"
strip "$D/usr/bin/tunnelo-vard"
install -Dm644 paket/linux/tunnelo-vard.desktop "$D/usr/share/applications/tunnelo-vard.desktop"
install -Dm644 ../server/static/app/ikon-512.png "$D/usr/share/icons/hicolor/512x512/apps/tunnelo-vard.png"
mkdir "$D/DEBIAN"
cat > "$D/DEBIAN/control" <<K
Package: tunnelo-vard
Version: $V
Architecture: amd64
Maintainer: Tunnelo <noreply@tunnelo.nattviken.com>
Section: net
Priority: optional
Depends: libc6 (>= 2.35), libstdc++6, libpipewire-0.3-0 | libpipewire-0.3-0t64
Recommends: xdg-desktop-portal, libgl1, libxkbcommon0, libxkbcommon-x11-0
Description: Tunnelo Host, remote access behind NAT
 Lets an approved person see and control this computer. The connection is
 encrypted all the way between the two computers.
K
# Det som sajten visar. filer.json sist, så att den aldrig pekar på något halvt.
S=../server/static/vard; mkdir -p "$S"
deb=tunnelo-vard_${V}_amd64.deb fil=tunnelo-vard-$V-linux-x86_64
dpkg-deb --root-owner-group -b "$D" "$S/$deb" >/dev/null
install -m755 "$D/usr/bin/tunnelo-vard" "$S/$fil"
sum() { sha256sum "$S/$1" | cut -d' ' -f1; }
printf '{"version":"%s","server":"https://tunnelo.nattviken.com","deb":{"namn":"%s","sha256":"%s"},"fil":{"namn":"%s","sha256":"%s"}}\n' "$V" "$deb" "$(sum "$deb")" "$fil" "$(sum "$fil")" > "$S/filer.ny"
mv "$S/filer.ny" "$S/filer.json"
echo "kräver $(objdump -T "$S/$fil" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1)"; ls -lh "$S"
