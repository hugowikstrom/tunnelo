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
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use rand::{rngs::OsRng, Rng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

/// Datorerna delar det de skickar i paket som ryms här (`sakerhet::MAX_PAKET`).
/// Relät håller som mest ett åt varje håll per koppling.
const MAX_RAM: usize = 64 * 1024;
/// Så länge får en mottagare vänta med att läsa.
const SANDNING: Duration = Duration::from_secs(30);
const HANDSKAKNING: Duration = Duration::from_secs(10);
/// Så länge får värden på sig att ringa upp.
const UPPRINGNING: Duration = Duration::from_secs(15);
const PULS: Duration = Duration::from_secs(20);
/// Hör vi inget på så länge är förbindelsen död.
const TYST: Duration = Duration::from_secs(60);
const MAX_VARDAR: usize = 2000;
/// Så många av platserna är bara för datorer som någon faktiskt anslutit till.
const RESERV: usize = 500;
const MAX_VARDAR_PER_IP: usize = 20;
const MAX_REGISTRERADE: usize = 20_000;
/// En dator som ingen anslutit till glöms efter så här många sekunder.
const GLOMS: u64 = 30 * 86400;
const MAX_PER_VARD: usize = 8;
/// Och så många av platserna får konton ta som aldrig släppts in där.
const MAX_OKANDA: usize = 3;
/// Ett konto totalt, oavsett dator.
const MAX_PER_KONTO: usize = 6;
/// Så många insläppta konton minns vi per dator.
const MAX_KANDA: usize = 50;
/// En oanvänd dator som varit borta så här många sekunder kan få ge plats.
const BORTA: u64 = 86400;
/// Ett konto får inte ta alla platser hos en dator.
const MAX_PER_VARD_OCH_KONTO: usize = 2;
const MAX_KOPPLINGAR: usize = 100;
/// Så länge gäller en biljett från Tunnelo, i sekunder.
const BILJETT: u64 = 60;
const MINUT: Duration = Duration::from_secs(60);
const TIMME: Duration = Duration::from_secs(3600);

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
    ip: String,
}

/// En dator i registret.
#[derive(Serialize, Deserialize)]
struct Dator {
    id: String,
    sedd: u64,
    /// Har datorn släppt in någon?
    anvand: bool,
    /// Konton som datorn släppt in, se `Rela::marke`.
    #[serde(default)]
    kanda: Vec<String>,
}

/// En klient som är på väg in eller inne.
struct Koppling {
    id: String,
    epost: String,
    /// Den hemliga adressen som datorn ringde upp på.
    token: String,
    /// Datorn har sagt att den släppt in klienten, nu eller en annan gång.
    kand: bool,
    stang: Arc<Notify>,
}

struct Vantar {
    plats: oneshot::Sender<WebSocket>,
}

