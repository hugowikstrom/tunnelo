"""Portalens sidor för nätet mellan datorerna. tunnelo-nat är en attrapp."""
import importlib.util
import json
import os
import shutil
import sys
import tempfile
import threading
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

HAR = Path(__file__).parent
KOD = "BCDF-2345"


class Attrapp(BaseHTTPRequestHandler):
    anrop = []

    def svara(self):
        u = urllib.parse.urlsplit(self.path)
        data = u.query or self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
        f = dict(urllib.parse.parse_qsl(data))
        assert self.headers["Authorization"] == "Bearer " + "n" * 40
        self.anrop.append((self.command, u.path, f))
        svar = {"/enheter": [{"id": 1, "namn": "bo", "konto": f["konto"]}], "/nyckel": {"nyckel": "tn-x"},
                "/vantar": {"namn": "<b>bo</b>", "os": "linux", "ip": "203.0.113.9", "kod": KOD},
                "/godkann": {"namn": "bo", "ip": "10.213.1.2"}}.get(u.path, {"ok": True})
        kod = 404 if f.get("kod", KOD) != KOD or f.get("id") == "99" else 200
        self.send_response(kod)
        self.end_headers()
        self.wfile.write(json.dumps(svar if kod == 200 else {"fel": "finns inte"}).encode())

    do_GET = do_POST = svara

    def log_message(self, *a):
        pass


class NatTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        rot = Path(cls.tmp.name)
        for f in ("webapp.py", "central.py", "sprak.py", "nat.py"):
            shutil.copy(HAR / f, rot / f)
        shutil.copytree(HAR / "templates", rot / "templates")
        (rot / "static/nat").mkdir(parents=True)
        (rot / "static/nat/filer.json").write_text('{"version": "9", "windows": {"namn": "t.exe", "sha256": "x"}}')
        (rot / "static/nat/install.sh").write_text("#!/bin/sh\n")
        (rot / "nat.key").write_text("n" * 40)
        cls.srv = HTTPServer(("127.0.0.1", 0), Attrapp)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()
        sys.path.insert(0, str(rot))
        sys.modules.pop("nat", None)
        spec = importlib.util.spec_from_file_location("webapp_nat", rot / "webapp.py")
        cls.w = importlib.util.module_from_spec(spec)
        sys.modules["webapp_nat"] = cls.w
        spec.loader.exec_module(cls.w)
        cls.w.nat.URL = f"http://127.0.0.1:{cls.srv.server_port}"
        cls.w.app.config["SESSION_COOKIE_SECURE"] = False
        cls.w.spara_anvandare({e: {"epost": e, "admin": a} for e, a in (("a@x.se", True), ("b@x.se", False), ("c@x.se", False))})

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()
        sys.path.remove(cls.tmp.name)
        sys.modules.pop("nat", None)
        cls.tmp.cleanup()

    def setUp(self):
        Attrapp.anrop.clear()

    def klient(self, epost=None):
        k = self.w.app.test_client()
        k.environ_base["HTTP_ACCEPT_LANGUAGE"] = "sv"
        if epost:
            with k.session_transaction() as s:
                s.update(inloggad=True, epost=epost, admin=epost == "a@x.se")
        return k

    def test_startsidan(self):
        s = self.klient().get("/")
        self.assertIn("/install.sh | sh", s.text)
        self.assertNotIn("/nat/enheter", s.text)
        self.assertIn("Mina datorer", self.klient("b@x.se").get("/").text)
        k = self.klient()
        k.get("/sprak/en")
        self.assertIn("Your computers on the same network", k.get("/").text)
        self.assertEqual(self.klient().get("/install.sh").status_code, 200)

    def test_utloggad_kommer_inte_at_nagot(self):
        k = self.klient()
        self.assertEqual(k.get("/nat").status_code, 302)
        for v in ("nyckel", "byt", "bort"):
            self.assertIn(k.post(f"/nat/{v}", json={"id": 1}).status_code, (302, 403))
        self.assertIn(k.get("/nat/enheter").status_code, (302, 403))
        self.assertIn("/login", k.post(f"/nat/anslut/{KOD}").location)
        self.assertEqual(Attrapp.anrop, [])

    def test_kontot_kommer_ur_sessionen(self):
        k = self.klient("b@x.se")
        self.assertEqual(k.get("/nat/enheter?konto=a@x.se").json["enheter"][0]["konto"], "b@x.se")
        k.post("/nat/bort", json={"id": 1, "konto": "a@x.se"})
        self.assertEqual(Attrapp.anrop[-1], ("POST", "/bort", {"konto": "b@x.se", "id": "1"}))
        self.assertEqual(k.post("/nat/bort", json={"id": 99}).status_code, 404)

    def test_borttaget_konto(self):
        self.assertEqual(self.klient("borta@x.se").get("/nat/enheter").status_code, 302)
        self.klient("a@x.se").post("/users/delete", data={"epost": "c@x.se"})
        self.assertIn(("POST", "/bort-konto", {"konto": "c@x.se"}), Attrapp.anrop)

    def test_godkann(self):
        k = self.klient("b@x.se")
        s = k.get(f"/nat/anslut/{KOD}")
        self.assertIn("&lt;b&gt;bo", s.text)
        self.assertFalse([a for a in Attrapp.anrop if a[0] == "POST"], "ett besök får inte godkänna")
        self.assertIn("bo.tunnelo", k.post(f"/nat/anslut/{KOD.lower()}").text)
        self.assertEqual(k.get("/nat/anslut/GGGG-GGGG").status_code, 404)
        self.assertEqual(k.get("/nat/anslut/x").status_code, 302)

    def test_godkann_efter_inloggning(self):
        k = self.klient()
        k.get(f"/nat/anslut/{KOD}")
        with k.session_transaction() as s:
            s["pending_epost"] = "b@x.se"
        self.w.PENDING["b@x.se"] = {"token": "t", "utgang": 9e12}
        self.assertTrue(k.get("/magic/t").location.endswith(f"/nat/anslut/{KOD}"))

    def test_nar_natet_ar_nere(self):
        fore, self.w.nat.URL = self.w.nat.URL, "http://127.0.0.1:1"
        try:
            k = self.klient("b@x.se")
            self.assertEqual(k.get("/nat/enheter").status_code, 503)
            self.assertEqual(k.get(f"/nat/anslut/{KOD}").status_code, 503)
            self.assertEqual(k.get("/").status_code, 200)
            a = self.klient("a@x.se")
            self.assertEqual(a.post("/users/delete", data={"epost": "b@x.se"}).status_code, 503)
            self.assertIn("b@x.se", self.w.las_anvandare())
        finally:
            self.w.nat.URL = fore


if __name__ == "__main__":
    unittest.main()
