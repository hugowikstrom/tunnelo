//! Valet mellan skarp och snål bild. Bara regler, så att de går att prova.
//!
//! I Auto blir det först färre bilder i sekunden, av sig självt eftersom
//! flödeskontrollen väntar på linan. Räcker inte det minskas färgerna.

use crate::farg::Farger;
use protokoll::Val;
use std::time::{Duration, Instant};

/// Under så många kbit/s minskar Auto färgerna.
const SMAL: u32 = 2_500;
const TRANG: u32 = 1_200;
/// Så mycket bättre ska linan vara för att få tillbaka dem.
const MARGINAL: u32 = 2;
/// Linan ska ha varit sämre respektive bättre så länge. Varje byte skickar om
/// det som syns, så det får inte fladdra.
const SANK: Duration = Duration::from_secs(2);
const HOJ: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct Bildlage {
    val: Val,
    farger: Farger,
    /// Vad linan säger, och sedan när, om det inte är det som gäller.
    vill: Option<(Farger, Instant)>,
}

impl Bildlage {
    /// Returnerar om färgerna ändrades.
    pub fn valj(&mut self, val: Val) -> bool {
        self.val = val;
        self.vill = None;
        // Auto börjar i full färg och sänker när linan är mätt.
        self.satt(match val {
            Val::Snal => Farger::Farre,
            Val::Gra => Farger::Gra,
            Val::Auto | Val::Skarp | Val::Snabb => Farger::Alla,
        })
    }

    fn satt(&mut self, f: Farger) -> bool {
        std::mem::replace(&mut self.farger, f) != f
    }

    /// `lina` är uppmätt, eller inget. Returnerar om färgerna ändrades.
    pub fn linan(&mut self, lina: Option<u32>, nu: Instant) -> bool {
        let (Val::Auto, Some(l)) = (self.val, lina) else { return false };
        let for_lina = |l: u32| {
            if l < TRANG {
                Farger::Farre
            } else if l < SMAL {
                Farger::Tusental
            } else {
                Farger::Alla
            }
        };
        let (sank, hoj) = (for_lina(l), for_lina(l / MARGINAL));
        let vill = if sank > self.farger {
            sank
        } else if hoj < self.farger {
            hoj
        } else {
            self.farger
        };
        if vill == self.farger {
            self.vill = None;
            return false;
        }
        let sedan = match self.vill {
            Some((_, t)) if (vill > self.farger) == (self.vill.unwrap().0 > self.farger) => t,
            _ => nu,
        };
        self.vill = Some((vill, sedan));
        if nu - sedan < if vill > self.farger { SANK } else { HOJ } {
            return false;
        }
        self.vill = None;
        self.satt(vill)
    }

    pub fn val(&self) -> Val {
        self.val
    }
    pub fn farger(&self) -> Farger {
        self.farger
    }
    /// Färre färger betyder att linan är smal, eller ska skonas.
    pub fn packa_hart(&self) -> bool {
        self.farger != Farger::Alla
    }
    fn snal(&self) -> bool {
        matches!(self.val, Val::Snal | Val::Gra)
    }
    /// Kortaste tiden mellan två skärmbilder.
    pub fn mellan(&self) -> Duration {
        Duration::from_millis(if self.snal() { 66 } else { 0 })
    }
    /// Så många ändringar i rad med ett foto i gör en ruta till film.
    pub fn film_efter(&self) -> u8 {
        if self.val == Val::Snabb {
            2
        } else {
            4
        }
    }
    /// Högsta bithastighet för film, i kbit/s.
    pub fn tak(&self) -> u32 {
        if self.snal() {
            1_500
        } else {
            u32::MAX
        }
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn auto_sanker_efter_en_stund_och_hojer_forsiktigt() {
        let (mut b, t) = (Bildlage::default(), Instant::now());
        let s = |n: u64| t + Duration::from_secs(n);
        assert!(!b.linan(None, s(0)));
        assert!(!b.linan(Some(800), s(1)));
        assert!(!b.linan(Some(800), s(2)));
        assert!(b.linan(Some(800), s(3)));
        assert_eq!(b.farger(), Farger::Farre);
        // Strax över gränsen räcker inte, och ett enda bra tal gör det inte heller.
        assert!(!b.linan(Some(1_500), s(20)));
        assert!(!b.linan(Some(50_000), s(21)));
        assert!(!b.linan(Some(1_500), s(25)));
        assert!(!b.linan(Some(50_000), s(30)));
        assert!(!b.linan(Some(50_000), s(37)));
        assert!(b.linan(Some(50_000), s(38)));
        assert_eq!(b.farger(), Farger::Alla);
    }

    #[test]
    fn eget_val_star_fast() {
        let (mut b, t) = (Bildlage::default(), Instant::now());
        for (val, farger) in [
            (Val::Skarp, Farger::Alla),
            (Val::Snabb, Farger::Alla),
            (Val::Snal, Farger::Farre),
            (Val::Gra, Farger::Gra),
        ] {
            b.valj(val);
            for n in 0..30 {
                assert!(!b.linan(Some(if n < 15 { 800 } else { 90_000 }), t + Duration::from_secs(n)));
            }
            assert_eq!(b.farger(), farger);
        }
        assert!(b.valj(Val::Auto));
        assert_eq!(b.farger(), Farger::Alla);
    }
}
