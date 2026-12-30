"""Sparade anslutningar: listan, läget för var och en, och godkännande av nya servrar."""
import base64
import hashlib
import hmac
import os
import socket
import threading
import time
from concurrent.futures import ThreadPoolExecutor

import paramiko
from flask import request, session

from fjarr import rela_lage
from grund import app, OPPNA
from inloggning import ar_admin, inloggad
from lager import las_anslutningar_alla, spara_anslutningar_alla
from skarm import SKARM_ID, SKARM_SOCKET
from ssh import KNOWN_HOSTS

# Läsa, ändra och skriva sker i ett svep. Annars tappar två flikar varandras ändringar.
_ANSL_LAS = threading.Lock()


@app.route("/anslutningar", methods=["GET"])
def hamta_anslutningar():
    """Kontots sparade anslutningar, samma på alla enheter."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    return {"anslutningar": las_anslutningar_alla().get(epost, [])}


def _idfor(c):
    """Samma id som idFor() i _ssh_sektion.html."""
    return f"{c.get('user')}@{c.get('host')}:{c.get('port')}"


@app.route("/anslutningar/spara", methods=["POST"])
def anslutning_spara_en():
    """Lägg till en anslutning, eller ersätt den med samma id."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    c = request.get_json(force=True).get("anslutning")
    if not isinstance(c, dict) or not (c.get("user") and c.get("host")):
        return {"fel": "ogiltig"}, 400
    with _ANSL_LAS:
        alla = las_anslutningar_alla()
        lista = [x for x in alla.get(epost, []) if _idfor(x) != _idfor(c)]
        lista.append(c)
        alla[epost] = lista
        spara_anslutningar_alla(alla)
    return {"anslutningar": lista}


@app.route("/anslutningar/ta-bort", methods=["POST"])
def anslutning_ta_bort():
    """Ta bort en anslutning."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    mid = request.get_json(force=True).get("id")
    with _ANSL_LAS:
        alla = las_anslutningar_alla()
        lista = [x for x in alla.get(epost, []) if _idfor(x) != mid]
        alla[epost] = lista
        spara_anslutningar_alla(alla)
    return {"anslutningar": lista}


LAGE_GILTIG = 60   # sekunder. Tätare frågor kan få servern att spärra oss
_LAGE = {}   # (host, port) -> (tid, svar)


def _vardnamn(host, port):
    """Så som paramiko och ssh skriver värden i known_hosts."""
    return host if int(port) == 22 else f"[{host}]:{int(port)}"


def _kanda_nycklar(host, port):
    """De sparade värdnycklarna: typ -> nyckel. Samma filer som i oppna_ssh()."""
    ut = {}
    for fil in (os.path.expanduser("~/.ssh/known_hosts"), KNOWN_HOSTS):
        try:
            traff = paramiko.HostKeys(fil).lookup(_vardnamn(host, port))
        except (OSError, paramiko.SSHException):
            continue
        ut.update(traff or {})
    return ut


def _svarar(host, port):
    """Svarar en SSH-server på adressen? Loggar aldrig in."""
    nu = time.time()
    tid, svar = _LAGE.get((host, port), (0, None))
    if svar and nu - tid < LAGE_GILTIG:
        return svar
    t = time.monotonic()
    try:
        with socket.create_connection((host, int(port)), timeout=3) as s:
            ms = round((time.monotonic() - t) * 1000)
            s.settimeout(3)
            svar = {"svarar": s.recv(4) == b"SSH-", "ms": ms}
    except (OSError, ValueError, OverflowError):
        svar = {"svarar": False}
    if len(_LAGE) > 1000:
        _LAGE.clear()
    _LAGE[(host, port)] = (nu, svar)
    return svar


@app.route("/anslutningar/lage")
def anslutningar_lage():
    """Läget för användarens egna sparade anslutningar, id -> läge."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    sparade = las_anslutningar_alla().get(epost, [])
    mina = [c for c in sparade if c.get("klient") not in ("skarm", "fjarr")][:100]
    fjarr = [c for c in sparade if c.get("klient") == "fjarr"][:100]

    def lage(c):
        host, port = str(c.get("host")), str(c.get("port") or 22)
        svar = dict(_svarar(host, port))
        try:
            svar["kand"] = bool(_kanda_nycklar(host, port))
        except ValueError:
            svar["kand"] = False
        svar["oppna"] = OPPNA.get((epost, _idfor(c)), 0)
        return _idfor(c), svar

    with ThreadPoolExecutor(16) as pool:
        ut = dict(pool.map(lage, mina))
    uppe = rela_lage([str(c.get("host")) for c in fjarr], epost)
    for c in fjarr:
        # None: datorn har aldrig släppt in kontot, så läget lämnas inte ut.
        svarar = False if uppe is None else uppe.get(str(c.get("host")))
        ut[_idfor(c)] = {"svarar": svarar, "kand": True, "oppna": 0}
    if ar_admin():
        try:
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(1)
                s.connect(SKARM_SOCKET)
            svarar = True
        except OSError:
            svarar = False
        ut[SKARM_ID] = {"svarar": svarar, "kand": True,
                        "oppna": OPPNA.get((epost, SKARM_ID), 0)}
    return {"lage": ut}


