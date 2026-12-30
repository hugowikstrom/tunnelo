//! Det som nätet och fönstret delar.

use crate::konfig::{self, Godkand, Konfig};
use crate::sparr::{Framlingar, Kod, Sparr};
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
    /// Varför den ska kopplas ner, när det är dags.
    stang: watch::Sender<Varfor>,
    /// Med lösenordet: enhetens nyckel, och lösenordsfilen som gällde då.
    med: Option<(Vec<u8>, Option<String>)>,
    /// Var lösenordet redan pausat när den kom?
    pausad: bool,
}
pub type Varfor = Option<&'static str>;
/// Klienten översätter dem.
pub const AVBRUTEN: &str = "Anslutningen avbröts vid datorn.";
const INTE_LANGRE: &str = "Enheten får inte längre ansluta till datorn.";
const DELAS_INTE: &str = "Skärmen delades inte. Någon vid datorn måste godkänna det.";

pub struct Inre {
    pub konfig: Konfig,
    pub id: Option<String>,
    pub nat: Nat,
    /// Ingen kod utan någon vid datorn som kan läsa upp den och godkänna.
    pub kod: Option<Kod>,
    /// Varje godkänd enhet har sin egen spärr, så att ingen kan låsa ute ägaren
    /// genom att gissa.
    framlingar: Framlingar,
    sparrar: HashMap<Vec<u8>, Sparr>,
    /// Något om åtkomsten ändrades medan någon var ansluten.
    pub varning: Option<String>,
    /// Som `Konfig::pausad`, ifall den inte gick att spara.
    avbruten: bool,
    vid_start: Option<(Option<String>, Vec<String>)>,
    pub fragor: Vec<Fraga>,
    pub aktiva: Vec<Aktiv>,
    pub logg: VecDeque<String>,
    nr: u64,
}