#[derive(Default)]
struct Inre {
    /// Offentlig nyckel → dator. Sparas på disk.
    register: HashMap<String, Dator>,
    idn: HashSet<String>,
    vardar: HashMap<String, Vard>,
    vantar: HashMap<String, Vantar>,
    /// Använda biljetter, tills de ändå gått ut.
    forbrukade: HashMap<String, u64>,
    /// Nyckel → (fönstret tar slut, antal).
    takt: HashMap<String, (Instant, u32)>,
    kopplingar: HashMap<u64, Koppling>,
    /// Borttagna konton → biljetter som gått ut till och med då gäller inte.
    stangda: HashMap<String, u64>,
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

fn sigill(nyckel: &[u8], vad: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(nyckel).expect("alla längder duger");
    m.update(vad);
    m.finalize().into_bytes().to_vec()
}
/// Det Tunnelo visar upp för `/intern/*`. Porten är lokal, men det är också
/// webbläsare och andra användare på servern.
pub fn internt(nyckel: &[u8]) -> String {
    B64.encode(sigill(nyckel, b"intern"))
}

/// `base64(json).base64(hmac)`, som `rela_biljett()` i server/fjarr.py gör dem.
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
        let register: HashMap<String, Dator> = match std::fs::read(&inst.register) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Arc::new(Rela {
            inst,
            inre: Mutex::new(Inre {
                idn: register.values().map(|d| d.id.clone()).collect(),
                register,
                ..Inre::default()
            }),
        }))
    }

    /// Högst `antal` per `tid` och nyckel.
    fn far(&self, nyckel: String, antal: u32, tid: Duration) -> bool {
        let (mut i, nu) = (self.inre.lock().unwrap(), Instant::now());
        if i.takt.len() > 50_000 {
            i.takt.retain(|_, (slut, _)| *slut > nu);
            // Hellre börja räkna om än att neka alla för att någon fyllt tabellen.
            if i.takt.len() > 50_000 {
                i.takt.clear();
            }
        }
        let e = i.takt.entry(nyckel).or_insert((nu + tid, 0));
        if e.0 <= nu {
            *e = (nu + tid, 0);
        }
        e.1 += 1;
        e.1 <= antal
    }

    fn spara(&self, i: &Inre) -> std::io::Result<()> {
        let (fil, ny) = (&self.inst.register, self.inst.register.with_extension("ny"));
        std::fs::write(&ny, serde_json::to_vec(&i.register)?)?;
        std::fs::rename(&ny, fil)
    }

    /// Id:t för en nyckel. Nya får ett slumpat, och behåller det så länge datorn används.
    fn id_for(&self, nyckel: &str, ip: &str) -> Result<String, &'static str> {
        if let Some(d) = self.inre.lock().unwrap().register.get_mut(nyckel) {
            d.sedd = nu();
            return Ok(d.id.clone());
        }
        if !self.far(format!("nytt {ip}"), 5, TIMME) {
            return Err("för många nya datorer");
        }
        let mut i = self.inre.lock().unwrap();
        let Inre { register, idn, vardar, .. } = &mut *i;
        let grans = nu().saturating_sub(GLOMS);
        register.retain(|_, d| {
            let kvar = d.anvand || d.sedd > grans || vardar.contains_key(&d.id);
            if !kvar {
                idn.remove(&d.id);
            }
            kvar
        });
        if register.len() >= MAX_REGISTRERADE {
            // Den oanvända som varit borta längst får ge plats.
            let aldst = register
                .iter()
                .filter(|(_, d)| !d.anvand && d.sedd + BORTA < nu() && !vardar.contains_key(&d.id))
                .min_by_key(|(_, d)| d.sedd)
                .map(|(k, _)| k.clone());
            let d = aldst.and_then(|k| register.remove(&k)).ok_or("registret är fullt")?;
            idn.remove(&d.id);
        }
        let id = loop {
            let id = OsRng.gen_range(100_000_000..1_000_000_000u32).to_string();
            if idn.insert(id.clone()) {
                break id;
            }
        };
        register.insert(nyckel.into(), Dator { id: id.clone(), sedd: nu(), anvand: false, kanda: vec![] });
        if let Err(e) = self.spara(&i) {
            eprintln!("registret: {e}");
            i.register.remove(nyckel);
            i.idn.remove(&id);
            return Err("kunde inte spara");
        }
        Ok(id)
    }

    /// Så känns ett konto igen i registret, utan att adressen står där.
    fn marke(&self, id: &str, epost: &str) -> String {
        B64.encode(&sigill(&self.inst.nyckel, format!("kand|{id}|{epost}").as_bytes())[..12])
    }

    /// Datorn säger att den släppt in klienten med `token`. Härefter glöms den
    /// inte, och kontot konkurrerar inte om platserna med främlingar.
    fn inslappt(&self, id: &str, token: &str) {
        let mut i = self.inre.lock().unwrap();
        let Some(k) = i.kopplingar.values_mut().find(|k| k.id == id && k.token == token) else { return };
        k.kand = true;
        let m = self.marke(id, &k.epost);
        let Some(d) = i.register.values_mut().find(|d| d.id == id) else { return };
        if d.kanda.contains(&m) {
            return;
        }
        d.anvand = true;
        d.kanda.insert(0, m);
        d.kanda.truncate(MAX_KANDA);
        if let Err(e) = self.spara(&i) {
            eprintln!("registret: {e}");
        }
    }

    /// Samma dator kan komma igen, till exempel efter ett nätbyte. Den nya gäller,
    /// och den gamla kanalen stängs när dess sändare försvinner.
    fn ny_vard(&self, id: &str, ip: &str, till: mpsc::Sender<String>) -> Option<u64> {
        let mut i = self.inre.lock().unwrap();
        if !i.vardar.contains_key(id) {
            let anvand = i.register.values().any(|d| d.id == id && d.anvand);
            let tak = if anvand { MAX_VARDAR } else { MAX_VARDAR - RESERV };
            if i.vardar.len() >= tak || i.vardar.values().filter(|v| v.ip == ip).count() >= MAX_VARDAR_PER_IP
            {
                return None;
            }
        }
        i.nr += 1;
        let nr = i.nr;
        i.vardar.insert(id.into(), Vard { nr, till, ip: ip.into() });
        Some(nr)
    }
}

