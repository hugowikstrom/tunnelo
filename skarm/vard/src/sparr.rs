//! Gissningsskyddet. Relät går inte att lita på, så här räknas allt om.

use sakerhet::{losen, Losenfil};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const KOD_GALLER: Duration = Duration::from_secs(600);
/// Per konto, så att en som gissar inte förbrukar koden för den rätta.
const KOD_FORSOK: u32 = 5;
/// Och totalt. Koden har 31^8 möjligheter.
const KOD_ALLA: u32 = 50;
/// Så många fel är gratis innan väntan börjar.
const GRATIS: u32 = 3;
const LANGST: Duration = Duration::from_secs(300);

pub struct Kod {
    pub text: String,
    /// Skiljer koden från den som ersätter den.
    pub nr: u64,
    fil: Losenfil,
    pub fodd: Instant,
    forsok: HashMap<String, u32>,
}

impl Kod {
    pub fn ny(nu: Instant) -> Self {
        let text = losen::ny_kod();
        Kod { fil: Losenfil::ny(&losen::stada_kod(&text)), nr: rand::random(), text, fodd: nu, forsok: HashMap::new() }
    }
    pub fn galler(&self, nu: Instant) -> bool {
        nu - self.fodd < KOD_GALLER && self.forsok.values().sum::<u32>() < KOD_ALLA
    }
    /// Ett försök räknas innan det prövas: avbryter någon mitt i har de ändå
    /// förbrukat det.
    pub fn forsok(&mut self, nu: Instant, konto: &str) -> Option<Losenfil> {
        if !self.galler(nu) || self.forsok.get(konto).is_some_and(|n| *n >= KOD_FORSOK) {
            return None;
        }
        *self.forsok.entry(konto.into()).or_default() += 1;
        Some(self.fil.clone())
    }
}

#[derive(Default)]
pub struct Sparr {
    fel: u32,
    inte_fore: Option<Instant>,
}

impl Sparr {
    pub fn forsok(&mut self, nu: Instant) -> bool {
        if self.inte_fore.is_some_and(|t| nu < t) {
            return false;
        }
        self.fel += 1;
        if self.fel > GRATIS {
            let s = Duration::from_secs(1 << (self.fel - GRATIS).min(12));
            self.inte_fore = Some(nu + s.min(LANGST));
        }
        true
    }
    pub fn ratt(&mut self) {
        *self = Sparr::default();
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn koden_tar_slut_och_gar_ut() {
        let t = Instant::now();
        let mut k = Kod::ny(t);
        assert!((0..KOD_FORSOK).all(|_| k.forsok(t, "ond").is_some()));
        assert!(k.forsok(t, "ond").is_none());
        assert!(k.forsok(t, "god").is_some());
        assert_eq!((0..200).filter(|n| k.forsok(t, &n.to_string()).is_some()).count() as u32, KOD_ALLA - KOD_FORSOK - 1);
        let mut k = Kod::ny(t);
        assert!(k.forsok(t + KOD_GALLER, "god").is_none());
    }

    #[test]
    fn massgissning_gar_allt_langsammare() {
        let (t, mut s, mut n) = (Instant::now(), Sparr::default(), 0);
        for sek in 0..86_400 {
            n += s.forsok(t + Duration::from_secs(sek)) as u32;
        }
        assert!(n < 310, "{n} försök på ett dygn");
        s.ratt();
        assert!(s.forsok(t));
    }
}
