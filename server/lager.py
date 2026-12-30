"""Det som sparas på disk: användare, kända webbläsare, inbjudningar, anslutningar
och inställningar.

Allt är små JSON-filer i DATA som bara tjänsten kan läsa. Kakor, inbjudningar och
adminlösenordet sparas bara som hash.
"""
import hashlib
import hmac
import os
import secrets
import time

from grund import DATA, las_json, skriv_json

USERS_FIL = os.path.join(DATA, "users.json")
TRUSTED_FIL = os.path.join(DATA, "trusted.json")
INBJUDAN_FIL = os.path.join(DATA, "inbjudningar.json")
ANSLUTNINGAR_FIL = os.path.join(DATA, "anslutningar.json")   # kan innehålla lösenord
KONFIG_FIL = os.path.join(DATA, "konfig.json")

BETRODD_GILTIGHET = 30 * 24 * 3600   # så länge minns vi en webbläsare som inte används
INBJUDAN_GILTIGHET = 72 * 3600       # lämnas över för hand, och kan bli liggande en helg
MINSTA_LOSEN = 10                    # tecken i adminlösenordet


def hasha(token):
    """För slumpade nycklar. Lösenord går genom _scrypt()."""
    return hashlib.sha256(token.encode()).hexdigest()


# --- Användare ---------------------------------------------------------------
def las_anvandare():
    """Användarna: mejladress -> {"epost", "admin"}.

    En trasig fil är ett fel, inte en tom lista. Utan användare öppnas sidan där
    den första administratören skapas.
    """
    return {u["epost"]: u for u in las_json(USERS_FIL, [])}


def spara_anvandare(users):
    skriv_json(USERS_FIL, list(users.values()))


def finns_admin():
    return any(u.get("admin") for u in las_anvandare().values())


# --- Inställningar och adminlösenord -----------------------------------------
def las_konfig():
    return las_json(KONFIG_FIL, {})


def spara_konfig(d):
    skriv_json(KONFIG_FIL, d)


def _scrypt(losen, salt):
    return hashlib.scrypt(losen.encode(), salt=salt, n=2 ** 14, r=8, p=1, dklen=32)


def satt_install_losen(losen):
    """Byt adminlösenordet. None tar bort det."""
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
    # Äldre format. Byts när lösenordet sätts nästa gång.
    return hmac.compare_digest(hashlib.sha256(losen.encode()).hexdigest(), h)


# --- Kända webbläsare --------------------------------------------------------
def las_trusted():
    return las_json(TRUSTED_FIL, {})


def spara_trusted(d):
    skriv_json(TRUSTED_FIL, d)


def betro_enhet(epost):
    """Gör en webbläsare känd. Returnerar nyckeln som ska ligga i dess kaka."""
    token = secrets.token_urlsafe(32)
    d = las_trusted()
    d[hasha(token)] = {"epost": epost, "senast": time.time()}
    spara_trusted(d)
    return token


def trusted_epost(token):
    """Kontot som en känd webbläsare hör till, eller None.

    Tiden räknas från senaste besöket, så den som används glöms aldrig.
    """
    if not token:
        return None
    d = las_trusted()
    post = d.get(hasha(token))
    if not post:
        return None
    nu = time.time()
    if nu - post.get("senast", 0) > BETRODD_GILTIGHET:
        d.pop(hasha(token))
        spara_trusted(d)
        return None
    post["senast"] = nu
    spara_trusted(d)
    return post.get("epost")


def glom_enhet(token):
    """Webbläsaren loggade ut och ska inte släppas in av sig själv igen."""
    if not token:
        return
    d = las_trusted()
    if d.pop(hasha(token), None) is not None:
        spara_trusted(d)


# --- Inbjudningar ------------------------------------------------------------
def las_inbjudningar():
    return las_json(INBJUDAN_FIL, {})


def spara_inbjudningar(d):
    skriv_json(INBJUDAN_FIL, d)


def skapa_inbjudan(epost, av):
    """Returnerar (token, kod) i klartext. De går inte att få fram igen."""
    token = secrets.token_urlsafe(32)
    kod = f"{secrets.randbelow(1000000):06d}"
    nu = time.time()
    d = {k: v for k, v in las_inbjudningar().items() if v.get("utgang", 0) > nu}
    d[hasha(token)] = {
        "epost": epost,
        "kod": hasha(kod),
        "utgang": nu + INBJUDAN_GILTIGHET,
        "av": av,
        "forsok": 0,
    }
    spara_inbjudningar(d)
    return token, kod


def hitta_inbjudan(token):
    """(nyckel, post) för en giltig inbjudan, annars (None, None)."""
    nyckel = hasha(token)
    post = las_inbjudningar().get(nyckel)
    if not post or post.get("utgang", 0) <= time.time():
        return None, None
    return nyckel, post


def ta_bort_inbjudan(nyckel):
    """Inlöst, eller för många felgissningar."""
    d = las_inbjudningar()
    if d.pop(nyckel, None) is not None:
        spara_inbjudningar(d)


# --- Sparade anslutningar ----------------------------------------------------
def las_anslutningar_alla():
    """Alla konton: mejladress -> lista."""
    return las_json(ANSLUTNINGAR_FIL, {})


def spara_anslutningar_alla(d):
    skriv_json(ANSLUTNINGAR_FIL, d)
