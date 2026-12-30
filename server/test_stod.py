"""Startar portalen ur en kopia i en tillfällig katalog, så att proven aldrig rör
riktiga användare, nycklar eller anslutningar.
"""
import importlib
import os
import shutil
import sys
from pathlib import Path
from unittest.mock import patch

HAR = Path(__file__).parent


class Portal:
    """Portalens alla delar som en. Ett namn som byts ut byts överallt där det används."""

    def __init__(self, delar):
        self.__dict__["_delar"] = delar

    def __getattr__(self, namn):
        for del_ in self._delar.values():
            if namn in vars(del_):
                return vars(del_)[namn]
        raise AttributeError(namn)

    def __setattr__(self, namn, varde):
        traffar = [d for d in self._delar.values() if namn in vars(d)]
        if not traffar:
            raise AttributeError(namn)
        for d in traffar:
            setattr(d, namn, varde)


def kopiera(rot):
    """Lägg portalens kod, utan proven och utan sparade data, i rot."""
    for f in HAR.glob("*.py"):
        if not f.name.startswith("test_"):
            shutil.copy(f, rot)
    shutil.copytree(HAR / "templates", Path(rot, "templates"))


def ladda(rot, **miljo):
    """Importera kopian i rot, med de miljövariablerna och inga andra TUNNELO_-variabler."""
    namn = [f.stem for f in Path(rot).glob("*.py")]
    ren = {k: v for k, v in os.environ.items() if not k.startswith("TUNNELO_")}
    for n in namn:
        sys.modules.pop(n, None)
    sys.path.insert(0, str(rot))
    try:
        with patch.dict(os.environ, {**ren, "TUNNELO_OSAKER_KAKA": "1", **miljo}, clear=True):
            importlib.invalidate_caches()
            importlib.import_module("webapp")
        return Portal({n: sys.modules[n] for n in namn})
    finally:
        sys.path.remove(str(rot))
        for n in namn:
            sys.modules.pop(n, None)
