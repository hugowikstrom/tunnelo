#!/usr/bin/env bash
# Bygger och startar relät. Caddy ska skicka /rela/* till port 8255, aldrig /intern/*.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --release -q -p tunnelo-rela
cargo build --release -q -p tunnelo-rela
nyckel=../server/rela.key
[ -s "$nyckel" ] || (umask 077; head -c 32 /dev/urandom | base64 > "$nyckel")
install -d -m700 ~/.local/share/tunnelo-rela ~/.local/lib/tunnelo
install -m755 "${CARGO_TARGET_DIR:-target}/release/tunnelo-rela" ~/.local/lib/tunnelo/tunnelo-rela.ny
mv ~/.local/lib/tunnelo/tunnelo-rela.ny ~/.local/lib/tunnelo/tunnelo-rela
mkdir -p ~/.config/systemd/user
sed -e "s|@ROT@|$(realpath ..)|" -e "s|@ADRESS@|${TUNNELO_URL:-https://tunnelo.nattviken.com}|" rela/tunnelo-rela.service > ~/.config/systemd/user/tunnelo-rela.service
systemctl --user daemon-reload
systemctl --user enable -q tunnelo-rela
systemctl --user restart tunnelo-rela
sleep 1
# Utan Tunnelos rubrik ska svaret vara 403.
[ "$(curl -s -o /dev/null -w "%{http_code}" "http://127.0.0.1:8255/intern/lage?id=1&epost=x")" = 403 ] && echo "relät är uppe"
