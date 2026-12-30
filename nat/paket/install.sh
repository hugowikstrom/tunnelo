#!/bin/sh
# Tunnelo för Linux och Mac.
#   curl -fsSL @SERVER@/install.sh | sh
#   curl -fsSL @SERVER@/install.sh | sh -s -- --nyckel tn-…     utan webbläsare
# Avinstallera: sudo tunnelo avinstallera && sudo rm /usr/local/bin/tunnelo
set -eu
SERVER="@SERVER@"
SUMMOR="@SUMMOR@"

# Allt ligger i en funktion, så att en halv hämtning aldrig körs.
main() {
  case "${LC_ALL:-${LANG:-}}" in sv*) sv=1 ;; *) sv= ;; esac
  sag() { if [ "$sv" ]; then echo "$1"; else echo "$2"; fi; }
  fel() { sag "$1" "$2" >&2; exit 1; }
  case "$(uname -s)" in
    Linux) os=linux
      [ -d /run/systemd/system ] || fel "Tunnelo behöver systemd, som inte används här." "Tunnelo needs systemd, which is not in use here." ;;
    Darwin) os=darwin ;;
    *) fel "Systemet stöds inte: $(uname -s)" "Unsupported system: $(uname -s)" ;;
  esac
  case "$(uname -m)" in
    x86_64|amd64) ark=amd64 ;;
    aarch64|arm64) ark=arm64 ;;
    *) fel "Processorn stöds inte: $(uname -m)" "Unsupported processor: $(uname -m)" ;;
  esac
  # En Intel-terminal på en nyare Mac påstår att den är Intel.
  if [ $os = darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then ark=arm64; fi
  fil="tunnelo-@VERSION@-$os-$ark.bin"
  summa=$(echo "$SUMMOR" | tr ' ' '\n' | sed -n "s/^$fil=//p")
  [ "$summa" ] || fel "Det finns ingen version för $os $ark." "There is no version for $os $ark."
  rot=
  if [ "$(id -u)" != 0 ]; then
    command -v sudo >/dev/null || fel "Kör som root." "Run as root."
    rot=sudo
  fi
  kat=$(mktemp -d)
  trap 'rm -rf "$kat"' EXIT
  sag "Hämtar Tunnelo @VERSION@…" "Downloading Tunnelo @VERSION@…"
  if command -v curl >/dev/null; then curl -fsSL "$SERVER/static/nat/$fil" -o "$kat/t.gz"
  else wget -qO "$kat/t.gz" "$SERVER/static/nat/$fil"; fi
  if command -v sha256sum >/dev/null; then fick=$(sha256sum "$kat/t.gz"); else fick=$(shasum -a 256 "$kat/t.gz"); fi
  [ "${fick%% *}" = "$summa" ] || fel "Filen är skadad, prova igen." "The file is damaged, try again."
  gunzip "$kat/t.gz"
  # På en Mac kan användaren själv äga /usr/local/bin, och programmet kör som root.
  # Därför ligger det i systemets egen mapp, med en länk från den vanliga platsen.
  mal=/usr/local/bin
  if [ $os = darwin ]; then mal=/Library/PrivilegedHelperTools; fi
  $rot mkdir -p /usr/local/bin "$mal"
  # Byts i ett drag, även om den gamla versionen kör.
  $rot install -m 755 "$kat/t" "$mal/tunnelo.ny"
  $rot mv -f "$mal/tunnelo.ny" "$mal/tunnelo"
  if [ $os = darwin ]; then $rot ln -sf "$mal/tunnelo" /usr/local/bin/tunnelo; fi
  $rot /usr/local/bin/tunnelo installera --server "$SERVER"
  rm -rf "$kat"
  $rot env LANG="${LC_ALL:-${LANG:-}}" /usr/local/bin/tunnelo up "$@"
  sag "Se dina datorer med: tunnelo status" "See your computers with: tunnelo status"
}
main "$@"
