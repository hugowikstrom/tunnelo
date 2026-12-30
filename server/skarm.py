"""Serverns eget skrivbord. Bara för administratören, eftersom det är tjänstens
eget konto med allt som är öppet där.

Agenten i skarm/agent fångar GNOME-skrivbordet och lyssnar på en unix-socket. Här
finns det agenten inte gör: inloggning, behörighet och websocket. Dessutom sidan
med statistik över trafiken.
"""
import json
import os
import secrets
import socket
import struct
import threading
import time

from flask import redirect, render_template, request, session, url_for

from grund import app, rakna_oppen, sock
from inloggning import ar_admin, bevaka_central_socket, inloggad


class SkarmOkomprimerad:
    """Tar bort webbläsarens erbjudande om websocketkomprimering för skrivbordet.

    simple-websocket tackar alltid ja, men bilderna är redan komprimerade. Det kostar
    bara processortid.
    """
    def __init__(self, inre):
        self.inre = inre

    def __call__(self, environ, start_response):
        if environ.get("PATH_INFO", "").endswith("/skarm/ws"):
            environ.pop("HTTP_SEC_WEBSOCKET_EXTENSIONS", None)
        return self.inre(environ, start_response)


app.wsgi_app = SkarmOkomprimerad(app.wsgi_app)

SKARM_ID = "skrivbord"   # bland anslutningarna, se anslutningar_lage()
SKARM_SOCKET = os.environ.get("TUNNELO_SKARM_SOCKET",
                              f"/run/user/{os.getuid()}/tunnelo-skarm.sock")
SKARM_TOKEN_GILTIG = 60
SKARM_MAX_RAM = 32 * 1024 * 1024   # samma tak som protokoll::MAX_MEDDELANDE
_skarm_pending = {}   # token -> {"tid": ..., "epost": ...}


def _skarm_ta_token(token, epost):
    """Förbruka en engångstoken. Den gäller en gång, i 60 s, för den som bad."""
    post = _skarm_pending.pop(token, None)
    return bool(post and time.time() - post["tid"] <= SKARM_TOKEN_GILTIG
                and post["epost"] == epost)


@app.route("/skarm/prepare", methods=["POST"])
def skarm_prepare():
    """Ge en engångstoken till websocketen.

    Kakan räcker inte där: en främmande sida kan öppna en websocket hit med
    användarens kaka, men inte läsa svaret på det här anropet.
    """
    if not (inloggad() and ar_admin()):
        return {"fel": "Skrivbordet kräver administratör."}, 403
    nu = time.time()
    for t in [k for k, v in _skarm_pending.items()
              if nu - v["tid"] > SKARM_TOKEN_GILTIG]:
        _skarm_pending.pop(t, None)
    token = secrets.token_urlsafe(24)
    _skarm_pending[token] = {"tid": nu, "epost": session.get("epost")}
    return {"token": token}


@app.route("/skarm/session")
def skarm_session():
    """Sidan som visar skrivbordet."""
    if not ar_admin():
        return redirect(url_for("home"))
    return render_template("skarm_session.html")


# Agenten skriver en rad i sekunden med mätvärden, en fil per dygn (UTC). Den
# räknar bara trafik, aldrig vad som visades. Se skarm/agent/src/statistik.rs.
SKARM_STATISTIK = os.environ.get("TUNNELO_SKARM_STATISTIK",
                                 os.path.expanduser("~/.local/state/tunnelo-skarm"))
SKARM_STAPLAR = 120
_SKARM_SUMMOR = ("fangade", "hoppade", "nya", "ra", "video", "video_byte", "nycklar",
                 "rutmedd", "rut_byte", "rut_upp", "glomda", "film")
_SKARM_LISTOR = {"rutor": 5, "foto": 2, "behov": 6}
_SKARM_NU = ("t", "start", "matt", "kbit", "lina", "minne", "bild")


