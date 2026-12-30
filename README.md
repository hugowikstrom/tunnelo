# Tunnelo

Tunnelo puts your computers on one encrypted network, wherever they are, and lets you reach them
from a browser when you cannot install anything: terminal, files and remote desktop.
You run the server yourself. The interface is in English and Swedish.

*[På svenska längre ner.](#på-svenska) Technical documentation, in Swedish: [docs/teknik.md](docs/teknik.md).*

## Install a server

You need a machine with Debian 12+ or Ubuntu 24.04+ (64-bit Intel/AMD), a domain that points to it,
and ports 80 and 443 open. Download `tunnelo-server_amd64.deb`, `SHA256SUMS` and `install.sh` from
[Releases](https://github.com/hugowikstrom/tunnelo/releases) to the same folder, and run:

```bash
sudo sh install.sh --url https://tunnelo.example.com --caddy
```

`--caddy` also installs [Caddy](https://caddyserver.com), which handles HTTPS. Leave it out if you already have
a proxy; `tunnelo-server caddy` shows what it needs to forward.

The installation prints a **setup code**. Open the address in a browser, enter the code and create the administrator.

| Command | |
|---|---|
| `sudo tunnelo-server code` | show the setup code again |
| `tunnelo-server status` | are the services running? |
| `sudo sh install.sh` | upgrade, with the new files in the folder |
| `sudo apt remove tunnelo-server` | remove, keep users and keys (`purge` deletes everything) |

Settings are in `/etc/tunnelo-server/tunnelo.env`, data in `/var/lib/tunnelo-server`. Back up the latter; it contains secrets.

## Connect a computer

Log in to your server and follow *My computers*. On Linux and Mac it is one line:

```bash
curl -fsSL https://tunnelo.example.com/install.sh | sh
```

Approve the computer in the browser. Then `ssh anna@server.tunnelo` works from your other computers.

## Good to know

- Everyone who has an account can open SSH connections **from** the server. Only invite people you trust.
- Terminal traffic passes through the server, and saved SSH passwords are stored there unencrypted. Traffic between your
  computers on the network is encrypted end to end, and the relay cannot read it.
- The network client is tested on Linux. **Windows and Mac are built but not yet tested on real computers**, and not signed.
- Remote desktop to other computers works with Linux hosts (X11 and Wayland).
- The server's own GNOME desktop in the browser is not part of the package. See the technical documentation.

## På svenska

Tunnelo sätter dina datorer på samma krypterade nät och låter dig nå dem från webbläsaren: terminal, filer och skrivbord.

**Egen server:** Debian 12+ eller Ubuntu 24.04+, en domän som pekar dit, och portarna 80 och 443 öppna. Lägg filerna från
[Releases](https://github.com/hugowikstrom/tunnelo/releases) i samma mapp och kör:

```bash
sudo sh install.sh --url https://tunnelo.exempel.se --caddy
```

Installationen skriver ut en **startkod**. Öppna adressen, ange koden och skapa administratören.

**Ansluta en dator:** logga in på servern och kör raden som står under *Mina datorer*. Godkänn sedan datorn i webbläsaren.

Bygga själv: `paket/bygg.sh`. Hur allt hänger ihop: [docs/teknik.md](docs/teknik.md).
