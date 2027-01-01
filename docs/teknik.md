# Tunnelo: så fungerar det

Vill du bara använda det: [installera en egen server](installera.md).

Tunnelo sätter dina datorer på samma krypterade nät, var de än står, och låter dig
nå dem från webbläsaren när du inte kan installera något: terminal, filer och skrivbord.

| Del | Var | Tjänst och port |
|---|---|---|
| [Nätet mellan datorerna](#nätet-mellan-datorerna) | `nat/` | `tunnelo-nat`, 127.0.0.1:8256 (publik) och 8257 (intern) |
| Portalen | `server/` | `tunnelo-portal`, 127.0.0.1:8090 |
| [Skrivbordet](#skrivbordet-skarm) | `skarm/` | `tunnelo-skarm` och `tunnelo-skrivbord` |
| [Fjärrskrivbord bakom NAT](#datorer-bakom-nat-tunnelo-värd) | `skarm/vard`, `skarm/rela` | `tunnelo-rela`, 127.0.0.1:8255 |

Allt ligger bakom en proxy med HTTPS. `tunnelo-server caddy` visar vad den ska skicka vart.

## Serverpaketet (`paket/`)

`paket/bygg.sh` bygger `ut/tunnelo-server_amd64.deb`, `install.sh` och `SHA256SUMS`. Bara det som finns i Git följer med,
och programmen för datorerna. `SNABBT=1` hoppar över dem om de redan är byggda. Versionen står i `nat/VERSION` och ska
vara densamma i `skarm/vard/Cargo.toml`.

Tjänsterna kör som kontot `tunnelo`, utan skal och rättigheter. Koden är skrivskyddad och allt som sparas ligger i
`/var/lib/tunnelo-server`. Installationen frågar efter adminlösenordet innan
portalen startar. Den första administratören måste ange det, annars räcker det att hinna först. Samma lösenord gör en ny
webbläsare känd. `python3 webapp.py --losenord` läser ett nytt från
standard in.

Klienterna är byggda för en viss adress, men en annan server kan dela ut samma filer: portalen skriver sin egen adress i
`install.sh`, och den går vidare till `tunnelo installera --server` (`tunnelo-vard --server` för fjärrskrivbord).
En dator som byter server får en ny identitet.

Provat 2026-12-30 i rena behållare med systemd: Debian 12 och 13, Ubuntu 24.04 och 26.04. På Debian 12 även med Caddy,
och två datorer som anslöt och nådde varandra.

## Nätet mellan datorerna

```bash
curl -fsSL https://tunnelo.exempel.se/install.sh | sh     # Linux och Mac
tunnelo status
ssh anna@server.tunnelo
```

```
laptop ◀════════ WireGuard, direkt när det går ════════▶ server
   │                                                        │
   ├──WSS──▶ styrserver: vilka hör ihop, var finns de ◀─WSS──┤
   └──WSS──▶ relä: skickar vidare krypterade paket ◀────WSS──┘
```

| Katalog | Uppgift |
|---|---|
| `nat/vag` | Väljer väg: allt börjar på reläet, båda sidor söker samtidigt en direkt väg, och trafiken flyttas dit när den svarar |
| `nat/klient` | Tjänsten och kommandot `tunnelo`. Det som skiljer mellan systemen finns i `os_*.go` |
| `nat/server` | Styrservern (SQLite) och reläet (ingen databas) |
| `nat/paket` | `bygg.sh` bygger för Linux, Mac och Windows, allt på Linux |
| `server/nat.py` | Portalens sidor: Mina datorer, godkännande, engångsnycklar |

Adresserna är 10.213.0.0/16. 100.64.0.0/10 går inte, eftersom Tailscale stoppar den. De två går att
köra samtidigt. Namnen `NAMN.tunnelo` skrivs i hosts-filen mellan två märken.

**Säkerhet.** Privata nycklar skapas på datorn och lämnar den aldrig. En ny dator kommer in när någon som är
inloggad godkänner koden, eller med en engångsnyckel som gäller en timme. Datorer på olika konton ser inte varandra.
Styrservern bestämmer vilka datorer som hör ihop, så den som tar över den kan lägga till en egen.
En borttagen dator är ute direkt hos de andra, och senast efter en timme ur reläet.
Alla datorer på samma konto når varandras alla portar som inte datorns egen brandvägg stänger.

### Bygga ut
Trafiken är det som tar slut först, inte styrservern. Reläerna släpper in datorer på en signerad biljett, så ett till är
bara en process till, på vilken maskin som helst bakom HTTPS:

```bash
tunnelo-nat --visa-nyckel --db nat.db                        # på styrservern
tunnelo-nat --bara-rela --nyckel NYCKELN --lyssna 127.0.0.1:8256
```

Skriv alla reläer i en fil, `[{"id":"hem","url":"https://tunnelo.exempel.se"}, …]`, och starta styrservern med
`--relaer FIL`. Datorerna väljer själva det närmaste. Styrservern är en enda process. När den är nere fortsätter
direkta förbindelser, men nya datorer kommer inte in och reläbiljetterna gäller högst en timme.

Mätt 2026-12-28 på en dator med 24 trådar med `nat/prov/last`: 5 000 anslutna datorer på 500 konton, 0,7 GB minne, en ändring når de
andra på 0,1 s och 20 000 små paket i sekunden genom reläet utan förlust.

### Bygga och prova
```bash
(cd nat && go vet ./... && go test ./...)
nat/paket/bygg.sh                   # klienterna för Linux, Mac och Windows
sudo nat/prov/nat.sh KLIENT SERVER  # datorer bakom NAT i egna nätverksnamnrum, 50 s
```

Höj `nat/VERSION` när klienten ändras. Datorerna uppgraderas genom att installationen körs igen.

### Begränsningar
- Windows och Mac är byggda men inte provade på riktiga datorer. Programmen är inte signerade.
- Byter båda sidors routrar port för varje mottagare går trafiken via relä.
- Ingen app för telefoner, ingen delning mellan konton och inga regler för vem som når vad inom ett konto.
- Windows räknar nätet som offentligt, så delade mappar kan behöva släppas fram i brandväggen.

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

Ingår inte i paketet. I filerna i `skarm/systemd` byts `@ROT@` mot repots katalog och `@KONTO@` mot den som ska äga skrivbordet.
Utan skrivbord sätts `TUNNELO_SKARM=nej`, som paketet gör.

```
GNOME utan skärm → Mutter ScreenCast → H.264 i GPU:n → tunnelo-skarm
  → unix-socket → portalen (/skarm/ws, bara admin) → Caddy (HTTPS)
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
sudo systemctl restart tunnelo-portal      # bara om servern eller mallarna ändrats
```

Ändras protokollet ska `VERSION` i `skarm/protokoll` höjas. Öppna flikar ber då
användaren ladda om.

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
- **`skarm/rela`**: tjänsten `tunnelo-rela`. Den delar nyckeln `rela.key` med portalen. Utan den filen är hela
  funktionen dold i portalen.
  Caddy ska bara skicka `/rela/vard`, `/rela/klient` och `/rela/data/*` dit, aldrig `/intern/*`.
  `/intern/*` kräver dessutom en rubrik som bara portalen kan göra. Paketen är högst 64 kB, så minnet är begränsat.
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

## Portalen

Flask, i `server/`. Varje del av portalen är en fil; `webapp.py` räknar upp dem och startar. `grund.py` har det gemensamma och
importerar ingen av de andra. `krav_login()` i `inloggning.py` körs före varje anrop, så en ny sida är stängd tills den släpps
fram där.

Administratören loggar in med adminlösenordet i en ny webbläsare. Andra kommer in med en inbjudan från *Användare*, eller med
en länk i mejlet som bara fungerar i webbläsaren som bad om den.

```bash
cd server && pip install -r requirements.txt
python3 -m unittest test_start test_nat test_anslutningar test_skarm test_central_auth
TUNNELO_OSAKER_KAKA=1 python3 webapp.py      # http://localhost:8090, utan HTTPS
```

### Som app på telefonen
Mobiler får en ruta om att installera Tunnelo (`templates/_installera.html`). Android
frågar direkt, på iPhone görs det med Dela → *Lägg till på hemskärmen*. *Inte nu* gäller
i 30 dagar, och rutan finns alltid under *Hjälp*. Manifest och ikoner ligger i
`server/static/app`. I appen öppnas skrivbord och terminal på plats i stället för i nya
fönster, och har en ⌂-knapp tillbaka (`templates/_app.html`).

Appen på iPhone delar inte kakor med Safari. Mejlets inloggningslänk ska därför kopieras
och klistras in på väntesidan i appen. Det finns ingen service worker: utan servern
finns inget att visa.

### Miljövariabler
| Variabel | Förval | Betydelse |
|---|---|---|
| `TUNNELO_WEBPORT` | `8090` | port som portalen lyssnar på |
| `TUNNELO_URL` | | adressen utåt. Sätts den följer länkar i mejl inte det webbläsaren uppger |
| `TUNNELO_DATA` | `server/` | användare, nycklar och inställningar |
| `TUNNELO_LOKALT_SKAL` | `admin` | vem som får ett skal på servern utan lösenord, som tjänstens konto: `admin`, `alla` eller `nej` |
| `TUNNELO_CENTRAL` | | gemensam inloggning med andra program, se `server/central.py` |
| `TUNNELO_SKARM` | | `nej` döljer serverns eget skrivbord |
| `TUNNELO_STT_URL` | | whisper-server för tal till text. Utan den används webbläsarens egen |
| `TUNNELO_STT_MODELLER`, `TUNNELO_STT_SPRAK` | , `auto` | val av modell, `namn=url\|etikett,…` där adressen får utelämnas, och språk |
| `TUNNELO_WS_PING` | `25` | sekunder mellan serverns livstecken på terminalens och skrivbordets anslutningar, så att routrar på vägen inte glömmer en tyst lina. `0` stänger av |
| `TUNNELO_KNOWN_HOSTS` | `known_hosts` i datakatalogen | godkända SSH-servrar |
| `TUNNELO_RESEND_KEY` | | nyckel för utskick av inloggningslänkar |
| `TUNNELO_SMTP_HOST/PORT/USER/PASS/FROM` | | SMTP i stället för Resend. Utan båda skrivs länken i loggen |
| `TUNNELO_NAT_NYCKEL`, `TUNNELO_NAT_URL` | `server/nat.key`, `http://127.0.0.1:8257` | nätet. Utan nyckelfilen är det dolt |
| `TUNNELO_RELA_NYCKEL`, `TUNNELO_RELA_URL` | `server/rela.key`, `http://127.0.0.1:8255` | Tunnelo Värd, på samma sätt |
