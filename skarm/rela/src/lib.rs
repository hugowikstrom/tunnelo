//! tunnelo-rela: kopplar ihop två datorer som båda ringt ut.
//!
//! Datorn som styrs (värden) håller en styrkanal öppen och visar med sin nyckel
//! att den äger sitt id. När någon med en biljett från Tunnelo vill dit får
//! värden veta det, ringer upp en gång till, och de två förbindelserna kopplas
//! ihop. Det som går där är krypterat mellan dem (`sakerhet`); relät kan varken
//! läsa eller ändra det, bara se hur mycket det är.
//!
//! Lyssnar bara lokalt. Caddy släpper fram `/rela/*` men inte `/intern/*`.

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, Rng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

/// Samma tak som `sakerhet::MAX`, plus sigillen.
const MAX_RAM: usize = 34 * 1024 * 1024;
const HANDSKAKNING: Duration = Duration::from_secs(10);
/// Så länge får värden på sig att ringa upp.
const UPPRINGNING: Duration = Duration::from_secs(15);
const PULS: Duration = Duration::from_secs(20);
/// Hör vi inget på så länge är förbindelsen död.
const TYST: Duration = Duration::from_secs(60);
const MAX_VARDAR: usize = 500;
const MAX_REGISTRERADE: usize = 20_000;
const MAX_PER_VARD: usize = 4;
const MAX_KOPPLINGAR: usize = 100;

pub struct Installning {
    /// Delas med Tunnelo, som skriver under biljetterna.
    pub nyckel: Vec<u8>,
    pub register: PathBuf,
    /// Webbadressen som klienter får komma från, till exempel `https://tunnelo.exempel.se`.
    pub ursprung: Option<String>,
}

struct Vard {
    /// Skiljer en ny styrkanal från en gammal med samma id.
    nr: u64,
    till: mpsc::Sender<String>,
    kopplingar: usize,
}

struct Vantar {
    id: String,
    plats: oneshot::Sender<WebSocket>,
}

#[derive(Default)]
struct Inre {
    /// Offentlig nyckel → id. Sparas på disk.
    register: HashMap<String, String>,
    vardar: HashMap<String, Vard>,
    vantar: HashMap<String, Vantar>,
    /// Använda biljetter, tills de ändå gått ut.
    forbrukade: HashMap<String, u64>,
    takt: HashMap<String, (Instant, u32)>,
    kopplingar: usize,
    nr: u64,
}

pub struct Rela {
    inst: Installning,
    inre: Mutex<Inre>,
}
type Rel = Arc<Rela>;

