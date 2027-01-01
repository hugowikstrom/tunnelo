"""Det alla delar av portalen bygger på: appen, dess inställningar, språket och
strypningen av försök.

Den här modulen importerar ingen annan del av portalen utom texterna i sprak.py.
"""
import json
import logging
import os
import re
import secrets
import threading
import time
from datetime import timedelta

from flask import Flask, redirect, request, session, url_for
from flask_sock import Sock
from wsproto.events import Ping

import sprak

HAR = os.path.dirname(os.path.abspath(__file__))


def las_env(fil):
    """Läs NAMN=värde ur en fil. Riktiga miljövariabler går före."""
    if not os.path.exists(fil):
        return
    with open(fil, encoding="utf-8") as f:
        for rad in f:
            namn, lika, varde = rad.strip().partition("=")
            if lika and not namn.startswith("#"):
                os.environ.setdefault(namn.strip(), varde.strip())


# Måste ske innan de andra delarna importeras, eftersom de läser miljön då.
las_env(os.path.join(HAR, ".env"))

# Det som sparas ligger för sig, så att koden kan bytas ut och vara skrivskyddad.
DATA = os.environ.get("TUNNELO_DATA") or HAR
WEBPORT = int(os.environ.get("TUNNELO_WEBPORT", "8090"))

# Adressen utåt. Är den satt går det inte att få ett mejl med länk till en annan
# webbplats genom att skicka en egen Host-rubrik.
URL = os.environ.get("TUNNELO_URL", "").strip().rstrip("/")
if URL and not re.fullmatch(r"https?://[A-Za-z0-9.:\[\]-]+(/[A-Za-z0-9._~/-]+)?", URL):
    raise SystemExit(f"TUNNELO_URL är ingen webbadress: {URL}")


def bas_url():
    """Adressen utåt, utan snedstreck på slutet."""
    return URL or request.host_url.rstrip("/")


# --- Filer -------------------------------------------------------------------
def las_json(fil, saknas):
    """Innehållet i filen, eller `saknas` om den inte finns. En trasig fil är ett fel."""
    if not os.path.exists(fil):
        return saknas
    with open(fil, encoding="utf-8") as f:
        return json.load(f)