/// Bakom Caddy står avsändaren i rubriken, och Caddy skriver över en påhittad.
/// Ett hushåll med IPv6 har ett helt nät: räkna det som en adress.
fn avsandare(h: &HeaderMap, a: SocketAddr) -> String {
    let ip = h
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next()?.trim().parse().ok())
        .unwrap_or(a.ip());
    match ip.to_canonical() {
        IpAddr::V6(v) => format!("{:x?}", &v.segments()[..4]),
        v => v.to_string(),
    }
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
        .route("/intern/stang", post(stang_konto))
        .with_state(r)
}

fn villkor(ws: WebSocketUpgrade, max: usize) -> WebSocketUpgrade {
    ws.max_message_size(max).max_frame_size(max).write_buffer_size(0).max_write_buffer_size(2 * MAX_RAM)
}

// --- Värden ----------------------------------------------------------------

async fn vard(
    State(r): State<Rel>,
    ConnectInfo(a): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = avsandare(&h, a);
    if !r.far(format!("vard {ip}"), 60, MINUT) {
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
    let Some(nr) = r.ny_vard(&id, &ip, till) else {
        return stang(&mut s, "för många datorer just nu").await;
    };
    let ut = tjana(&r, &mut s, &id, &mut ko).await;
    let mut i = r.inre.lock().unwrap();
    if i.vardar.get(&id).is_some_and(|v| v.nr == nr) {
        i.vardar.remove(&id);
    }
    ut
}

async fn skicka(s: &mut WebSocket, m: Message) -> Result<(), axum::Error> {
    timeout(HANDSKAKNING, s.send(m)).await.map_err(axum::Error::new)?
}

#[derive(Deserialize)]
struct Inslappt {
    klar: String,
}

async fn tjana(
    r: &Rela,
    s: &mut WebSocket,
    id: &str,
    ko: &mut mpsc::Receiver<String>,
) -> Result<(), axum::Error> {
    skicka(s, Message::text(serde_json::json!({"id": id}).to_string())).await?;
    let mut puls = tokio::time::interval(PULS);
    let mut hord = Instant::now();
    loop {
        tokio::select! {
            m = ko.recv() => match m {
                Some(m) => skicka(s, Message::text(m)).await?,
                None => return stang(s, "ersatt av en ny anslutning").await,
            },
            m = s.recv() => match m {
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(m)) => {
                    hord = Instant::now();
                    if let Message::Text(t) = m {
                        if let Ok(k) = serde_json::from_str::<Inslappt>(&t) {
                            r.inslappt(id, &k.klar);
                        }
                    }
                }
                Some(Err(e)) => return Err(e),
            },
            _ = puls.tick() => {
                if hord.elapsed() > TYST {
                    return Ok(());
                }
                skicka(s, Message::Ping(Default::default())).await?;
            }
        }
    }
}

async fn stang(s: &mut WebSocket, varfor: &'static str) -> Result<(), axum::Error> {
    skicka(s, Message::Close(Some(CloseFrame { code: 4000, reason: varfor.into() }))).await
}