@app.route("/anslutningar/vardnyckel", methods=["POST"])
def anslutning_vardnyckel():
    """Visa en servers fingeravtryck, och godkänn det.

    Okända servrar avvisas av oppna_ssh(). Här läggs de till medvetet: först
    utan `godkann`, som bara visar avtrycket, sedan med det avtryck människan
    såg. Nyckeln hämtas på nytt och måste vara densamma. En nyckel som ändrats
    går aldrig att godkänna här, och listan är gemensam, så bara admin får.
    """
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.get_json(force=True)
    host = str(d.get("host") or "").strip()
    try:
        port = int(d.get("port") or 22)
    except ValueError:
        port = 0
    if not host or len(host) > 253 or not 0 < port < 65536 \
            or any(x.isspace() or x in ",|#[]*?!@" for x in host):
        return {"fel": "ogiltig adress"}, 400
    try:
        with socket.create_connection((host, port), timeout=5) as s:
            s.settimeout(5)
            tr = paramiko.Transport(s)
            try:
                tr.start_client(timeout=8)
                nyckel = tr.get_remote_server_key()
            finally:
                tr.close()
    except Exception as e:
        app.logger.info("tunnelo: vardnyckel %s:%s: %s", host, port, e)
        return {"lage": "svarar_inte"}
    avtryck = "SHA256:" + base64.b64encode(
        hashlib.sha256(nyckel.asbytes()).digest()).decode().rstrip("=")
    kanda = _kanda_nycklar(host, port)
    ut = {"typ": nyckel.get_name(), "avtryck": avtryck, "far": ar_admin()}
    if kanda:
        gammal = kanda.get(nyckel.get_name())
        andrad = gammal is not None and gammal.asbytes() != nyckel.asbytes()
        return {**ut, "lage": "andrad" if andrad else "kand"}
    if not d.get("godkann"):
        return {**ut, "lage": "okand"}
    if not ar_admin():
        return {"fel": "Bara en administratör kan godkänna nya servrar."}, 403
    if not hmac.compare_digest(str(d["godkann"]).encode(), avtryck.encode()):
        return {**ut, "lage": "okand", "fel": "Avtrycket stämmer inte längre."}, 409
    with _ANSL_LAS:
        ny = not os.path.exists(KNOWN_HOSTS)
        with open(KNOWN_HOSTS, "a+") as f:
            if ny:
                os.chmod(KNOWN_HOSTS, 0o600)
            f.seek(0)
            gammalt = f.read()
            f.write(("" if not gammalt or gammalt.endswith("\n") else "\n")
                    + f"{_vardnamn(host, port)} {nyckel.get_name()} {nyckel.get_base64()}\n")
    app.logger.warning("tunnelo: vardnyckel godkand %s:%s %s av %s",
                       host, port, avtryck, session.get("epost"))
    return {**ut, "lage": "kand"}
