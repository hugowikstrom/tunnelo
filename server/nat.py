"""Nätet mellan datorerna: sidorna i portalen.

Själva nätet sköts av tunnelo-nat (nat/). Här finns bara det en människa gör i
webbläsaren: se sina datorer, godkänna nya, byta namn och ta bort. Portalen
kontrollerar vem som är inloggad och talar sedan om vilket konto det gäller.
"""
import json
import os
import re
import urllib.error
import urllib.parse
import urllib.request

from flask import Response, redirect, render_template, request, send_from_directory, session, url_for

HAR = os.path.dirname(os.path.abspath(__file__))
FILER = os.path.join(HAR, "static", "nat")
NYCKEL_FIL = os.environ.get("TUNNELO_NAT_NYCKEL", os.path.join(os.environ.get("TUNNELO_DATA", HAR), "nat.key"))
URL = os.environ.get("TUNNELO_NAT_URL", "http://127.0.0.1:8257")
KOD = re.compile(r"[B-DF-HJ-NP-TV-XZ2-9]{4}-[B-DF-HJ-NP-TV-XZ2-9]{4}")
SVARAR_INTE = "Nätet svarar inte just nu."


def nyckel():
    try:
        with open(NYCKEL_FIL, encoding="ascii") as f:
            n = f.read().strip()
    except OSError:
        return None
    return n if len(n) >= 32 else None


def filer():
    """Vilka program som finns att hämta. Skrivs av nat/paket/bygg.sh."""
    try:
        with open(os.path.join(FILER, "filer.json"), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return {}


def fraga(vag, konto, metod="GET", **falt):
    """(status, svar). Status 0 betyder att tunnelo-nat inte svarar."""
    data = urllib.parse.urlencode({"konto": konto, **falt})
    adress = f"{URL}/{vag}" + ("?" + data if metod == "GET" else "")
    r = urllib.request.Request(adress, method=metod, data=data.encode() if metod == "POST" else None,
                               headers={"Authorization": f"Bearer {nyckel()}"})
    try:
        with urllib.request.urlopen(r, timeout=4) as s:
            return s.status, json.load(s)
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.load(e)
        except ValueError:
            return e.code, {}
    except (OSError, ValueError):
        return 0, {"fel": SVARAR_INTE}


def bort_konto(epost):
    """Kontot är borttaget: dess datorer åker ut ur nätet."""
    return not nyckel() or fraga("bort-konto", epost, "POST")[0] == 200


def koppla(app, inloggad, las_anvandare, strypt, bas_url, url):
    def konto():
        """Kontot som är inloggat, eller None om det tagits bort."""
        epost = session.get("epost", "")
        return epost if inloggad() and epost in las_anvandare() and nyckel() else None

    @app.route("/nat")
    def nat_sida():
        if not konto():
            return redirect(url_for("home"))
        return render_template("nat.html", filer=filer(), server=bas_url())

    @app.route("/nat/enheter")
    def nat_enheter():
        if not konto():
            return {"fel": "ej inloggad"}, 403
        kod, svar = fraga("enheter", konto())
        return ({"enheter": svar}, 200) if kod == 200 else ({"fel": SVARAR_INTE}, 503)

    @app.route("/nat/anslut/<kod>", methods=["GET", "POST"])
    def nat_anslut(kod):
        """Godkänn en dator som kört tunnelo up. Kräver inloggning, sedan ett klick."""
        kod = kod.upper()
        if not KOD.fullmatch(kod):
            return redirect(url_for("home"))
        if not inloggad():
            session["vidare"] = kod  # svara_inloggad skickar tillbaka hit
            return redirect(url_for("login"))
        k = konto()
        if not k:
            return redirect(url_for("home"))
        blockerad, _ = strypt(f"natkod:{k}", 30, 600)
        if blockerad:
            return render_template("nat_anslut.html", fel="manga"), 429
        if request.method == "POST":
            status, svar = fraga("godkann", k, "POST", kod=kod)
            if status == 200:
                app.logger.info("tunnelo: ny dator i natet %s av %s", svar.get("namn"), k)
                return render_template("nat_anslut.html", klar=svar)
        else:
            status, svar = fraga("vantar", k, kod=kod)
            if status == 200:
                return render_template("nat_anslut.html", dator=svar, konto=k)
        return render_template("nat_anslut.html", fel="kod" if status == 404 else svar.get("fel") or SVARAR_INTE), status or 503

    @app.route("/nat/nyckel", methods=["POST"])
    def nat_nyckel():
        k = konto()
        if not k:
            return {"fel": "ej inloggad"}, 403
        status, svar = fraga("nyckel", k, "POST")
        return svar, status or 503

    @app.route("/nat/<any(byt, bort):vad>", methods=["POST"])
    def nat_andra(vad):
        k = konto()
        if not k:
            return {"fel": "ej inloggad"}, 403
        d = request.get_json(silent=True) or {}
        falt = {"id": str(d.get("id") or "")}
        if vad == "byt":
            falt["namn"] = str(d.get("namn") or "")[:80]
        status, svar = fraga(vad, k, "POST", **falt)
        return svar, status or 503

    @app.route("/install.sh")
    def nat_installera():
        """curl -fsSL https://…/install.sh | sh"""
        if not filer():
            return "Finns inte att hämta just nu.\n", 404
        if not url:
            return send_from_directory(FILER, "install.sh", mimetype="text/plain", max_age=0)
        # Programmen är byggda för en annan adress. Skriptet talar om för dem var de hör hemma.
        with open(os.path.join(FILER, "install.sh"), encoding="utf-8") as f:
            text = f.read()
        text = re.sub(r'^SERVER=".*"$', lambda _: f'SERVER="{url}"', text, count=1, flags=re.M)
        return Response(text, mimetype="text/plain", headers={"Cache-Control": "no-cache"})
