#!/usr/bin/env bash
# Bygger klienten för Linux, Windows och Mac och lägger den i server/static/nat,
# där portalen hittar den. Allt byggs på Linux: Go, makensis, unzip och curl.
#   paket/bygg.sh [https://annan.server]
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/go-sdk/go/bin:$PATH" CGO_ENABLED=0
SERVER="${1:-https://tunnelo.nattviken.com}"; SERVER="${SERVER%/}"
V=$(cat VERSION); UT=../server/static/nat
CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/tunnelo-nat"; mkdir -p "$CACHE"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT; mkdir "$T/ut"

# Wintun är WireGuards signerade drivrutin för Windows. Summan är den wintun.net anger.
WT=07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51
[ -s "$CACHE/wintun.zip" ] || curl -fsSL https://www.wintun.net/builds/wintun-0.14.1.zip -o "$CACHE/wintun.zip"
echo "$WT  $CACHE/wintun.zip" | sha256sum -c --quiet
for a in amd64 arm64; do unzip -p "$CACHE/wintun.zip" "wintun/bin/$a/wintun.dll" > "$T/wintun-$a.dll"; done
unzip -p "$CACHE/wintun.zip" wintun/LICENSE.txt > "$T/wintun-license.txt"

ld="-s -w -X github.com/hugowikstrom/tunnelo/nat/klient.Version=$V -X github.com/hugowikstrom/tunnelo/nat/klient.StandardServer=$SERVER"
for m in linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64 windows/arm64; do
  o=${m%/*} a=${m#*/}; f="$T/tunnelo-$o-$a"; [ "$o" = windows ] && f="$f.exe"
  GOOS=$o GOARCH=$a go build -trimpath -ldflags "$ld" -o "$f" ./cmd/tunnelo
  # Gzip, men utan den ändelsen: då packar en proxy upp filen på vägen och summan stämmer inte.
  [ "$o" = windows ] || gzip -9nc "$f" > "$T/ut/tunnelo-$V-$o-$a.bin"
done
cp paket/tunnelo.ico "$T/"
makensis -V2 -DVERSION="$V" -DKALLA="$T" -DUT="$T/ut/tunnelo-$V-setup.exe" paket/tunnelo.nsi

SUMMOR=$(cd "$T/ut" && sha256sum *.bin | awk '{printf "%s%s=%s", (NR>1?" ":""), $2, $1}')
sed -e "s|@SERVER@|$SERVER|g" -e "s|@VERSION@|$V|g" -e "s|@SUMMOR@|$SUMMOR|" paket/install.sh > "$T/ut/install.sh"
sh -n "$T/ut/install.sh"
python3 - "$T/ut" "$V" "$SERVER" <<'P'
import hashlib, json, os, sys
kat, v, server = sys.argv[1:]
rad = lambda n: {"namn": n, "sha256": hashlib.sha256(open(os.path.join(kat, n), "rb").read()).hexdigest()}
json.dump({"version": v, "server": server, "windows": rad(f"tunnelo-{v}-setup.exe")}, open(os.path.join(kat, "filer.json"), "w"))
P
# Listan byts sist, så att sidan aldrig pekar på en fil som inte finns.
mkdir -p "$UT"; chmod 644 "$T"/ut/*
cp "$T"/ut/tunnelo-* "$UT/"
for f in install.sh filer.json; do cp "$T/ut/$f" "$UT/.$f.ny"; mv "$UT/.$f.ny" "$UT/$f"; done
ls -lh "$UT"
