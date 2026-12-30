"""En nyinstallerad portal: adminlösenordet, adresserna, det lokala skalet och filernas behörighet."""
import importlib.util
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

HAR = Path(__file__).parent
LOSEN = "langt losen"
URL = "https://tunnelo.exempel.se"


class StartTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        rot = Path(self.tmp.name)
        self.data = rot / "data"
        self.data.mkdir()
        for f in ("webapp.py", "central.py", "sprak.py", "nat.py"):
            shutil.copy(HAR / f, rot / f)
        shutil.copytree(HAR / "templates", rot / "templates")
        (rot / "static/nat").mkdir(parents=True)
        (rot / "static/nat/filer.json").write_text(json.dumps(
            {"version": "9", "server": "https://annan.se", "windows": {"namn": "t.exe", "sha256": "x"}}))
        (rot / "static/nat/install.sh").write_text('#!/bin/sh\nSERVER="https://annan.se"\nmain\n')
        with patch.dict(os.environ, {"TUNNELO_DATA": str(self.data), "TUNNELO_URL": URL + "/", "TUNNELO_OSAKER_KAKA": "1"}):
            os.environ.pop("TUNNELO_KNOWN_HOSTS", None)
            sys.path.insert(0, str(rot))
            for m in ("nat", "central"):
                sys.modules.pop(m, None)
            spec = importlib.util.spec_from_file_location("webapp_start", rot / "webapp.py")
            self.w = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(self.w)
            sys.path.remove(str(rot))
            for m in ("nat", "central"):
                sys.modules.pop(m, None)
        self.w.satt_install_losen(LOSEN)   # som installationen gör
        self.k = self.w.app.test_client()

    def admin(self, **falt):
        return self.k.post("/setup", data={"epost": "a@x.se", "install_losen": LOSEN, **falt})

    def test_adminlosenordet_kravs_och_gor_webblasaren_kand(self):
        for falt in ({"install_losen": ""}, {"install_losen": "fel"}, {"install_losen": "ö"}):
            self.assertEqual(self.admin(**falt).status_code, 200)
            self.assertFalse(self.w.finns_admin())
        self.assertEqual(self.admin().status_code, 302)
        self.assertTrue(self.w.finns_admin())
        self.assertEqual(len(self.w.las_trusted()), 1)
        with self.k.session_transaction() as s:
            s.clear()
        self.assertEqual(self.k.get("/users").status_code, 200)      # känd webbläsare
        ny = self.w.app.test_client()
        self.assertEqual(ny.get("/users").status_code, 302)
        ny.post("/login", data={"install_losen": "fel"})
        self.assertEqual(ny.get("/users").status_code, 302)
        ny.post("/login", data={"install_losen": LOSEN})
        self.assertEqual(ny.get("/users").status_code, 200)
        self.assertEqual(len(self.w.las_trusted()), 2)

    def test_utan_losenord_fran_installationen_valjs_det_pa_sidan(self):
        self.w.satt_install_losen(None)
        self.assertEqual(self.admin(install_losen="kort").status_code, 200)
        self.assertFalse(self.w.finns_admin())
        self.assertEqual(self.admin().status_code, 302)
        self.assertTrue(self.w.kolla_install_losen(LOSEN))

    def test_allt_sparas_i_datakatalogen_och_bara_for_tjansten(self):
        self.admin()
        for f in ("users", "konfig", "trusted"):
            self.assertEqual(stat.S_IMODE((self.data / f"{f}.json").stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((self.data / "secret.key").stat().st_mode), 0o600)
        self.assertFalse(list(Path(self.tmp.name).glob("*.json")))

    def test_installationslosenordet(self):
        self.w.satt_install_losen("rätt")
        self.assertTrue(self.w.las_konfig()["install_losen_hash"].startswith("scrypt:"))
        self.assertTrue(self.w.kolla_install_losen("rätt"))
        self.assertFalse(self.w.kolla_install_losen("fel"))
        import hashlib
        self.w.spara_konfig({"install_losen_hash": hashlib.sha256(b"gammalt").hexdigest()})
        self.assertTrue(self.w.kolla_install_losen("gammalt"))
        self.assertFalse(self.w.kolla_install_losen("fel"))

    def test_lanken_i_mejlet_foljer_inte_host_rubriken(self):
        skickat = []
        self.w.maila = lambda *a: skickat.append(a)
        self.w.spara_anvandare({"a@x.se": {"epost": "a@x.se", "admin": True}})
        self.k.post("/login", data={"epost": "a@x.se"}, headers={"Host": "elak.se"})
        self.assertIn(URL + "/magic/", skickat[0][2])
        self.assertNotIn("elak.se", skickat[0][2])

    def test_installationen_pekar_pa_den_har_servern(self):
        self.w.spara_anvandare({"a@x.se": {"epost": "a@x.se", "admin": True}})
        r = self.k.get("/install.sh", headers={"Host": "elak.se"})
        self.assertIn(f'SERVER="{URL}"', r.text)
        self.assertNotIn("annan.se", r.text)
        self.assertIn(f"installera --server {URL}", self.k.get("/").text)

    def test_lokalt_skal_bara_for_admin(self):
        forsok = []

        def ssh(*a, **k):
            forsok.append(k["lokal_nyckel"])
            raise OSError("nej")
        self.w.oppna_ssh = ssh
        for admin, vantat in ((False, [False]), (True, [True])):
            forsok.clear()
            with self.w.app.test_request_context("/"):
                self.w.session["admin"] = admin
                with self.assertRaises(OSError):
                    self.w.anslut_ssh({"host": "localhost", "user": "x", "lokal_nyckel": True})
            self.assertEqual(forsok, vantat)

    def test_utan_talmodell(self):
        self.admin()
        self.assertEqual(self.k.get("/stt/val").json, {"modeller": []})
        self.assertEqual(self.k.post("/stt").status_code, 404)

    def test_spraket_foljer_webblasaren(self):
        for rubrik, ord in (("sv-SE,sv;q=0.9", "Adminlösenord"), ("de,en;q=0.5", "Admin password"), ("", "Admin password")):
            self.assertIn(ord, self.w.app.test_client().get("/setup", headers={"Accept-Language": rubrik}).text)


if __name__ == "__main__":
    unittest.main()
