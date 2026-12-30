"""
Tunnelo — webbportal för fjärråtkomst: SSH-terminal, tmux, SFTP och skrivbord.

En HTTP-brygga in i maskiner du redan kan nå. Logga in i webbläsaren och få
en riktig terminal, en filhanterare eller ett grafiskt skrivbord — utan
SSH-klient, från vilken enhet som helst.

Dessutom nätet mellan datorerna (nat.py och nat/): Tunnelo sätter dem på samma
krypterade nät, direkt mellan varandra när det går och annars via relä.

Kör:
    ./venv/bin/python webapp.py

Den ska stå bakom en proxy med HTTPS. Se README.md.

Inloggning: e-postbaserad magisk länk, bunden till webbläsaren som begärde
den. Första användaren skapas via setup-flödet och blir admin.

Miljövariabler:
    TUNNELO_WEBPORT        port för webbsidan (default 8090)
    TUNNELO_URL            adressen utåt, https://tunnelo.exempel.se. Används i
                           mejl och inbjudningar i stället för det webbläsaren uppger
    TUNNELO_DATA           katalogen för användare, nycklar och inställningar
                           (default samma katalog som koden)
    TUNNELO_LOKALT_SKAL    vem som får ett skal på den här servern utan lösenord,
                           som tjänstens konto: admin (default), alla eller nej
    TUNNELO_CENTRAL        gemensam inloggning: namn=mejladress, se central.py
    TUNNELO_STT_URL        whisper-server för tal till text. Utan den tar
                           webbläsaren hand om talet
    TUNNELO_KNOWN_HOSTS    kända SSH-värdnycklar (default server/known_hosts)
    TUNNELO_RESEND_KEY     Resend-nyckel för utskick av inloggningslänkar
    TUNNELO_SMTP_HOST      SMTP-server som alternativ till Resend. Utan någon
                           av dem skrivs länken i serverloggen (utvecklingsläge).
    TUNNELO_SMTP_PORT/USER/PASS/FROM  SMTP-inställningar.
"""
import base64
import hashlib
import hmac
import io
import json
import os
import re
import secrets
import smtplib
import socket
import threading
import time
import urllib.request
import urllib.error
import urllib.parse
from datetime import timedelta
from email.message import EmailMessage

# Ladda hemligheter/inställningar från server/.env (KEY=VALUE per rad) om filen
# finns. Före importerna nedan, som läser miljön.
# Riktiga miljövariabler vinner (setdefault skriver bara om de saknas).
_envfil = os.path.join(os.path.dirname(os.path.abspath(__file__)), ".env")
if os.path.exists(_envfil):
    with open(_envfil) as _f:
        for _rad in _f:
            _rad = _rad.strip()
            if _rad and not _rad.startswith("#") and "=" in _rad:
                _k, _v = _rad.split("=", 1)
                os.environ.setdefault(_k.strip(), _v.strip())

from flask import (Flask, Response, g, redirect, render_template, request,
                   send_file, session, url_for)
from flask_sock import Sock

# Det som sparas ligger för sig, så att koden kan bytas ut och vara skrivskyddad.
_HAR = os.path.dirname(os.path.abspath(__file__))
DATA = os.environ.get("TUNNELO_DATA") or _HAR

import central
import nat
import sprak

app = Flask(__name__)

# Stabil hemlig nyckel (sparas till fil) så inloggningar överlever omstart —
# annars loggas alla ut varje gång servern startar om.
_nyckelfil = os.path.join(DATA, "secret.key")
if os.path.exists(_nyckelfil):
    with open(_nyckelfil) as _f:
        app.secret_key = _f.read().strip()
