#!/usr/bin/env bash
# Skriver Resend-nyckeln till server/konfig.json så inloggningslänkar kan mailas.
#
# Kör:  bash satt-resend-nyckel.sh
#
# Nyckeln hämtas på https://resend.com/api-keys och matas in nedan. Den
# skrivs aldrig ut på skärmen och hamnar inte i skalhistoriken.
set -euo pipefail

HAR="$(cd "$(dirname "$0")" && pwd)"
KONFIG="$HAR/server/konfig.json"

read -rsp "Resend API-nyckel (re_...): " NYCKEL
echo

if [[ ! "$NYCKEL" =~ ^re_ ]]; then
	echo "Nycklar från Resend börjar med 're_'. Avbryter." >&2
	exit 1
fi

# Behåll övriga inställningar om filen redan finns.
python3 - "$KONFIG" "$NYCKEL" <<'PY'
import json, os, sys
sokvag, nyckel = sys.argv[1], sys.argv[2]
konfig = {}
if os.path.exists(sokvag):
    with open(sokvag) as f:
        konfig = json.load(f)
konfig["resend_key"] = nyckel
# Resends delade avsändardomän. Kräver ingen verifiering, men kan bara
# skicka till adressen kontot registrerades med.
konfig.setdefault("mail_from", "Tunnelo <onboarding@resend.dev>")
with open(sokvag, "w") as f:
    json.dump(konfig, f, indent=2)
os.chmod(sokvag, 0o600)
print(f"skrev {sokvag} (chmod 600)")
PY

echo "Startar om tjänsten..."
sudo systemctl restart aiserver-tunnelo
sleep 3
systemctl is-active aiserver-tunnelo | sed 's/^/tunnelo: /'

echo
echo "Testa genom att begära en inloggningslänk. Kommer inget mail fram,"
echo "kolla loggen:  sudo journalctl -u aiserver-tunnelo -n 30 --no-pager"
