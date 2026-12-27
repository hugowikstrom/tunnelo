> Portal för fjärråtkomst: SSH-terminal, tmux, filer och hela skrivbordet i
> webbläsaren. Drift på aix-pro: `aiserver-tunnelo` på 127.0.0.1:8090 bakom Caddy.
>
> VPN- och WireGuard-avsnitten längre ner beskriver en tidigare arkitektur.

## Anslutningarna (startsidan)

Ett kort per sparad anslutning, i `server/templates/_ssh_sektion.html`. Läget kommer
från `/anslutningar/lage`: om servern svarar (kollas högst en gång i minuten, utan
inloggning), om dess nyckel är känd och hur många fönster som är öppna.

En okänd server avvisas alltid. Administratören godkänner den i webbläsaren efter att
ha jämfört fingeravtrycket (`/anslutningar/vardnyckel`), och nyckeln läggs i
`server/known_hosts`. En nyckel som *ändrats* går inte att godkänna där. Är servern
ominstallerad tas den gamla raden bort med `ssh-keygen -R värd -f server/known_hosts`
(kontrollera även `~/.ssh/known_hosts`).

## Skrivbordet (`skarm/`)

```
GNOME utan skärm → Mutter ScreenCast → H.264 i GPU:n → tunnelo-skarm
  → unix-socket → webapp.py (/skarm/ws, bara admin) → Caddy (HTTPS)
  → WASM-klient + WebCodecs → canvas
```

| Del | Uppgift |
|---|---|
| `skarm/protokoll` | Meddelandena och tangenttabellen, samma kod i båda ändar |
| `skarm/karna` | Det som är lika på alla datorer: rutminne, flödeskontroll, bildlägen och sessionen |
| `skarm/agent` | GNOME på servern: fångst, kodning, inmatning, urklipp och ljud |
| `skarm/klient` | WASM-klienten. Byggd version ligger i `server/static/skarm` |
| `skarm/systemd` | `tunnelo-skrivbord` (system) startar GNOME, `tunnelo-skarm` (användare) är agenten |

Bygg och starta om efter en ändring:

```bash
skarm/bygg.sh && systemctl --user restart tunnelo-skarm
sudo systemctl restart aiserver-tunnelo      # bara om servern eller mallarna ändrats
```

Ändras protokollet ska `VERSION` i `skarm/protokoll` höjas. Öppna flikar ber då
användaren ladda om.

Prova: `skarm/agent/prov.py` mäter agenten utan webbläsare, och
`python -m unittest test_anslutningar test_skarm test_central_auth` i `server/` kör servertesterna.

Beroenden utöver Rust: `clang` (zstd till WebAssembly), `gstreamer1.0-plugins-bad` (VA-kodaren),
`gstreamer1.0-pipewire`, `libgstreamer1.0-dev`,
`libgstreamer-plugins-base1.0-dev`, `libpipewire-0.3-dev`, `wasm-bindgen-cli` 0.2.130 och `binaryen`.

Muspekaren ritas av webbläsaren, så den följer handen utan fördröjning. Formen
läses ur en egen PipeWire-ström (`agent/src/pekare.rs`). Fungerar den inte syns
webbläsarens vanliga pil.

Allt som visas är förlustfritt, som PNG. Skärmen delas i rutor om 64 × 64 ur ett
gemensamt rutminne (`karna/src/rutor.rs`, `protokoll/src/rutor.rs`). Kända rutor
skickas som nummer, flyttat innehåll som en kopiering, och i rutor som liknar
något tidigare bara punkterna som skiljer. Räcker linan inte till blir det färre
bilder i sekunden, aldrig suddigt.

Text och ytor går genom zstd med en lång ordbok: lätt packat normalt, eftersom det kommer
fram fortast, och hårt när färgerna är minskade (smal lina, Snål, Grå). Foton hittar inget i en ordbok, så
varje punkt gissas ur grannarna och bara felet skickas, rANS-kodat efter hur
orolig omgivningen är (`protokoll/src/foto.rs`).

