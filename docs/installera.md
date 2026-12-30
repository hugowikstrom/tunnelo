# Installera en egen Tunnelo-server

Räkna med en halvtimme, varav det mesta är att vänta på domänen. Du behöver kunna logga in på servern
med SSH och ha `sudo` där.

## 1. Det här behöver du

- En server med **Debian 12 eller nyare**, eller **Ubuntu 24.04 eller nyare**, med 64-bitars Intel eller AMD.
  Kontrollera med `grep PRETTY /etc/os-release; uname -m`. Det ska stå `x86_64`.
- En **egen adress**, till exempel `tunnelo.exempel.se`. En underdomän till en domän du redan har går bra.
- Att **port 80 och 443** når servern från internet.

I exemplen nedan byter du `tunnelo.exempel.se` mot din egen adress.

## 2. Peka adressen mot servern

Lägg till en A-post hos den som sköter din domän: `tunnelo` → serverns publika IP-adress. Den ser du med
`curl -4 https://ifconfig.co` på servern.

Vänta tills det här kommandot svarar med samma adress:

```bash
getent ahostsv4 tunnelo.exempel.se
```

Står servern hemma behöver routern skicka vidare port 80 och 443 till den. Har servern en brandvägg:

```bash
sudo ufw allow 80,443/tcp      # om du använder ufw
```

## 3. Installera

**Finns ingen webbserver på maskinen** sköter Caddy HTTPS åt dig:

```bash
curl -fsSL https://github.com/hugowikstrom/tunnelo/releases/latest/download/install.sh -o install.sh
sudo sh install.sh --url https://tunnelo.exempel.se --caddy
```

Installationen ber dig välja ett **adminlösenord** på minst 10 tecken. Det syns inte när du skriver. Spara det i en
lösenordshanterare: den som kan det blir administratör.

**Finns det redan en webbserver** (nginx, Apache eller Caddy) utelämnar du `--caddy`, annars krockar de om port 80 och 443.
Lägg sedan till Tunnelo i den. `tunnelo-server caddy` visar inställningen för Caddy. För nginx:

```nginx
map $http_upgrade $connection_upgrade { default upgrade; '' close; }

server {
    server_name tunnelo.exempel.se;
    listen 443 ssl;
    # ssl_certificate … som för dina andra sidor

    client_max_body_size 0;
    proxy_buffering off;
    proxy_read_timeout 1h;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_upgrade;

    location ~ ^/rela/(vard$|klient$|data/) { proxy_pass http://127.0.0.1:8255; }
    location /api/nat/                      { proxy_pass http://127.0.0.1:8256; }
    location /                              { proxy_pass http://127.0.0.1:8090; }
}
```

## 4. Logga in första gången

Öppna `https://tunnelo.exempel.se`, skriv din mejladress och adminlösenordet. Du är nu administratör, och webbläsaren
blir känd: den behöver inte logga in igen så länge du använder den minst en gång i månaden. I en ny webbläsare
använder du adminlösenordet igen.

## 5. Anslut dina datorer

**Linux och Mac.** Kör på varje dator:

```bash
curl -fsSL https://tunnelo.exempel.se/install.sh | sh
```

En länk visas. Öppna den, kontrollera att det är rätt dator och godkänn.

**Windows.** Hämta programmet under *Mina datorer* och följ stegen där. Windows varnar eftersom det inte är signerat.

Windows och Mac är byggda men ännu inte provade på riktiga datorer. Berätta gärna hur det går.

När två datorer är med når de varandra med namn:

```bash
tunnelo status
ssh anna@server.tunnelo
```

## 6. Släpp in andra

Under *Användare* skriver du mejladressen och skapar en inbjudan. Skicka länken och koden var för sig, till exempel ett
i mejl och ett i sms. Den gäller i tre dygn.

Vill du att inloggningslänkar ska komma med mejl fyller du i SMTP eller en nyckel från Resend under *Konfiguration*.
Utan mejl fungerar inbjudningar och adminlösenordet.

Alla med konto kan öppna SSH-anslutningar från din server, så släpp bara in dem du litar på. Olika konton ser
inte varandras datorer.

## Sköta servern

| Vad | Kommando |
|---|---|
| Uppgradera | hämta `install.sh` på nytt och kör `sudo sh install.sh` |
| Se att allt är igång | `tunnelo-server status` |
| Byta adminlösenord | `sudo tunnelo-server losenord` |
| Läsa loggen | `sudo journalctl -u tunnelo-portal -n 50` |
| Säkerhetskopiera | `/etc/tunnelo-server` och `/var/lib/tunnelo-server`. De innehåller hemligheter |
| Ta bort, behåll data | `sudo apt remove tunnelo-server` |
| Ta bort allt | `sudo apt purge tunnelo-server` |

## Om det inte fungerar

- **Sidan öppnas inte, eller certifikatet är fel.** Caddy får sitt certifikat först när adressen pekar rätt och port 80 och
  443 är öppna. Se `sudo journalctl -u caddy -n 50`. Kör `sudo systemctl restart caddy` när du rättat det.
- **Caddy startar inte.** Något annat använder port 80 eller 443. `sudo ss -ltnp '( sport = :80 or sport = :443 )'` visar vad.
- **Fungerar utifrån men inte hemifrån.** Många routrar klarar inte att nå sin egen publika adress. Prova med mobilnätet.
- **”För många försök”.** Vänta fem minuter.
- **En dator syns men går inte att nå.** Kör `tunnelo ping NAMN` från en annan dator och kontrollera brandväggen på den du
  vill nå.
