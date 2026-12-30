"""Utskick av mejl: SMTP om en server är ifylld, annars Resend, annars serverloggen.

Det administratören fyllt i under Konfiguration går före miljövariablerna.
"""
import json
import os
import smtplib
import urllib.error
import urllib.request
from email.message import EmailMessage

from grund import app, lang_sv
from lager import las_konfig

RESEND_KEY = os.environ.get("TUNNELO_RESEND_KEY")
SMTP_HOST = os.environ.get("TUNNELO_SMTP_HOST")
SMTP_PORT = int(os.environ.get("TUNNELO_SMTP_PORT", "587"))
SMTP_USER = os.environ.get("TUNNELO_SMTP_USER")
SMTP_PASS = os.environ.get("TUNNELO_SMTP_PASS")
# Med Resend måste domänen vara verifierad. onboarding@resend.dev går att använda
# utan, men når bara den som äger Resend-kontot.
MAIL_FROM = (os.environ.get("TUNNELO_MAIL_FROM") or os.environ.get("TUNNELO_SMTP_FROM")
             or SMTP_USER or "Tunnelo <onboarding@resend.dev>")


def aktiv_resend_key():
    return las_konfig().get("resend_key") or RESEND_KEY


def aktiv_smtp():
    k = las_konfig()
    return {
        "host": k.get("smtp_host") or SMTP_HOST,
        "port": int(k.get("smtp_port") or SMTP_PORT),
        "user": k.get("smtp_user") or SMTP_USER,
        "pass": k.get("smtp_pass") or SMTP_PASS,
    }


def aktiv_mail_from():
    return las_konfig().get("mail_from") or MAIL_FROM


def epost_konfigurerad():
    return bool(aktiv_resend_key() or aktiv_smtp()["host"])


def maila(till, amne, text):
    if aktiv_smtp()["host"]:
        skicka_smtp(till, amne, text)
    elif aktiv_resend_key():
        skicka_resend(till, amne, text)
    else:
        # För utveckling: länken står i loggen.
        print(f"Mejl till {till}: {amne}\n{text}\n", flush=True)


def skicka_lank_mail(epost, lank):
    """Mejla inloggningslänken, på språket som används i webbläsaren."""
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
        # Länken loggas inte: den som läser loggen ska inte kunna logga in. Går
        # mejlet inte fram finns inbjudningar, som även kräver en kod.
        app.logger.warning("tunnelo: mail misslyckades till %s: %s", epost, e)
        raise


class MailFel(Exception):
    """Mejlet gick inte att skicka. Texten är orsaken, och visas för användaren."""


def skicka_resend(till, amne, text):
    """Skicka genom https://resend.com."""
    data = json.dumps({
        "from": aktiv_mail_from(), "to": [till], "subject": amne, "text": text,
    }).encode()
    req = urllib.request.Request("https://api.resend.com/emails",
                                 data=data, method="POST")
    req.add_header("Authorization", f"Bearer {aktiv_resend_key()}")
    req.add_header("Content-Type", "application/json")
    # Pythons eget namn blockeras av Cloudflare, som står framför Resend.
    req.add_header("User-Agent", "Tunnelo/1.0")
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            r.read()
    except urllib.error.HTTPError as e:
        # Orsaken står i svaret. Vanligast är att domänen inte är verifierad, och
        # då når mejl bara den som äger Resend-kontot.
        try:
            kropp = e.read().decode("utf-8", "replace")[:500]
        except Exception:
            kropp = ""
        raise MailFel(f"Resend svarade {e.code}: {kropp or e.reason}") from e
    except urllib.error.URLError as e:
        raise MailFel(f"Nådde inte Resend: {e.reason}") from e


def skicka_smtp(till, amne, text):
    """Skicka genom en vanlig mejlserver."""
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
