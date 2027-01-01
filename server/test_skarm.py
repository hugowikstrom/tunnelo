"""Behörighet, engångstoken och brygga för skrivbordet.

Kör den riktiga appen ur en kopia i en tillfällig katalog, så att användare,
nycklar och sparade anslutningar aldrig rörs. Agenten är en attrapp.
"""
import base64
import hashlib
import hmac
import json
import os
import re
import shutil
import socket
import struct
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

import test_stod


class SkarmTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        rot = Path(cls.tmp.name)
        test_stod.kopiera(rot)
        shutil.copytree(test_stod.HAR / "static", rot / "static")
        cls.sokvag = str(rot / "agent.sock")
        cls.w = test_stod.ladda(rot, TUNNELO_SKARM_SOCKET=cls.sokvag)
        cls.w.spara_anvandare({"a@x.se": {"epost": "a@x.se", "admin": True},
                               "b@x.se": {"epost": "b@x.se", "admin": False}})
        cls.agent = socket.socket(socket.AF_UNIX)
        cls.agent.bind(cls.sokvag)
        cls.agent.listen()
        from werkzeug.serving import make_server
        cls.srv = make_server("127.0.0.1", 0, cls.w.app, threaded=True)
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.agent.close()
        cls.tmp.cleanup()

    def test_statistik(self):
        self.assertEqual(self.klient("b@x.se").get("/skarm/statistik/data").status_code, 403)
        self.assertEqual(self.klient("b@x.se").get("/skarm/statistik").status_code, 302)
        a = self.klient("a@x.se", True)
        self.assertEqual(a.get("/skarm/statistik").status_code, 200)
        kat = Path(self.tmp.name) / "statistik"
        kat.mkdir()
        self.w.SKARM_STATISTIK = str(kat)
        tom = a.get("/skarm/statistik/data").json
        self.assertEqual((tom["delar"], tom["nu"], tom["allt"]["sek"]), ([], None, 0))
        nu = int(time.time())

        def rad(t, **mer):
            r = {"t": t, "start": 1, "matt": [100, 50], "kbit": 5000, "lina": 9000, "minne": [1, 2, 3, 4],
                 **dict.fromkeys(self.w._SKARM_SUMMOR, 1), "rutor": [1, 0, 0, 0, 2], "tider": {}, **mer}
            if t % 2:   # så såg raderna ut före version 8
                del r["film"]
            else:
                r.update(foto=[2, 9], behov=[1, 0, 0, 0, 0, 3])
            return json.dumps(r, separators=(",", ":")) + "\n"
        with open(kat / f"dygn-{nu // 86400}.jsonl", "a") as f:
            f.write(rad(nu - 100, tider={"nat": {"8": 9, "20": 1}}) + rad(nu - 99, video_byte=500, tider={"nat": {"8": 10}}))
            f.write("{\"t\":" + str(nu - 98) + ",\"avhug")
        with open(kat / f"dygn-{(nu - 3 * 86400) // 86400}.jsonl", "a") as f:
            f.write(rad(nu - 3 * 86400))
        d = a.get("/skarm/statistik/data?minuter=5").json
        self.assertEqual((d["allt"]["sek"], d["allt"]["video_byte"], d["allt"]["rutor"]), (2, 501, [2, 0, 0, 0, 4]))
        self.assertEqual((d["allt"]["foto"], d["allt"]["behov"], d["allt"]["film"]), ([2, 9], [1, 0, 0, 0, 0, 3], 1))
        self.assertEqual(d["allt"]["tider"]["nat"], [1.0, 1.0, 20])
        self.assertEqual(sum(x["sek"] for x in d["delar"]), 2)
        v = a.get("/skarm/statistik/data?minuter=10080").json
        self.assertEqual(v["allt"]["sek"], 3)
        self.assertEqual(v["allt"]["tider"]["nat"], [1.0, 1.0, 20])
        # Den avhuggna raden blir klar, och bara det nya läses.
        with open(kat / f"dygn-{nu // 86400}.jsonl", "a") as f:
            f.write("\n" + rad(nu - 97, video_byte=7))
        for _ in range(2):
            v = a.get("/skarm/statistik/data?minuter=10080").json
            self.assertEqual((v["allt"]["sek"], v["allt"]["video_byte"]), (4, 509))
        self.assertEqual(a.get("/skarm/statistik/data?minuter=x").status_code, 200)

    def klient(self, epost=None, admin=False):
        c = self.w.app.test_client()
        c.environ_base["HTTP_ACCEPT_LANGUAGE"] = "sv"
        if epost:
            with c.session_transaction() as s:
                s.update(inloggad=True, epost=epost, admin=admin)
        return c

    def ws(self, c, token):
        from simple_websocket import Client
        kaka = c.get_cookie("session")
        return Client(f"ws://127.0.0.1:{self.srv.port}/skarm/ws?token={token}",
                      headers={"Cookie": f"session={kaka.value}"})

    def nekas(self, ws):
        from simple_websocket import ConnectionClosed
        with self.assertRaises(ConnectionClosed):
            for _ in range(3):
                self.assertIsNone(ws.receive(timeout=2))

    def test_bara_admin_far_token_och_sida(self):
        self.assertIn(self.klient().post("/skarm/prepare").status_code, (302, 403))
        self.assertEqual(self.klient("b@x.se").post("/skarm/prepare").status_code, 403)
        self.assertEqual(self.klient("b@x.se").get("/skarm/session").status_code, 302)
        a = self.klient("a@x.se", True)
        self.assertTrue(a.post("/skarm/prepare").json["token"])
        self.assertIn(b"skarm.js", a.get("/skarm/session").data)

    def test_token_galler_en_gang_for_ratt_person_och_forfaller(self):
        ta, p = self.w._skarm_ta_token, self.w._skarm_pending
        p["t"] = {"tid": time.time(), "epost": "a@x.se"}
        self.assertTrue(ta("t", "a@x.se"))
        self.assertFalse(ta("t", "a@x.se"))
        p["t"] = {"tid": time.time(), "epost": "a@x.se"}
        self.assertFalse(ta("t", "b@x.se"))
        p["t"] = {"tid": time.time() - 61, "epost": "a@x.se"}
        self.assertFalse(ta("t", "a@x.se"))
        self.assertFalse(ta("", None))

    def test_websocket_nekas_utan_giltig_token_eller_admin(self):
        self.nekas(self.ws(self.klient("a@x.se", True), "fel"))
        self.w._skarm_pending["u"] = {"tid": time.time(), "epost": "b@x.se"}
        self.nekas(self.ws(self.klient("b@x.se"), "u"))

    def test_brygga_bevarar_meddelanden_och_stanger_agenten(self):
        a = self.klient("a@x.se", True)
        ws = self.ws(a, a.post("/skarm/prepare").json["token"])
        s, _ = self.agent.accept()
        s.settimeout(3)
        ws.send(b"\x05hej")
        self.assertEqual(s.recv(8, socket.MSG_WAITALL), struct.pack("<I", 4) + b"\x05hej")
        stor = os.urandom(3_000_000)
        s.sendall(struct.pack("<I", 2) + b"ab" + struct.pack("<I", len(stor)) + stor)
        self.assertEqual(ws.receive(timeout=3), b"ab")
        self.assertEqual(ws.receive(timeout=5), stor)
        ws.close()
        self.assertEqual(s.recv(1), b"")
        s.close()

    def test_servern_pingar_och_river_inget_nar_svaret_uteblir(self):
        """Pingen håller linan vid liv genom routrar. Den är inget dödsbud."""
        hall_vaken, sov = self.w.hall_vaken, time.sleep
        from wsproto import ConnectionType, WSConnection
        from wsproto.events import AcceptConnection, Ping, Request
        a, b = socket.socketpair()
        b.settimeout(3)
        # En öppen wsproto-anslutning på serversidan, utan nät.
        srv, kli = WSConnection(ConnectionType.SERVER), WSConnection(ConnectionType.CLIENT)
        srv.receive_data(kli.send(Request(host="x", target="/")))
        kli.receive_data(srv.send(AcceptConnection()))

        class Ws:
            connected, sock, ws = True, self.w._HelaSkrivningar(a), srv
        with mock.patch.object(hall_vaken.__globals__["time"], "sleep", lambda s: sov(0.02 if s > 1 else s)):
            hall_vaken(Ws)
            # Ingen svarar, och pingarna fortsätter ändå att komma.
            for _ in range(3):
                kli.receive_data(b.recv(64))
            self.assertGreaterEqual(sum(isinstance(e, Ping) for e in kli.events()), 3)
            self.assertTrue(Ws.connected)
            Ws.connected = False
            sov(0.1)
        b.setblocking(False)
        try:
            while b.recv(4096):
                pass
        except BlockingIOError:
            pass
        time.sleep(0.1)
        with self.assertRaises(BlockingIOError):   # slingan har slutat
            b.recv(64)
        a.close(), b.close()

    def test_samtidiga_skrivningar_flatas_inte(self):
        a, b = socket.socketpair()
        s = self.w._HelaSkrivningar(a)
        stor, liten = b"S" * 3_000_000, b"p" * 50

        def skriv(d, n):
            for _ in range(n):
                s.send(d)
        tradar = [threading.Thread(target=skriv, args=x) for x in ((stor, 5), (liten, 2000))]
        for t in tradar:
            t.start()
        allt = bytearray()
        while len(allt) < 5 * len(stor) + 2000 * len(liten):
            allt += b.recv(1 << 16)
        for t in tradar:
            t.join()
        a.close(), b.close()
        self.assertEqual(sorted({len(x) for x in re.findall(b"S+", bytes(allt))} - {k * len(stor) for k in range(6)}), [])
        self.assertEqual({len(x) % 50 for x in re.findall(b"p+", bytes(allt))}, {0})

    def test_fjarr_bara_inloggad_och_med_relat_installerat(self):
        a, v = self.klient("b@x.se"), {"id": "123456789"}
        self.w.RELA_NYCKEL_FIL = str(Path(self.tmp.name) / "rela.key")
        self.assertEqual(a.post("/fjarr/biljett", json=v).status_code, 400)
        self.assertEqual(a.get("/fjarr/session?id=123456789").status_code, 302)
        self.assertNotIn(b'value="fjarr"', a.get("/").data)
        self.assertEqual(self.klient().get("/vard").status_code, 302)
        nyckel = b"n" * 40
        Path(self.w.RELA_NYCKEL_FIL).write_bytes(nyckel + b"\n")
        try:
            self.assertIn(b'value="fjarr"', a.get("/").data)
            self.assertIn(self.klient().post("/fjarr/biljett", json=v).status_code, (302, 403))
            self.assertEqual(self.klient().get("/fjarr/session?id=123456789").status_code, 302)
            for fel in ("12345678", "123456789,1", "../../etc", "", None):
                self.assertEqual(a.post("/fjarr/biljett", json={"id": fel}).status_code, 400)
            data, sigill = a.post("/fjarr/biljett", json=v).json["biljett"].split(".")
            las = lambda x: base64.urlsafe_b64decode(x + "==")
            self.assertEqual(las(sigill), hmac.new(nyckel, data.encode(), hashlib.sha256).digest())
            b = json.loads(las(data))
            self.assertEqual((b["id"], b["epost"]), ("123456789", "b@x.se"))
            self.assertLessEqual(b["ut"], time.time() + 60)
            svar = [a.post("/fjarr/biljett", json=v).status_code for _ in range(35)]
            self.assertEqual((svar.count(200), svar.count(429)), (29, 6))
            self.assertEqual(self.klient("borttagen@x.se").post("/fjarr/biljett", json=v).status_code, 302)
            self.w.VARD_KATALOG = self.tmp.name
            self.assertIn("Ingen version", self.klient().get("/vard").text)   # öppen, men inget byggt
            f = {"namn": "x.deb", "sha256": "ab12"}
            Path(self.tmp.name, "filer.json").write_text(json.dumps({"version": "9.9", "deb": f, "fil": f}))
            self.assertIn('/static/vard/x.deb"', self.klient().get("/vard").text)
            sida = a.get("/fjarr/session?id=123456789").data
            self.assertIn(b"anslut_fjarr", sida)
            self.assertNotIn(b"anslut_fjarr", self.klient("a@x.se", True).get("/skarm/session").data)
            self.w.RELA_URL = "http://127.0.0.1:1"   # relät är nere
            a.post("/anslutningar/spara", json={"anslutning": {"klient": "fjarr", "host": "123456789", "user": "fjarr", "port": "22"}})
            lage = lambda: a.get("/anslutningar/lage").json["lage"]["fjarr@123456789:22"]["svarar"]
            self.assertIs(lage(), False)
            with mock.patch.object(self.w.fjarr, "_rela_fraga", return_value=b"{}") as f:
                self.assertIs(lage(), None)   # aldrig insläppt: relät lämnar inte ut läget
                self.assertEqual(f.call_args.kwargs, {"id": "123456789", "epost": "b@x.se"})
                f.return_value = b'{"123456789": true}'
                self.assertIs(lage(), True)
        finally:
            os.unlink(self.w.RELA_NYCKEL_FIL)

    def test_video_komprimeras_inte_av_websocketen(self):
        environ = {"PATH_INFO": "/skarm/ws", "HTTP_SEC_WEBSOCKET_EXTENSIONS": "permessage-deflate"}
        self.w.SkarmOkomprimerad(lambda e, s: None)(environ, None)
        self.assertNotIn("HTTP_SEC_WEBSOCKET_EXTENSIONS", environ)


if __name__ == "__main__":
    unittest.main()