fn nu() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn token() -> String {
    let mut b = [0; 24];
    OsRng.fill_bytes(&mut b);
    B64.encode(b)
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Biljett {
    /// Datorn den gäller.
    pub id: String,
    pub epost: String,
    pub ut: u64,
    pub nr: String,
}

/// `base64(json).base64(hmac)`, som webapp.py gör dem.
pub fn las_biljett(b: &str, nyckel: &[u8], nu: u64) -> Option<Biljett> {
    let (data, sigill) = b.split_once('.')?;
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(nyckel).ok()?;
    m.update(data.as_bytes());
    m.verify_slice(&B64.decode(sigill).ok()?).ok()?;
    let b: Biljett = serde_json::from_slice(&B64.decode(data).ok()?).ok()?;
    (b.ut > nu && b.ut <= nu + 120).then_some(b)
}

impl Rela {
    pub fn ny(inst: Installning) -> std::io::Result<Rel> {
        if inst.nyckel.len() < 32 {
            return Err(std::io::Error::other("nyckeln till biljetterna är för kort"));
        }
        let register = match std::fs::read(&inst.register) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Arc::new(Rela { inst, inre: Mutex::new(Inre { register, ..Inre::default() }) }))
    }

    /// Högst `antal` per `tid` och nyckel.
    fn far(&self, nyckel: String, antal: u32, tid: Duration) -> bool {
        let mut i = self.inre.lock().unwrap();
        if i.takt.len() > 50_000 {
            i.takt.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(3600));
            if i.takt.len() > 50_000 {
                return false;
            }
        }
        let e = i.takt.entry(nyckel).or_insert((Instant::now(), 0));
        if e.0.elapsed() > tid {
            *e = (Instant::now(), 0);
        }
        e.1 += 1;
        e.1 <= antal
    }

    /// Samma dator kan komma igen, till exempel efter ett nätbyte. Den nya gäller,
    /// och den gamla kanalen stängs när dess sändare försvinner.
    fn ny_vard(&self, id: &str, till: mpsc::Sender<String>) -> Option<u64> {
        let mut i = self.inre.lock().unwrap();
        if i.vardar.len() >= MAX_VARDAR && !i.vardar.contains_key(id) {
            return None;
        }
        i.nr += 1;
        let nr = i.nr;
        let kopplingar = i.vardar.get(id).map_or(0, |v| v.kopplingar);
        i.vardar.insert(id.into(), Vard { nr, till, kopplingar });
        Some(nr)
    }

    /// Id:t för en nyckel. Nya får ett slumpat, och det är deras för alltid.
    fn id_for(&self, nyckel: &str, ip: &str) -> Result<String, &'static str> {
        if let Some(id) = self.inre.lock().unwrap().register.get(nyckel) {
            return Ok(id.clone());
        }
        if !self.far(format!("nytt {ip}"), 5, Duration::from_secs(3600)) {
            return Err("för många nya datorer");
        }
        let mut i = self.inre.lock().unwrap();
        if i.register.len() >= MAX_REGISTRERADE {
            return Err("registret är fullt");
        }
        let id = loop {
            let id = OsRng.gen_range(100_000_000..1_000_000_000u32).to_string();
            if !i.register.values().any(|v| *v == id) {
                break id;
            }
        };
        i.register.insert(nyckel.into(), id.clone());
        let (fil, ny) = (&self.inst.register, self.inst.register.with_extension("ny"));
        let r = serde_json::to_vec(&i.register).map_err(std::io::Error::from).and_then(|b| std::fs::write(&ny, b)).and_then(|_| std::fs::rename(&ny, fil));
        if let Err(e) = r {
            eprintln!("registret: {e}");
            i.register.remove(nyckel);
            return Err("kunde inte spara");
        }
        Ok(id)
    }
}

/// Bakom Caddy står avsändaren i rubriken, och Caddy skriver över en påhittad.
fn avsandare(h: &HeaderMap, a: SocketAddr) -> String {
    h.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).map_or_else(|| a.ip().to_string(), |v| v.trim().to_owned())
}

fn nej(kod: StatusCode, text: &'static str) -> Response {
    (kod, text).into_response()
}

pub fn vagar(r: Rel) -> Router {
    Router::new()
        .route("/rela/vard", get(vard))
        .route("/rela/data/{token}", get(data))
        .route("/rela/klient", get(klient))
        .route("/intern/lage", get(lage))
        .with_state(r)
}

fn villkor(ws: WebSocketUpgrade, max: usize) -> WebSocketUpgrade {
    ws.max_message_size(max).max_frame_size(max).write_buffer_size(0).max_write_buffer_size(2 * MAX_RAM)
}

// --- Värden ----------------------------------------------------------------

async fn vard(State(r): State<Rel>, ConnectInfo(a): ConnectInfo<SocketAddr>, h: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let ip = avsandare(&h, a);
    if !r.far(format!("vard {ip}"), 30, Duration::from_secs(60)) {
        return nej(StatusCode::TOO_MANY_REQUESTS, "för ofta");
    }
    villkor(ws, 4096).on_upgrade(move |s| async move {
        let _ = styrkanal(r, s, ip).await;
    })
}

#[derive(Deserialize)]
struct Inloggning {
    nyckel: String,
    signatur: String,
}

/// Det värden skriver under: märket hindrar att signaturen duger någon annanstans.
pub fn utmaning(slump: &str) -> Vec<u8> {
    format!("tunnelo-rela-1|{slump}").into_bytes()
}