/// Värden ringer upp för en viss klient. Token är hemlig och gäller en gång.
async fn data(State(r): State<Rel>, Path(token): Path<String>, ws: WebSocketUpgrade) -> Response {
    let Some(v) = r.inre.lock().unwrap().vantar.remove(&token) else {
        return nej(StatusCode::NOT_FOUND, "ingen väntar");
    };
    villkor(ws, MAX_RAM).on_upgrade(move |s| async move {
        let _ = v.plats.send(s);
    })
}

// --- Klienten --------------------------------------------------------------

#[derive(Deserialize)]
struct Fraga {
    biljett: String,
}

async fn klient(
    State(r): State<Rel>,
    h: HeaderMap,
    Query(f): Query<Fraga>,
    ws: WebSocketUpgrade,
) -> Response {
    // Webbläsare skickar alltid med ursprunget. Program behöver inte, de har
    // ändå fått sin biljett av en inloggad användare.
    if let (Some(u), Some(vi)) = (h.get("origin"), &r.inst.ursprung) {
        if u.as_bytes() != vi.as_bytes() {
            return nej(StatusCode::FORBIDDEN, "fel ursprung");
        }
    }
    let nu = nu();
    let Some(b) = las_biljett(&f.biljett, &r.inst.nyckel, nu) else {
        return nej(StatusCode::FORBIDDEN, "ogiltig biljett");
    };
    {
        let mut i = r.inre.lock().unwrap();
        i.forbrukade.retain(|_, ut| *ut > nu);
        if i.forbrukade.insert(b.nr.clone(), b.ut).is_some() {
            return nej(StatusCode::FORBIDDEN, "biljetten är använd");
        }
    }
    // Kontot först. Annars kan ett enda konto fylla tabellen med påhittade id:n.
    if !r.far(format!("fran {}", b.epost), 30, MINUT) {
        return nej(StatusCode::TOO_MANY_REQUESTS, "för många försök, vänta en minut");
    }
    let finns = r.inre.lock().unwrap().idn.contains(&b.id);
    if finns && !r.far(format!("till {} {}", b.id, b.epost), 12, MINUT) {
        return nej(StatusCode::TOO_MANY_REQUESTS, "för många försök, vänta en minut");
    }
    villkor(ws, MAX_RAM).on_upgrade(move |s| koppla(r, b, s))
}

/// Platsen lämnas tillbaka även om något går fel på vägen.
struct Plats(Rel, u64, String);
impl Drop for Plats {
    fn drop(&mut self) {
        let mut i = self.0.inre.lock().unwrap();
        i.kopplingar.remove(&self.1);
        i.vantar.remove(&self.2);
    }
}

async fn koppla(r: Rel, b: Biljett, mut s: WebSocket) {
    let (hemlig, stangd) = (token(), Arc::new(Notify::new()));
    let (plats, vantar) = oneshot::channel();
    let till = {
        let mut i = r.inre.lock().unwrap();
        let hos = i.kopplingar.values().filter(|k| k.id == b.id).count();
        let mina = i.kopplingar.values().filter(|k| k.id == b.id && k.epost == b.epost).count();
        let kontots = i.kopplingar.values().filter(|k| k.epost == b.epost).count();
        let okanda = i.kopplingar.values().filter(|k| k.id == b.id && !k.kand).count();
        let marke = r.marke(&b.id, &b.epost);
        let kand = i.register.values().any(|d| d.id == b.id && d.kanda.contains(&marke));
        let fullt = i.kopplingar.len() >= MAX_KOPPLINGAR
            || kontots >= MAX_PER_KONTO
            || hos >= MAX_PER_VARD
            || mina >= MAX_PER_VARD_OCH_KONTO
            || (!kand && okanda >= MAX_OKANDA);
        match i.vardar.get(&b.id).map(|v| v.till.clone()) {
            _ if i.stangda.get(&b.epost).is_some_and(|t| b.ut <= *t) => Err("nekad"),
            None => Err("offline"),
            Some(_) if fullt => Err("upptagen"),
            Some(t) => {
                i.nr += 1;
                let nr = i.nr;
                i.kopplingar.insert(
                    nr,
                    Koppling {
                        id: b.id.clone(),
                        epost: b.epost.clone(),
                        token: hemlig.clone(),
                        kand,
                        stang: stangd.clone(),
                    },
                );
                i.vantar.insert(hemlig.clone(), Vantar { plats });
                Ok((t, nr))
            }
        }
    };
    let (till, nr) = match till {
        Ok(t) => t,
        Err(e) => {
            let _ = stang(&mut s, e).await;
            return;
        }
    };
    let _plats = Plats(r.clone(), nr, hemlig.clone());
    let m = serde_json::json!({"anslut": hemlig, "epost": b.epost}).to_string();
    let vard = match till.try_send(m) {
        Ok(()) => timeout(UPPRINGNING, vantar).await.ok().and_then(|v| v.ok()),
        Err(_) => None,
    };
    let Some(vard) = vard else {
        let _ = stang(&mut s, "offline").await;
        return;
    };
    tokio::select! {
        _ = ihop(s, vard) => {}
        _ = stangd.notified() => {} // kontot är borttaget
    }
}