Undantaget är film: foton som byts fyra gånger i rad (två i Snabb, aldrig kanten på ett
fönster som flyttas) går som H.264, bara i de
rutorna. När filmen stått still i 0,2 s blir de också förlustfria (`hitta_film`).

En filmruta har med en `Yta`: den del där något rört sig. Videon ritas bara där, i
ett eget lager (`#film`) ovanpå den skarpa duken, som alltså aldrig rörs av video. Text som rullar intill eller ersätter en film lämnar
videon efter tre ändringar (`skrift`). Bithastigheten går direkt till en femtedel av den
uppmätta linan, högst 25 Mbit/s. En bild som kommer i delar visas när den är hel, eller
efter 0,35 s (`HEL_BILD`). I statistikfilen räknar `fel` kontrollsummor som inte stämt
(minnet, duken) och avkodarstopp, och `visas` är skalan bilden visas i, i promille.


### Bildlägen
Menyn *Bild* väljer mellan skarp bild och mindre trafik (`karna/src/bildlage.rs`):

| Läge | Färger | Annat |
|---|---|---|
| Auto (förval) | Alla. Under 2,5 Mbit/s 4 096, under 1,2 Mbit/s 256 | Sänker efter 2 s, höjer efter 8 s på dubbelt så bra lina |
| Skarp | Alla | |
| Snabb | Alla | Film blir video efter två ändringar i stället för fyra |
| Snål | 256 | Högst 15 bilder/s, film högst 1,5 Mbit/s |
| Snålast | 16 grå | Som snål |

Färgerna minskas innan bilden delas i rutor (`farg.rs`), så rutminnet och
kontrollsumman är desamma. Foton måste däremot kännas igen på originalfärgerna
(`foton_i_band`), annars ser film ut som text och går som rutor. På arbetsdagens
381 skärmbilder nedan blev det 17,7 MB med alla färger, 13,1 MB med 4 096, 12,0 MB med
256 och 10,9 MB i grått.

Skrivbordssidan finns på svenska och engelska: `T(sv, en)` i skriptet. Besked från
agenten och servern översätts i `BESKED`.

Hur mycket båda sidor minns är mätt på 381 skärmbilder från en arbetsdag och en
film i ett hörn:

| Rutor | Förråd | Ordbok | Skickat | Glömda som behövdes igen |
|---|---|---|---|---|
| 4 096 | 64 MB | 8 MB | 21,4 MB | 30 958 |
| 16 384 | 256 MB | 128 MB | 17,7 MB | 2 900 |
| **65 534** | **384 MB** | **128 MB** | **17,4 MB** | **424** |
| 65 534 | 768 MB | 128 MB | 17,4 MB | 0 |

Telefoner och datorer med lite minne får 8 192 rutor, 64 MB och 8 MB (`LITET` och
`STORT`). Statistiksidan visar hur stort minne som faktiskt behövts. Minnet
fortsätter efter ett kort avbrott. Stämmer det inte börjar båda om från tomt.

Linan mäts på de skarpa portionernas kvitton (`karna/src/flode.rs`): den näst
högsta av de fem senaste gäller. Kvittot säger hur länge webbläsaren själv
arbetade, och den tiden räknas bort. Annars ser en långsam avkodare ut som en
smal lina. Duken måste skapas med `willReadFrequently: false`, annars flyttar
Chrome den till processorn efter några kontrollsummor och filmen hackar.

Skärmbilden läses och filmen kodas i tur och ordning, för samtidigt kraschar
Mesa 26.2 ibland. En avläsning som aldrig blir klar görs om efter 250 ms.

GNOME ritar bara om det som ändrats och lämnar ibland rester efter fönster. När
det varit stilla i 80 ms, och minst var 600:e ms i rörelse, begär agenten därför en hel
omritning (`stada`). När det lugnat sig, och minst var tredje sekund, skickas en
kontrollsumma (`Facit`). Webbläsaren jämför den med
punkterna på duken, målar om vid avvikelse och hämtar allt på nytt om även minnet
är fel. `systemd/org.gnome.Shell-tunnelo.conf` får GNOME att alltid rita om allt, så att
resterna inte uppstår.

