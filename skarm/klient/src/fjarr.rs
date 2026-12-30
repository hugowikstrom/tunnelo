//! Vägen till en dator med Tunnelo Värd: handskakningen, och sedan samma
//! protokoll som till det egna skrivbordet, fast krypterat hela vägen.

use protokoll::MAX_FRAN_KLIENT;
use sakerhet::enhet::{att_signera, att_signera_forst, koda_forst, Besked, Enhet};
use sakerhet::{Fel, Kanal, Klient1, Klient2, Satt};

pub enum Lage {
    /// Bytte plats med ett steg som just räknas ut, eller misslyckades.
    Slut,
    /// Väntar på värdens slumptal, och sedan på sidans signatur.
    Start(Klient1, Vec<u8>, String, Option<[u8; 32]>),
    Forst(Klient1),
    Sedan(Klient2),
    /// Väntar på signaturen från sidan, och sedan på Godkänn vid datorn.
    Enhet(Kanal),
    Oppen(Kanal),
}

/// Vad sidan ska få veta, eller skicka.
#[derive(Debug, PartialEq)]
pub enum Nytt {
    Skicka(Vec<u8>),
    /// Mer kommer.
    Inget,
    /// Sidan ska signera `att_signera` och anropa `enhet`.
    Signera,
    Vantar,
    Nekad,
    Valkommen {
        ratt: u8,
        namn: String,
    },
    /// Ett vanligt meddelande från skärmen.
    Skarm(Vec<u8>),
}

pub struct Fjarr(Lage);

impl Fjarr {
    pub fn ny(id: &str, kod: bool, hemlighet: &str) -> Self {
        let (k, m) = Klient1::ny(id, if kod { Satt::Kod } else { Satt::Losen }, hemlighet);
        Fjarr(Lage::Start(k, m, id.into(), None))
    }
    pub fn ta(&mut self, b: &[u8]) -> Result<Nytt, Fel> {
        // Går något fel ligger `Slut` kvar, och inget mer släpps igenom.
        let (ny, ut) = match std::mem::replace(&mut self.0, Lage::Slut) {
            Lage::Slut => return Err(Fel::Trasigt),
            Lage::Start(k, m, id, None) => {
                (Lage::Start(k, m, id, Some(b.try_into().map_err(|_| Fel::Version)?)), Nytt::Signera)
            }
            Lage::Start(..) => return Err(Fel::Trasigt),
            Lage::Forst(k) => {
                let (k, m) = k.svar(b)?;
                (Lage::Sedan(k), Nytt::Skicka(m))
            }
            Lage::Sedan(k) => (Lage::Enhet(k.svar(b)?), Nytt::Signera),
            Lage::Enhet(mut k) => {
                match Besked::avkoda(&k.in_.las_upp(b)?.ok_or(Fel::Trasigt)?).ok_or(Fel::Trasigt)? {
                    Besked::Vantar => (Lage::Enhet(k), Nytt::Vantar),
                    Besked::Nekad => (Lage::Slut, Nytt::Nekad),
                    Besked::Valkommen { ratt, namn } => (Lage::Oppen(k), Nytt::Valkommen { ratt, namn }),
                }
            }
            Lage::Oppen(mut k) => {
                let m = k.in_.las_upp(b)?;
                (Lage::Oppen(k), m.map_or(Nytt::Inget, Nytt::Skarm))
            }
        };
        self.0 = ny;
        Ok(ut)
    }
    pub fn att_signera(&self) -> Vec<u8> {
        match &self.0 {
            Lage::Start(_, m, id, Some(slump)) => att_signera_forst(slump, id, m),
            Lage::Enhet(k) => att_signera(&k.hash),
            _ => vec![],
        }
    }
    pub fn enhet(&mut self, nyckel: &[u8], signatur: &[u8], namn: &str) -> Vec<Vec<u8>> {
        if let Lage::Start(..) = &self.0 {
            let Lage::Start(k, m, _, Some(_)) = std::mem::replace(&mut self.0, Lage::Slut) else {
                return vec![];
            };
            self.0 = Lage::Forst(k);
            return vec![koda_forst(nyckel, signatur, &m)];
        }
        let Lage::Enhet(k) = &mut self.0 else { return vec![] };
        k.ut.las_in(&Enhet::koda(nyckel, signatur, namn))
    }
    /// Inget går ut förrän datorn sagt välkommen.
    pub fn las_in(&mut self, m: &[u8]) -> Vec<Vec<u8>> {
        match &mut self.0 {
            Lage::Oppen(k) if m.len() <= MAX_FRAN_KLIENT => k.ut.las_in(m),
            _ => vec![],
        }
    }
}
