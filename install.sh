#!/bin/sh
# Installs or upgrades a Tunnelo server on Debian 12+ or Ubuntu 24.04+ (64-bit Intel/AMD).
#   sudo sh install.sh --url https://tunnelo.example.com            behind your own HTTPS proxy
#   sudo sh install.sh --url https://tunnelo.example.com --caddy    also installs Caddy with HTTPS
# The package is taken from the same folder as this script, or else from GitHub.
# To connect a computer to an existing server, run the command shown on its web page instead.
set -eu
KALLA="${TUNNELO_KALLA:-https://github.com/hugowikstrom/tunnelo/releases/latest/download}"
PAKET=tunnelo-server_amd64.deb

# Allt ligger i en funktion, så att en halv hämtning aldrig körs.
main() {
  case "${LC_ALL:-${LANG:-}}" in sv*) sv=1 ;; *) sv= ;; esac
  sag() { if [ "$sv" ]; then echo "$1"; else echo "$2"; fi; }
  fel() { sag "$1" "$2" >&2; exit 1; }
  url= med_caddy=
  while [ $# -gt 0 ]; do
    case "$1" in
      --url) [ $# -gt 1 ] || fel "--url behöver en adress." "--url needs an address."; url=$2; shift 2 ;;
      --caddy) med_caddy=1; shift ;;
      *) fel "Okänt val: $1" "Unknown option: $1" ;;
    esac
  done
  [ "$(id -u)" = 0 ] || fel "Kör med sudo." "Run with sudo."
  command -v apt-get >/dev/null || fel "Det här paketet är för Debian och Ubuntu." "This package is for Debian and Ubuntu."
  [ "$(dpkg --print-architecture)" = amd64 ] || fel "Paketet finns bara för 64-bitars Intel och AMD." "The package only exists for 64-bit Intel and AMD."
  if [ -z "$url" ] && [ ! -f /etc/tunnelo-server/tunnelo.env ]; then
    fel "Ange adressen: --url https://tunnelo.exempel.se" "Give the address: --url https://tunnelo.example.com"
  fi

  export DEBIAN_FRONTEND=noninteractive
  kat=$(mktemp -d); trap 'rm -rf "$kat"' EXIT; chmod 755 "$kat"
  har=$(dirname "$0")
  apt-get update -qq
  if [ -f "$har/$PAKET" ] && [ -f "$har/SHA256SUMS" ]; then
    cp "$har/$PAKET" "$har/SHA256SUMS" "$kat/"
  else
    command -v curl >/dev/null || apt-get install -yqq curl ca-certificates >/dev/null
    sag "Hämtar Tunnelo…" "Downloading Tunnelo…"
    for f in $PAKET SHA256SUMS; do
      curl -fsSL "$KALLA/$f" -o "$kat/$f" || fel "Det gick inte att hämta $KALLA/$f" "Could not download $KALLA/$f"
    done
  fi
  (cd "$kat" && grep " $PAKET\$" SHA256SUMS | sha256sum -c --quiet) || fel "Paketet är skadat, prova igen." "The package is damaged, try again."
  apt-get install -yqq --no-install-recommends "$kat/$PAKET" >/dev/null

  if [ "$url" ]; then tunnelo-server installera --url "$url"; else tunnelo-server installera; fi
  if [ "$med_caddy" ]; then
    apt-get install -yqq caddy >/dev/null
    tunnelo-server caddy > /etc/caddy/tunnelo.caddy
    grep -qs '^import /etc/caddy/tunnelo.caddy' /etc/caddy/Caddyfile || printf '\nimport /etc/caddy/tunnelo.caddy\n' >> /etc/caddy/Caddyfile
    caddy validate --config /etc/caddy/Caddyfile >/dev/null 2>&1 || fel "Caddy godtog inte /etc/caddy/Caddyfile." "Caddy did not accept /etc/caddy/Caddyfile."
    systemctl reload-or-restart caddy
    sag "Caddy är inställt. Domänen måste peka hit, och portarna 80 och 443 vara öppna." "Caddy is configured. The domain must point here, with ports 80 and 443 open."
  fi
}
main "$@"
