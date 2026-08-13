#!/usr/bin/env bash
#
# Tunnelo – installationsskript.
# Installerar ALLA beroenden (tmux, screen, ffmpeg, ev. VNC, KB-Whisper …),
# drar koden från GitHub och sätter upp systemd-tjänsten. Kör sedan
# konfigurera.py för admin-inloggning och ev. nycklar.
#
# Kör som root:
#   curl -sSL https://raw.githubusercontent.com/hugowikstrom/tunnelo/master/install.sh | sudo bash
# eller från en klon:
#   sudo bash install.sh
#
set -euo pipefail

# ---- Inställningar (kan överstyras med miljövariabler) ----
REPO="${TUNNELO_REPO:-https://github.com/hugowikstrom/tunnelo.git}"
DIR="${TUNNELO_DIR:-/opt/tunnelo}"            # var koden hamnar
PORT="${TUNNELO_WEBPORT:-8090}"               # Flask-port (bakom Caddy)
SERVICE_USER="${TUNNELO_USER:-root}"          # tjänsten kör som denna användare
LOGGDIR="${TUNNELO_LOGG:-/var/log/tunnelo}"

say(){ printf "\n\033[1;36m==> %s\033[0m\n" "$*"; }
# Läs från terminalen (funkar även vid  curl … | sudo bash )
fraga(){ local s; read -rp "$1 [j/N]: " s </dev/tty; [[ "$s" =~ ^[jJyY]$ ]]; }

[[ $EUID -eq 0 ]] || { echo "Kör som root (sudo bash install.sh)"; exit 1; }

# ---- 1. Systempaket (grund) ----
say "Installerar systempaket"
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y git python3 python3-venv python3-pip tmux screen ffmpeg curl

# Grafiskt skrivbord. Två fall, och skillnaden är viktig:
#
#   * Vill du nå ett EGET skrivbord (en separat session, inte skärmen på
#     monitorn) fungerar TigerVNC + xfce, och Tunnelos Grafik-läge kopplar
#     rakt in i det.
#   * Vill du se maskinens RIKTIGA skrivbord på en modern GNOME-installation
#     går det inte via VNC. GNOME kör Wayland och har tagit bort VNC-stödet
#     till förmån för RDP; x11vnc fungerar inte på Wayland och wayvnc kräver
#     en wlroots-kompositor. Sätt då upp gnome-remote-desktop (RDP) i stället
#     och anslut med en RDP-klient — se README.
say "Grafiskt skrivbord (VNC + xfce) — ger ett SEPARAT skrivbord, inte skärmen på monitorn."
if fraga "Installera TigerVNC + xfce"; then
  apt-get install -y tigervnc-standalone-server tigervnc-common xfce4 xfce4-terminal dbus-x11 || true
  VNC=1
else
  VNC=0
fi

fraga "Installera espeak-ng (bara för att testa tal-till-text)" && apt-get install -y espeak-ng || true

# ---- 2. Hämta koden ----
say "Hämtar koden till $DIR"
if [[ -d "$DIR/.git" ]]; then
  git -C "$DIR" pull --ff-only
else
  mkdir -p "$(dirname "$DIR")"
  git clone "$REPO" "$DIR"
fi
cd "$DIR/server"

# ---- 3. Python-miljö + beroenden ----
say "Skapar venv och installerar Python-beroenden"
python3 -m venv venv
./venv/bin/python -m pip install --upgrade pip -q
./venv/bin/python -m pip install -q -r requirements.txt

# ---- 4. Tal-till-text ----
# Tunnelo laddar INTE längre någon egen Whisper-modell. Transkriberingen sker
# i en whisper.cpp-tjänst, som kan GPU-accelereras och delas med andra appar.
# En egen faster-whisper-kopia skulle innebära en andra modell i minnet, på CPU.
say "Kontrollerar tal-till-text-tjänsten"
STT_URL="${TUNNELO_STT_URL:-http://127.0.0.1:8081}"
if curl -sf --max-time 5 "$STT_URL/" >/dev/null 2>&1; then
  echo "  whisper.cpp svarar på $STT_URL"
else
  cat <<STTEOF
  Ingen tal-till-text-tjänst på $STT_URL.

  Mikrofonknappen i terminalen kommer inte fungera förrän en finns. Bygg
  whisper.cpp och kör den som tjänst:

    git clone https://github.com/ggml-org/whisper.cpp
    cd whisper.cpp && cmake -B build -DGGML_VULKAN=ON -DWHISPER_BUILD_SERVER=ON
    cmake --build build -j\$(nproc)
    bash models/download-ggml-model.sh large-v3-turbo-q5_0 .
    ./build/bin/whisper-server -m ggml-large-v3-turbo-q5_0.bin \\
        --host 127.0.0.1 --port 8081 --language sv --convert

  För bättre svenska: hämta KBLab/kb-whisper-large i stället — den är
  finetunad på svenska och läser t.ex. "Åtgärderna" korrekt där den
  generella modellen felar.

    curl -L -o ggml-kb-whisper-large-q5_0.bin \\
      https://huggingface.co/KBLab/kb-whisper-large/resolve/main/ggml-model-q5_0.bin

  Peka Tunnelo någon annanstans med TUNNELO_STT_URL om tjänsten
  redan körs på en annan värd eller port.
