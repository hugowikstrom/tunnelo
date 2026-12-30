"""Vem får komma in: första start, inloggning med länk eller adminlösenord,
kända webbläsare och inbjudningar.

krav_login() körs före varje anrop. En ny sida är därför stängd för den som inte
är inloggad, om den inte uttryckligen släpps fram där.
"""
import hmac
import secrets
import threading
import time

from flask import g, redirect, render_template, request, Response, session, url_for

import central
from grund import app, bas_url, klient_ip, lang_sv, strypt, tr
from lager import (
    betro_enhet, BETRODD_GILTIGHET, ta_bort_inbjudan, finns_admin, glom_enhet, hasha,
    hitta_inbjudan, install_losen_satt, kolla_install_losen, las_anvandare,
    las_inbjudningar, MINSTA_LOSEN, satt_install_losen, spara_anvandare, spara_inbjudningar,
    trusted_epost,
)
from mejl import MailFel, skicka_lank_mail

KOD_GILTIGHET = 600        # sekunder som länken i mejlet gäller
INBJUDAN_MAX_FORSOK = 5    # felgissade koder innan inbjudan tas bort
PENDING = {}               # mejladress -> {"token", "utgang"} för utskickade länkar

# Satta så att en människa som letar efter mejlet aldrig märker dem.
STRYP_AUTH_MAX = 20        # anrop mot inloggningssidorna …
STRYP_AUTH_FONSTER = 300   # … per fem minuter och avsändare
STRYP_MAIL_MAX = 5         # utskickade länkar …
STRYP_MAIL_FONSTER = 3600  # … per timme och mottagare

# Öppna sidor där något går att gissa.
AUTHVAGAR = ("login", "verify", "setup", "magic", "inbjudan")


def _for_manga(sekunder):
    text = (f"För många försök. Vänta {sekunder} sekunder och prova igen.\n" if lang_sv()
            else f"Too many attempts. Wait {sekunder} seconds and try again.\n")
    return Response(text, status=429, headers={"Retry-After": str(sekunder)}, mimetype="text/plain")


def inloggad():
    return session.get("inloggad") is True


def ar_admin():
    return session.get("admin") is True


def bevaka_central_socket(ws):
    """Stäng en websocket när den gemensamma inloggningen återkallas.

    En websocket är ett enda anrop och kan leva i dagar, så krav_login() hinner
    aldrig pröva den igen.
    """
    if not session.get("ais_central"):
        return
    kaka = central.kaka(request)

    def bevaka():
        while getattr(ws, "connected", False):
            time.sleep(5)
            if not getattr(ws, "connected", False):
                return
            try:
                giltig = central.epost_for(kaka) in las_anvandare()
            except Exception:
                giltig = False   # hellre stängd än öppen när svaret uteblir
            if not giltig:
                try:
                    ws.close()
                except Exception:
                    pass
                return

    threading.Thread(target=bevaka, daemon=True).start()


def skicka_ny_lank(epost):
    """Mejla en inloggningslänk. Returnerar (ok, fel).

    Felet är "kvot" när adressen fått sina utskick för den senaste timmen. Kvoten
    gäller mottagaren, för annars räcker det med många avsändare för att fylla en
    inkorg.
    """
    blockerad, _ = strypt(f"mail:{epost}", STRYP_MAIL_MAX, STRYP_MAIL_FONSTER)
    if blockerad:
        app.logger.warning("tunnelo: mailkvot slagen ip=%s adress=%s", klient_ip(), epost)
        return False, "kvot"
    token = secrets.token_urlsafe(32)
    PENDING[epost] = {"token": token, "utgang": time.time() + KOD_GILTIGHET}
    session["pending_epost"] = epost   # binder länken till den här webbläsaren
    try:
        skicka_lank_mail(epost, f"{bas_url()}/magic/{token}")
    except MailFel as e:
        return False, str(e)
    return True, None


def _lank_fel(fel):
    if fel == "kvot":
        return ("För många utskick till den adressen. Vänta en stund." if lang_sv()
                else "Too many emails to that address. Wait a while.")
    return ("Mejlet kunde inte skickas. " if lang_sv() else "The email could not be sent. ") + fel


def hitta_magic(token):
    """Adressen som en giltig länk skickades till, annars None."""
    for epost, post in PENDING.items():
        if hmac.compare_digest(post["token"].encode(), token.encode()) and time.time() < post["utgang"]:
            return epost
    return None


def logga_in(epost, admin):
    """Skriv kontot i sessionen."""
    session.pop("ais_central", None)
    session.permanent = True
    session["inloggad"] = True
    session["epost"] = epost
    session["admin"] = admin


