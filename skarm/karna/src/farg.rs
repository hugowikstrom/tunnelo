//! Färre färger på en smal lina. Görs innan bilden delas i rutor, så rutminnet
//! och kontrollsumman märker ingen skillnad.
//!
//! Ingen utspridning av felet (dithering): brus går inte att komprimera. Grått
//! har en egen, finare skala, annars får text och paneler färgstick.

use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord)]
pub enum Farger {
    #[default]
    Alla,
    /// 16 nivåer per färg och 52 grå.
    Tusental,
    /// 6 nivåer per färg och 40 grå: 256 tillsammans.
    Farre,
    /// 16 grå.
    Gra,
}

type Tabell = Box<[u32]>;

/// Så här långt från grått räknas som grått.
const GRATT: u32 = 12;

fn steg(v: u32, nivaer: u32) -> u32 {
    let n = nivaer - 1;
    (v * n + 127) / 255 * 255 / n
}

/// En tabell per nivå, slagen upp på sex bitar per färg.
fn tabell(farg: u32, gra: u32) -> Tabell {
    // Tätare i det mörka: där syns hoppen mest.
    let nivaer: Vec<u32> =
        (0..farg).map(|i| (255.0 * (i as f64 / (farg - 1) as f64).powf(1.5)).round() as u32).collect();
    let hel = |v: u32| (v << 2) | (v >> 4);
    (0..1u32 << 18)
        .map(|i| {
            let [r, g, b] = [hel(i & 63), hel(i >> 6 & 63), hel(i >> 12)];
            let spann = r.max(g).max(b) - r.min(g).min(b);
            let ut = if farg == 0 || spann <= GRATT {
                let l = steg((r * 54 + g * 183 + b * 19 + 128) / 256, gra);
                [l, l, l]
            } else {
                [r, g, b].map(|v| *nivaer.iter().min_by_key(|n| n.abs_diff(v)).unwrap())
            };
            ut[0] | ut[1] << 8 | ut[2] << 16 | 0xff00_0000
        })
        .collect()
}

impl Farger {
    /// Omräkningen, eller inget om alla färger ska med.
    pub fn tabell(self) -> Option<&'static [u32]> {
        static T: [OnceLock<Tabell>; 3] = [const { OnceLock::new() }; 3];
        let (i, farg, gra) = match self {
            Farger::Alla => return None,
            Farger::Tusental => (0, 16, 52),
            Farger::Farre => (1, 6, 40),
            Farger::Gra => (2, 0, 16),
        };
        Some(T[i].get_or_init(|| tabell(farg, gra)))
    }
}

/// `p` är R, G, B, 255 i minnesordning.
#[inline(always)]
pub fn byt(t: &[u32], p: u32) -> u32 {
    t[((p >> 2 & 63) | (p >> 10 & 63) << 6 | (p >> 18 & 63) << 12) as usize]
}

#[cfg(test)]
mod prov {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn nivaerna_haller_antalet_och_svart_och_vitt() {
        for (f, mest) in [(Farger::Tusental, 4096 + 52), (Farger::Farre, 256), (Farger::Gra, 16)] {
            let t = f.tabell().unwrap();
            assert_eq!((byt(t, 0xff00_0000), byt(t, 0xffff_ffff)), (0xff00_0000, 0xffff_ffff));
            let olika: HashSet<u32> = t.iter().copied().collect();
            assert!(olika.len() <= mest, "{f:?}: {}", olika.len());
            for v in 0..=255u32 {
                let p = byt(t, v * 0x01_0101 | 0xff00_0000).to_le_bytes();
                assert!(p[0] == p[1] && p[1] == p[2], "{f:?}: grått {v} fick färg");
            }
        }
        assert!(Farger::Alla.tabell().is_none());
    }
}
