//! Gissningsskyddet. Relät går inte att lita på, så här räknas allt om.

use sakerhet::{losen, Losenfil};
use std::time::{Duration, Instant};

pub const KOD_GALLER: Duration = Duration::from_secs(600);
const KOD_FORSOK: u32 = 5;
/// Så många fel är gratis innan väntan börjar.
const GRATIS: u32 = 3;
const LANGST: Duration = Duration::from_secs(300);

pub struct Kod {
    pub text: String,
    fil: Losenfil,
    pub fodd: Instant,
    forsok: u32,
}

impl Kod {
    pub fn ny(nu: Instant) -> Self {
        let text = losen::ny_kod();
        Kod { fil: Losenfil::ny(&losen::stada_kod(&text)), text, fodd: nu, forsok: 0 }
    }
    pub fn galler(&self, nu: Instant) -> bool {
        nu - self.fodd < KOD_GALLER && self.forsok < KOD_FORSOK
    }
    /// Ett försök räknas innan det prövas: avbryter någon mitt i har de ändå
    /// förbrukat det.
    pub fn forsok(&mut self, nu: Instant) -> Option<Losenfil> {
        if !self.galler(nu) {
            return None;
        }
        self.forsok += 1;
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
        assert!((0..KOD_FORSOK).all(|_| k.forsok(t).is_some()));
        assert!(k.forsok(t).is_none());
        let mut k = Kod::ny(t);
        assert!(k.forsok(t + KOD_GALLER).is_none());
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