else:
    app.secret_key = secrets.token_hex(32)
    with os.fdopen(os.open(_nyckelfil, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as _f:
        _f.write(app.secret_key)

# "Betrodd enhet": sessionen (cookien) gäller i 30 dagar, så en igenkänd
# webbläsare loggas in direkt utan ny kod.
app.permanent_session_lifetime = timedelta(days=30)
# Ladda om mallar från disk vid ändring (slipper starta om servern).
app.config["TEMPLATES_AUTO_RELOAD"] = True

# Sessionskakans skydd. Flasks standard sätter bara HttpOnly, vilket lämnar
# två hål öppna på en portal som är publikt exponerad:
#
#   Secure    — utan den skickar webbläsaren kakan även över klartext-HTTP.
#               Caddy skickar visserligen upp allt till HTTPS, men en angripare
#               som kan styra trafiken hinner läsa kakan i den första
#               omdirigeringen.
#   SameSite  — utan den kan en annan webbplats få webbläsaren att skicka
#               inloggade POST-anrop hit (CSRF). Appen har ingen CSRF-token,
#               så kakflaggan är det som står mellan en främmande sida och
#               t.ex. /anslutningar/ta-bort eller /users. Lax, inte Strict:
#               Strict skulle göra att den magiska länken i mejlet landar
#               utloggad, eftersom klicket räknas som en främmande navigering.
#
# TUNNELO_OSAKER_KAKA=1 stänger av Secure — behövs bara vid lokal utveckling
# över http://localhost, aldrig i drift.
app.config["SESSION_COOKIE_HTTPONLY"] = True
app.config["SESSION_COOKIE_SAMESITE"] = "Lax"
app.config["SESSION_COOKIE_SECURE"] = os.environ.get("TUNNELO_OSAKER_KAKA") != "1"

# Flasks logger står på WARNING när appen inte kör i debugläge, så lyckade
# inloggningar — det man vill kunna gå tillbaka till efter ett intrång —
# skrivs aldrig ut. Utdata går till stderr, som systemd fångar till journalen.
import logging as _logging

app.logger.setLevel(_logging.INFO)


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


app.wsgi_app = Underlag(app.wsgi_app)


class SkarmOkomprimerad:
    """Tar bort webbläsarens erbjudande om websocketkomprimering för skrivbordet.

    simple-websocket tackar alltid ja. Bilderna är redan H.264, så deflate gör
    dem inte mindre — den kostar bara processortid i Python för varje bild.
    """

    def __init__(self, inre):
        self.inre = inre

    def __call__(self, environ, start_response):
        if environ.get("PATH_INFO", "").endswith("/skarm/ws"):
            environ.pop("HTTP_SEC_WEBSOCKET_EXTENSIONS", None)
        return self.inre(environ, start_response)


app.wsgi_app = SkarmOkomprimerad(app.wsgi_app)
sock = Sock(app)  # websockets för web-terminalen

# --- Inställningar ------------------------------------------------------------
WEBPORT = int(os.environ.get("TUNNELO_WEBPORT", "8090"))

# Adressen utåt. Är den satt går det inte att få ett mejl med länk till en annan
# webbplats genom att skicka en egen Host-rubrik.
URL = os.environ.get("TUNNELO_URL", "").strip().rstrip("/")
if URL and not re.fullmatch(r"https?://[A-Za-z0-9.:\[\]-]+(/[A-Za-z0-9._~/-]+)?", URL):
    raise SystemExit(f"TUNNELO_URL är ingen webbadress: {URL}")


def bas_url():
    return URL or request.host_url.rstrip("/")


# Användare (mailadress + roll). Bara dessa får logga in. Första användaren
# skapas via setup-flödet och blir admin.
USERS_FIL = os.path.join(DATA, "users.json")
# Betrodda enheter: en långlivad enhetsnyckel (cookie) → adress. Känd enhet
# loggas in direkt utan mail. Vi lagrar bara hashen av nyckeln.
TRUSTED_FIL = os.path.join(DATA, "trusted.json")
# Inbjudningar: länk + kod som admin lämnar över för hand. Ligger på disk och
# inte i minnet — den som får en inbjudan löser oftast in den en annan dag,
# och en omstart får inte ogiltigförklara det som redan skickats ut.
INBJUDAN_FIL = os.path.join(DATA, "inbjudningar.json")
# Sparade anslutningar per e-post → delas mellan alla som loggar in med
# samma adress. Innehåller ev. sparade lösenord/nycklar → gitignoreras.
ANSLUTNINGAR_FIL = os.path.join(DATA, "anslutningar.json")
# Host-konfiguration: API-nycklar + installationslösenord. Känsligt → gitignoreras.
KONFIG_FIL = os.path.join(DATA, "konfig.json")
# Kända SSH-värdnycklar. Lägg till en ny värd med:
#   ssh-keyscan -H <värd> >> server/known_hosts
KNOWN_HOSTS = os.environ.get("TUNNELO_KNOWN_HOSTS", os.path.join(DATA, "known_hosts"))

# Utskick av inloggningskoder. Prioritet: Resend (enklast) → SMTP → serverlogg.
# Resend: skaffa en API-nyckel på resend.com, sätt TUNNELO_RESEND_KEY.
RESEND_KEY = os.environ.get("TUNNELO_RESEND_KEY")
SMTP_HOST = os.environ.get("TUNNELO_SMTP_HOST")
SMTP_PORT = int(os.environ.get("TUNNELO_SMTP_PORT", "587"))
SMTP_USER = os.environ.get("TUNNELO_SMTP_USER")
SMTP_PASS = os.environ.get("TUNNELO_SMTP_PASS")
SMTP_FROM = os.environ.get("TUNNELO_SMTP_FROM", SMTP_USER or "")
# Avsändaradress. För Resend måste domänen vara verifierad; onboarding@resend.dev
# funkar för test (går bara till ditt eget konto).
MAIL_FROM = (os.environ.get("TUNNELO_MAIL_FROM") or SMTP_FROM
             or "Tunnelo <onboarding@resend.dev>")

KOD_GILTIGHET = 600  # sekunder en inloggningskod gäller (10 min)
BETRODD_GILTIGHET = 30 * 24 * 3600  # betrodd enhet: 30 dagars inaktivitet → ny mail-inloggning
# Väntande koder i minnet: email -> {"kod": "123456", "utgang": <tid>}
PENDING = {}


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


def las_anvandare():
    """Läs användarna som en dict: epost -> {"epost", "admin"}.

    En trasig fil får inte läsas som "inga användare". Saknas admin skickar
    krav_login() nämligen besökaren till setup-flödet, där den förste som
    kommer förbi blir admin — och portalen ger skalåtkomst. Från internet är
    det skillnaden mellan ett driftstopp och ett övertagande. Därför reser
    vi felet i stället för att svälja det.
    """
    if not os.path.exists(USERS_FIL):
        return {}
    with open(USERS_FIL) as f:
        return {u["epost"]: u for u in json.load(f)}


def spara_anvandare(users):
    """En tom lista betyder "ingen admin", se las_anvandare()."""
    skriv_json(USERS_FIL, list(users.values()))


def finns_admin():
    """True om minst en admin är registrerad (annars behövs setup)."""
    return any(u.get("admin") for u in las_anvandare().values())


def las_anslutningar_alla():
    """Alla sparade anslutningar: dict epost -> lista."""
    if not os.path.exists(ANSLUTNINGAR_FIL):
        return {}
    with open(ANSLUTNINGAR_FIL) as f:
        return json.load(f)


def spara_anslutningar_alla(d):
    skriv_json(ANSLUTNINGAR_FIL, d)


# Läs → ändra → skriv måste ske i ett svep, annars tappar två flikar som sparar
# samtidigt varandras ändringar.
_ANSL_LAS = threading.Lock()


# --- Host-konfiguration (nycklar + installationslösenord) --------------------
def las_konfig():
    if not os.path.exists(KONFIG_FIL):
        return {}
    with open(KONFIG_FIL) as f:
        return json.load(f)


def spara_konfig(d):
    skriv_json(KONFIG_FIL, d)


def aktiv_resend_key():
    """Resend-nyckel: konfig.json först, annars miljövariabeln."""
    return las_konfig().get("resend_key") or RESEND_KEY


def aktiv_smtp():
    """SMTP-inställningar: konfig.json först, annars miljövariabler."""
    k = las_konfig()
    return {
        "host": k.get("smtp_host") or SMTP_HOST,
        "port": int(k.get("smtp_port") or SMTP_PORT),
        "user": k.get("smtp_user") or SMTP_USER,
        "pass": k.get("smtp_pass") or SMTP_PASS,
    }


def aktiv_mail_from():
    """Avsändaradress: konfig först, annars miljö/standard."""
    return las_konfig().get("mail_from") or MAIL_FROM


def epost_konfigurerad():
    """Kan systemet skicka mejl (så e-postverifiering fungerar)?"""
    return bool(aktiv_resend_key() or aktiv_smtp()["host"])


def _scrypt(losen, salt):
    return hashlib.scrypt(losen.encode(), salt=salt, n=2 ** 14, r=8, p=1, dklen=32)


def satt_install_losen(losen):
    k = las_konfig()
    if losen:
        salt = secrets.token_bytes(16)
        k["install_losen_hash"] = f"scrypt:{salt.hex()}:{_scrypt(losen, salt).hex()}"
    else:
        k.pop("install_losen_hash", None)
    spara_konfig(k)


def install_losen_satt():
    return bool(las_konfig().get("install_losen_hash"))


def kolla_install_losen(losen):
    h = las_konfig().get("install_losen_hash")
    if not h or not losen:
        return False
    if h.startswith("scrypt:"):
        _, salt, facit = h.split(":")
        return hmac.compare_digest(_scrypt(losen, bytes.fromhex(salt)).hex(), facit)
    # Sparat före scrypt. Byts när lösenordet sätts nästa gång.
    return hmac.compare_digest(hashlib.sha256(losen.encode()).hexdigest(), h)


def maska(v):
    """Visa en nyckel delvis maskad: bara sista 4 tecknen synliga."""
    if not v:
        return ""
    return ("•" * max(4, len(v) - 4)) + v[-4:] if len(v) > 4 else "••••"


# --- Betrodda enheter --------------------------------------------------------
def _hash(token):
    return hashlib.sha256(token.encode()).hexdigest()


def las_trusted():
    if not os.path.exists(TRUSTED_FIL):
        return {}
    with open(TRUSTED_FIL) as f:
        return json.load(f)


def spara_trusted(d):
    skriv_json(TRUSTED_FIL, d)


def betro_enhet(epost):
    """Skapa en enhetsnyckel, spara dess hash → adress, returnera nyckeln."""
    token = secrets.token_urlsafe(32)
    d = las_trusted()
    d[_hash(token)] = {"epost": epost, "senast": time.time()}
    spara_trusted(d)
    return token


def trusted_epost(token):
    """Adressen en betrodd enhetsnyckel hör till (eller None).
    Glidande 30-dagarsfönster: har enheten inte använts på 30 dagar tas den
    bort och None returneras (då krävs ny mail-inloggning). Annars förnyas
    tidsstämpeln så fönstret nollställs vid varje besök."""
    if not token:
        return None
    d = las_trusted()
    post = d.get(_hash(token))
    if not post:
        return None
    nu = time.time()
    if nu - post.get("senast", 0) > BETRODD_GILTIGHET:
        d.pop(_hash(token), None)
        spara_trusted(d)
        return None
    post["senast"] = nu  # förnya fönstret
    spara_trusted(d)
    return post.get("epost")


def glom_enhet(token):
    """Ta bort en enhets betrodd-status (vid utloggning)."""
    if not token:
        return
    d = las_trusted()
    if d.pop(_hash(token), None) is not None:
        spara_trusted(d)


def sprak_nu():
    """Det valda språket, annars det webbläsaren föredrar."""
    return session.get("lang") or request.accept_languages.best_match(list(sprak.SPRAK)) or "en"


def lang_sv():
    return sprak_nu() != "en"


def generera_kod():
    """Sexsiffrig engångskod."""
    return f"{secrets.randbelow(1000000):06d}"


# --- Inbjudningar (länk + kod, utan mejl) ------------------------------------
def las_inbjudningar():
    if not os.path.exists(INBJUDAN_FIL):
        return {}
    with open(INBJUDAN_FIL) as f:
        return json.load(f)


def spara_inbjudningar(d):
    skriv_json(INBJUDAN_FIL, d)


def skapa_inbjudan(epost, av):
    """Skapa en inbjudan och returnera (token, kod) i klartext EN gång.

    Både token och kod lagras hashade. Filen är 0600, men en inbjudan ger
    skalåtkomst — läcker filen ska innehållet ändå inte gå att lösa in.
    """
    token = secrets.token_urlsafe(32)
    kod = generera_kod()
    nu = time.time()
    # Gallra utgångna i samma veva, så filen inte växer i all evighet.
    d = {k: v for k, v in las_inbjudningar().items()
         if v.get("utgang", 0) > nu}
    d[_hash(token)] = {
        "epost": epost,
        "kod": _hash(kod),
        "utgang": nu + INBJUDAN_GILTIGHET,
        "av": av,
        "forsok": 0,
    }
    spara_inbjudningar(d)
    return token, kod


def hitta_inbjudan(token):
    """Returnera (nyckel, post) för en giltig inbjudan, annars (None, None)."""
    if not token:
        return None, None
    nyckel = _hash(token)
    post = las_inbjudningar().get(nyckel)
    if not post or post.get("utgang", 0) <= time.time():
        return None, None
    return nyckel, post


def bransk_inbjudan(nyckel):
    """Ta bort en inbjudan (inlöst, bränd eller utgången)."""
    d = las_inbjudningar()
    if d.pop(nyckel, None) is not None:
        spara_inbjudningar(d)


def maila(till, amne, text):
    """Skicka mejl: SMTP om en server är ifylld, annars Resend, annars serverloggen."""
    if aktiv_smtp()["host"]:
        skicka_smtp(till, amne, text)
    elif aktiv_resend_key():
        skicka_resend(till, amne, text)
    else:
        # Utvecklingsläge: skriv hela meddelandet, inte ett utdrag. En kapad
        # inloggningslänk är värdelös, och det är just länken man är ute
        # efter här. flush krävs eftersom Python blockbuffrar stdout när det
        # inte är en terminal — utan den syns ingenting i journalen.
        print(f"[DEV] Mail till {till}: {amne}\n{text}\n", flush=True)


def skicka_lank_mail(epost, lank):
    """Maila enbart en inloggningslänk (ingen kod). Ett klick loggar in."""
    try:
        if lang_sv():
            maila(epost, "Din Tunnelo-inloggning",
                  f"Klicka för att logga in:\n{lank}\n\n"
                  f"Öppna länken i samma webbläsare där du angav din mejladress.\n"
                  f"Gäller i 10 minuter och kan bara användas en gång.")
        else:
            maila(epost, "Your Tunnelo login",
                  f"Click to log in:\n{lank}\n\n"
                  f"Open the link in the browser where you entered your email address.\n"
                  f"Valid for 10 minutes, and only once.")
    except MailFel as e:
        # Länken loggas med flit INTE. Går mejlet inte fram är vägen in en
        # inbjudan (/users → "Lägg till + skapa inbjudan"), där koden är ett
        # andra led. En inloggningslänk i journalen vore ett led för lite.
        app.logger.warning("tunnelo: mail misslyckades till %s: %s", epost, e)
        raise


class MailFel(Exception):
    """Mejlet gick inte att skicka. Bärs upp till vyn så den kan visa orsaken.

    Utan den här klassen blev ett avvisat utskick en obehandlad HTTPError,
    och Flask svarade 500 på POST /login — alltså "Internal Server Error"
    mitt i inloggningen i stället för ett begripligt besked.
    """


def skicka_resend(till, amne, text):
    """Skicka mejl via Resends API (https://resend.com) — bara en API-nyckel."""
    data = json.dumps({
        "from": aktiv_mail_from(), "to": [till], "subject": amne, "text": text,
    }).encode()
    req = urllib.request.Request("https://api.resend.com/emails",
                                 data=data, method="POST")
    req.add_header("Authorization", f"Bearer {aktiv_resend_key()}")
    req.add_header("Content-Type", "application/json")
    # Resend ligger bakom Cloudflare som blockerar Python-urllibs standard-UA
    # (fel 1010) — sätt en egen User-Agent.
    req.add_header("User-Agent", "Tunnelo/1.0")
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            r.read()  # 200 = skickat
    except urllib.error.HTTPError as e:
        # Resend lägger den riktiga orsaken i svarskroppen; statuskoden
        # ensam ("403 Forbidden") säger inte vad som är fel. Vanligaste
        # fallet: avsändardomänen är inte verifierad, och då vägrar Resend
        # alla mottagare utom kontots egen adress.
        try:
            kropp = e.read().decode("utf-8", "replace")[:500]
        except Exception:
            kropp = ""
        raise MailFel(f"Resend svarade {e.code}: {kropp or e.reason}") from e
    except urllib.error.URLError as e:
        raise MailFel(f"Nådde inte Resend: {e.reason}") from e


def skicka_smtp(till, amne, text):
    """Skicka mejl via en vanlig SMTP-server."""
    smtp = aktiv_smtp()
    msg = EmailMessage()
    msg["Subject"] = amne
    msg["From"] = aktiv_mail_from()
    msg["To"] = till
    msg.set_content(text)
    try:
        klass = smtplib.SMTP_SSL if smtp["port"] == 465 else smtplib.SMTP
        with klass(smtp["host"], smtp["port"], timeout=15) as s:
            if smtp["port"] in (587, 25):
                s.starttls()
            if smtp["user"]:
                s.login(smtp["user"], smtp["pass"])
            s.send_message(msg)
    except (smtplib.SMTPException, OSError) as e:
        raise MailFel(f"SMTP-fel mot {smtp['host']}: {e}") from e


# --- Språk (i18n) ------------------------------------------------------------
def tr(nyckel):
    """Översätt en nyckel i backend-kod (mallar använder t())."""
    return sprak.t(nyckel, sprak_nu())


@app.context_processor
def injicera_sprak():
    """Gör t('nyckel'), lang och språklistan tillgängliga i alla mallar."""
    lang = sprak_nu()
    return {
        "t": lambda nyckel: sprak.t(nyckel, lang),
        "lang": lang,
        "sprak_lista": sprak.SPRAK,
        "fjarr_pa": rela_nyckel() is not None,
        "nat_pa": nat.nyckel() is not None,
        "central_pa": bool(central.KONTON),
        # Skrivbordet kräver GNOME på servern och installeras för sig.
        "skarm_pa": os.environ.get("TUNNELO_SKARM") != "nej",
    }


@app.route("/sprak/<lang>")
def byt_sprak(lang):
    """Byt språk och gå tillbaka dit man var."""
    if lang in sprak.SPRAK:
        session["lang"] = lang
        session.permanent = True
    # #sprakbyte-fragment: talar om för sidan att inte köra autostart igen
    mal = (request.referrer or url_for("home")).split("#")[0]
    return redirect(mal + "#sprakbyte")


# --- Strypning av inloggningsförsök -------------------------------------------
#
# Portalen är den enda tjänsten som är nåbar från internet, och bakom den
# ligger ett skal. Utan tak här står två dörrar öppna för vem som helst som
# hittar adressen:
#
#   1. Installationslösenordet på /login är en osaltad SHA-256 utan fördröjning.
#      Obegränsat antal gissningar per sekund gör det till en fråga om tid.
#   2. Varje POST till /login med en registrerad adress skickar ett mejl. Ett
#      script kan därmed både fylla inkorgen och bränna Resend-kvoten, varefter
#      ingen kan logga in alls.
#
# Räknarna ligger i minnet och nollställs vid omstart. Det är ett medvetet val:
# en fil på disk hade behövt låsning och städning, och en angripare vinner inget
# på en omstart som hen inte kan framkalla.

_STRYP = {}
_STRYP_LAS = threading.Lock()
# Taket för hur många nycklar som får finnas. Utan det kan en angripare med
# många avsändaradresser trycka upp minnesanvändningen tills processen dör —
# alltså precis den överbelastning strypningen ska förhindra.
_STRYP_MAX_NYCKLAR = 20000


def klient_ip():
    """Den faktiska klientens adress, inte proxyns.

    X-Forwarded-For får bara vägas in när anropet kommer från loopback, för
    då är det Caddy som talar. Litar man på rubriken oavsett avsändare kan
    vem som helst sätta den själv och därmed välja vilken kvot hen belastar.
    Sista värdet i kedjan används — de föregående är klientens egna påhitt.
    """
    fjarr = request.remote_addr or ""
    if fjarr in ("127.0.0.1", "::1"):
        kedja = request.headers.get("X-Forwarded-For", "")
        if kedja:
            return kedja.split(",")[-1].strip()
    return fjarr or "okänd"


def strypt(nyckel, maxantal, fonster):
    """Registrera ett försök. Returnerar (blockerad, sekunder kvar).

    Räknar alla försök, inte bara misslyckade: syftet är att begränsa
    belastningen, och ett lyckat inloggningsmejl kostar lika mycket att
    skicka som ett misslyckat.
    """
    nu = time.time()
    with _STRYP_LAS:
        if len(_STRYP) > _STRYP_MAX_NYCKLAR:
            # Gallra allt som ändå hunnit gå ut innan nya nycklar tas emot.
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


# Hur hårt varje sak stryps. Siffrorna är satta så att en människa som
# glömmer var mejlet tog vägen aldrig märker dem.
STRYP_AUTH_MAX = 20        # anrop mot inloggningsvägarna …
STRYP_AUTH_FONSTER = 300   # … per fem minuter och avsändaradress
STRYP_MAIL_MAX = 5         # utskickade inloggningslänkar …
STRYP_MAIL_FONSTER = 3600  # … per timme och mottagaradress
# Tre dygn: en inbjudan lämnas över för hand och kan behöva ligga över en
# helg, men den ger skalåtkomst och ska inte bli liggande i en chatt för alltid.
INBJUDAN_GILTIGHET = 72 * 3600
INBJUDAN_MAX_FORSOK = 5    # felgissade koder innan inbjudan bränns

# Vägar som är öppna utan inloggning och därför måste strypas.
AUTHVAGAR = ("login", "verify", "setup", "setup_verify", "magic",
             "inbjudan")


def _for_manga(sekunder):
    """Svar när taket slagit i. 429 så klienter och fail2ban förstår varför."""
    return Response(
        f"För många försök. Vänta {sekunder} sekunder och prova igen.\n",
        status=429,
        headers={"Retry-After": str(sekunder)},
        mimetype="text/plain",
    )


# --- Auth ---------------------------------------------------------------------
def inloggad():
    return session.get("inloggad") is True


def ar_admin():
    return session.get("admin") is True


def bevaka_central_socket(ws):
    """Close long-lived remote-access sockets when central login is revoked.

    A websocket spans a single Flask request; use fresh introspection instead
    of Flask's request-local cache. Native sessions keep existing behavior.
    """
    if not session.get("ais_central"):
        return
    kaka = central.kaka(request)

    def check():
        while getattr(ws, "connected", False):
            time.sleep(5)
            if not getattr(ws, "connected", False):
                return
            try:
                valid = central.epost_for(kaka) in las_anvandare()
            except Exception:
                valid = False
            if not valid:
                try:
                    ws.close()
                except Exception:
                    pass
                return

    threading.Thread(target=check, daemon=True).start()


def skicka_ny_lank(epost):
    """Skapa och maila en inloggningslänk. Binder token till DEN HÄR webbläsaren
    via sessionen (pending_epost) så bara den kan slutföra inloggningen.

    Returnerar (ok, felmeddelande). ok=False med "kvot" om adressen redan
    fått sin kvot utskick den senaste timmen; kvoten sitter på mottagar-
    adressen, inte på avsändarens IP, annars räcker det med ett botnät för
    att fylla inkorgen ändå. ok=False med en text om utskicket avvisades.
    """
    blockerad, _ = strypt(f"mail:{epost}", STRYP_MAIL_MAX, STRYP_MAIL_FONSTER)
    if blockerad:
        app.logger.warning("tunnelo: mailkvot slagen ip=%s adress=%s",
                           klient_ip(), epost)
        return False, "kvot"
    token = secrets.token_urlsafe(32)
    PENDING[epost] = {"token": token, "utgang": time.time() + KOD_GILTIGHET}
    lank = f"{bas_url()}/magic/{token}"
    # pending_epost sätts FÖRE utskicket. Magic-länken kräver att sessionen
    # som klickar är den som begärde inloggningen, och vid ett misslyckat
    # utskick är journalländen enda vägen in — den vore stängd om bindningen
    # bara sattes när mailet gick fram.
    session["pending_epost"] = epost
    try:
        skicka_lank_mail(epost, lank)
    except MailFel as e:
        return False, str(e)
    return True, None


def _lank_fel(fel):
    if fel == "kvot":
        return ("För många utskick till den adressen. Vänta en stund." if lang_sv()
                else "Too many emails to that address. Wait a while.")
    return ("Mejlet kunde inte skickas. " if lang_sv() else "The email could not be sent. ") + fel


def hitta_magic(token):
    """Hitta vilken adress en magic-token hör till (om giltig)."""
    for epost, post in PENDING.items():
        # compare_digest istället för == så jämförelsen inte läcker hur
        # många tecken som stämde via svarstiden.
        if (hmac.compare_digest(post.get("token", ""), token)
                and time.time() < post["utgang"]):
            return epost
    return None


def logga_in(epost, admin):
    """Sätt en inloggad session för användaren."""
    session.pop("ais_central", None)
    session.permanent = True
    session["inloggad"] = True
    session["epost"] = epost
    session["admin"] = admin


def svara_inloggad(epost, admin):
    """Logga in, gör enheten betrodd (30-dagars glidande cookie) och gå till startsidan."""
    logga_in(epost, admin)
    token = betro_enhet(epost)
    kod = session.pop("vidare", None)  # var på väg att godkänna en dator
    resp = redirect(url_for("nat_anslut", kod=kod) if kod else url_for("home"))
    resp.set_cookie("tunnelo_device", token, max_age=BETRODD_GILTIGHET,
                    httponly=True, secure=True, samesite="Lax")
    return resp


@app.before_request
def krav_login():
    """Bootstrap till setup om ingen admin finns; annars kräv inloggning.
    En betrodd enhet (giltig enhets-cookie) loggas in direkt utan mail."""
    # Central identity is revalidated for every request, including open views.
    # Session fields are only a compatibility bridge for ownership checks.
    was_central = session.pop("ais_central", False)
    if was_central:
        for key in ("inloggad", "epost", "admin"):
            session.pop(key, None)
    if not inloggad():
        mapped = las_anvandare().get(central.epost(request))
        if mapped:
            session["ais_central"] = True
            session["inloggad"] = True
            session["epost"] = mapped["epost"]
            session["admin"] = bool(mapped.get("admin"))
    else:
        # Kakan gäller i 30 dagar, men kontot kan ha tagits bort eller bytt roll.
        konto = las_anvandare().get(session.get("epost"))
        if konto:
            session["admin"] = bool(konto.get("admin"))
        else:
            for key in ("inloggad", "epost", "admin"):
                session.pop(key, None)
    # A central login must not mint or renew a native trusted-device session.
    g.ais_central_rejected = bool(was_central and not inloggad())
    if request.endpoint in ("static", "byt_sprak", "login_status"):
        return
    # Tak på inloggningsvägarna innan något annat händer. Ligger här och inte
    # i varje vy för att ingen ny öppen väg ska kunna glömmas bort — allt som
    # står i AUTHVAGAR omfattas automatiskt.
    if request.endpoint in AUTHVAGAR:
        ip = klient_ip()
        blockerad, kvar = strypt(f"auth:{ip}", STRYP_AUTH_MAX, STRYP_AUTH_FONSTER)
        if blockerad:
            app.logger.warning("tunnelo: strypt inloggningsforsok ip=%s vag=%s",
                               ip, request.endpoint)
            return _for_manga(kvar)
    # Första gången: ingen admin finns → tvinga setup-flödet (magic tillåts
    # så första admin kan logga in via länken i mailet).
    if not finns_admin():
        if request.endpoint not in ("setup", "setup_verify", "magic"):
            return redirect(url_for("setup"))
        return
    # Normalt läge: inloggning/verifiering + magic + curl-installlänk är öppna.
    if request.endpoint in ("login", "verify", "setup", "setup_verify",
                            "magic", "inbjudan", "vard_sida", "nat_installera"):
        return
    if not inloggad():
        # Känd enhet? Logga in direkt utan mail.
        device = request.cookies.get("tunnelo_device")
        ep = None if g.ais_central_rejected else trusted_epost(device)
        if ep and ep in las_anvandare():
            logga_in(ep, las_anvandare()[ep].get("admin", False))
            g.fornya_device = device  # förnya cookiens 30-dagarsfönster
            return
        # De här två tar själva hand om den som inte är inloggad.
        if request.endpoint in ("home", "nat_anslut"):
            return
        return redirect(url_for("login"))


@app.after_request
def fornya_device_cookie(resp):
    """Skjut fram enhets-cookiens utgång vid varje besök (glidande 30 dagar)."""
    token = getattr(g, "fornya_device", None)
    if token:
        resp.set_cookie("tunnelo_device", token, max_age=BETRODD_GILTIGHET,
                        httponly=True, secure=True, samesite="Lax")
    return resp


# --- Setup (första gången: skapa admin) --------------------------------------
def startkod():
    """Koden som installationen skrev ut, eller None.

    Den som blir admin får köra kommandon på servern. Utan kod räcker det att
    hinna först till en nyinstallerad portal.
    """
    try:
        with open(os.path.join(DATA, "startkod"), encoding="ascii") as f:
            return f.read().strip() or None
    except FileNotFoundError:
        return None


@app.route("/setup", methods=["GET", "POST"])
def setup():
    """Första start: ange admin-mailadress → kod mailas."""
    if finns_admin():
        return redirect(url_for("login"))
    fel = None
    kod = startkod()
    if request.method == "POST" and kod and not hmac.compare_digest(
            request.form.get("startkod", "").strip().encode(), kod.encode()):
        app.logger.warning("tunnelo: fel startkod ip=%s", klient_ip())
        fel = ("Fel startkod. Den skrevs ut vid installationen." if lang_sv()
               else "Wrong setup code. It was printed during installation.")
    elif request.method == "POST":
        epost = request.form.get("epost", "").strip().lower()
        install_losen = request.form.get("install_losen", "")

        # Nyckeln sparas INNAN länken mailas. Utan den ordningen uppstår ett
        # moment 22: setup vill maila inloggningslänken, men nyckeln som krävs
        # för att maila kunde bara anges efter inloggning.
        resend_key = request.form.get("resend_key", "").strip()
        if resend_key:
            if not resend_key.startswith("re_"):
                fel = "Resend-nycklar börjar med 're_'. Kontrollera att du kopierade hela nyckeln."
            else:
                k = las_konfig()
                k["resend_key"] = resend_key
                spara_konfig(k)

        if fel:
            pass
        elif "@" not in epost:
            fel = "Ange en giltig mejladress." if lang_sv() else "Enter a valid email address."
        elif install_losen:
            # Bootstrap: skapa admin direkt med installationslösenord (ingen mejl behövs)
            users = las_anvandare()
            users[epost] = {"epost": epost, "admin": True}
            spara_anvandare(users)
            satt_install_losen(install_losen)
            return svara_inloggad(epost, True)
        else:
            ok, lank_fel = skicka_ny_lank(epost)
            if ok:
                return redirect(url_for("setup_verify"))
            fel = _lank_fel(lank_fel)
    return render_template("setup.html", fel=fel, epost_klar=epost_konfigurerad(),
                           startkod_kravs=bool(kod))


@app.route("/setup/verify")
def setup_verify():
    """Väntesida under första start: väntar på att admin klickar länken."""
    if finns_admin():
        return redirect(url_for("login"))
    epost = session.get("pending_epost")
    if not epost:
        return redirect(url_for("setup"))
    return render_template("verify.html", epost=epost, setup=True)


# --- Inloggning --------------------------------------------------------------
@app.route("/login", methods=["GET", "POST"])
def login():
    """Steg 1: mata in mailadress. Finns den som användare mailas en länk."""
    fel = None
    if request.method == "POST":
        install_losen = request.form.get("install_losen", "")
        if install_losen:
            # Installationslösenord = första verifiering i stället för e-post
            if kolla_install_losen(install_losen):
                admins = [u for u in las_anvandare().values() if u.get("admin")]
                if admins:
                    app.logger.info("tunnelo: inloggning med installationslosen ip=%s",
                                    klient_ip())
                    return svara_inloggad(admins[0]["epost"], True)
            # Loggas så fail2ban kan stänga ute den som gissar. Hashen är en
            # osaltad SHA-256 utan avsiktlig fördröjning, alltså snabb att
            # pröva sig fram i — strypningen ovan och bannlysningen här är
            # det som faktiskt bär skyddet.
            app.logger.warning("tunnelo: fel installationslosen ip=%s", klient_ip())
            fel = "Fel installationslösenord." if lang_sv() else "Wrong install password."
        else:
            epost = request.form.get("epost", "").strip().lower()
            if epost in las_anvandare():
                ok, lank_fel = skicka_ny_lank(epost)
                if ok:
                    return redirect(url_for("verify"))
                fel = _lank_fel(lank_fel)
            else:
                app.logger.warning("tunnelo: okand adress ip=%s", klient_ip())
                fel = "Adressen har inget konto här." if lang_sv() else "There is no account for that address here."
    return render_template("login.html", fel=fel,
                           install_losen_finns=install_losen_satt())


@app.route("/verify")
def verify():
    """Steg 2: väntesida. Länken i mailet loggar in DENNA webbläsare; sidan
    pollar och går vidare när det skett."""
    epost = session.get("pending_epost")
    if not epost:
        return redirect(url_for("login"))
    return render_template("verify.html", epost=epost)


@app.route("/login-status")
def login_status():
    """Pollas av väntesidan. Säger om denna webbläsare nu är inloggad."""
    return {"inloggad": bool(inloggad())}


@app.route("/magic/<token>")
def magic(token):
    """
    Länk från mailet. Loggar BARA in den webbläsare som begärde inloggningen
    (samma session har pending_epost == adressen). Öppnas länken i en annan
    dator/webbläsare nekas den — då saknas bindningen i sessionen.
    """
    epost = hitta_magic(token)
    if not epost:
        # Loggas för fail2ban: en enskild felklickad länk händer, men någon
        # som prövar sig fram bland tokens gör det i tusental.
        app.logger.warning("tunnelo: ogiltig magisk lank ip=%s", klient_ip())
        return render_template("magic.html", fel=tr("lank_ogiltig"))
    # Samma-webbläsare-koll: sessionen som klickar måste vara den som begärde.
    if session.get("pending_epost") != epost:
        return render_template("magic.html", fel=tr("lank_fel_annan"))
    PENDING.pop(epost, None)
    session.pop("pending_epost", None)
    if not finns_admin():
        users = las_anvandare()
        users[epost] = {"epost": epost, "admin": True}
        spara_anvandare(users)
        return svara_inloggad(epost, True)
    if epost in las_anvandare():
        return svara_inloggad(epost, las_anvandare()[epost].get("admin", False))
    return render_template("magic.html", fel="Adressen är inte registrerad.")


@app.route("/logout")
def logout():
    central.logga_ut(request)
    # Glöm den här enheten (så den inte loggas in automatiskt igen) + rensa allt.
    glom_enhet(request.cookies.get("tunnelo_device"))
    session.clear()
    resp = redirect(url_for("login"))
    resp.delete_cookie("tunnelo_device")
    return resp


# --- Host-konfiguration (endast admin) ---------------------------------------
@app.route("/config", methods=["GET", "POST"])
def config_sida():
    """Ange/visa nycklar (delvis maskade) + installationslösenord."""
    if not ar_admin():
        return redirect(url_for("home"))
    k = las_konfig()
    meddelande = None
    if request.method == "POST":
        handling = request.form.get("handling")
        if handling == "resend":
            ny = request.form.get("resend_key", "").strip()
            if ny:
                k["resend_key"] = ny
                spara_konfig(k)
                meddelande = "Resend-nyckel sparad."
        elif handling == "install_satt":
            satt_install_losen(request.form.get("install_losen", ""))
            meddelande = "Installationslösenord uppdaterat."
        elif handling == "install_ta_bort":
            satt_install_losen(None)
            meddelande = "Installationslösenord borttaget."
        elif handling == "smtp":
            for falt in ("smtp_host", "smtp_port", "smtp_user", "smtp_from", "mail_from"):
                v = request.form.get(falt, "").strip()
                if v:
                    k[falt] = v
            pw = request.form.get("smtp_pass", "")
            if pw:
                k["smtp_pass"] = pw
            spara_konfig(k)
            meddelande = "SMTP-inställningar sparade."
        k = las_konfig()
    smtp = aktiv_smtp()
    return render_template(
        "config.html", meddelande=meddelande,
        resend_maskad=maska(k.get("resend_key") or RESEND_KEY or ""),
        resend_finns=bool(k.get("resend_key") or RESEND_KEY),
        smtp_host=smtp["host"] or "", smtp_port=smtp["port"],
        smtp_user=smtp["user"] or "", smtp_pass_maskad=maska(smtp["pass"] or ""),
        mail_from=aktiv_mail_from(),
        install_satt=install_losen_satt(),
        epost_ok=epost_konfigurerad())


# --- Användarhantering (endast admin) ----------------------------------------
@app.route("/users")
def users_sida():
    if not ar_admin():
        return redirect(url_for("home"))
    return render_template("users.html", users=list(las_anvandare().values()),
                           jag=session.get("epost"), ny_inbjudan=None)


@app.route("/users", methods=["POST"])
def skapa_user():
    if not ar_admin():
        return redirect(url_for("home"))
    epost = request.form.get("epost", "").strip().lower()
    if "@" in epost:
        users = las_anvandare()
        if epost not in users:
            users[epost] = {"epost": epost, "admin": False}
            spara_anvandare(users)
    return redirect(url_for("users_sida"))


@app.route("/users/bjud-in", methods=["POST"])
def bjud_in():
    """Lägg till adressen OCH skapa en inbjudan att lämna över för hand.

    Finns för att mejlvägen kan vara ur funktion — utan verifierad avsändar-
    domän vägrar Resend alla mottagare utom kontots egen adress, och då går
    det annars inte att släppa in någon alls.
    """
    if not ar_admin():
        return redirect(url_for("home"))
    epost = request.form.get("epost", "").strip().lower()
    if "@" not in epost:
        return redirect(url_for("users_sida"))
    users = las_anvandare()
    if epost not in users:
        users[epost] = {"epost": epost, "admin": False}
        spara_anvandare(users)
    token, kod = skapa_inbjudan(epost, session.get("epost", ""))
    app.logger.info("tunnelo: inbjudan skapad for %s av %s",
                    epost, session.get("epost"))
    # Länk och kod visas EN gång, direkt i svaret. De ligger bara hashade på
    # disk och kan alltså inte plockas fram igen — tappas de bort får man
    # skapa en ny inbjudan.
    return render_template(
        "users.html", users=list(las_anvandare().values()),
        jag=session.get("epost"),
        ny_inbjudan={
            "epost": epost,
            "lank": f"{bas_url()}/inbjudan/{token}",
            "kod": kod,
            "dygn": INBJUDAN_GILTIGHET // 86400,
        })


@app.route("/inbjudan/<token>", methods=["GET", "POST"])
def inbjudan(token):
    """Lös in en inbjudan: länken öppnar sidan, koden låser upp den.

    Till skillnad från magic-länken är den här med flit INTE bunden till
    webbläsaren som begärde den — hela poängen är att den lämnas över till
    någon annan. Koden är det som ersätter bindningen, så en länk som läcker
    på vägen inte räcker för att komma in.
    """
    nyckel, post = hitta_inbjudan(token)
    if not post:
        return render_template("inbjudan.html", ogiltig=True)
    fel = None
    if request.method == "POST":
        kod = request.form.get("kod", "").strip()
        # compare_digest så svarstiden inte avslöjar hur många siffror som stämde.
        if hmac.compare_digest(post["kod"], _hash(kod)):
            epost = post["epost"]
            bransk_inbjudan(nyckel)
            anv = las_anvandare().get(epost)
            if not anv:
                # Adressen har tagits bort sedan inbjudan skapades.
                return render_template("inbjudan.html", ogiltig=True)
            app.logger.info("tunnelo: inbjudan inlost av %s ip=%s",
                            epost, klient_ip())
            return svara_inloggad(epost, anv.get("admin", False))
        post["forsok"] = post.get("forsok", 0) + 1
        if post["forsok"] >= INBJUDAN_MAX_FORSOK:
            app.logger.warning("tunnelo: inbjudan brand efter %d felgissningar ip=%s",
                               post["forsok"], klient_ip())
            bransk_inbjudan(nyckel)
            return render_template("inbjudan.html", ogiltig=True)
        d = las_inbjudningar()
        d[nyckel] = post
        spara_inbjudningar(d)
        app.logger.warning("tunnelo: fel inbjudningskod ip=%s", klient_ip())
        fel = (f"Fel kod. {INBJUDAN_MAX_FORSOK - post['forsok']} försök kvar."
               if lang_sv() else
               f"Wrong code. {INBJUDAN_MAX_FORSOK - post['forsok']} attempts left.")
    return render_template("inbjudan.html", epost=post["epost"], fel=fel)


@app.route("/users/delete", methods=["POST"])
def ta_bort_user():
    if not ar_admin():
        return redirect(url_for("home"))
    epost = request.form.get("epost", "").strip().lower()
    users = las_anvandare()
    # Skydda admins och en själv från borttagning.
    if epost in users and not users[epost].get("admin"):
        # Datorerna först: går det inte ska kontot stå kvar i listan så att man kan försöka igen.
        if not nat.bort_konto(epost):
            app.logger.error("tunnelo: datorerna for %s kunde inte tas bort ur natet", epost)
            return render_template("users.html", users=list(users.values()), jag=session.get("epost"), ny_inbjudan=None,
                                   fel="natet"), 503
        users.pop(epost)
        spara_anvandare(users)
        rela_stang(epost)
    return redirect(url_for("users_sida"))


nat.koppla(app, inloggad, las_anvandare, strypt, bas_url, URL)


def _tjanstkonto():
    """Kontot tjänsten kör som, förifyllt för admin vid "den här servern"."""
    import pwd
    konto = pwd.getpwuid(os.getuid())
    skal = not konto.pw_shell.endswith(("nologin", "false"))
    return konto.pw_name if ar_admin() and skal else ""


@app.route("/")
def home():
    """Startsidan: anslutningarna, eller en presentation för den som inte är inloggad."""
    if not inloggad():
        return render_template("start.html", filer=nat.filer(), server=bas_url())
    return render_template("home.html", is_admin=ar_admin(), konto=_tjanstkonto())


@app.route("/om")
def om_sida():
    """Om-sida: beskriver hur säkerheten fungerar."""
    return render_template("om.html")


VARD_KATALOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "static", "vard")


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


@app.route("/hjalp")
def hjalp_sida():
    """Hjälp: terminallägen (SSH/tmux/screen) + viktigaste kommandon."""
    return render_template("hjalp.html")


# --- Web-terminal (SSH i webbläsaren) ----------------------------------------
@app.route("/terminal")
def terminal():
    """Hub: sparade SSH-anslutningar (favoriter) + ny anslutning. Sessioner
    öppnas i eget fönster via /terminal/session."""
    return render_template("terminal.html", is_admin=ar_admin(), konto=_tjanstkonto())


@app.route("/terminal/session")
def terminal_session():
    """Själva terminalen — öppnas i ett nytt fönster. host/user/port kommer
    som URL-parametrar (aldrig lösenord, det anges i fönstret)."""
    return render_template("terminal_session.html",
                           host=request.args.get("host", ""),
                           user=request.args.get("user", ""),
                           port=request.args.get("port", "22"))


LOOPBACK = {"localhost", "127.0.0.1", "::1", "ip6-localhost"}

# Strypning av anslutningsförsök per (användare, värd).
#
# En klient med trasig återanslutningslogik kan annars öppna SSH-anslutningar
# i en tät loop tills sshd slår i MaxStartups — vilket slår ut SSH för alla
# andra på maskinen, inte bara för den trasiga fliken. Skyddet hör hemma på
# servern: den kan inte lita på att klienten uppför sig.
_FORSOK = {}
_FORSOK_LAS = threading.Lock()
STRYPNING_FONSTER = 60      # sekunder
STRYPNING_MAX = 10          # misslyckade försök per fönster


def _far_forsoka(nyckel: str) -> tuple[bool, int]:
    """Returnerar (tillåtet, sekunder kvar). Räknar bara misslyckade försök."""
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
    """En lyckad anslutning rensar historiken."""
    with _FORSOK_LAS:
        _FORSOK.pop(nyckel, None)


# Sentinel som säger åt klienten att sluta försöka. Felmeddelanden går över
# samma websocket som skaldata, så klienten kan annars inte skilja ett fel
# från lyckad utdata — den tolkade felet som "sessionen lever" och
# nollställde sin backoff, vilket gjorde återanslutningen oändlig.
STOPP = "\x00TUNNELO-STOPP\x00"

# Svar på klientens pingar. Klienten mäter tiden sedan senast mottagna ram och
# river anslutningen när svaren uteblir. Utan ett svar att mäta på kan en
# halvdöd TCP-anslutning — wifi som byter accesspunkt, portalen som startas om
# under pågående session — hänga kvar i minuter innan webbläsaren utlöser
# onclose. Terminalen står svart hela tiden, och återanslutningen som redan
# finns hinner aldrig starta. Sentinel av samma skäl som STOPP: pongen delar
# ström med skaldata och får inte hamna på skärmen.
PONG = "\x00TUNNELO-PONG\x00"


def _neka(ws, meddelande: str) -> None:
    """Skicka ett permanent fel och be klienten låta bli att återansluta."""
    ws.send(f"{STOPP}\r\n\x1b[31m{meddelande}\x1b[0m\r\n")


def oppna_ssh(host, user, port=22, password=None, private_key=None, timeout=10,
              lokal_nyckel=False):
    """Öppna en SSH-anslutning med lösenord ELLER privat nyckel. Återanvänds av
    terminalen, nyckelinstallationen och filöverföringen.

    lokal_nyckel=True låter paramiko använda tjänstanvändarens egna nycklar i
    ~/.ssh. Det ger en terminal mot den här maskinen utan att lösenord behöver
    skrivas in eller nycklar sparas i appen.

    Läget är avsiktligt begränsat till loopback. Utan den spärren skulle en
    inloggad portalanvändare kunna nå varje maskin som tjänstanvändarens nyckel
    är auktoriserad för, utan att känna till några uppgifter alls.
    """
    import io as _io

    import paramiko
    c = paramiko.SSHClient()

    # Ladda kända värdnycklar och vägra okända.
    #
    # Tidigare stod här AutoAddPolicy, som accepterar vilken värdnyckel som
    # helst utan att fråga. Det gör varje anslutning öppen för man-in-the-
    # middle: någon som kan omdirigera trafiken presenterar sin egen nyckel,
    # portalen accepterar den tyst, och lösenordet du skriver in går till
    # angriparen. Med RejectPolicy misslyckas anslutningen istället, och en
    # ny värd måste läggas till medvetet med `ssh-keyscan >> known_hosts`.
    c.load_system_host_keys()
    if os.path.exists(KNOWN_HOSTS):
        c.load_host_keys(KNOWN_HOSTS)
    c.set_missing_host_key_policy(paramiko.RejectPolicy())

    # Spärren: läget gäller bara den här maskinen.
    if lokal_nyckel and host.strip().lower() not in LOOPBACK:
        raise ValueError(
            f"Lokal nyckelinloggning är bara tillåten mot denna maskin, inte {host}."
        )

    pkey = None
    if private_key:
        for typ in (paramiko.Ed25519Key, paramiko.ECDSAKey, paramiko.RSAKey):
            try:
                pkey = typ.from_private_key(_io.StringIO(private_key))
                break
            except (paramiko.SSHException, ValueError):
                continue
        else:
            raise ValueError("Nyckeln går inte att läsa.")
    c.connect(host, port=int(port), username=user,
              password=None if (pkey or lokal_nyckel) else password, pkey=pkey,
              timeout=timeout,
              look_for_keys=lokal_nyckel, allow_agent=lokal_nyckel)
    # Skicka "jag-lever"-paket var 30:e sek så NAT/brandvägg inte slänger tunneln
    tr = c.get_transport()
    if tr:
        tr.set_keepalive(30)
    return c


def far_lokalt_skal():
    """Får den inloggade ett skal här utan lösenord, som tjänstens eget konto?

    Det kontot läser allas sparade anslutningar och lösenord. Därför bara admin,
    om inte servern är inställd på något annat.
    """
    lage = os.environ.get("TUNNELO_LOKALT_SKAL", "admin")
    return lage == "alla" or lage == "admin" and ar_admin()


def anslut_ssh(d):
    """Öppna SSH från en request-dict — terminalens init-JSON, SFTP-kroppen
    eller ett formulär. Väljer autentiseringsmetod åt anroparen.

    Mot den här maskinen provas tjänstanvändarens egna nycklar först: sshd här
    kör PasswordAuthentication no, så ett inskrivet lösenord leder ändå bara
    till "Bad authentication type". Faller nyckeln av något skäl provas
    lösenordet, så en annorlunda konfigurerad loopback-server fungerar ändå.

    Valet ligger här och inte i terminalen därför att filpanelen förut hade en
    egen, enklare variant utan loopback-fallet. Följden var att filerna vägrade
    lista sig mot den lokala servern — "No authentication methods available" —
    medan terminalen mot samma värd öppnade sig utan att fråga om något.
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


# --- Tal-till-text (push-to-talk i terminalen) ---------------------------
#
# Transkriberingen sker i en whisper-server för sig (whisper.cpp, eller något annat
# som svarar på /inference), aldrig i den här processen. Utan TUNNELO_STT_URL
# används webbläsarens egen taligenkänning.
STT_URL = os.environ.get("TUNNELO_STT_URL", "").strip().rstrip("/")
STT_SPRAK = os.environ.get("TUNNELO_STT_SPRAK", "auto")

# Namnet Tunnelo uppger, för en server som delas av flera program.
STT_APP = os.environ.get("TUNNELO_STT_APP", "tunnelo")

# TUNNELO_STT_MODELLER ger ett val i terminalen: "namn=url|etikett,…". Namnet
# skickas med som fältet "model". whisper.cpp har bara en modell och ignorerar
# det, så där behövs en adress per modell. Adressen får utelämnas ("namn=|etikett").


def _las_stt_modeller():
    modeller = []
    for bit in os.environ.get("TUNNELO_STT_MODELLER", "").split(","):
        namn, _, resten = bit.partition("=")
        url, _, etikett = resten.partition("|")
        namn, url = namn.strip(), url.strip().rstrip("/") or STT_URL
        if namn and url:
            modeller.append({"namn": namn, "url": url, "etikett": etikett.strip() or namn})
    if not modeller and STT_URL:
        modeller = [{"namn": "whisper", "url": STT_URL, "etikett": "Whisper"}]
    return modeller


STT_MODELLER = _las_stt_modeller()

# Språken whisper känner igen (tabellen g_lang i whisper.cpp). Listan behövs
# här därför att servern inte validerar per anrop: bara startflaggan
# --language kontrolleras, medan ett felstavat språk i själva anropet tas emot
# med 200 och ger tyst ett sämre resultat. Bättre att avvisa det direkt.
STT_SPRAKNAMN = {
    "en": "english", "zh": "chinese", "de": "german", "es": "spanish",
    "ru": "russian", "ko": "korean", "fr": "french", "ja": "japanese",
    "pt": "portuguese", "tr": "turkish", "pl": "polish", "ca": "catalan",
    "nl": "dutch", "ar": "arabic", "sv": "swedish", "it": "italian",
    "id": "indonesian", "hi": "hindi", "fi": "finnish", "vi": "vietnamese",
    "he": "hebrew", "uk": "ukrainian", "el": "greek", "ms": "malay",
    "cs": "czech", "ro": "romanian", "da": "danish", "hu": "hungarian",
    "ta": "tamil", "no": "norwegian", "th": "thai", "ur": "urdu",
    "hr": "croatian", "bg": "bulgarian", "lt": "lithuanian", "la": "latin",
    "mi": "maori", "ml": "malayalam", "cy": "welsh", "sk": "slovak",
    "te": "telugu", "fa": "persian", "lv": "latvian", "bn": "bengali",
    "sr": "serbian", "az": "azerbaijani", "sl": "slovenian", "kn": "kannada",
    "et": "estonian", "mk": "macedonian", "br": "breton", "eu": "basque",
    "is": "icelandic", "hy": "armenian", "ne": "nepali", "mn": "mongolian",
    "bs": "bosnian", "kk": "kazakh", "sq": "albanian", "sw": "swahili",
    "gl": "galician", "mr": "marathi", "pa": "punjabi", "si": "sinhala",
    "km": "khmer", "sn": "shona", "yo": "yoruba", "so": "somali",
    "af": "afrikaans", "oc": "occitan", "ka": "georgian", "be": "belarusian",
    "tg": "tajik", "sd": "sindhi", "gu": "gujarati", "am": "amharic",
    "yi": "yiddish", "lo": "lao", "uz": "uzbek", "fo": "faroese",
    "ht": "haitian creole", "ps": "pashto", "tk": "turkmen", "nn": "nynorsk",
    "mt": "maltese", "sa": "sanskrit", "lb": "luxembourgish", "my": "myanmar",
    "bo": "tibetan", "tl": "tagalog", "mg": "malagasy", "as": "assamese",
    "tt": "tatar", "haw": "hawaiian", "ln": "lingala", "ha": "hausa",
    "ba": "bashkir", "jw": "javanese", "su": "sundanese", "yue": "cantonese",
}


def _stt_modell(modellnamn):
    """Vald modell som post, eller None så anroparen kan avvisa okänt namn."""
    if not modellnamn:
        return STT_MODELLER[0]
    for m in STT_MODELLER:
        if m["namn"] == modellnamn:
            return m
    return None


def _transkribera(sokvag, url, sprak=None, modell=None):
    """Skicka ljudfilen till whisper-servern och returnera texten."""
    import mimetypes
    import uuid as _uuid

    grans = f"----tunnelo{_uuid.uuid4().hex}"
    with open(sokvag, "rb") as f:
        ljud = f.read()

    delar = []
    falt = [("language", sprak or STT_SPRAK), ("response_format", "json"),
            ("app", STT_APP)]
    if modell:
        # Mot routern styr fältet vilken instans jobbet går till. Mot en
        # instans direkt ignoreras det, vilket är rätt: då är adressen valet.
        falt.append(("model", modell))
    for namn, varde in falt:
        delar.append(
            f"--{grans}\r\nContent-Disposition: form-data; name=\"{namn}\"\r\n\r\n{varde}\r\n"
            .encode()
        )
    mim = mimetypes.guess_type(sokvag)[0] or "application/octet-stream"
    delar.append(
        f"--{grans}\r\nContent-Disposition: form-data; name=\"file\"; "
        f"filename=\"{os.path.basename(sokvag)}\"\r\n"
        f"Content-Type: {mim}\r\n\r\n".encode()
    )
    kropp = b"".join(delar) + ljud + f"\r\n--{grans}--\r\n".encode()

    req = urllib.request.Request(f"{url}/inference", data=kropp, method="POST")
    req.add_header("Content-Type", f"multipart/form-data; boundary={grans}")
    # Routern kan ha kö. Push-to-talk-klipp går före långa inspelningar och
    # har en reserverad plats, men en upptagen maskin är fortfarande en
    # upptagen maskin — 120 s var tilltaget för en tjänst utan kö.
    with urllib.request.urlopen(req, timeout=300) as r:
        return json.loads(r.read()).get("text", "").strip()


@app.route("/stt/val")
def stt_val():
    """Vad som går att välja. Klienten bygger menyn av det här, inte av en
    egen kopia — då kan en modell läggas till i stacken utan att mallen rörs."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    if not STT_MODELLER:
        return {"modeller": []}
    return {
        "modeller": [{"namn": m["namn"], "etikett": m["etikett"]} for m in STT_MODELLER],
        "sprak": [{"kod": k, "namn": n} for k, n in sorted(
            STT_SPRAKNAMN.items(), key=lambda p: p[1])],
        "standard": {"modell": STT_MODELLER[0]["namn"], "sprak": STT_SPRAK},
    }


@app.route("/stt", methods=["POST"])
def stt():
    """Ta emot en ljudinspelning och returnera transkriberad text (Whisper)."""
    import tempfile
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    if not STT_MODELLER:
        return {"fel": "ingen talmodell är inställd på servern"}, 404
    fil = request.files.get("ljud")
    if not fil:
        return {"fel": "ingen ljudfil"}, 400

    sprak = (request.form.get("sprak") or STT_SPRAK).strip().lower()
    if sprak != "auto" and sprak not in STT_SPRAKNAMN:
        return {"fel": f"okänt språk: {sprak}"}, 400

    modell = (request.form.get("modell") or "").strip()
    vald = _stt_modell(modell)
    if vald is None:
        return {"fel": f"okänd modell: {modell}"}, 400

    with tempfile.NamedTemporaryFile(suffix=".webm", delete=True) as tmp:
        fil.save(tmp.name)
        try:
            text = _transkribera(tmp.name, url=vald["url"], sprak=sprak,
                                 modell=vald["namn"])
        except Exception as e:
            return {"fel": f"tal-till-text misslyckades: {e}"}, 500
    # Skicka tillbaka vad som faktiskt användes — annars går det inte att se
    # skillnad på "modellen hörde fel" och "det gick till fel modell".
    return {"text": text, "modell": modell or STT_MODELLER[0]["namn"], "sprak": sprak}


@sock.route("/terminal/ws")
def terminal_ws(ws):
    """
    Websocket som kopplar webbterminalen till en riktig SSH-session via paramiko.
    Init-JSON: {host, port, user, password ELLER private_key, cols, rows}.
    Kräver inloggning (samma sessions-cookie som resten av portalen).
    """
    import json
    import select
    import threading

    if not inloggad():
        return  # neka om ej inloggad
    bevaka_central_socket(ws)

    init = json.loads(ws.receive())

    # Init-JSON är också en förmågehandskakning: klienten talar om att den
    # känner igen pong-sentineln och kan hålla den borta från skärmen.
    vill_ha_pong = bool(init.get("pong"))

    strypnyckel = f"{init.get('user')}@{init.get('host')}:{init.get('port', 22)}"
    tillatet, kvar = _far_forsoka(strypnyckel)
    if not tillatet:
        _neka(ws,
              f"För många misslyckade försök mot {strypnyckel}. "
              f"Väntar {kvar} s. Kontrollera användarnamn och värd.")
        return

    try:
        klient = anslut_ssh(init)
        _nollstall_forsok(strypnyckel)
    except Exception as e:
        _notera_misslyckande(strypnyckel)
        _neka(ws, f"Anslutning misslyckades: {e}")
        return

    chan = klient.invoke_shell(term="xterm-256color",
                               width=int(init.get("cols", 80)),
                               height=int(init.get("rows", 24)))

    # ws.send() anropas nu från två håll: läsartråden nedan och pong-svaret i
    # huvudloopen. simple-websocket serialiserar inte skrivningar åt oss, och
    # två ramar som vävs in i varandra ger en obegriplig ström i andra änden.
    # Låset håller dem isär.
    sandlas = threading.Lock()

    def sand(text: str) -> None:
        with sandlas:
            ws.send(text)

    def las_fran_ssh():
        """Bakgrundstråd: SSH-utdata → webbläsaren."""
        while True:
            r, _, _ = select.select([chan], [], [], 1)
            if chan in r:
                try:
                    data = chan.recv(4096)
                except Exception:
                    break
                if not data:
                    break
                try:
                    sand(data.decode(errors="replace"))
                except Exception:
                    break
            if chan.closed:
                break

    t = threading.Thread(target=las_fran_ssh, daemon=True)
    t.start()
    oppen = (session.get("epost", ""), strypnyckel)
    _rakna_oppen(oppen, 1)
    try:
        while True:
            msg = ws.receive()
            if msg is None:
                break
            if not msg:
                continue
            op, payload = msg[0], msg[1:]   # 1-teckens opcode-prefix
            if op == "1":                    # resize: {cols, rows}
                d = json.loads(payload)
                chan.resize_pty(width=int(d["cols"]), height=int(d["rows"]))
            elif op == "2":                  # ping: håll vaken OCH bevisa liv
                # Att bara svälja pingen håller mellanliggande proxyer vakna,
                # men säger ingenting åt klienten. Pongen är det som gör att
                # den kan upptäcka en anslutning som dött tyst.
                #
                # Bara till klienter som bett om den i init. Pingen är äldre än
                # pongen: en flik som laddades före den här versionen skickar
                # redan "2" var 20:e sekund, men känner inte igen sentineln och
                # skriver ut den i terminalen i stället för att filtrera bort
                # den. Sådana flikar lever länge — det är hela poängen med den
                # beständiga sessionen — så de kan inte antas ha laddats om.
                if not vill_ha_pong:
                    continue
                try:
                    sand(PONG)
                except Exception:
                    break
                continue
            else:                            # "0" = tangenttryck
                chan.send(payload)
    except Exception:
        pass
    finally:
        _rakna_oppen(oppen, -1)
        chan.close()
        klient.close()


# --- Skrivbordet (tunnelo-skarm) --------------------------------------------
# Agenten i skarm/agent fångar GNOME-skrivbordet och lyssnar på en unix-socket.
# Tunnelo gör det agenten inte gör: inloggning, behörighet och websocket.
#
# Bara admin. Skrivbordet är tjänstanvändarens eget, med allt som är öppet där.
SKARM_SOCKET = os.environ.get("TUNNELO_SKARM_SOCKET",
                              f"/run/user/{os.getuid()}/tunnelo-skarm.sock")
SKARM_TOKEN_GILTIG = 60
SKARM_MAX_RAM = 32 * 1024 * 1024   # samma tak som protokoll::MAX_MEDDELANDE
_skarm_pending = {}   # token -> {"tid": ..., "epost": ...}


def _skarm_ta_token(token, epost):
    """Förbruka en engångstoken. Den gäller en gång, i 60 s, för den som bad."""
    post = _skarm_pending.pop(token, None)
    return bool(post and time.time() - post["tid"] <= SKARM_TOKEN_GILTIG
                and post["epost"] == epost)


@app.route("/skarm/prepare", methods=["POST"])
def skarm_prepare():
    """Ge en engångstoken till websocketen.

    Kakan räcker inte där: en främmande sida kan öppna en websocket hit med
    användarens kaka, men inte läsa svaret på det här anropet.
    """
    if not (inloggad() and ar_admin()):
        return {"fel": "Skrivbordet kräver administratör."}, 403
    nu = time.time()
    for t in [k for k, v in _skarm_pending.items()
              if nu - v["tid"] > SKARM_TOKEN_GILTIG]:
        _skarm_pending.pop(t, None)
    token = secrets.token_urlsafe(24)
    _skarm_pending[token] = {"tid": nu, "epost": session.get("epost")}
    return {"token": token}


@app.route("/skarm/session")
def skarm_session():
    """Sidan som visar skrivbordet."""
    if not ar_admin():
        return redirect(url_for("home"))
    return render_template("skarm_session.html")


# Agenten skriver en rad i sekunden med mätvärden, en fil per dygn (UTC). Den
# räknar bara trafik, aldrig vad som visades. Se skarm/agent/src/statistik.rs.
SKARM_STATISTIK = os.environ.get("TUNNELO_SKARM_STATISTIK",
                                 os.path.expanduser("~/.local/state/tunnelo-skarm"))
SKARM_STAPLAR = 120
_SKARM_SUMMOR = ("fangade", "hoppade", "nya", "ra", "video", "video_byte", "nycklar",
                 "rutmedd", "rut_byte", "rut_upp", "glomda", "film")
_SKARM_LISTOR = {"rutor": 5, "foto": 2, "behov": 6}
_SKARM_NU = ("t", "start", "matt", "kbit", "lina", "minne", "bild")


def _skarm_rader(fran, till):
    """Mätraderna i tidsordning. Tiden står först, så gamla rader hoppas över
    utan att tolkas."""
    for dygn in range(fran // 86400, till // 86400 + 1):
        try:
            with open(os.path.join(SKARM_STATISTIK, f"dygn-{dygn}.jsonl")) as f:
                for rad in f:
                    try:
                        if fran <= int(rad[5:15]) < till:
                            yield json.loads(rad)
                    except ValueError:
                        continue   # avhuggen vid ett strömavbrott
        except OSError:
            continue


def _skarm_tom():
    return {"sek": 0, "tider": {}, **dict.fromkeys(_SKARM_SUMMOR, 0),
            **{k: [0] * n for k, n in _SKARM_LISTOR.items()}}


def _skarm_lagg(d, r):
    """Lägg en rad, eller en redan hopslagen minut, till summan."""
    d["sek"] += r.get("sek", 1)
    for n in _SKARM_SUMMOR:
        d[n] += r.get(n, 0)   # äldre rader saknar det som tillkommit
    for n in _SKARM_LISTOR:
        d[n] = [a + b for a, b in zip(d[n], r.get(n, [0] * len(d[n])))]
    for namn, fack in r["tider"].items():
        h = d["tider"].setdefault(namn, {})
        for f, n in fack.items():
            h[int(f)] = h.get(int(f), 0) + n


_skarm_dygn = {}   # dygn -> {"last": byte, "minuter": {t: summa}}
_skarm_dygn_las = threading.Lock()


def _skarm_minuter(fran, till):
    """Som _skarm_rader, men en summa per minut. Det som en gång lästs minns vi:
    flera dygn tar sekunder att tolka, i samma process som skickar bilden."""
    with _skarm_dygn_las:
        nu = int(time.time()) // 86400
        for dygn in [d for d in _skarm_dygn if d < nu - 8]:
            del _skarm_dygn[dygn]
        for dygn in range(fran // 86400, till // 86400 + 1):
            d = _skarm_dygn.setdefault(dygn, {"last": 0, "minuter": {}})
            try:
                with open(os.path.join(SKARM_STATISTIK, f"dygn-{dygn}.jsonl"), "rb") as f:
                    f.seek(d["last"])
                    for nr, rad in enumerate(f):
                        if not rad.endswith(b"\n"):
                            break   # skrivs just nu
                        d["last"] += len(rad)
                        if nr % 200 == 199:
                            time.sleep(.001)   # släpp fram bildtrådarna
                        try:
                            r = json.loads(rad)
                        except ValueError:
                            continue
                        m = d["minuter"].setdefault(r["t"] // 60 * 60, _skarm_tom())
                        _skarm_lagg(m, r)
                        m.update((k, r.get(k)) for k in _SKARM_NU if k != "t")
            except OSError:
                pass
        return [{**m, "t": t} for dygn in range(fran // 86400, till // 86400 + 1)
                for t, m in _skarm_dygn[dygn]["minuter"].items() if fran <= t < till]


def _skarm_percentil(fack, andel):
    """Facken växer med en fjärdedels oktav från 0,25 ms."""
    kvar = sum(fack.values()) * andel
    for f in sorted(fack):
        kvar -= fack[f]
        if kvar <= 0:
            return round(0.25 * 2 ** (f / 4), 1)
    return None


def skarm_sammanstall(rader, fran, till):
    """Slå ihop sekunderna till högst SKARM_STAPLAR lika långa steg."""
    steg = max(1, -(-(till - fran) // SKARM_STAPLAR))

    delar, allt, sist = {}, _skarm_tom(), None
    for r in rader:
        _skarm_lagg(delar.setdefault((r["t"] - fran) // steg, _skarm_tom()), r)
        _skarm_lagg(allt, r)
        sist = r
    for d in (*delar.values(), allt):
        d["tider"] = {n: [_skarm_percentil(h, .5), _skarm_percentil(h, .95), sum(h.values())]
                      for n, h in d["tider"].items()}
    return {"fran": fran, "till": till, "steg": steg, "allt": allt,
            "nu": sist and {k: sist.get(k) for k in _SKARM_NU},
            "delar": [{"t": fran + i * steg, **delar[i]} for i in sorted(delar)]}


@app.route("/skarm/statistik")
def skarm_statistik():
    if not ar_admin():
        return redirect(url_for("home"))
    return render_template("skarm_statistik.html")


@app.route("/skarm/statistik/data")
def skarm_statistik_data():
    if not (inloggad() and ar_admin()):
        return {"fel": "Statistiken kräver administratör."}, 403
    try:
        minuter = min(max(int(request.args.get("minuter", 5)), 1), 7 * 1440)
    except ValueError:
        minuter = 5
    till = int(time.time()) + 1
    # Jämna steg, annars hoppar staplarna mellan två uppdateringar.
    steg = max(1, -(-minuter * 60 // SKARM_STAPLAR))
    till = -(-till // steg) * steg
    fran = till - minuter * 60
    las = _skarm_rader if steg < 60 else _skarm_minuter
    return skarm_sammanstall(las(fran, till), fran, till)


class _HelaSkrivningar:
    """Socketen under en websocket, med ett lås runt varje skrivning.

    simple-websocket skriver från två trådar: vår, och dess egen som svarar på
    ping. Är linan full delar kärnan upp en stor skrivning, och den andra
    trådens byte kan då hamna mitt i en bild."""

    def __init__(self, inre):
        self._inre, self._las = inre, threading.Lock()

    def send(self, data):
        with self._las:
            self._inre.sendall(data)
        return len(data)

    def __getattr__(self, namn):
        return getattr(self._inre, namn)


@sock.route("/skarm/ws")
def skarm_ws(ws):
    """Brygga: webbläsaren ↔ agenten. En websocketram motsvarar ett
    längdprefixat meddelande på socketen. Innehållet tolkas inte här."""
    import socket as _socket
    import struct
    if not (inloggad() and ar_admin()):
        return
    if not _skarm_ta_token(request.args.get("token", ""), session.get("epost")):
        return
    ws.sock = _HelaSkrivningar(ws.sock)
    bevaka_central_socket(ws)
    # Utan detta väntar kärnan på att fylla paket, och en musrörelse eller en
    # liten bild kan bli liggande i tiotals millisekunder.
    try:
        ws.sock.setsockopt(_socket.IPPROTO_TCP, _socket.TCP_NODELAY, 1)
    except (AttributeError, OSError):
        pass
    agent = _socket.socket(_socket.AF_UNIX, _socket.SOCK_STREAM)
    try:
        agent.connect(SKARM_SOCKET)
    except OSError as e:
        app.logger.warning("tunnelo: skarm-agenten svarar inte: %s", e)
        ws.send("Skrivbordstjänsten svarar inte.")
        return

    def fran_agent():
        try:
            with agent.makefile("rb", buffering=1 << 20) as f:
                while True:
                    huvud = f.read(4)
                    if len(huvud) < 4:
                        break
                    n = struct.unpack("<I", huvud)[0]
                    if n > SKARM_MAX_RAM:
                        break
                    data = f.read(n)
                    if len(data) < n:
                        break
                    ws.send(data)
        except Exception:
            pass
        try:
            ws.close()
        except Exception:
            pass

    threading.Thread(target=fran_agent, daemon=True).start()
    oppen = (session.get("epost", ""), SKARM_ID)
    _rakna_oppen(oppen, 1)
    try:
        while True:
            msg = ws.receive()
            if msg is None:
                break
            if isinstance(msg, bytes):
                agent.sendall(struct.pack("<I", len(msg)) + msg)
    except Exception:
        pass
    finally:
        _rakna_oppen(oppen, -1)
        try:
            agent.shutdown(_socket.SHUT_RDWR)
        except OSError:
            pass
        agent.close()


# --- Datorer med Tunnelo Värd (tunnelo-rela) ---------------------------------
# De ringer själva ut till relät, så de går att nå bakom NAT. Tunnelo släpper
# fram inloggade användare med en biljett. Lösenordet till datorn, och allt som
# visas, är krypterat mellan webbläsaren och datorn och passerar aldrig här.
RELA_NYCKEL_FIL = os.environ.get("TUNNELO_RELA_NYCKEL", os.path.join(DATA, "rela.key"))
RELA_URL = os.environ.get("TUNNELO_RELA_URL", "http://127.0.0.1:8255")
RELA_BILJETT_GILTIG = 60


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


@app.route("/anslutningar", methods=["GET"])
def hamta_anslutningar():
    """Anslutningarna för den inloggade e-posten (delas mellan enheter)."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    return {"anslutningar": las_anslutningar_alla().get(epost, [])}


@app.route("/anslutningar", methods=["POST"])
def spara_anslutningar():
    """Ersätt anslutningslistan för den inloggade e-posten."""
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    epost = session.get("epost", "")
    lista = request.get_json(force=True).get("anslutningar")
    if not isinstance(lista, list):
        return {"fel": "ogiltig"}, 400
    with _ANSL_LAS:
        alla = las_anslutningar_alla()
        alla[epost] = lista
        spara_anslutningar_alla(alla)
    # Returnera den sparade listan → klienten speglar alltid servern (sanningen)
    return {"anslutningar": lista}


def _idfor(c):
    return f"{c.get('user')}@{c.get('host')}:{c.get('port')}"


@app.route("/anslutningar/spara", methods=["POST"])
def anslutning_spara_en():
    """Infoga/uppdatera EN anslutning (per id). Rör inte övriga → inget kläms bort.
    Server-sidan är atomär: läs → ersätt/lägg till → skriv."""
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
    """Ta bort EN anslutning per id. Övriga orörda."""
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


# --- Översikten: vad svarar, vad är öppet, vilka servrar är kända -------------
_OPPNA = {}                 # (epost, id) -> antal öppna fönster just nu
_OPPNA_LAS = threading.Lock()
SKARM_ID = "skrivbord"
LAGE_GILTIG = 60            # sekunder; tätare frågor retar sshd:s egna spärrar
_LAGE = {}                  # (host, port) -> (tid, svar)


def _rakna_oppen(nyckel, steg):
    with _OPPNA_LAS:
        n = _OPPNA.get(nyckel, 0) + steg
        if n > 0:
            _OPPNA[nyckel] = n
        else:
            _OPPNA.pop(nyckel, None)


def _vardnamn(host, port):
    """Så som paramiko och ssh skriver värden i known_hosts."""
    return host if int(port) == 22 else f"[{host}]:{int(port)}"


def _kanda_nycklar(host, port):
    """De sparade värdnycklarna: typ -> nyckel. Samma filer som oppna_ssh()."""
    import paramiko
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
    from concurrent.futures import ThreadPoolExecutor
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
        svar["oppna"] = _OPPNA.get((epost, _idfor(c)), 0)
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
                        "oppna": _OPPNA.get((epost, SKARM_ID), 0)}
    return {"lage": ut}


@app.route("/anslutningar/vardnyckel", methods=["POST"])
def anslutning_vardnyckel():
    """Visa en servers fingeravtryck, och godkänn det.

    Okända servrar avvisas av oppna_ssh(). Här läggs de till medvetet: först
    utan `godkann`, som bara visar avtrycket, sedan med det avtryck människan
    såg. Nyckeln hämtas på nytt och måste vara densamma. En nyckel som ändrats
    går aldrig att godkänna här, och listan är gemensam, så bara admin får.
    """
    import paramiko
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


@app.route("/ssh/setup-key", methods=["POST"])
def ssh_setup_key():
    """
    Skapa ett SSH-nyckelpar och installera den publika nyckeln på servern (via en
    engångs-lösenordsinloggning). Returnerar den privata nyckeln så webbläsaren
    kan spara den → framtida inloggningar sker utan lösenord.
    """
    import io as _io

    import paramiko
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.get_json(force=True)
    host, user = d.get("host"), d.get("user")
    port, pw = int(d.get("port", 22)), d.get("password")
    if not (host and user and pw):
        return {"fel": "host, user och lösenord krävs"}, 400

    # Generera nyckelpar
    key = paramiko.RSAKey.generate(3072)
    buf = _io.StringIO()
    key.write_private_key(buf)
    priv = buf.getvalue()
    pub = f"ssh-rsa {key.get_base64()} tunnelo"

    # Logga in med lösenord och lägg publika nyckeln i authorized_keys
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


# --- SFTP-filöverföring ------------------------------------------------------
def _sftp(d):
    """Öppna SSH+SFTP från en request-dict. Samma metodval som terminalen —
    se anslut_ssh()."""
    c = anslut_ssh(d)
    return c, c.open_sftp()


@app.route("/sftp/list", methods=["POST"])
def sftp_list():
    """Lista en katalog på fjärrservern. path='.' → hemkatalogen."""
    import stat as _stat
    if not inloggad():
        return {"fel": "ej inloggad"}, 403
    d = request.get_json(force=True)
    try:
        c, sftp = _sftp(d)
        path = d.get("path") or "."
        path = sftp.normalize(path)  # gör absolut (t.ex. hemkatalogen)
        poster = [{"namn": a.filename, "dir": _stat.S_ISDIR(a.st_mode),
                   "storlek": a.st_size} for a in sftp.listdir_attr(path)]
        c.close()
        poster.sort(key=lambda x: (not x["dir"], x["namn"].lower()))
        return {"path": path, "poster": poster}
    except Exception as e:
        return {"fel": str(e)}, 400


@app.route("/sftp/download", methods=["POST"])
def sftp_download():
    """Ladda ner en fil från fjärrservern."""
    import io as _io
    if not inloggad():
        return "", 403
    d = request.get_json(force=True)
    try:
        c, sftp = _sftp(d)
        buf = _io.BytesIO()
        sftp.getfo(d["path"], buf)
        c.close()
        buf.seek(0)
        namn = d["path"].rstrip("/").rsplit("/", 1)[-1]
        # send_file kodar filnamnet enligt RFC 6266 istället för att klistra in
        # det rått i headern. En fil på fjärrservern kan heta t.ex.
        #   faktura.pdf"; filename="virus.exe
        # vilket i den handskrivna varianten fick webbläsaren att spara den
        # under det andra namnet.
        return send_file(buf, mimetype="application/octet-stream",
                         as_attachment=True, download_name=namn)
    except Exception as e:
        return str(e), 400


@app.route("/sftp/upload", methods=["POST"])
def sftp_upload():
    """Ladda upp en fil till en katalog på fjärrservern (drag-and-drop)."""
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


if __name__ == "__main__":
    print(f"Tunnelo-portal på http://127.0.0.1:{WEBPORT}")
    # Bara loopback: utifrån går allt genom proxyn, som har HTTPS.
    app.run(host=os.environ.get("TUNNELO_BIND", "127.0.0.1"),
            port=WEBPORT, threaded=True)
