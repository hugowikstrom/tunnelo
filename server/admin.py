"""Administratörens sidor: inställningar för mejl, adminlösenordet och användarna."""
from flask import redirect, render_template, request, session, url_for

import nat
from fjarr import rela_stang
from grund import app, bas_url, lang_sv
from inloggning import ar_admin, losen_for_kort
from lager import (
    INBJUDAN_GILTIGHET, install_losen_satt, las_anvandare, las_konfig, MINSTA_LOSEN,
    satt_install_losen, skapa_inbjudan, spara_anvandare, spara_konfig,
)
from mejl import aktiv_mail_from, aktiv_resend_key, aktiv_smtp, epost_konfigurerad


def maska(v):
    """Visa bara de fyra sista tecknen."""
    return "••••" + v[-4:] if len(v) > 4 else "••••" if v else ""


def _sag(sv, en):
    return sv if lang_sv() else en


def _spara_konfiguration(form):
    """Utför det som valts på sidan och returnera beskedet till användaren."""
    handling = form.get("handling")
    k = las_konfig()
    if handling == "resend" and form.get("resend_key", "").strip():
        k["resend_key"] = form["resend_key"].strip()
        spara_konfig(k)
        return _sag("Resend-nyckeln är sparad.", "The Resend key is saved.")
    if handling == "smtp":
        # Tomma fält lämnar det som redan är sparat.
        for falt in ("smtp_host", "smtp_port", "smtp_user", "mail_from"):
            if form.get(falt, "").strip():
                k[falt] = form[falt].strip()
        if form.get("smtp_pass"):
            k["smtp_pass"] = form["smtp_pass"]
        spara_konfig(k)
        return _sag("SMTP-inställningarna är sparade.", "The SMTP settings are saved.")
    if handling == "install_satt":
        losen = form.get("install_losen", "")
        if len(losen) < MINSTA_LOSEN:
            return losen_for_kort()
        satt_install_losen(losen)
        return _sag("Adminlösenordet är bytt.", "The admin password is changed.")
    if handling == "install_ta_bort":
        satt_install_losen(None)
        return _sag("Adminlösenordet är borttaget.", "The admin password is removed.")
    return None


@app.route("/config", methods=["GET", "POST"])
def config_sida():
    """Mejl och adminlösenord. Hemligheter visas bara maskade."""
    if not ar_admin():
        return redirect(url_for("home"))
    meddelande = _spara_konfiguration(request.form) if request.method == "POST" else None
    smtp = aktiv_smtp()
    return render_template(
        "config.html", meddelande=meddelande,
        resend_maskad=maska(aktiv_resend_key() or ""), resend_finns=bool(aktiv_resend_key()),
        smtp_host=smtp["host"] or "", smtp_port=smtp["port"],
        smtp_user=smtp["user"] or "", smtp_pass_maskad=maska(smtp["pass"] or ""),
        mail_from=aktiv_mail_from(),
        install_satt=install_losen_satt(), epost_ok=epost_konfigurerad())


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
    """Lägg till adressen och skapa en inbjudan att lämna över för hand.

    Så kommer nya användare in även när mejl inte är inställt. Länken och koden
    visas en gång, i svaret.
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
    return render_template(
        "users.html", users=list(las_anvandare().values()),
        jag=session.get("epost"),
        ny_inbjudan={
            "epost": epost,
            "lank": f"{bas_url()}/inbjudan/{token}",
            "kod": kod,
            "dygn": INBJUDAN_GILTIGHET // 86400,
        })


@app.route("/users/delete", methods=["POST"])
def ta_bort_user():
    if not ar_admin():
        return redirect(url_for("home"))
    epost = request.form.get("epost", "").strip().lower()
    users = las_anvandare()
    # Administratörer går inte att ta bort, och därmed inte en själv.
    if epost in users and not users[epost].get("admin"):
        # Datorerna först: går det inte ska kontot stå kvar i listan så att man kan försöka igen.
        if not nat.bort_konto(epost):
            app.logger.error("tunnelo: datorerna for %s kunde inte tas bort ur natet", epost)
            return render_template("users.html", users=list(users.values()), jag=session.get("epost"),
                                   ny_inbjudan=None, fel="natet"), 503
        users.pop(epost)
        spara_anvandare(users)
        rela_stang(epost)
    return redirect(url_for("users_sida"))