STTEOF
fi

# ---- 5. Hemligheter + loggkatalog ----
say "Förbereder nyckel och loggkatalog"
[[ -f secret.key ]] || ./venv/bin/python -c "import secrets,pathlib; pathlib.Path('secret.key').write_text(secrets.token_hex(32))"
chmod 600 secret.key
mkdir -p "$LOGGDIR"

# ---- 6. systemd-tjänst ----
say "Installerar systemd-tjänsten tunnelo-portal"
cat > /etc/systemd/system/tunnelo-portal.service <<EOF
[Unit]
Description=Tunnelo portal (Flask, port $PORT, bakom Caddy)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=$SERVICE_USER
WorkingDirectory=$DIR/server
Environment=TUNNELO_WEBPORT=$PORT
ExecStart=$DIR/server/venv/bin/python webapp.py
Restart=on-failure
RestartSec=3
StandardOutput=append:$LOGGDIR/tunnelo-portal.log
StandardError=append:$LOGGDIR/tunnelo-portal.log

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload

# ---- 7. VNC-skrivbord (om valt) ----
if [[ "${VNC:-0}" == "1" ]]; then
  say "Sätter upp VNC-skrivbord (xfce) på :1 / localhost:5901"
  HOME_DIR=$(getent passwd "$SERVICE_USER" | cut -d: -f6)
  mkdir -p "$HOME_DIR/.vnc"
  cat > "$HOME_DIR/.vnc/xstartup" <<'EOF'
#!/bin/sh
unset SESSION_MANAGER; unset DBUS_SESSION_BUS_ADDRESS
exec dbus-launch startxfce4
EOF
  chmod +x "$HOME_DIR/.vnc/xstartup"
  echo "  Starta skrivbordet: vncserver :1 -geometry 1440x900 -localhost yes -SecurityTypes None"
fi

# ---- 8. Konfiguration (admin-login, ev. nycklar) ----
say "Kör konfigurationen"
./venv/bin/python "$DIR/konfigurera.py" || \
  echo "  Hoppade över – kör senare: $DIR/server/venv/bin/python $DIR/konfigurera.py"

# ---- 9. Starta tjänsten ----
say "Startar tjänsten"
systemctl enable --now tunnelo-portal
sleep 2
systemctl --no-pager --lines=0 status tunnelo-portal || true

# ---- 10. Slutkontroll ----
say "Kontrollerar beroenden"
brist=0
kolla(){ # namn kommando
  printf "  %-22s " "$1"
  if eval "$2" >/dev/null 2>&1; then printf '\033[32mOK\033[0m\n'
  else printf '\033[31mSAKNAS\033[0m\n'; brist=$((brist+1)); fi
}
kolla "python3"        "command -v python3"
kolla "git"            "command -v git"
kolla "tmux"           "command -v tmux"
kolla "screen"         "command -v screen"
kolla "ffmpeg"         "command -v ffmpeg"
kolla "flask"          "$DIR/server/venv/bin/python -c 'import flask'"
kolla "flask-sock"     "$DIR/server/venv/bin/python -c 'import flask_sock'"
kolla "paramiko"       "$DIR/server/venv/bin/python -c 'import paramiko'"
kolla "tal-till-text"  "curl -sf --max-time 5 $STT_URL/"
kolla "portalen svarar" "curl -sf --max-time 5 http://127.0.0.1:$PORT/"

echo
if [[ $brist -eq 0 ]]; then
  printf '\033[1;32mAllt på plats.\033[0m\n'
else
  printf '\033[1;33m%d beroende(n) saknas — se ovan.\033[0m\n' "$brist"
  echo "Portalen fungerar ändå; bara funktionerna som beror på dem uteblir."
fi

cat <<EOF

$(printf '\033[1;32mKlart!\033[0m') Tunnelo körs på http://localhost:$PORT

NÄSTA STEG — öppna adressen i en webbläsare. Första sidan ber om:

  1. Din mejladress (blir administratör)
  2. En Resend API-nyckel, så inloggningslänken kan mailas.
     Skapa en gratis på https://resend.com/api-keys
     (registrera dig först på https://resend.com/signup).
     Välj "Sending access" — mer behövs inte.

     Utan verifierad domän levererar Resend bara till adressen du
     registrerade kontot med. Det räcker för att komma igång.

  Har du ingen nyckel: sätt ett installationslösenord i stället, så
  kommer du in utan mejl. Nyckeln kan läggas till senare under
  "Konfiguration" i appen.

För HTTPS – lägg en Caddy-block (byt domän):

  din-domän.se {
      encode zstd gzip
      reverse_proxy localhost:$PORT {
          transport http { read_timeout 600s; write_timeout 600s }
      }
  }

Ligger Tunnelo på en underväg (t.ex. /tunnelo) måste prefixet skickas
vidare i stället för att strippas, annars pekar inloggningslänkarna fel:

  handle /tunnelo/* {
      reverse_proxy localhost:$PORT {
          header_up X-Forwarded-Prefix /tunnelo
      }
  }
EOF