def _satt_enhetskaka(resp, token):
    resp.set_cookie("tunnelo_device", token, max_age=BETRODD_GILTIGHET,
                    httponly=True, secure=True, samesite="Lax")
    return resp


def svara_inloggad(epost, admin):
    """Logga in, gör webbläsaren känd och gå vidare."""
    logga_in(epost, admin)
    kod = session.pop("vidare", None)   # var på väg att godkänna en dator
    mal = url_for("nat_anslut", kod=kod) if kod else url_for("home")
    return _satt_enhetskaka(redirect(mal), betro_enhet(epost))


def _glom_session():
    for namn in ("inloggad", "epost", "admin"):
        session.pop(namn, None)


# Sidor som den som inte är inloggad når.
OPPNA_SIDOR = ("login", "verify", "setup", "magic", "inbjudan", "vard_sida", "nat_installera")


@app.before_request
def krav_login():
    """Avgör före varje anrop vem det är, och om sidan får visas."""
    # Den gemensamma inloggningen prövas på nytt varje gång. Det som ligger i
    # sessionen är bara till för resten av anropet.
    var_central = session.pop("ais_central", False)
    if var_central:
        _glom_session()
    if not inloggad():
        konto = las_anvandare().get(central.epost(request))
        if konto:
            logga_in(konto["epost"], bool(konto.get("admin")))
            session["ais_central"] = True
    else:
        # Kakan gäller i 30 dagar, men kontot kan ha tagits bort eller bytt roll.
        konto = las_anvandare().get(session.get("epost"))
        if konto:
            session["admin"] = bool(konto.get("admin"))
        else:
            _glom_session()

    if request.endpoint in ("static", "byt_sprak", "login_status"):
        return None
    if request.endpoint in AUTHVAGAR:
        ip = klient_ip()
        blockerad, kvar = strypt(f"auth:{ip}", STRYP_AUTH_MAX, STRYP_AUTH_FONSTER)
        if blockerad:
            app.logger.warning("tunnelo: strypt inloggningsforsok ip=%s vag=%s", ip, request.endpoint)
            return _for_manga(kvar)
    if not finns_admin():
        return None if request.endpoint == "setup" else redirect(url_for("setup"))
    if request.endpoint in OPPNA_SIDOR or inloggad():
        return None

    # En känd webbläsare släpps in. Men inte den som just förlorade sin gemensamma
    # inloggning: då skulle en återkallelse inte betyda något.
    enhet = request.cookies.get("tunnelo_device")
    epost = None if var_central else trusted_epost(enhet)
    konto = las_anvandare().get(epost)
    if konto:
        logga_in(epost, konto.get("admin", False))
        g.fornya_device = enhet
        return None
    # De här två tar själva hand om den som inte är inloggad.
    if request.endpoint in ("home", "nat_anslut"):
        return None
    return redirect(url_for("login"))


@app.after_request
def fornya_device_cookie(resp):
    """Räkna de 30 dagarna från det här besöket."""
    token = getattr(g, "fornya_device", None)
    return _satt_enhetskaka(resp, token) if token else resp


def losen_for_kort():
    return (f"Adminlösenordet måste ha minst {MINSTA_LOSEN} tecken." if lang_sv()
            else f"The admin password needs at least {MINSTA_LOSEN} characters.")


@app.route("/setup", methods=["GET", "POST"])
def setup():
    """Första start: skapa administratören.

    Den som blir admin får köra kommandon på servern. Installationen har därför
    satt adminlösenordet innan portalen startade, och det måste anges här. Annars
    räcker det att hinna först.
    """
    if finns_admin():
        return redirect(url_for("login"))
    fel = None
    satt = install_losen_satt()
    if request.method == "POST":
        epost = request.form.get("epost", "").strip().lower()
        losen = request.form.get("install_losen", "")
        if satt and not kolla_install_losen(losen):
            app.logger.warning("tunnelo: fel installationslosen ip=%s", klient_ip())
            fel = ("Fel adminlösenord. Det valdes vid installationen." if lang_sv()
                   else "Wrong admin password. It was chosen during installation.")
        elif "@" not in epost:
            fel = "Ange en giltig mejladress." if lang_sv() else "Enter a valid email address."
        elif not satt and len(losen) < MINSTA_LOSEN:
            fel = losen_for_kort()
        else:
            users = las_anvandare()
            users[epost] = {"epost": epost, "admin": True}
            spara_anvandare(users)
            if not satt:
                satt_install_losen(losen)
            return svara_inloggad(epost, True)
    return render_template("setup.html", fel=fel, losen_satt=satt)


