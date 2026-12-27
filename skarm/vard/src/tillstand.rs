//! Det som nätet och fönstret delar.

use crate::konfig::{self, Godkand, Konfig};
use crate::sparr::{Kod, Sparr};
use crate::sprak::t;
use sakerhet::enhet::Enhet;
use sakerhet::{Losenfil, Satt};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

#[derive(Clone, PartialEq)]
pub enum Nat {
    Ansluter,
    Uppe,
    Fel(String),
}

/// Någon väntar på att den vid datorn svarar.
pub struct Fraga {
    pub nr: u64,
    pub enhet: Enhet,
    /// Tunnelo-kontot, enligt relät.
    pub epost: String,
    pub satt: Satt,
    svar: Option<oneshot::Sender<bool>>,
}

pub struct Aktiv {
    pub nr: u64,
    pub namn: String,
    pub epost: String,
    pub sedan: Instant,
    pub stang: watch::Sender<bool>,
}

pub struct Inre {
    pub konfig: Konfig,
    pub id: Option<String>,
    pub nat: Nat,
    /// Ingen kod utan någon vid datorn som kan läsa upp den och godkänna.
    pub kod: Option<Kod>,
    /// Okända enheter delar en spärr. Varje godkänd enhet har sin egen, så att
    /// ingen kan låsa ute ägaren genom att gissa.
    sparr: Sparr,
    sparrar: HashMap<Vec<u8>, Sparr>,
    /// Något om åtkomsten ändrades medan någon var ansluten.
    pub varning: Option<String>,
    vid_start: Option<(Option<String>, Vec<String>)>,
    pub fragor: Vec<Fraga>,
    pub aktiva: Vec<Aktiv>,
    pub logg: VecDeque<String>,
    nr: u64,
}

#[derive(Clone)]
pub struct Tillstand {
    inre: Arc<Mutex<Inre>>,
    /// Väcker fönstret.
    vack: Arc<Mutex<Option<Box<dyn Fn() + Send>>>>,
    pub fonster: bool,
}

const SVARSTID: Duration = Duration::from_secs(120);

impl Tillstand {
    pub fn ny(konfig: Konfig, fonster: bool) -> Self {
        let inre = Inre {
            konfig, id: None, nat: Nat::Ansluter, kod: fonster.then(|| Kod::ny(Instant::now())), sparr: Sparr::default(), sparrar: HashMap::new(), varning: None, vid_start: None,
            fragor: vec![], aktiva: vec![], logg: VecDeque::new(), nr: 0,
        };
        Tillstand { inre: Arc::new(Mutex::new(inre)), vack: Arc::default(), fonster }
    }
    pub fn med<T>(&self, f: impl FnOnce(&mut Inre) -> T) -> T {
        let r = f(&mut self.inre.lock().unwrap());
        if let Some(v) = &*self.vack.lock().unwrap() {
            v();
        }
        r
    }
    /// Som `med`, men för den som bara tittar.
    pub fn titta<T>(&self, f: impl FnOnce(&Inre) -> T) -> T {
        f(&self.inre.lock().unwrap())
    }
    pub fn satt_vackare(&self, f: impl Fn() + Send + 'static) {
        *self.vack.lock().unwrap() = Some(Box::new(f));
    }
    pub fn logga(&self, rad: String) {
        eprintln!("{rad}");
        self.med(|i| {
            i.logg.push_front(format!("{}  {rad}", klockan()));
            i.logg.truncate(100);
        });
    }

    /// Lösenordsfilen att pröva mot, om ett försök är tillåtet just nu, och
    /// kodens nummer. `enhet` har visat att den har nyckeln, `konto` är relätets ord.
    pub fn forsok(&self, satt: Satt, enhet: &[u8], konto: &str) -> Option<(Losenfil, u64)> {
        let nu = Instant::now();
        self.med(|i| match satt {
            Satt::Kod if i.aktiva.is_empty() => {
                let k = i.kod.as_mut()?;
                Some((k.forsok(nu, konto)?, k.nr))
            }
            Satt::Kod => None,
            Satt::Losen => {
                i.konfig.las_om().ok()?;
                let f = i.konfig.losen()?;
                let s = if i.konfig.ar_godkand(enhet) { i.sparrar.entry(enhet.to_vec()).or_default() } else { &mut i.sparr };
                s.forsok(nu).then_some((f, 0))
            }
        })
    }
    /// `false` om koden redan använts av någon annan.
    pub fn ratt(&self, satt: Satt, enhet: &[u8], nr: u64) -> bool {
        self.med(|i| match satt {
            // Koden är förbrukad i samma ögonblick som den fungerat.
            Satt::Kod => {
                let min = i.kod.as_ref().is_some_and(|k| k.nr == nr);
                if min {
                    i.kod = Some(Kod::ny(Instant::now()));
                }
                min
            }
            Satt::Losen => {
                match i.sparrar.get_mut(enhet) {
                    Some(s) => s.ratt(),
                    None => i.sparr.ratt(),
                }
                true
            }
        })
    }

