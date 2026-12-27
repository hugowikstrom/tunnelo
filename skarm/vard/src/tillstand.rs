//! Det som nätet och fönstret delar.

use crate::konfig::{self, Godkand, Konfig};
use crate::sparr::{Kod, Sparr};
use crate::sprak::t;
use sakerhet::enhet::Enhet;
use sakerhet::{Losenfil, Satt};
use std::collections::VecDeque;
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
    pub sparr: Sparr,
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
            konfig, id: None, nat: Nat::Ansluter, kod: fonster.then(|| Kod::ny(Instant::now())), sparr: Sparr::default(),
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

    /// Lösenordsfilen att pröva mot, om ett försök är tillåtet just nu.
    pub fn forsok(&self, satt: Satt) -> Option<Losenfil> {
        let nu = Instant::now();
        self.med(|i| match satt {
            Satt::Kod if i.aktiva.is_empty() => i.kod.as_mut()?.forsok(nu),
            Satt::Kod => None,
            Satt::Losen => {
                let f = i.konfig.losen()?;
                i.sparr.forsok(nu).then_some(f)
            }
        })
    }
    pub fn ratt(&self, satt: Satt) {
        self.med(|i| match satt {
            // Koden är förbrukad i samma ögonblick som den fungerat.
            Satt::Kod => i.kod = Some(Kod::ny(Instant::now())),
            Satt::Losen => i.sparr.ratt(),
        });
    }

    /// Får enheten komma in? Väntar vid behov på ett svar vid datorn.
    pub async fn godkand(&self, enhet: &Enhet, epost: &str, satt: Satt) -> bool {
        if satt == Satt::Losen && self.titta(|i| i.konfig.ar_godkand(&enhet.nyckel)) {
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
        let nytt = self.med(|i| {
            i.konfig.vantar.retain(|e| e.nyckel != g.nyckel);
            i.konfig.vantar.insert(0, g.clone());
            i.konfig.vantar.truncate(10);
            i.konfig.spara()
        });
        if nytt.is_err() {
            return false;
        }
        for _ in 0..SVARSTID.as_secs() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Ok(k) = Konfig::las() else { continue };
            if k.ar_godkand(&enhet.nyckel) {
                self.med(|i| i.konfig = k);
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
            i.aktiva.push(Aktiv { nr: i.nr, namn: namn.into(), epost: epost.into(), sedan: Instant::now(), stang });
            i.nr
        });
        (nr, hor)
    }
    pub fn slut(&self, nr: u64) {
        self.med(|i| i.aktiva.retain(|a| a.nr != nr));
    }
    /// Tar bort en enhet, och kopplar ner alla: någon av dem kan vara den.
    pub fn glom_enhet(&self, e: &Godkand) {
        self.med(|i| {
            i.konfig.enheter.retain(|x| x.nyckel != e.nyckel);
            let _ = i.konfig.spara();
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