@app.route("/login", methods=["GET", "POST"])
def login():
    """Mejladress för en länk, eller adminlösenordet."""
    fel = None
    if request.method == "POST":
        install_losen = request.form.get("install_losen", "")
        if install_losen:
            # Adminlösenordet gör en ny webbläsare känd utan mejl.
            if kolla_install_losen(install_losen):
                admins = [u for u in las_anvandare().values() if u.get("admin")]
                if admins:
                    app.logger.info("tunnelo: inloggning med installationslosen ip=%s",
                                    klient_ip())
                    return svara_inloggad(admins[0]["epost"], True)
            # Loggas så att fail2ban kan stänga ute den som gissar.
            app.logger.warning("tunnelo: fel installationslosen ip=%s", klient_ip())
            fel = "Fel adminlösenord." if lang_sv() else "Wrong admin password."
        else:
            epost = request.form.get("epost", "").strip().lower()
            if epost in las_anvandare():
                ok, lank_fel = skicka_ny_lank(epost)
                if ok:
                    return redirect(url_for("verify"))
                fel = _lank_fel(lank_fel)
            else:
                app.logger.warning("tunnelo: okand adress ip=%s", klient_ip())
                fel = ("Adressen har inget konto här." if lang_sv()
                       else "There is no account for that address here.")
    return render_template("login.html", fel=fel,
                           install_losen_finns=install_losen_satt())


@app.route("/verify")
def verify():
    """Väntesidan. Den frågar /login-status och går vidare när länken öppnats."""
    epost = session.get("pending_epost")
    if not epost:
        return redirect(url_for("login"))
    return render_template("verify.html", epost=epost)


@app.route("/login-status")
def login_status():
    """Är den här webbläsaren inloggad än?"""
    return {"inloggad": bool(inloggad())}


@app.route("/magic/<token>")
def magic(token):
    """Länken i mejlet. Fungerar bara i webbläsaren som bad om den, och en gång."""
    epost = hitta_magic(token)
    if not epost:
        # Loggas för fail2ban. Den som prövar sig fram gör det i tusental.
        app.logger.warning("tunnelo: ogiltig magisk lank ip=%s", klient_ip())
        return render_template("magic.html", fel=tr("lank_ogiltig"))
    if session.get("pending_epost") != epost:
        return render_template("magic.html", fel=tr("lank_fel_annan"))
    PENDING.pop(epost, None)
    session.pop("pending_epost", None)
    konto = las_anvandare().get(epost)
    if not konto:   # borttaget sedan mejlet skickades
        return render_template("magic.html", fel=tr("lank_ogiltig"))
    return svara_inloggad(epost, konto.get("admin", False))


@app.route("/logout")
def logout():
    central.logga_ut(request)
    glom_enhet(request.cookies.get("tunnelo_device"))
    session.clear()
    resp = redirect(url_for("login"))
    resp.delete_cookie("tunnelo_device")
    return resp


@app.route("/inbjudan/<token>", methods=["GET", "POST"])
def inbjudan(token):
    """Lös in en inbjudan: länken öppnar sidan, koden låser upp den.

    Länken lämnas över till någon annan, så den kan inte vara bunden till en
    webbläsare. Koden ersätter bindningen: en länk som läcker räcker inte.
    """
    nyckel, post = hitta_inbjudan(token)
    if not post:
        return render_template("inbjudan.html", ogiltig=True)
    fel = None
    if request.method == "POST":
        kod = request.form.get("kod", "").strip()
        if hmac.compare_digest(post["kod"], hasha(kod)):
            epost = post["epost"]
            ta_bort_inbjudan(nyckel)
            anv = las_anvandare().get(epost)
            if not anv:
                # Kontot har tagits bort sedan inbjudan skapades.
                return render_template("inbjudan.html", ogiltig=True)
            app.logger.info("tunnelo: inbjudan inlost av %s ip=%s",
                            epost, klient_ip())
            return svara_inloggad(epost, anv.get("admin", False))
        post["forsok"] = post.get("forsok", 0) + 1
        if post["forsok"] >= INBJUDAN_MAX_FORSOK:
            app.logger.warning("tunnelo: inbjudan brand efter %d felgissningar ip=%s",
                               post["forsok"], klient_ip())
            ta_bort_inbjudan(nyckel)
            return render_template("inbjudan.html", ogiltig=True)
        d = las_inbjudningar()
        d[nyckel] = post
        spara_inbjudningar(d)
        app.logger.warning("tunnelo: fel inbjudningskod ip=%s", klient_ip())
        fel = (f"Fel kod. {INBJUDAN_MAX_FORSOK - post['forsok']} försök kvar."
               if lang_sv() else
               f"Wrong code. {INBJUDAN_MAX_FORSOK - post['forsok']} attempts left.")
    return render_template("inbjudan.html", epost=post["epost"], fel=fel)
