"""Översikten: läge, godkännande av nya servrar och sparade anslutningar.

Kör en kopia av appen i en tillfällig katalog mot en egen liten SSH-server.
"""
import importlib.util
import json
import os
import shutil
import socket
import stat
import sys
import tempfile
import threading
import unittest
from pathlib import Path

import paramiko

HAR = Path(__file__).parent


class SshServer:
    """Tar emot anslutningar på 127.0.0.2, som inte räknas som den egna maskinen."""

    def __init__(self):
        self.nyckel = paramiko.ECDSAKey.generate()
        self.s = socket.socket()
        self.s.bind(("127.0.0.2", 0))
        self.s.listen()
        self.port = self.s.getsockname()[1]
        threading.Thread(target=self.kor, daemon=True).start()

    def kor(self):
        while True:
            try:
                c, _ = self.s.accept()
            except OSError:
                return
            t = paramiko.Transport(c)
            t.add_server_key(self.nyckel)
            try:
                t.start_server(event=threading.Event(), server=paramiko.ServerInterface())
            except paramiko.SSHException:
                pass


class AnslutningsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        rot = Path(self.tmp.name)
        for f in ("webapp.py", "central.py", "sprak.py", "nat.py"):
            shutil.copy(HAR / f, rot / f)
        shutil.copytree(HAR / "templates", rot / "templates")
        os.environ["TUNNELO_KNOWN_HOSTS"] = str(rot / "known_hosts")
        os.environ["TUNNELO_SKARM_SOCKET"] = str(rot / "ingen.sock")
        os.environ["TUNNELO_OSAKER_KAKA"] = "1"
        spec = importlib.util.spec_from_file_location("webapp_ansl", rot / "webapp.py")
        self.w = importlib.util.module_from_spec(spec)
        sys.modules["webapp_ansl"] = self.w
        spec.loader.exec_module(self.w)
        self.w.spara_anvandare({"a@x.se": {"epost": "a@x.se", "admin": True},
                                "b@x.se": {"epost": "b@x.se", "admin": False}})
        self.ssh = SshServer()

    def tearDown(self):
        self.ssh.s.close()
        os.environ.pop("TUNNELO_KNOWN_HOSTS")
        self.tmp.cleanup()

    def klient(self, epost="a@x.se"):
        c = self.w.app.test_client()
        with c.session_transaction() as s:
            s.update(inloggad=True, epost=epost, admin=epost == "a@x.se")
        return c

    def nyckel(self, c, **mer):
        return c.post("/anslutningar/vardnyckel",
                      json={"host": "127.0.0.2", "port": self.ssh.port, **mer})

    def spara(self, c, **mer):
        a = {"host": "127.0.0.2", "port": str(self.ssh.port), "user": "u", **mer}
        return c.post("/anslutningar/spara", json={"anslutning": a}).json["anslutningar"]

    def test_godkann_ny_server(self):
        c = self.klient()
        r = self.nyckel(c).json
        self.assertEqual((r["lage"], r["far"]), ("okand", True))
        self.assertFalse(os.path.exists(self.w.KNOWN_HOSTS))
        self.assertEqual(self.nyckel(c, godkann="SHA256:fel").status_code, 409)
        self.assertFalse(os.path.exists(self.w.KNOWN_HOSTS))
        self.assertEqual(self.nyckel(c, godkann=r["avtryck"]).json["lage"], "kand")
        self.assertEqual(stat.S_IMODE(os.stat(self.w.KNOWN_HOSTS).st_mode), 0o600)
        self.assertEqual(self.nyckel(c).json["lage"], "kand")
        # Paramiko, som gör den riktiga anslutningen, godtar raden.
        with self.assertRaises(paramiko.AuthenticationException):
            self.w.oppna_ssh("127.0.0.2", "u", self.ssh.port, password="fel")

    def test_andrad_nyckel_gar_inte_att_godkanna(self):
        c = self.klient()
        self.nyckel(c, godkann=self.nyckel(c).json["avtryck"])
        fore = Path(self.w.KNOWN_HOSTS).read_text()
        self.ssh.nyckel = paramiko.ECDSAKey.generate()
        r = self.nyckel(c).json
        self.assertEqual(r["lage"], "andrad")
        self.assertEqual(self.nyckel(c, godkann=r["avtryck"]).json["lage"], "andrad")
        self.assertEqual(Path(self.w.KNOWN_HOSTS).read_text(), fore)

    def test_bara_admin_godkanner(self):
        c = self.klient("b@x.se")
        r = self.nyckel(c).json
        self.assertFalse(r["far"])
        self.assertEqual(self.nyckel(c, godkann=r["avtryck"]).status_code, 403)
        self.assertFalse(os.path.exists(self.w.KNOWN_HOSTS))

    def test_ogiltig_adress(self):
        c = self.klient()
        for host in ("", "a b", "a\nb", "*", "a,b", "#x"):
            r = c.post("/anslutningar/vardnyckel", json={"host": host, "port": 22})
            self.assertEqual(r.status_code, 400, host)
        self.assertEqual(self.nyckel(c, port="x").status_code, 400)

    def test_utloggad_nekas(self):
        c = self.w.app.test_client()
        self.assertEqual(c.get("/anslutningar/lage").status_code, 302)
        self.assertEqual(self.nyckel(c).status_code, 302)

    def test_lage(self):
        c = self.klient()
        self.spara(c)
        with socket.socket() as s:      # en port där inget svarar
            s.bind(("127.0.0.2", 0))
            stangd = str(s.getsockname()[1])
        self.spara(c, port=stangd)
        self.spara(c, port="skräp")
        i = f"u@127.0.0.2:{self.ssh.port}"
        l = c.get("/anslutningar/lage").json["lage"]
        self.assertEqual((l[i]["svarar"], l[i]["kand"], l[i]["oppna"]), (True, False, 0))
        self.assertFalse(l[f"u@127.0.0.2:{stangd}"]["svarar"])
        self.assertFalse(l["u@127.0.0.2:skräp"]["svarar"])
        self.assertFalse(l["skrivbord"]["svarar"])
        self.nyckel(c, godkann=self.nyckel(c).json["avtryck"])
        self.w._rakna_oppen(("a@x.se", i), 1)
        l = c.get("/anslutningar/lage").json["lage"]
        self.assertEqual((l[i]["kand"], l[i]["oppna"]), (True, 1))
        # Andra ser varken mina anslutningar eller skrivbordet.
        self.assertEqual(self.klient("b@x.se").get("/anslutningar/lage").json["lage"], {})

    def test_samtidiga_sparningar_tappar_inget(self):
        def en(n):
            self.spara(self.klient(), user=f"u{n}", losen="hemligt")
        tradar = [threading.Thread(target=en, args=(n,)) for n in range(20)]
        [t.start() for t in tradar]
        [t.join() for t in tradar]
        with open(self.w.ANSLUTNINGAR_FIL) as f:
            self.assertEqual(len(json.load(f)["a@x.se"]), 20)
        self.assertEqual(stat.S_IMODE(os.stat(self.w.ANSLUTNINGAR_FIL).st_mode), 0o600)


if __name__ == "__main__":
    unittest.main()