Knappen "Statistik" visar fördröjning, datamängd och vad varje del av
komprimeringen sparar; samma sida finns på `/skarm/statistik`. Agenten skriver en
rad i sekunden medan skrivbordet är öppet (`karna/src/statistik.rs`), i
`~/.local/state/tunnelo-skarm`, och städar efter 14 dygn. Raderna innehåller bara
tal om trafiken.

I grundläget visas bilden punkt för punkt, aldrig utdragen: måtten i `matt()` i
`skarm_session.html` går jämnt upp i GNOME:s skala, och blir det några punkter
över är de svarta. Menyn "Text" ändrar skalan på skrivbordet.

Skrivbordet kan vara större än fönstret, upp till 4096 punkter på längsta sidan.
Det visas då förminskat i sin helhet eller zoomat, och musen vid kanten flyttar
vyn. Ctrl+Alt+Z växlar mellan hela och skarpt (100 %), och två fingrar som nyper
zoomar fritt. Allt sker i webbläsaren; agenten får bara en annan storlek.

På pekskärmar öppnar den runda knappen telefonens tangentbord, med en rad
specialtangenter ovanför. Ctrl, Alt, Skift och Super gäller nästa tangent, och två
tryck låser dem. Ett osynligt fält tar emot texten, och bara skillnaden mot det
som redan skickats går vidare, så ordförslag och rättning fungerar. Tecken som
saknar egen tangent i GNOME:s layout översätts i `agent/src/tecken.rs`; emoji går
inte att skriva.

Begränsningar: ett fönster åt gången, H.264 upp till 4096 punkter, och större
pekare än 128 punkter förminskas. Nära fönstrets kant kan webbläsaren byta en
stor pekare mot sin egen pil. Fullt tangentbordslås finns
bara i Chrome och Edge. Mutters gränssnitt är interna och kan ändras med GNOME;
allt som rör dem finns i `agent/src/mutter.rs`.

---

### Inställningsraden i helskärm
Når musen överkanten visas *⚙ Inställningar* bredvid webbläsarens kryss. Den fäller
ut raden som en meny, som stängs när musen lämnat den eller man klickar på
skrivbordet. På pekskärm: tryck högst upp.

### Mikrofonen
Knappen *Mikrofon* skickar enhetens mikrofon till skrivbordet, där den heter
"Mikrofonen i Tunnelo". `server/static/app/mikrofon.js` gör Opus av den, eller 24 kHz
okomprimerat om webbläsaren saknar ljudkodare. `agent/src/mik.rs` är själv ljudkällan i
PipeWire: matas en virtuell källa med en uppspelning kopplas den till högtalarna. Noden
finns alltid men är tyst när knappen är av. Provmiljöer ska sätta
`TUNNELO_SKARM_MIKROFON=nej` eller köra en egen PipeWire.

## Datorer bakom NAT (Tunnelo Värd)

```
dator (skarm/vard) ──WSS ut──▶ relä (skarm/rela) ◀──WSS ut── webbläsaren
      └──────── OPAQUE + Noise hela vägen, relät ser bara brus ────────┘
```

- **`skarm/sakerhet`**: lösenord (OPAQUE), kanal (Noise) och enhetsnycklar. Samma kod i värden och i WASM-klienten.
- **`skarm/karna`**: det som är lika för skrivbordet och värden (rutor, flöde, statistik).
- **`skarm/rela`**: `./rela/driftsatt.sh` bygger och startar `tunnelo-rela` (systemd --user, 127.0.0.1:8255) och skapar
  `server/rela.key` om den saknas. Utan den filen är hela funktionen dold i portalen.
  Caddy ska bara skicka `/rela/vard`, `/rela/klient` och `/rela/data/*` dit, aldrig `/intern/*`.
  `/intern/*` kräver dessutom en rubrik som bara webappen kan göra. Paketen är högst 64 kB, så minnet är begränsat.
  Datorn berättar vilka konton den släppt in: bara de får se om den är igång, och främlingar får högst tre av dess platser.
