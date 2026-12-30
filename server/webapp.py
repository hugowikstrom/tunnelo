"""Tunnelos webbportal: terminal, filer och skrivbord i webbläsaren, och sidorna
för nätet mellan datorerna.

Starta med `python3 webapp.py`. Portalen lyssnar bara på den egna datorn och ska
stå bakom en proxy med HTTPS. Miljövariablerna står i docs/teknik.md.

    grund.py          appen, inställningar, språk och strypning
    lager.py          det som sparas på disk
    mejl.py           utskick
    inloggning.py     vem som får komma in
    admin.py          inställningar och användare
    ssh.py            terminal och filer
    anslutningar.py   sparade anslutningar och deras läge
    nat.py            nätet mellan datorerna
    fjarr.py          datorer med Tunnelo Värd
    skarm.py          serverns eget skrivbord
    tal.py            tal till text
    central.py        gemensam inloggning med andra program, valfri
"""
import os
import sys

from flask import render_template

# Importerna registrerar varje dels adresser i appen.
import admin  # noqa: F401
import anslutningar  # noqa: F401
import central
import fjarr
import nat
import skarm  # noqa: F401
import sprak
import tal  # noqa: F401
from grund import WEBPORT, app, bas_url, sprak_nu
from inloggning import ar_admin, inloggad
from lager import MINSTA_LOSEN, satt_install_losen
from ssh import tjanstkonto


@app.context_processor
def till_mallarna():
    """Det alla mallar når: språket, och vilka delar som är installerade."""
    lang = sprak_nu()
    return {
        "t": lambda nyckel: sprak.t(nyckel, lang),
        "lang": lang,
        "sprak_lista": sprak.SPRAK,
        "fjarr_pa": fjarr.rela_nyckel() is not None,
        "nat_pa": nat.nyckel() is not None,
        "central_pa": bool(central.KONTON),
        "skarm_pa": os.environ.get("TUNNELO_SKARM") != "nej",
    }


@app.route("/")
def home():
    """Startsidan: anslutningarna, eller en presentation för den som inte är inloggad."""
    if not inloggad():
        return render_template("start.html", filer=nat.filer(), server=bas_url())
    return render_template("home.html", is_admin=ar_admin(), konto=tjanstkonto())


@app.route("/om")
def om_sida():
    """Hur säkerheten fungerar."""
    return render_template("om.html")


@app.route("/hjalp")
def hjalp_sida():
    """Terminallägen (SSH, tmux och screen) och de viktigaste kommandona."""
    return render_template("hjalp.html")


def byt_losenord():
    """Läs ett nytt adminlösenord från standard in, så att det inte syns i processlistan."""
    losen = sys.stdin.readline().rstrip("\n")
    if len(losen) < MINSTA_LOSEN:
        sys.exit(f"minst {MINSTA_LOSEN} tecken / at least {MINSTA_LOSEN} characters")
    satt_install_losen(losen)


if __name__ == "__main__":
    if sys.argv[1:] == ["--losenord"]:
        byt_losenord()
    else:
        print(f"Tunnelo-portal på http://127.0.0.1:{WEBPORT}", flush=True)
        app.run(host=os.environ.get("TUNNELO_BIND", "127.0.0.1"), port=WEBPORT, threaded=True)