def _skarm_rader(fran, till):
    """Mätraderna i tidsordning. Tiden står först, så gamla rader hoppas över
    utan att tolkas."""
    for dygn in range(fran // 86400, till // 86400 + 1):
        try:
            with open(os.path.join(SKARM_STATISTIK, f"dygn-{dygn}.jsonl")) as f:
                for rad in f:
                    try:
                        if fran <= int(rad[5:15]) < till:
                            yield json.loads(rad)
                    except ValueError:
                        continue   # avhuggen vid ett strömavbrott
        except OSError:
            continue


def _skarm_tom():
    return {"sek": 0, "tider": {}, **dict.fromkeys(_SKARM_SUMMOR, 0),
            **{k: [0] * n for k, n in _SKARM_LISTOR.items()}}


def _skarm_lagg(d, r):
    """Lägg en rad, eller en redan hopslagen minut, till summan."""
    d["sek"] += r.get("sek", 1)
    for n in _SKARM_SUMMOR:
        d[n] += r.get(n, 0)   # äldre rader saknar det som tillkommit
    for n in _SKARM_LISTOR:
        d[n] = [a + b for a, b in zip(d[n], r.get(n, [0] * len(d[n])))]
    for namn, fack in r["tider"].items():
        h = d["tider"].setdefault(namn, {})
        for f, n in fack.items():
            h[int(f)] = h.get(int(f), 0) + n


_skarm_dygn = {}   # dygn -> {"last": byte, "minuter": {t: summa}}
_skarm_dygn_las = threading.Lock()


def _skarm_minuter(fran, till):
    """Som _skarm_rader, men en summa per minut. Det som en gång lästs minns vi:
    flera dygn tar sekunder att tolka, i samma process som skickar bilden."""
    with _skarm_dygn_las:
        nu = int(time.time()) // 86400
        for dygn in [d for d in _skarm_dygn if d < nu - 8]:
            del _skarm_dygn[dygn]
        for dygn in range(fran // 86400, till // 86400 + 1):
            d = _skarm_dygn.setdefault(dygn, {"last": 0, "minuter": {}})
            try:
                with open(os.path.join(SKARM_STATISTIK, f"dygn-{dygn}.jsonl"), "rb") as f:
                    f.seek(d["last"])
                    for nr, rad in enumerate(f):
                        if not rad.endswith(b"\n"):
                            break   # skrivs just nu
                        d["last"] += len(rad)
                        if nr % 200 == 199:
                            time.sleep(.001)   # släpp fram bildtrådarna
                        try:
                            r = json.loads(rad)
                        except ValueError:
                            continue
                        m = d["minuter"].setdefault(r["t"] // 60 * 60, _skarm_tom())
                        _skarm_lagg(m, r)
                        m.update((k, r.get(k)) for k in _SKARM_NU if k != "t")
            except OSError:
                pass
        return [{**m, "t": t} for dygn in range(fran // 86400, till // 86400 + 1)
                for t, m in _skarm_dygn[dygn]["minuter"].items() if fran <= t < till]


def _skarm_percentil(fack, andel):
    """Facken växer med en fjärdedels oktav från 0,25 ms."""
    kvar = sum(fack.values()) * andel
    for f in sorted(fack):
        kvar -= fack[f]
        if kvar <= 0:
            return round(0.25 * 2 ** (f / 4), 1)
    return None


def skarm_sammanstall(rader, fran, till):
    """Slå ihop sekunderna till högst SKARM_STAPLAR lika långa steg."""
    steg = max(1, -(-(till - fran) // SKARM_STAPLAR))

    delar, allt, sist = {}, _skarm_tom(), None
    for r in rader:
        _skarm_lagg(delar.setdefault((r["t"] - fran) // steg, _skarm_tom()), r)
        _skarm_lagg(allt, r)
        sist = r
    for d in (*delar.values(), allt):
        d["tider"] = {n: [_skarm_percentil(h, .5), _skarm_percentil(h, .95), sum(h.values())]
                      for n, h in d["tider"].items()}
    return {"fran": fran, "till": till, "steg": steg, "allt": allt,
            "nu": sist and {k: sist.get(k) for k in _SKARM_NU},
            "delar": [{"t": fran + i * steg, **delar[i]} for i in sorted(delar)]}


@app.route("/skarm/statistik")
def skarm_statistik():
    if not ar_admin():
        return redirect(url_for("home"))
    return render_template("skarm_statistik.html")


@app.route("/skarm/statistik/data")
def skarm_statistik_data():
    if not (inloggad() and ar_admin()):
        return {"fel": "Statistiken kräver administratör."}, 403
    try:
        minuter = min(max(int(request.args.get("minuter", 5)), 1), 7 * 1440)
    except ValueError:
        minuter = 5
    till = int(time.time()) + 1
    # Jämna steg, annars hoppar staplarna mellan två uppdateringar.
    steg = max(1, -(-minuter * 60 // SKARM_STAPLAR))
    till = -(-till // steg) * steg
    fran = till - minuter * 60
    las = _skarm_rader if steg < 60 else _skarm_minuter
    return skarm_sammanstall(las(fran, till), fran, till)


class _HelaSkrivningar:
    """Socketen under en websocket, med ett lås runt varje skrivning.

    simple-websocket skriver från två trådar: vår, och dess egen som svarar på
    ping. Är linan full delar kärnan upp en stor skrivning, och den andra
    trådens byte kan då hamna mitt i en bild."""
    def __init__(self, inre):
        self._inre, self._las = inre, threading.Lock()

    def send(self, data):
        with self._las:
            self._inre.sendall(data)
        return len(data)

    def __getattr__(self, namn):
        return getattr(self._inre, namn)


@sock.route("/skarm/ws")
def skarm_ws(ws):
    """Brygga: webbläsaren ↔ agenten. En websocketram motsvarar ett
    längdprefixat meddelande på socketen. Innehållet tolkas inte här."""
    if not (inloggad() and ar_admin()):
        return
    if not _skarm_ta_token(request.args.get("token", ""), session.get("epost")):
        return
    ws.sock = _HelaSkrivningar(ws.sock)
    bevaka_central_socket(ws)
    # Utan detta väntar kärnan på att fylla paket, och en musrörelse eller en
    # liten bild kan bli liggande i tiotals millisekunder.
    try:
        ws.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    except (AttributeError, OSError):
        pass
    agent = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        agent.connect(SKARM_SOCKET)
    except OSError as e:
        app.logger.warning("tunnelo: skarm-agenten svarar inte: %s", e)
        ws.send("Skrivbordstjänsten svarar inte.")
        return

    def fran_agent():
        try:
            with agent.makefile("rb", buffering=1 << 20) as f:
                while True:
                    huvud = f.read(4)
                    if len(huvud) < 4:
                        break
                    n = struct.unpack("<I", huvud)[0]
                    if n > SKARM_MAX_RAM:
                        break
                    data = f.read(n)
                    if len(data) < n:
                        break
                    ws.send(data)
        except Exception:
            pass
        try:
            ws.close()
        except Exception:
            pass

    threading.Thread(target=fran_agent, daemon=True).start()
    oppen = (session.get("epost", ""), SKARM_ID)
    rakna_oppen(oppen, 1)
    try:
        while True:
            msg = ws.receive()
            if msg is None:
                break
            if isinstance(msg, bytes):
                agent.sendall(struct.pack("<I", len(msg)) + msg)
    except Exception:
        pass
    finally:
        rakna_oppen(oppen, -1)
        try:
            agent.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        agent.close()