/// Pumpar åt båda håll tills någon lägger på. Läser inte nästa förrän det förra
/// gått iväg, så en långsam mottagare bromsar sändaren i stället för att fylla
/// minnet.
async fn ihop(a: WebSocket, b: WebSocket) {
    let ((mut au, mut ai), (mut bu, mut bi)) = (a.split(), b.split());
    async fn pump(
        fran: &mut (impl StreamExt<Item = Result<Message, axum::Error>> + Unpin),
        till: &mut (impl SinkExt<Message, Error = axum::Error> + Unpin),
    ) {
        while let Ok(Some(Ok(m))) = timeout(Duration::from_secs(180), fran.next()).await {
            match m {
                Message::Binary(_) => {
                    if !matches!(timeout(SANDNING, till.send(m)).await, Ok(Ok(()))) {
                        return;
                    }
                }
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
    })
    .await;
}

// --- Åt Tunnelo ------------------------------------------------------------

#[derive(Deserialize)]
struct Idn {
    id: String,
    epost: String,
}
fn fran_tunnelo(r: &Rela, h: &HeaderMap) -> bool {
    let visat = h.get("x-tunnelo-rela").and_then(|v| B64.decode(v.as_bytes()).ok()).unwrap_or_default();
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(&r.inst.nyckel).expect("alla längder duger");
    m.update(b"intern");
    m.verify_slice(&visat).is_ok()
}
/// Är datorerna igång? Svarar bara om dem där kontot släppts in, annars vore
/// det ett sätt att leta fram andras.
async fn lage(State(r): State<Rel>, h: HeaderMap, Query(f): Query<Idn>) -> Response {
    if !fran_tunnelo(&r, &h) {
        return nej(StatusCode::FORBIDDEN, "bara Tunnelo");
    }
    let i = r.inre.lock().unwrap();
    let fragade: HashSet<&str> = f.id.split(',').take(200).collect();
    let mina = i
        .register
        .values()
        .filter(|d| fragade.contains(d.id.as_str()) && d.kanda.contains(&r.marke(&d.id, &f.epost)));
    Json(mina.map(|d| (d.id.clone(), i.vardar.contains_key(&d.id))).collect::<HashMap<_, _>>())
        .into_response()
}

#[derive(Deserialize)]
struct Konto {
    epost: String,
}
/// Kontot är borttaget: stäng det som pågår, och biljetter som redan delats ut.
async fn stang_konto(State(r): State<Rel>, h: HeaderMap, Query(f): Query<Konto>) -> StatusCode {
    if !fran_tunnelo(&r, &h) {
        return StatusCode::FORBIDDEN;
    }
    let (mut i, nu) = (r.inre.lock().unwrap(), nu());
    i.stangda.retain(|_, t| *t > nu);
    i.stangda.insert(f.epost.clone(), nu + BILJETT);
    i.kopplingar.values().filter(|k| k.epost == f.epost).for_each(|k| k.stang.notify_one());
    StatusCode::NO_CONTENT
}
