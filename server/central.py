"""Gemensam inloggning med andra program på samma server. Av om inget är inställt.

TUNNELO_CENTRAL="namn=mejladress,…" säger vilket konto här en användare där
motsvarar. Modulen `webbauth` måste då gå att importera (PYTHONPATH) och ha
COOKIE, user_for(token), flask_user() och flask_logout().
"""
import os

KONTON = {n.strip(): e.strip() for n, _, e in
          (p.partition("=") for p in os.environ.get("TUNNELO_CENTRAL", "").split(",")) if e.strip()}
if KONTON:
    import webbauth


def _konto(anvandare):
    return KONTON.get((anvandare or {}).get("username"))


def epost(request):
    """Mejladressen för den som är inloggad där, eller None."""
    return _konto(webbauth.flask_user()) if KONTON else None


def kaka(request):
    return request.cookies.get(webbauth.COOKIE, "") if KONTON else ""


def epost_for(token):
    """Som epost(), men frågar på nytt. För websocketar, som lever länge."""
    return _konto(webbauth.user_for(token)) if KONTON else None


def logga_ut(request):
    if KONTON:
        webbauth.flask_logout()
