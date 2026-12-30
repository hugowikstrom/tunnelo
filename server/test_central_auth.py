"""Gemensam inloggning med andra program (central.py). Modulen webbauth är en attrapp."""
import sys
import tempfile
import unittest
from pathlib import Path
from types import ModuleType, SimpleNamespace
from unittest.mock import Mock, patch

from flask import abort, request

import test_stod

webbauth = ModuleType("webbauth")
webbauth.COOKIE = "ais_session"
webbauth.user_for = webbauth.revoke = lambda token: None


def _fraga(namn):
    try:
        return getattr(webbauth, namn)(request.cookies.get(webbauth.COOKIE, ""))
    except (OSError, RuntimeError):
        abort(503)


webbauth.flask_user = lambda: _fraga("user_for")
webbauth.flask_logout = lambda: _fraga("revoke")

CHEF, ANNAN = "chef@example.test", "annan@example.test"


def inloggad_som(namn):
    return patch.object(webbauth, "user_for", return_value=namn and {"username": namn})


class CentralAuthTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        test_stod.kopiera(Path(self.tmp.name))
        with patch.dict(sys.modules, webbauth=webbauth):
            self.w = test_stod.ladda(self.tmp.name, TUNNELO_CENTRAL=f"chefen={CHEF}")
        self.konton({CHEF: True, ANNAN: False})
        self.k = self.w.app.test_client()
        self.k.set_cookie("ais_session", "synthetic-token")

    def konton(self, d):
        self.w.spara_anvandare({e: {"epost": e, "admin": a} for e, a in d.items()})

    def session(self):
        with self.k.session_transaction() as s:
            return dict(s)

    def egen_inloggning(self, epost, admin):
        with self.k.session_transaction() as s:
            s.update(inloggad=True, epost=epost, admin=admin)

    def test_provas_vid_varje_anrop_och_gor_inte_webblasaren_kand(self):
        with inloggad_som("chefen"):
            svar = self.k.get("/users")
        self.assertEqual(svar.status_code, 200)
        self.assertFalse([v for v in svar.headers.getlist("Set-Cookie") if "tunnelo_device" in v])
        self.assertEqual(self.session()["epost"], CHEF)
        # Även en känd webbläsare stängs ute när inloggningen återkallas.
        self.k.set_cookie("tunnelo_device", self.w.betro_enhet(CHEF))
        with inloggad_som(None):
            self.assertEqual(self.k.get("/users").status_code, 302)
        self.assertNotIn("inloggad", self.session())
        self.assertNotIn("epost", self.session())

    def test_annat_namn_eller_konto_som_saknas(self):
        with inloggad_som("okand"):
            self.assertEqual(self.k.get("/terminal").status_code, 302)
        self.konton({ANNAN: True})
        with inloggad_som("chefen"):
            self.assertEqual(self.k.get("/terminal").status_code, 302)

    def test_egen_inloggning_fragar_inte(self):
        self.egen_inloggning(ANNAN, False)
        with patch.object(webbauth, "user_for", side_effect=AssertionError("ska inte frågas")):
            self.assertEqual(self.k.get("/terminal").status_code, 200)
        self.assertNotIn("ais_central", self.session())

    def test_andrad_roll_och_borttaget_konto_galler_direkt(self):
        self.egen_inloggning(ANNAN, True)
        with inloggad_som(None):
            self.k.get("/terminal")
            self.assertFalse(self.session()["admin"])
            self.konton({CHEF: True})
            self.assertEqual(self.k.get("/terminal").status_code, 302)

    def test_stangt_nar_tjansten_inte_svarar(self):
        with patch.object(webbauth, "user_for", side_effect=RuntimeError("nere")):
            self.assertEqual(self.k.get("/terminal").status_code, 503)

    def test_utloggning_aterkallar(self):
        with inloggad_som("chefen"), patch.object(webbauth, "revoke") as revoke:
            self.assertEqual(self.k.get("/logout").status_code, 302)
            revoke.assert_called_once_with("synthetic-token")
        self.assertNotIn("inloggad", self.session())

    def test_websocket_stangs_vid_aterkallelse_och_fel(self):
        for fel in (None, RuntimeError("nere")):
            ws = SimpleNamespace(connected=True, close=Mock())
            with self.w.app.test_request_context(headers={"Cookie": "ais_session=synthetic-token"}):
                self.w.session["ais_central"] = True
                with patch("threading.Thread") as trad, patch("time.sleep"), \
                        patch.object(webbauth, "user_for", return_value=None, side_effect=fel):
                    self.w.bevaka_central_socket(ws)
                    trad.call_args.kwargs["target"]()
            ws.close.assert_called_once()


if __name__ == "__main__":
    unittest.main()