fn kontrollera(l: &Inloggning, slump: &str) -> Option<()> {
    let nyckel: [u8; 32] = B64.decode(&l.nyckel).ok()?.try_into().ok()?;
    let sig: [u8; 64] = B64.decode(&l.signatur).ok()?.try_into().ok()?;
    let v = ed25519_dalek::VerifyingKey::from_bytes(&nyckel).ok()?;
    v.verify_strict(&utmaning(slump), &ed25519_dalek::Signature::from_bytes(&sig)).ok()
}

async fn styrkanal(r: Rel, mut s: WebSocket, ip: String) -> Result<(), axum::Error> {
    let slump = token();
    s.send(Message::text(serde_json::json!({"utmaning": slump}).to_string())).await?;
    let svar = match timeout(HANDSKAKNING, s.recv()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Inloggning>(&t).ok(),
        _ => None,
    };
    let Some(l) = svar.filter(|l| kontrollera(l, &slump).is_some()) else {
        return stang(&mut s, "signaturen stämmer inte").await;
    };
    let id = match r.id_for(&l.nyckel, &ip) {
        Ok(id) => id,
        Err(e) => return stang(&mut s, e).await,
    };
    let (till, mut ko) = mpsc::channel(8);
    let Some(nr) = r.ny_vard(&id, till) else { return stang(&mut s, "relät är fullt").await };
    let ut = tjana(&mut s, &id, &mut ko).await;
    let mut i = r.inre.lock().unwrap();
    if i.vardar.get(&id).is_some_and(|v| v.nr == nr) {
        i.vardar.remove(&id);
    }
    ut
}

async fn tjana(s: &mut WebSocket, id: &str, ko: &mut mpsc::Receiver<String>) -> Result<(), axum::Error> {
    s.send(Message::text(serde_json::json!({"id": id}).to_string())).await?;
    let mut puls = tokio::time::interval(PULS);
    let mut hord = Instant::now();
    loop {
        tokio::select! {
            m = ko.recv() => match m {
                Some(m) => s.send(Message::text(m)).await?,
                None => return stang(s, "ersatt av en ny anslutning").await,
            },
            m = s.recv() => match m {
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => hord = Instant::now(),
                Some(Err(e)) => return Err(e),
            },
            _ = puls.tick() => {
                if hord.elapsed() > TYST {
                    return Ok(());
                }
                s.send(Message::Ping(Default::default())).await?;
            }
        }
    }
}

async fn stang(s: &mut WebSocket, varfor: &'static str) -> Result<(), axum::Error> {
    s.send(Message::Close(Some(CloseFrame { code: 4000, reason: varfor.into() }))).await
}

/// Värden ringer upp för en viss klient. Token är hemlig och gäller en gång.
async fn data(State(r): State<Rel>, Path(token): Path<String>, ws: WebSocketUpgrade) -> Response {
    let Some(v) = r.inre.lock().unwrap().vantar.remove(&token) else { return nej(StatusCode::NOT_FOUND, "ingen väntar") };
    villkor(ws, MAX_RAM).on_upgrade(move |s| async move {
        let _ = v.plats.send(s);
    })
}

// --- Klienten --------------------------------------------------------------

#[derive(Deserialize)]
struct Fraga {
    biljett: String,
}

async fn klient(State(r): State<Rel>, h: HeaderMap, Query(f): Query<Fraga>, ws: WebSocketUpgrade) -> Response {
    // Webbläsare skickar alltid med ursprunget. Program behöver inte, de har
    // ändå fått sin biljett av en inloggad användare.
    if let (Some(u), Some(vi)) = (h.get("origin"), &r.inst.ursprung) {
        if u.as_bytes() != vi.as_bytes() {
            return nej(StatusCode::FORBIDDEN, "fel ursprung");
        }
    }
    let nu = nu();
    let Some(b) = las_biljett(&f.biljett, &r.inst.nyckel, nu) else { return nej(StatusCode::FORBIDDEN, "ogiltig biljett") };
    {
        let mut i = r.inre.lock().unwrap();
        i.forbrukade.retain(|_, ut| *ut > nu);
        if i.forbrukade.insert(b.nr.clone(), b.ut).is_some() {
            return nej(StatusCode::FORBIDDEN, "biljetten är använd");
        }
    }
    let minut = Duration::from_secs(60);
    if !r.far(format!("till {}", b.id), 12, minut) || !r.far(format!("fran {}", b.epost), 30, minut) {
        return nej(StatusCode::TOO_MANY_REQUESTS, "för många försök, vänta en minut");
    }
    villkor(ws, MAX_RAM).on_upgrade(move |s| koppla(r, b, s))
}

