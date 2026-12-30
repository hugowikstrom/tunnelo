"""Datorer med Tunnelo Värd, som nås via relät (skarm/rela).

De ringer själva ut till relät, så de går att nå bakom NAT. Portalen släpper fram
inloggade användare med en biljett. Lösenordet till datorn, och allt som visas, är
krypterat mellan webbläsaren och datorn och passerar aldrig här.
"""
import base64
import hashlib
import hmac
import json
import os
import re
import secrets
import time
import urllib.parse
import urllib.request

from flask import redirect, render_template, request, session, url_for

from grund import app, bas_url, DATA, HAR, strypt
from inloggning import inloggad
from lager import las_anslutningar_alla, las_anvandare

RELA_NYCKEL_FIL = os.environ.get("TUNNELO_RELA_NYCKEL", os.path.join(DATA, "rela.key"))
RELA_URL = os.environ.get("TUNNELO_RELA_URL", "http://127.0.0.1:8255")
RELA_BILJETT_GILTIG = 60   # sekunder
VARD_KATALOG = os.path.join(HAR, "static", "vard")


def rela_nyckel():
    """Nyckeln som delas med relät, eller None om det inte är installerat."""
    try:
        with open(RELA_NYCKEL_FIL, "rb") as f:
            nyckel = f.read().strip()
    except OSError:
        return None
    return nyckel if len(nyckel) >= 32 else None


def rela_biljett(nyckel, dator, epost):
    """Ett bevis till relät. Gäller en gång, en minut, för en dator."""
    b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=")
    data = b64(json.dumps({"id": dator, "epost": epost, "nr": secrets.token_urlsafe(16),
                           "ut": int(time.time()) + RELA_BILJETT_GILTIG}).encode())
    return (data + b"." + b64(hmac.new(nyckel, data, hashlib.sha256).digest())).decode()


def _rela_fraga(vag, metod="GET", **fraga):
    """Fråga relät. Rubriken visar att det är Tunnelo och inte en webbsida."""
    nyckel = rela_nyckel() or b""
    b = base64.urlsafe_b64encode(hmac.new(nyckel, b"intern", hashlib.sha256).digest())
    r = urllib.request.Request(f"{RELA_URL}/intern/{vag}?" + urllib.parse.urlencode(fraga), method=metod,
                               headers={"X-Tunnelo-Rela": b.rstrip(b"=").decode()})
    with urllib.request.urlopen(r, timeout=2) as svar:
        return svar.read()


def rela_lage(idn, epost):
    """Är datorerna igång? id -> bool, bara för dem som släppt in kontot.

    None om relät inte svarar.
    """
    idn = [i for i in idn if re.fullmatch(r"[0-9]{9}", i)]
    if not idn:
        return {}
    try:
        return json.loads(_rela_fraga("lage", id=",".join(idn), epost=epost))
    except (OSError, ValueError):
        return None


def rela_stang(epost):
    """Kontot är borttaget: stäng dess pågående anslutningar."""
    if not rela_nyckel():
        return
    try:
        _rela_fraga("stang", "POST", epost=epost)
    except OSError as e:
        app.logger.warning("tunnelo: relät svarar inte: %s", e)


@app.route("/fjarr/session")
def fjarr_session():
    """Sidan som visar en dator med Tunnelo Värd."""
    dator = request.args.get("id", "")
    if not inloggad():
        return redirect(url_for("login"))
    if not rela_nyckel() or not re.fullmatch(r"[0-9]{9}", dator):
        return redirect(url_for("home"))
    namn = next((c.get("namn") for c in las_anslutningar_alla().get(session.get("epost", ""), [])
                 if c.get("klient") == "fjarr" and c.get("host") == dator), "")
    return render_template("skarm_session.html", fjarr={"id": dator, "namn": namn or ""})


@app.route("/fjarr/biljett", methods=["POST"])
def fjarr_biljett():
    """En biljett till relät. Som i skarm_prepare räcker inte kakan där."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    nyckel = rela_nyckel()
    dator = str((request.get_json(silent=True) or {}).get("id") or "")
    if not nyckel or not re.fullmatch(r"[0-9]{9}", dator):
        return {"fel": "ogiltig"}, 400
    epost = session.get("epost", "")
    if epost not in las_anvandare():
        return {"fel": "kontot finns inte"}, 403
    blockerad, kvar = strypt(f"fjarr:{epost}", 30, 60)
    if blockerad:
        return {"fel": "för många försök", "kvar": kvar}, 429
    app.logger.info("tunnelo: fjarr %s av %s", dator, epost)
    return {"biljett": rela_biljett(nyckel, dator, epost)}


@app.route("/vard")
def vard_sida():
    """Hämta Tunnelo Värd. Öppen: den som får hjälp har inget konto."""
    if not rela_nyckel():
        return redirect(url_for("login"))
    try:
        with open(os.path.join(VARD_KATALOG, "filer.json"), encoding="utf-8") as f:
            filer = json.load(f)
    except (OSError, ValueError):
        filer = {}
    return render_template("vard.html", filer=filer, server=bas_url())
