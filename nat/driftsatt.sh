#!/usr/bin/env bash
# Provar, bygger och startar tunnelo-nat (systemd --user) och bygger klienterna.
# Caddy ska skicka /api/nat/* till 8256. Port 8257 är bara för portalen.
set -euo pipefail
cd "$(dirname "$0")"
adress="${TUNNELO_URL:-https://tunnelo.nattviken.com}"
export PATH="$HOME/.local/go-sdk/go/bin:$PATH"
go vet ./... && go test ./...
nyckel=../server/nat.key
[ -s "$nyckel" ] || (umask 077; head -c 32 /dev/urandom | base64 > "$nyckel")
install -d -m700 ~/.local/share/tunnelo-nat ~/.local/lib/tunnelo
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o ~/.local/lib/tunnelo/tunnelo-nat.ny ./cmd/tunnelo-nat
paket/bygg.sh "$adress"
mv ~/.local/lib/tunnelo/tunnelo-nat.ny ~/.local/lib/tunnelo/tunnelo-nat
mkdir -p ~/.config/systemd/user
sed -e "s|@ROT@|$(realpath ..)|" -e "s|@ADRESS@|$adress|" tunnelo-nat.service > ~/.config/systemd/user/tunnelo-nat.service
systemctl --user daemon-reload
systemctl --user enable -q tunnelo-nat
systemctl --user restart tunnelo-nat
sleep 1
[ "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8256/api/nat/rela/ping)" = 204 ] || { echo "reläet svarar inte"; exit 1; }
# Utan portalens nyckel ska svaret vara 403.
[ "$(curl -s -o /dev/null -w '%{http_code}' 'http://127.0.0.1:8257/enheter?konto=x')" = 403 ] || { echo "den interna porten är öppen"; exit 1; }
echo "nätet är uppe"
