"""Terminal och filer över SSH.

Webbläsaren talar websocket med portalen, som i sin tur är SSH-klient. Okända
servrar avvisas alltid; de godkänns i anslutningar.py.
"""
import io
import json
import os
import pwd
import select
import stat
import threading
import time

import paramiko
from flask import render_template, request, send_file, session

from grund import app, DATA, HelaSkrivningar, hall_vaken, rakna_oppen, sock
from inloggning import ar_admin, bevaka_central_socket, inloggad

# Servrarna som får användas. Fylls på i webbläsaren, se anslutningar.py, eller med
#   ssh-keyscan -H SERVERN >> known_hosts
KNOWN_HOSTS = os.environ.get("TUNNELO_KNOWN_HOSTS", os.path.join(DATA, "known_hosts"))


def tjanstkonto():
    """Kontot som fylls i för administratören vid "den här servern"."""
    konto = pwd.getpwuid(os.getuid())
    skal = not konto.pw_shell.endswith(("nologin", "false"))
    return konto.pw_name if ar_admin() and skal else ""


@app.route("/terminal")
def terminal():
    """Sparade anslutningar. Varje terminal öppnas i ett eget fönster."""
    return render_template("terminal.html", is_admin=ar_admin(), konto=tjanstkonto())


@app.route("/terminal/session")
def terminal_session():
    """Fönstret med terminalen. Lösenord anges där, aldrig i adressen."""
    return render_template("terminal_session.html",
                           host=request.args.get("host", ""),
                           user=request.args.get("user", ""),
                           port=request.args.get("port", "22"))


LOOPBACK = {"localhost", "127.0.0.1", "::1", "ip6-localhost"}

# Tak för misslyckade försök per användare och server. En flik som återansluter i en
# tät slinga fyller annars sshd:s MaxStartups, och då kommer ingen annan in heller.
_FORSOK = {}
_FORSOK_LAS = threading.Lock()
STRYPNING_FONSTER = 60      # sekunder
STRYPNING_MAX = 10          # misslyckade försök per fönster


def _far_forsoka(nyckel: str) -> tuple[bool, int]:
    """(tillåtet, sekunder kvar)"""
    nu = time.time()
    with _FORSOK_LAS:
        forsok = [t for t in _FORSOK.get(nyckel, []) if nu - t < STRYPNING_FONSTER]
        _FORSOK[nyckel] = forsok
        if len(forsok) >= STRYPNING_MAX:
            return False, int(STRYPNING_FONSTER - (nu - forsok[0]))
    return True, 0


def _notera_misslyckande(nyckel: str) -> None:
    with _FORSOK_LAS:
        _FORSOK.setdefault(nyckel, []).append(time.time())


def _nollstall_forsok(nyckel: str) -> None:
    with _FORSOK_LAS:
        _FORSOK.pop(nyckel, None)


# Två besked till sidan som går i samma ström som texten på skärmen. Sidan känner
# igen dem och visar dem inte.
#   STOPP: felet är permanent, återanslut inte.
#   PONG:  svar på sidans ping. Uteblir det river sidan anslutningen, för en död
#          TCP-förbindelse kan annars se levande ut i flera minuter.
STOPP = "\x00TUNNELO-STOPP\x00"
PONG = "\x00TUNNELO-PONG\x00"


def _neka(ws, meddelande: str) -> None:
    ws.send(f"{STOPP}\r\n\x1b[31m{meddelande}\x1b[0m\r\n")


def _las_nyckel(text):
    for typ in (paramiko.Ed25519Key, paramiko.ECDSAKey, paramiko.RSAKey):
        try:
            return typ.from_private_key(io.StringIO(text))
        except (paramiko.SSHException, ValueError):
            continue
    raise ValueError("Nyckeln går inte att läsa.")