- **`skarm/vard`**: programmet på datorn. X11, och Wayland via skrivbordets portal. `tunnelo-vard --help` visar kommandona.
- **`skarm/paket/bygg-linux.sh`**: bygger `.deb` och en fristående fil till `server/static/vard` (inte i Git). De hämtas på `/vard`.

Två sätt att komma in: **engångskod** där någon vid datorn trycker Godkänn, eller **lösenord och godkänd enhet** när ingen
är där. Avbryt i värdens fönster stoppar allt direkt och **pausar lösenordet** tills någon vid datorn släpper på igen
(eller kör `tunnelo-vard --fortsatt`), annars vore klienten tillbaka på en halv sekund. GNOMEs egen knapp för att sluta
dela räknas som Avbryt, men inte att skärmen låses. `--glom`, `--losen-av` och `--pausa` bryter även pågående anslutningar.
Urklippet delas först när man slår på det för just den datorn.

Kvarvarande risk: i webbläsaren kommer klienten från servern. Den som tar över servern kan byta ut sidan.

Provprogrammen får aldrig hitta det riktiga skrivbordet: kör värden med `env -i`, egen `DISPLAY` och egen `HOME`.

# Tunnelo

Ett privat, krypterat VPN i Tailscale-stil, byggt i Python ovanpå WireGuard.
Kan köras på två sätt:

- **Webbportal (hub-and-spoke)** ← *det snygga flödet.* Logga in på en websida,
  skapa en enhet, scanna en QR-kod med officiella WireGuard-appen → uppkopplad.
- **Mesh (klient-agent)** — noder kopplar direkt till varandra via en CLI.
  (Se längst ner.)

---

## Webbportal (rekommenderat)

### Så funkar det
```
   telefon/dator  ──scanna QR──►  WireGuard-app  ──UDP-tunnel──►  Tunnelo-nav (servern)
        ▲                                                              │
        └────────── webbsida på port 80/443 (Caddy → Flask) ──────────┘
                    (här loggar du in & skapar enheten)
```

- **Webbsidan** (Flask) körs på port 80/443 — där loggar du in och skapar enheter.
- **Navet** är ett WireGuard-interface (`tunnelo-hub`, 10.44.0.1) som alla enheter
  kopplar in mot. Servern lägger till din enhet som *peer* live.
- **Klienten** är den **officiella WireGuard-appen** (iOS/Android/dator, gratis).
  Du scannar bara QR-koden — ingen egen app behövs.

> **Obs:** WireGuard är UDP och går på port 51820, inte "genom" port 80.
> Webb*portalen* går på 80/443; VPN-*tunneln* på UDP 51820.

### Kör
```bash
cd server
python3 -m venv venv && source venv/bin/activate
pip install -r requirements.txt

# Flask kör som root (behövs för wg-kommandon):
sudo -E env \
  TUNNELO_ENDPOINT="tunnelo.nattviken.com" \
  TUNNELO_WEBPORT=8090 \
  TUNNELO_SMTP_HOST="smtp.din-mailleverantör.se" \
  TUNNELO_SMTP_USER="..." TUNNELO_SMTP_PASS="..." \
  ./venv/bin/python webapp.py
```
> Utan `TUNNELO_SMTP_HOST` skrivs inloggningskoden i serverloggen istället för
> att mailas — praktiskt vid test.

**Caddy** står redan framför på `tunnelo.nattviken.com` (i `/etc/caddy/Caddyfile`)
och proxar till Flask på 8090 med automatisk HTTPS.

### Första start & inloggning (email-tvåstegsverifiering)
1. **Första gången** portalen startas finns ingen användare → du skickas till en
   *setup-sida* som frågar efter **admin-mailadressen**. En kod mailas; ange den
   så skapas admin och du loggas in.