def skriv_json(fil, data):
    """Skriv atomärt, och läsbart bara för tjänsten.

    Ett direkt open(..., "w") tömmer filen först: kraschar processen, eller tar
    disken slut, mitt i skrivningen står den kvar tom.
    """
    tmp = fil + ".tmp"
    with os.fdopen(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
        json.dump(data, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, fil)


def hemlig_nyckel():
    """Nyckeln som signerar kakorna. Sparas, annars loggas alla ut vid omstart."""
    fil = os.path.join(DATA, "secret.key")
    if os.path.exists(fil):
        with open(fil, encoding="ascii") as f:
            return f.read().strip()
    nyckel = secrets.token_hex(32)
    with os.fdopen(os.open(fil, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as f:
        f.write(nyckel)
    return nyckel


# --- Appen -------------------------------------------------------------------
class Underlag:
    """Rättar adressen när appen står bakom en proxy.

    X-Forwarded-Prefix låter den ligga på en underväg (/tunnelo), och
    X-Forwarded-Proto gör att egna adresser börjar med https.
    """

    def __init__(self, inre):
        self.inre = inre

    def __call__(self, environ, start_response):
        prefix = environ.get("HTTP_X_FORWARDED_PREFIX", "").rstrip("/")
        if re.fullmatch(r"(/[A-Za-z0-9._~-]+)+", prefix):
            environ["SCRIPT_NAME"] = prefix
            vag = environ.get("PATH_INFO", "")
            if vag == prefix or vag.startswith(prefix + "/"):
                environ["PATH_INFO"] = vag[len(prefix):] or "/"
        schema = environ.get("HTTP_X_FORWARDED_PROTO", "").split(",")[0].strip()
        if schema in ("http", "https"):
            environ["wsgi.url_scheme"] = schema
        return self.inre(environ, start_response)


app = Flask(__name__)
app.secret_key = hemlig_nyckel()
app.permanent_session_lifetime = timedelta(days=30)
app.config["TEMPLATES_AUTO_RELOAD"] = True

# Secure:   kakan skickas aldrig över okrypterad HTTP. TUNNELO_OSAKER_KAKA=1
#           stänger av det för utveckling på http://localhost.
# SameSite: en annan webbplats kan inte få webbläsaren att skicka inloggade
#           POST-anrop hit. Appen har ingen CSRF-token, så det är det här som
#           skyddar. Strict går inte: då landar länken i mejlet utloggad.
app.config["SESSION_COOKIE_HTTPONLY"] = True
app.config["SESSION_COOKIE_SAMESITE"] = "Lax"
app.config["SESSION_COOKIE_SECURE"] = os.environ.get("TUNNELO_OSAKER_KAKA") != "1"

# Lyckade inloggningar ska synas i loggen. Flask visar annars bara varningar.
app.logger.setLevel(logging.INFO)
app.wsgi_app = Underlag(app.wsgi_app)
sock = Sock(app)


class HelaSkrivningar:
    """Socketen under en websocket, med ett lås runt varje skrivning.

    simple-websocket skriver från två trådar: vår, och dess egen som pingar och
    svarar på ping. Är linan full delar kärnan upp en stor skrivning, och den
    andra trådens byte kan då hamna mitt i ett meddelande."""
    def __init__(self, inre):
        self._inre, self._las = inre, threading.Lock()

    def send(self, data):
        with self._las:
            self._inre.sendall(data)
        return len(data)

    def __getattr__(self, namn):
        return getattr(self._inre, namn)


# Sekunder mellan serverns livstecken på en websocket. Noll stänger av dem.
WS_PING = int(os.environ.get("TUNNELO_WS_PING", "25"))


def hall_vaken(ws):
    """Pinga webbläsaren så länge anslutningen finns.

    En dold flik får knappt köra sina egna klockor, och en lina där inget går på
    en kvart glöms av routrar och brandväggar på vägen: terminalen i en
    bakgrundsflik kopplades om var 15–50:e minut. Webbläsaren svarar på pingen
    även när sidan sover, och det räcker att paketen går.

    Ett uteblivet svar river ingenting. En telefon som sover en stund ska hitta
    sitt skal när den vaknar; är den borta på riktigt märker TCP det till slut.
    Därför inte simple-websockets egen ping, som stänger efter ett missat varv."""
    if not WS_PING:
        return

    def slinga():
        while ws.connected:
            time.sleep(WS_PING)
            try:
                ws.sock.send(ws.ws.send(Ping()))
            except Exception:
                return   # stängd under tiden

    threading.Thread(target=slinga, daemon=True).start()


# --- Språk -------------------------------------------------------------------
def sprak_nu():
    """Det valda språket, annars det webbläsaren föredrar."""
    return session.get("lang") or request.accept_languages.best_match(list(sprak.SPRAK)) or "en"


def lang_sv():
    return sprak_nu() != "en"


def tr(nyckel):
    """Översätt en nyckel ur sprak.py. Mallarna använder t()."""
    return sprak.t(nyckel, sprak_nu())


@app.route("/sprak/<lang>")
def byt_sprak(lang):
    """Byt språk och gå tillbaka dit man var."""
    if lang in sprak.SPRAK:
        session["lang"] = lang
        session.permanent = True
    # Fragmentet säger åt sidan att inte köra autostart igen.
    mal = (request.referrer or url_for("home")).split("#")[0]
    return redirect(mal + "#sprakbyte")


# --- Strypning ---------------------------------------------------------------
# Portalen nås från internet, och bakom den finns ett skal. Utan ett tak går det
# att gissa lösenord i all oändlighet, och att fylla någons inkorg med länkar.
# Räknarna ligger i minnet och nollställs vid omstart.
_STRYP = {}   # nyckel -> tider för de senaste försöken
_STRYP_LAS = threading.Lock()
_STRYP_MAX_NYCKLAR = 20000   # många avsändare ska inte kunna fylla minnet


def klient_ip():
    """Den faktiska klientens adress, inte proxyns.

    X-Forwarded-For räknas bara när anropet kommer från samma dator, för då är det
    proxyn som talar. Det sista värdet gäller: resten kan klienten ha hittat på.
    """
    fjarr = request.remote_addr or ""
    if fjarr in ("127.0.0.1", "::1"):
        kedja = request.headers.get("X-Forwarded-For", "")
        if kedja:
            return kedja.split(",")[-1].strip()
    return fjarr or "okänd"


def strypt(nyckel, maxantal, fonster):
    """Registrera ett försök. Returnerar (blockerad, sekunder kvar).

    Räknar alla försök, även lyckade: ett inloggningsmejl kostar lika mycket att
    skicka vilket som.
    """
    nu = time.time()
    with _STRYP_LAS:
        if len(_STRYP) > _STRYP_MAX_NYCKLAR:
            for k in [k for k, v in _STRYP.items() if not v or nu - v[-1] > fonster]:
                _STRYP.pop(k, None)
            if len(_STRYP) > _STRYP_MAX_NYCKLAR:
                return True, int(fonster)
        forsok = [t for t in _STRYP.get(nyckel, []) if nu - t < fonster]
        if len(forsok) >= maxantal:
            _STRYP[nyckel] = forsok
            return True, int(fonster - (nu - forsok[0])) + 1
        forsok.append(nu)
        _STRYP[nyckel] = forsok
    return False, 0


# --- Öppna fönster -----------------------------------------------------------
OPPNA = {}   # (epost, anslutningens id) -> antal öppna fönster
_OPPNA_LAS = threading.Lock()


def rakna_oppen(nyckel, steg):
    """Räkna upp (+1) när ett fönster öppnas och ner (-1) när det stängs."""
    with _OPPNA_LAS:
        n = OPPNA.get(nyckel, 0) + steg
        if n > 0:
            OPPNA[nyckel] = n
        else:
            OPPNA.pop(nyckel, None)