def oppna_ssh(host, user, port=22, password=None, private_key=None, timeout=10,
              lokal_nyckel=False):
    """Anslut med lösenord eller privat nyckel.

    lokal_nyckel=True använder tjänstens egna nycklar i ~/.ssh. Det ger ett skal på
    den här datorn utan lösenord, och gäller bara den. Annars kunde den som är
    inloggad i portalen nå allt som tjänstens nyckel öppnar.
    """
    if lokal_nyckel and host.strip().lower() not in LOOPBACK:
        raise ValueError(f"Lokal nyckelinloggning är bara tillåten mot denna maskin, inte {host}.")

    c = paramiko.SSHClient()
    # Okända servrar avvisas. Accepterades de skulle den som kan styra om trafiken
    # få lösenordet som skrivs in.
    c.load_system_host_keys()
    if os.path.exists(KNOWN_HOSTS):
        c.load_host_keys(KNOWN_HOSTS)
    c.set_missing_host_key_policy(paramiko.RejectPolicy())

    pkey = _las_nyckel(private_key) if private_key else None
    c.connect(host, port=int(port), username=user,
              password=None if (pkey or lokal_nyckel) else password, pkey=pkey,
              timeout=timeout,
              look_for_keys=lokal_nyckel, allow_agent=lokal_nyckel)
    # Så att routrar på vägen inte glömmer en tyst förbindelse.
    c.get_transport().set_keepalive(30)
    return c


def far_lokalt_skal():
    """Får den inloggade ett skal på den här datorn utan lösenord?

    Det blir tjänstens eget konto, som läser allas sparade anslutningar och
    lösenord. Därför bara administratören, om inget annat är inställt.
    """
    lage = os.environ.get("TUNNELO_LOKALT_SKAL", "admin")
    return lage == "alla" or (lage == "admin" and ar_admin())


def anslut_ssh(d):
    """Anslut med fälten som terminalen och filpanelen skickar.

    Mot den här datorn provas tjänstens egna nycklar först, sedan lösenordet.
    """
    def anslut(lokal_nyckel):
        return oppna_ssh(d.get("host"), d.get("user"), d.get("port") or 22,
                         password=d.get("password") or None,
                         private_key=d.get("private_key") or None,
                         lokal_nyckel=lokal_nyckel)

    if str(d.get("host") or "").strip().lower() in LOOPBACK \
            and not d.get("private_key") and far_lokalt_skal():
        try:
            return anslut(lokal_nyckel=True)
        except Exception:
            if not d.get("password"):
                raise
            return anslut(lokal_nyckel=False)
    return anslut(lokal_nyckel=bool(d.get("lokal_nyckel")) and far_lokalt_skal())


@sock.route("/terminal/ws")
def terminal_ws(ws):
    """Bryggan mellan terminalen i webbläsaren och ett skal över SSH.

    Första meddelandet är JSON: {host, port, user, password eller private_key, cols,
    rows, pong}. Sedan börjar varje meddelande från webbläsaren med ett tecken:
    0 tangenter, 1 ny storlek, 2 ping.
    """
    if not inloggad():
        return
    ws.sock = HelaSkrivningar(ws.sock)
    hall_vaken(ws)
    bevaka_central_socket(ws)
    init = json.loads(ws.receive())
    # Flikar från en äldre version känner inte igen svaret och skulle skriva ut det.
    vill_ha_pong = bool(init.get("pong"))

    mal = f"{init.get('user')}@{init.get('host')}:{init.get('port', 22)}"
    tillatet, kvar = _far_forsoka(mal)
    if not tillatet:
        _neka(ws, f"För många misslyckade försök mot {mal}. "
                  f"Väntar {kvar} s. Kontrollera användarnamn och värd.")
        return
    try:
        klient = anslut_ssh(init)
        _nollstall_forsok(mal)
    except Exception as e:
        _notera_misslyckande(mal)
        _neka(ws, f"Anslutning misslyckades: {e}")
        return
    chan = klient.invoke_shell(term="xterm-256color",
                               width=int(init.get("cols", 80)),
                               height=int(init.get("rows", 24)))

    # Två trådar skickar: läsaren nedan och svaret på ping. Utan lås kan deras
    # meddelanden vävas ihop.
    sandlas = threading.Lock()

    def sand(text):
        with sandlas:
            ws.send(text)

    def las_fran_ssh():
        try:
            while True:
                if select.select([chan], [], [], 1)[0]:
                    data = chan.recv(4096)
                    if not data:
                        return
                    sand(data.decode(errors="replace"))
                elif chan.closed:
                    return
        except Exception:
            pass   # någon av sidorna är borta

    threading.Thread(target=las_fran_ssh, daemon=True).start()
    oppen = (session.get("epost", ""), mal)
    rakna_oppen(oppen, 1)
    try:
        while (msg := ws.receive()) is not None:
            typ, innehall = msg[:1], msg[1:]
            if typ == "0":
                chan.send(innehall)
            elif typ == "1":
                d = json.loads(innehall)
                chan.resize_pty(width=int(d["cols"]), height=int(d["rows"]))
            elif typ == "2" and vill_ha_pong:
                sand(PONG)
    except Exception:
        pass   # fönstret stängdes, eller så dog förbindelsen
    finally:
        rakna_oppen(oppen, -1)
        chan.close()
        klient.close()