impl Aktiv {
    /// Den första orsaken gäller.
    fn stang(&self, v: &'static str) -> bool {
        self.stang.send_if_modified(|s| {
            s.is_none() && {
                *s = Some(v);
                true
            }
        })
    }
}
impl Inre {
    pub fn pausad(&self) -> bool {
        self.avbruten || self.konfig.pausad
    }
    /// Får enheten vara här med lösenordet som gällde när den kom?
    fn galler(&self, (nyckel, losen): &(Vec<u8>, Option<String>)) -> bool {
        let nu = self.konfig.atkomst().0;
        !self.pausad() && nu.is_some() && nu == *losen && self.konfig.ar_godkand(nyckel)
    }
    fn stang_alla(&self, v: &'static str) {
        self.aktiva.iter().for_each(|a| {
            a.stang(v);
        });
    }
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
            konfig,
            id: None,
            nat: Nat::Ansluter,
            kod: fonster.then(|| Kod::ny(Instant::now())),
            framlingar: Framlingar::default(),
            sparrar: HashMap::new(),
            varning: None,
            avbruten: false,
            vid_start: None,
            fragor: vec![],
            aktiva: vec![],
            logg: VecDeque::new(),
            nr: 0,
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
                if i.pausad() {
                    return None;
                }
                let f = i.konfig.losen()?;
                let ja = if i.konfig.ar_godkand(enhet) {
                    i.sparrar.entry(enhet.to_vec()).or_default().forsok(nu)
                } else {
                    i.framlingar.forsok(nu, konto)
                };
                ja.then_some((f, 0))
            }
        })
    }
    /// `false` om koden redan använts av någon annan.
    pub fn ratt(&self, satt: Satt, enhet: &[u8], konto: &str, nr: u64) -> bool {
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
                    None => i.framlingar.ratt(konto),
                }
                true
            }
        })
    }

    /// Får enheten komma in? Väntar vid behov på ett svar vid datorn.
    pub async fn godkand(&self, enhet: &Enhet, epost: &str, satt: Satt) -> bool {
        if satt == Satt::Losen
            && self.med(|i| i.konfig.las_om().is_ok() && i.konfig.ar_godkand(&enhet.nyckel))
        {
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
            i.fragor.push(Fraga {
                nr: i.nr,
                enhet: enhet.clone(),
                epost: epost.into(),
                satt,
                svar: Some(svar),
            });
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
        self.logga(format!(
            "{}: {} ({})  →  tunnelo-vard --godkann \"{}\"",
            t("Ny enhet väntar", "New device waiting"),
            g.namn,
            g.fingeravtryck,
            g.fingeravtryck
        ));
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
    /// `None` om åtkomsten stängdes medan klienten var på väg in.
    pub fn borja(&self, satt: Satt, enhet: &Enhet, epost: &str) -> Option<(u64, watch::Receiver<Varfor>)> {
        let (stang, hor) = watch::channel(None);
        let nr = self.med(|i| {
            let med = (satt == Satt::Losen).then(|| (enhet.nyckel.clone(), i.konfig.atkomst().0));
            if med.as_ref().is_some_and(|m| i.konfig.las_om().is_err() || !i.galler(m)) {
                return None;
            }
            i.nr += 1;
            if i.aktiva.is_empty() && i.konfig.las_om().is_ok() {
                i.vid_start = Some(i.konfig.atkomst());
            }
            i.aktiva.push(Aktiv {
                nr: i.nr,
                namn: enhet.namn.clone(),
                epost: epost.into(),
                sedan: Instant::now(),
                stang,
                med,
                pausad: i.pausad(),
            });
            Some(i.nr)
        })?;
        Some((nr, hor))
    }
    pub fn slut(&self, nr: u64) {
        let andrat = self.med(|i| {
            i.aktiva.retain(|a| a.nr != nr);
            // Den som styr skärmen kan öppna en terminal och ge sig själv åtkomst.
            i.aktiva.is_empty()
                && i.konfig.las_om().is_ok()
                && i.vid_start.take().is_some_and(|f| f != i.konfig.atkomst())
        });
        if andrat {
            let v = t("Lösenordet eller de godkända enheterna ändrades medan någon var ansluten. Kontrollera att det var du.",
                "The password or the approved devices were changed while someone was connected. Check that it was you.");
            self.logga(v.into());
            self.med(|i| i.varning = Some(v.into()));
        }
    }
    pub fn glom_enhet(&self, e: &Godkand) -> Result<(), crate::Fel> {
        self.med(|i| i.konfig.glom(&e.nyckel))?;
        self.vakta();
        Ok(())
    }

    /// Någon vid datorn vill att det tar slut nu. Klienten har kvar lösenordet
    /// och kan komma tillbaka på en halv sekund, så det gäller inte heller
    /// förrän någon här släpper på igen.
    pub fn avbryt(&self) {
        let r = self.med(|i| {
            i.stang_alla(AVBRUTEN);
            let r = i.konfig.pausa(true);
            i.avbruten = r.is_err();
            r
        });
        self.logga(t("Avbrutet här. Lösenordet är pausat.", "Stopped here. The password is paused.").into());
        if let Err(e) = r {
            self.logga(format!("{}: {e}", t("Pausen gick inte att spara", "Could not save the pause")));
        }
    }
    pub fn satt_losen(&self, l: Option<&str>) -> Result<(), crate::Fel> {
        self.med(|i| {
            i.konfig.satt_losen(l)?;
            i.avbruten &= l.is_none();
            Ok(())
        })
    }
    pub fn slapp_pa(&self) -> Result<(), crate::Fel> {
        self.med(|i| {
            i.konfig.pausa(false)?;
            i.avbruten = false;
            Ok(())
        })
    }
    /// Skärmen går inte att visa: be klienten vänta på någon vid datorn.
    pub fn delas_inte(&self) {
        self.med(|i| i.stang_alla(DELAS_INTE));
    }
    /// Kopplar ner dem som inte längre får vara här. Kommandoraden kan ha tagit
    /// bort enheten eller lösenordet.
    pub fn vakta(&self) {
        if self.titta(|i| i.aktiva.is_empty()) {
            return;
        }
        let andrat = self.med(|i| {
            if i.konfig.las_om().is_err() {
                return false;
            }
            let v = if i.pausad() { AVBRUTEN } else { INTE_LANGRE };
            let bort: Vec<_> = i
                .aktiva
                .iter()
                .filter(|a| match &a.med {
                    Some(m) => !i.galler(m),
                    // Godkänd av någon här. Den störs bara av en paus som kommit efteråt.
                    None => i.pausad() && !a.pausad,
                })
                .collect();
            bort.iter().fold(false, |f, a| a.stang(v) | f)
        });
        if andrat {
            self.logga(
                t("Åtkomsten ändrades: anslutningen stängs.", "Access changed: closing the connection.")
                    .into(),
            );
        }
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

#[cfg(test)]
mod prov {
    use super::*;

    fn enhet(n: u8) -> Enhet {
        Enhet { nyckel: vec![n; 65], namn: n.to_string() }
    }
    fn nytt(namn: &str) -> (Tillstand, std::path::PathBuf) {
        let k = std::env::temp_dir().join(format!("vard-{namn}-{}", std::process::id()));
        let ti = Tillstand::ny(Konfig::ur(&k).unwrap(), true);
        ti.satt_losen(Some("blå cykel under bron")).unwrap();
        ti.med(|i| i.konfig.godkann(konfig::godkand(&enhet(1)))).unwrap();
        (ti, k)
    }

    #[test]
    fn avbryt_haller_ute_tills_nagon_slapper_pa() {
        let (ti, k) = nytt("avbryt");
        let e = enhet(1);
        assert!(ti.forsok(Satt::Losen, &e.nyckel, "a").is_some());
        let (nr, stang) = ti.borja(Satt::Losen, &e, "a").unwrap();
        ti.avbryt();
        assert_eq!(*stang.borrow(), Some(AVBRUTEN));
        ti.slut(nr);
        assert!(ti.forsok(Satt::Losen, &e.nyckel, "a").is_none());
        assert!(ti.borja(Satt::Losen, &e, "a").is_none(), "den som redan var på väg in");
        // Pausen finns kvar efter en omstart.
        assert!(Tillstand::ny(Konfig::ur(&k).unwrap(), true).forsok(Satt::Losen, &e.nyckel, "a").is_none());
        // Koden går fortfarande, för den godkänns av någon här.
        assert!(ti.forsok(Satt::Kod, &e.nyckel, "a").is_some());
        // Från kommandoraden, medan det här programmet kör.
        Konfig::ur(&k).unwrap().pausa(false).unwrap();
        assert!(ti.forsok(Satt::Losen, &e.nyckel, "a").is_some());
        ti.avbryt();
        ti.slapp_pa().unwrap();
        assert!(ti.forsok(Satt::Losen, &e.nyckel, "a").is_some());
        std::fs::remove_dir_all(k).unwrap();
    }

    #[test]
    fn kommandoraden_bryter_det_som_pagar() {
        let (ti, k) = nytt("vakta");
        let annan = || Konfig::ur(&k).unwrap();
        let (e, o) = (enhet(1), enhet(2));
        let borja = |s, e| ti.borja(s, e, "a").unwrap();
        let (kod, s0) = borja(Satt::Kod, &o);
        let (n1, s1) = borja(Satt::Losen, &e);
        ti.vakta();
        assert!(s0.borrow().is_none() && s1.borrow().is_none());
        annan().glom(&konfig::godkand(&e).nyckel).unwrap();
        ti.vakta();
        assert_eq!((*s0.borrow(), *s1.borrow()), (None, Some(INTE_LANGRE)));
        ti.slut(n1);
        annan().pausa(true).unwrap();
        ti.forsok(Satt::Losen, &e.nyckel, "a"); // läser om filen före vakten
        ti.vakta();
        assert_eq!(*s0.borrow(), Some(AVBRUTEN));
        ti.slut(kod);
        // Den som släpps in med kod medan lösenordet är pausat får vara kvar.
        let (_, s3) = borja(Satt::Kod, &o);
        ti.vakta();
        assert!(s3.borrow().is_none());
        std::fs::remove_dir_all(k).unwrap();
    }
}
