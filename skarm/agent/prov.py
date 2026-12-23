#!/usr/bin/env python3
"""Provar agenten direkt över socketen, utan webbläsare.

    prov.py [bredd] [höjd] [sekunder] [fördröjning i ms]

Kvitterar bilderna, rör musen och skriver ut vad som kom. Videon sparas i
prov.h264 och sista stillbilden i prov.png i aktuell katalog.
"""
import math, os, queue, socket, struct, sys, threading, time
B, H, SEK, LAGG = (int(a) for a in (sys.argv[1:] + ["1920", "1080", "4", "0"][len(sys.argv) - 1:]))
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ.get("TUNNELO_SKARM_SOCKET") or os.environ["XDG_RUNTIME_DIR"] + "/tunnelo-skarm.sock")
def skicka(b): s.sendall(struct.pack("<I", len(b)) + b)
def las(n):
    b = b""
    while len(b) < n:
        d = s.recv(n - len(b))
        if not d: raise EOFError
        b += d
    return b
bilder, stilla, ovrigt, kvitton, pong = [], [], [], queue.Queue(), []
fil = open("prov.h264", "wb")
def lasare():
    try:
        while True:
            b = las(struct.unpack("<I", las(4))[0]); nu = time.monotonic()
            if b[0] == 2:
                nr = struct.unpack("<I", b[2:6])[0]; bilder.append((nu, b[1], len(b) - 6)); fil.write(b[6:]); kvitton.put((nu + LAGG / 1000, nr))
            elif b[0] == 3: stilla.append((nu, len(b) - 5)); open("prov.png", "wb").write(b[5:])
            elif b[0] == 6: pong.append(nu)
            else: ovrigt.append((b[0], b[1:40]))
    except (EOFError, OSError): pass
def kvittera():
    while True:
        nar, nr = kvitton.get(); time.sleep(max(0, nar - time.monotonic())); skicka(b"\x03" + struct.pack("<I", nr))
t0 = time.monotonic()
skicka(struct.pack("<BBHHH", 1, 2, B, H, 100))
for f in (lasare, kvittera): threading.Thread(target=f, daemon=True).start()
while not bilder and time.monotonic() - t0 < 5: time.sleep(.005)
if not bilder: sys.exit(f"ingen bild på 5 s, fick {ovrigt}")
print(f"första bilden efter {(bilder[0][0] - t0) * 1000:.0f} ms, nyckelbild={bilder[0][1]}")
time.sleep(1); a = time.monotonic(); n = len(bilder)
while (t := time.monotonic() - a) < SEK:
    skicka(b"\x05" + struct.pack("<HH", int(B / 2 + B / 3 * math.cos(t * 3)), int(H / 2 + H / 3 * math.sin(t * 3)))); time.sleep(1 / 60)
d = [x for x in bilder[n:]]
print(f"i rörelse: {len(d) / SEK:.1f} b/s, {sum(x[2] for x in d) * 8 / SEK / 1e6:.2f} Mbit/s, {len(bilder)} bilder totalt")
time.sleep(1.8); print(f"stillbilder: {[(round(x[0] - a - SEK, 2), x[1]) for x in stilla]}, övrigt: {ovrigt}")