@app.route("/ssh/setup-key", methods=["POST"])
def ssh_setup_key():
    """Byt lösenord mot nyckel: skapa ett nyckelpar och lägg den publika på servern.

    Den privata nyckeln går tillbaka till webbläsaren, som sparar den med
    anslutningen.
    """
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.get_json(force=True)
    host, user = d.get("host"), d.get("user")
    port, pw = int(d.get("port", 22)), d.get("password")
    if not (host and user and pw):
        return {"fel": "host, user och lösenord krävs"}, 400

    key = paramiko.RSAKey.generate(3072)
    buf = io.StringIO()
    key.write_private_key(buf)
    priv = buf.getvalue()
    pub = f"ssh-rsa {key.get_base64()} tunnelo"

    try:
        c = oppna_ssh(host, user, port, password=pw)
        cmd = ("mkdir -p ~/.ssh && chmod 700 ~/.ssh && "
               f'touch ~/.ssh/authorized_keys && grep -qxF "{pub}" ~/.ssh/authorized_keys '
               f'|| echo "{pub}" >> ~/.ssh/authorized_keys; chmod 600 ~/.ssh/authorized_keys')
        _in, _out, _err = c.exec_command(cmd)
        _out.read()
        fel = _err.read().decode().strip()
        c.close()
    except Exception as e:
        return {"fel": str(e)}, 400
    if fel:
        return {"fel": fel}, 400
    return {"ok": True, "private_key": priv}


def _sftp(d):
    c = anslut_ssh(d)
    return c, c.open_sftp()


@app.route("/sftp/list", methods=["POST"])
def sftp_list():
    """Innehållet i en katalog. Utan sökväg visas hemkatalogen."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.get_json(force=True)
    try:
        c, sftp = _sftp(d)
        path = d.get("path") or "."
        path = sftp.normalize(path)
        poster = [{"namn": a.filename, "dir": stat.S_ISDIR(a.st_mode),
                   "storlek": a.st_size} for a in sftp.listdir_attr(path)]
        c.close()
        poster.sort(key=lambda x: (not x["dir"], x["namn"].lower()))
        return {"path": path, "poster": poster}
    except Exception as e:
        return {"fel": str(e)}, 400


@app.route("/sftp/download", methods=["POST"])
def sftp_download():
    """Hämta en fil från servern."""
    if not inloggad():
        return "", 403
    d = request.get_json(force=True)
    try:
        c, sftp = _sftp(d)
        buf = io.BytesIO()
        sftp.getfo(d["path"], buf)
        c.close()
        buf.seek(0)
        namn = d["path"].rstrip("/").rsplit("/", 1)[-1]
        # send_file skyddar mot filnamn med citattecken, som annars kan byta namn
        # på det som sparas.
        return send_file(buf, mimetype="application/octet-stream",
                         as_attachment=True, download_name=namn)
    except Exception as e:
        return str(e), 400


@app.route("/sftp/upload", methods=["POST"])
def sftp_upload():
    """Lägg en fil i en katalog på servern."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.form
    f = request.files.get("fil")
    if not f:
        return {"fel": "ingen fil"}, 400
    try:
        c, sftp = _sftp(d)
        path = sftp.normalize(d.get("path") or ".")
        mal = path.rstrip("/") + "/" + f.filename
        sftp.putfo(f.stream, mal)
        c.close()
        return {"ok": True, "namn": f.filename}
    except Exception as e:
        return {"fel": str(e)}, 400