2. **Admin** kan sedan gå till *Hantera användare* och lägga till fler mailadresser.
3. **Inloggning** för alla: ange mailadress → en 6-siffrig engångskod mailas (gäller
   10 min, engångs) → ange koden. Adresser som inte är registrerade får:
   *"Adressen är inte registrerad i tvåstegsverifieringen"*.

Användarna sparas i `server/users.json` (gitignorad).

### Som app på telefonen
Mobiler får en ruta om att installera Tunnelo (`templates/_installera.html`). Android
frågar direkt, på iPhone görs det med Dela → *Lägg till på hemskärmen*. *Inte nu* gäller
i 30 dagar, och rutan finns alltid under *Hjälp*. Manifest och ikoner ligger i
`server/static/app`. I appen öppnas skrivbord och terminal på plats i stället för i nya
fönster, och har en ⌂-knapp tillbaka (`templates/_app.html`).

Appen på iPhone delar inte kakor med Safari. Mejlets inloggningslänk ska därför kopieras
och klistras in på väntesidan i appen. Det finns ingen service worker: utan servern
finns inget att visa.

### Miljövariabler (webapp)
| Variabel | Default | Betydelse |
|----------|---------|-----------|
| `TUNNELO_ENDPOINT` | maskinens IP | serverns publika `ip:port` som enheter kopplar mot |
| `TUNNELO_WEBPORT` | `80` | port Flask lyssnar på (sätt 8090 bakom Caddy) |
| `TUNNELO_HUB_PORT` | `51820` | WireGuard-navets UDP-port (byt om upptagen) |
| `TUNNELO_ALLOWED` | `10.44.0.0/24` | vad som routas genom VPN. `0.0.0.0/0` = **full tunnel** |
| `TUNNELO_SMTP_HOST` | (ingen) | SMTP-server för koder. Utan denna loggas koden istället |
| `TUNNELO_SMTP_PORT/USER/PASS/FROM` | `587` / — | SMTP-inloggning |

### Web-terminal (SSH i webbläsaren)
Portalen har en inbyggd SSH-terminal (`Öppna SSH-terminal` på startsidan).
Den kör i webbläsaren (xterm.js) och kopplar via en websocket till en riktig
SSH-session (paramiko på servern). Praktiskt på **mobilen** där SSH annars är
krångligt — logga in på portalen, öppna terminalen mot servern eller en maskin
på VPN-nätet (`10.44.0.x`). Skyddas av samma inloggning som resten av portalen.

Portalen är **mobilanpassad** (responsiv layout, staplas snyggt på små skärmar).

---

## Om NAT och brandväggar
Hub-and-spoke löser det mesta av NAT-problemet automatiskt: klienter bakom
brandvägg skickar *utgående* UDP till navet, och `PersistentKeepalive = 25`
(finns i klient-configen) håller hålet öppet så trafik kan gå både in och ut —
**så länge navet har en publik, nåbar IP**. Då behövs ingen hålslagning.

Det WireGuard *inte* löser själv är **direkt peer-to-peer mellan två NAT:ade
klienter** (mesh utan att gå via navet). Det kräver STUN (upptäck egen publik
ip:port), UDP-hålslagning och ett relä (TURN/DERP) som fallback — se *Nästa steg*.

---

## Mesh (klient-agent) — alternativ

Noder kopplar direkt till varandra via en CLI istället för mot ett nav.

```bash
# server
cd server && source venv/bin/activate
TUNNELO_TOKEN="min-token" TUNNELO_PORT=8088 python app.py

# klient
cd client && cp config.example.ini config.ini   # fyll i server_url + token
sudo python3 tunnelo.py up        # up | down | status | sync
```

---

## Avgränsningar (MVP)
- **Ingen NAT-traversering** ännu — servern/navet behöver publik, nåbar IP.
- Servern genererar enhetens privata nyckel (standard för QR-portaler, men mindre
  "rent" än att klienten gör det själv). Nyckeln finns bara i den nedladdade filen.
- Enkel inloggning (delat lösen). Riktig per-användare-auth blir senare.

Se `../.claude/plans/soft-scribbling-whale.md` för plan och nästa steg.