/// Räknar ner även om något går fel på vägen.
struct Plats(Rel, String);
impl Drop for Plats {
    fn drop(&mut self) {
        let mut i = self.0.inre.lock().unwrap();
        i.kopplingar -= 1;
        if let Some(v) = i.vardar.get_mut(&self.1) {
            v.kopplingar = v.kopplingar.saturating_sub(1);
        }
    }
}

async fn koppla(r: Rel, b: Biljett, mut s: WebSocket) {
    let hemlig = token();
    let (plats, vantar) = oneshot::channel();
    let till = {
        let mut i = r.inre.lock().unwrap();
        let full = i.kopplingar >= MAX_KOPPLINGAR;
        match i.vardar.get_mut(&b.id) {
            None => Err("offline"),
            Some(v) if full || v.kopplingar >= MAX_PER_VARD => Err("upptagen"),
            Some(v) => {
                v.kopplingar += 1;
                let t = v.till.clone();
                i.kopplingar += 1;
                i.vantar.insert(hemlig.clone(), Vantar { id: b.id.clone(), plats });
                Ok(t)
            }
        }
    };
    let till = match till {
        Ok(t) => t,
        Err(e) => {
            let _ = stang(&mut s, e).await;
            return;
        }
    };
    let _plats = Plats(r.clone(), b.id.clone());
    let m = serde_json::json!({"anslut": hemlig, "epost": b.epost}).to_string();
    let vard = match till.try_send(m) {
        Ok(()) => timeout(UPPRINGNING, vantar).await.ok().and_then(|v| v.ok()),
        Err(_) => None,
    };
    if let Some(v) = r.inre.lock().unwrap().vantar.remove(&hemlig) {
        debug_assert_eq!(v.id, b.id);
    }
    let Some(vard) = vard else {
        let _ = stang(&mut s, "offline").await;
        return;
    };
    ihop(s, vard).await;
}

/// Pumpar åt båda håll tills någon lägger på. Läser inte nästa förrän det förra
/// gått iväg, så en långsam mottagare bromsar sändaren i stället för att fylla
/// minnet.
async fn ihop(a: WebSocket, b: WebSocket) {
    let ((mut au, mut ai), (mut bu, mut bi)) = (a.split(), b.split());
    async fn pump(fran: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin), till: &mut (impl SinkExt<Message> + Unpin)) {
        while let Ok(Some(Ok(m))) = timeout(Duration::from_secs(180), fran.next()).await {
            match m {
                Message::Binary(_) => if till.send(m).await.is_err() { return },
                Message::Close(_) => return,
                // Pulsen svarar axum på själv, och text hör inte hemma här.
                _ => {}
            }
        }
    }
    tokio::select! {
        _ = pump(&mut ai, &mut bu) => {}
        _ = pump(&mut bi, &mut au) => {}
    }
    let _ = timeout(Duration::from_secs(2), async {
        let _ = au.send(Message::Close(None)).await;
        let _ = bu.send(Message::Close(None)).await;
    }).await;
}

// --- Åt Tunnelo ------------------------------------------------------------

#[derive(Deserialize)]
struct Idn {
    id: String,
}
async fn lage(State(r): State<Rel>, Query(f): Query<Idn>) -> Json<HashMap<String, bool>> {
    let i = r.inre.lock().unwrap();
    Json(f.id.split(',').take(200).map(|id| (id.to_owned(), i.vardar.contains_key(id))).collect())
}