    /// Får enheten komma in? Väntar vid behov på ett svar vid datorn.
    pub async fn godkand(&self, enhet: &Enhet, epost: &str, satt: Satt) -> bool {
        if satt == Satt::Losen && self.med(|i| i.konfig.las_om().is_ok() && i.konfig.ar_godkand(&enhet.nyckel)) {
            return true;
        }
        // Den som redan styr skärmen skulle kunna trycka Godkänn åt en annan.
        if self.titta(|i| !i.aktiva.is_empty()) {
            return false;
        }
        if !self.fonster {
            return self.godkand_i_filen(enhet).await;
        }
        let (svar, vantar) = oneshot::channel();
        let nr = self.med(|i| {
            i.nr += 1;
            i.fragor.push(Fraga { nr: i.nr, enhet: enhet.clone(), epost: epost.into(), satt, svar: Some(svar) });
            i.nr
        });
        let stada = Stada(self, nr);
        let ja = tokio::time::timeout(SVARSTID, vantar).await.is_ok_and(|v| v.unwrap_or(false));
        drop(stada);
        // Med lösenordet kommer enheten tillbaka när ingen sitter här.
        if ja && satt == Satt::Losen {
            if let Err(e) = self.med(|i| i.konfig.godkann(konfig::godkand(enhet))) {
                self.logga(format!("{}: {e}", t("Kunde inte spara enheten", "Could not save the device")));
            }
        }
        ja
    }

    /// Utan fönster godkänns enheten med `tunnelo-vard --godkann`, från ett annat
    /// skal på datorn.
    async fn godkand_i_filen(&self, enhet: &Enhet) -> bool {
        let g = konfig::godkand(enhet);
        self.logga(format!("{}: {} ({})  →  tunnelo-vard --godkann \"{}\"", t("Ny enhet väntar", "New device waiting"), g.namn, g.fingeravtryck, g.fingeravtryck));
        if self.med(|i| i.konfig.lagg_i_vantan(g)).is_err() {
            return false;
        }
        for _ in 0..SVARSTID.as_secs() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.med(|i| i.konfig.las_om().is_ok() && i.konfig.ar_godkand(&enhet.nyckel)) {
                return true;
            }
        }
        false
    }

    pub fn svara(&self, nr: u64, ja: bool) {
        self.med(|i| {
            let ja = ja && i.aktiva.is_empty();
            if let Some(s) = i.fragor.iter_mut().find(|f| f.nr == nr).and_then(|f| f.svar.take()) {
                let _ = s.send(ja);
            }
            i.fragor.retain(|f| f.nr != nr);
        });
    }
    pub fn borja(&self, namn: &str, epost: &str) -> (u64, watch::Receiver<bool>) {
        let (stang, hor) = watch::channel(false);
        let nr = self.med(|i| {
            i.nr += 1;
            if i.aktiva.is_empty() && i.konfig.las_om().is_ok() {
                i.vid_start = Some(i.konfig.atkomst());
            }
            i.aktiva.push(Aktiv { nr: i.nr, namn: namn.into(), epost: epost.into(), sedan: Instant::now(), stang });
            i.nr
        });
        (nr, hor)
    }
    pub fn slut(&self, nr: u64) {
        let andrat = self.med(|i| {
            i.aktiva.retain(|a| a.nr != nr);
            // Den som styr skärmen kan öppna en terminal och ge sig själv åtkomst.
            i.aktiva.is_empty() && i.konfig.las_om().is_ok() && i.vid_start.take().is_some_and(|f| f != i.konfig.atkomst())
        });
        if andrat {
            let v = t("Lösenordet eller de godkända enheterna ändrades medan någon var ansluten. Kontrollera att det var du.",
                "The password or the approved devices were changed while someone was connected. Check that it was you.");
            self.logga(v.into());
            self.med(|i| i.varning = Some(v.into()));
        }
    }
    /// Tar bort en enhet, och kopplar ner alla: någon av dem kan vara den.
    pub fn glom_enhet(&self, e: &Godkand) {
        self.med(|i| {
            if let Err(e) = i.konfig.glom(&e.nyckel) {
                eprintln!("{e}");
            }
            i.aktiva.iter().for_each(|a| { let _ = a.stang.send(true); });
        });
    }
}

/// Frågan försvinner om den som ansluter ger upp.
struct Stada<'a>(&'a Tillstand, u64);
impl Drop for Stada<'_> {
    fn drop(&mut self) {
        self.0.med(|i| i.fragor.retain(|f| f.nr != self.1));
    }
}

fn klockan() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{:02}:{:02} UTC", s / 3600 % 24, s / 60 % 60)
}
