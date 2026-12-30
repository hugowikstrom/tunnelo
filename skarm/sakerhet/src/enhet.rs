//! Vem som ansluter, och svaret.
//!
//! Enheten visar sig två gånger. Först i klartext, före lösenordet, så att en
//! godkänd enhet inte kan låsas ute av andras gissningar. Sedan i kanalen, och
//! det är den gången som räknas.
//!
//! Enhetens nyckel är ECDSA P-256 för att webbläsaren kan hålla den så att inte
//! ens sidan själv kan läsa ut den. Den signerar anslutningens hash, så en
//! signatur duger bara en gång.

use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use sha2::{Digest, Sha256};

const MARKE: &[u8] = b"tunnelo-enhet-1";
const MARKE_FORST: &[u8] = b"tunnelo-enhet-forst-1";
pub const NYCKEL: usize = 65;
const SIGNATUR: usize = 64;
const MAX_NAMN: usize = 200;

/// Det som enheten ska signera.
pub fn att_signera(hash: &[u8; 32]) -> Vec<u8> {
    [MARKE, hash].concat()
}

fn ratt_signatur(nyckel: &[u8], sig: &[u8], vad: &[u8]) -> Option<()> {
    VerifyingKey::from_sec1_bytes(nyckel).ok()?.verify(vad, &Signature::from_slice(sig).ok()?).ok()
}

/// Det som signeras före lösenordet: värdens slumptal, datorn och meddelandet
/// som följer. Relät kan inte använda det i en annan anslutning.
pub fn att_signera_forst(slump: &[u8; 32], id: &str, m: &[u8]) -> Vec<u8> {
    [MARKE_FORST, slump, &Sha256::digest(m)[..], id.as_bytes()].concat()
}
pub fn koda_forst(nyckel: &[u8], signatur: &[u8], m: &[u8]) -> Vec<u8> {
    [nyckel, signatur, m].concat()
}
/// Enhetens nyckel och handskakningens första meddelande.
pub fn ta_forst<'a>(b: &'a [u8], slump: &[u8; 32], id: &str) -> Option<(&'a [u8], &'a [u8])> {
    let (nyckel, r) = b.split_at_checked(NYCKEL)?;
    let (sig, m) = r.split_at_checked(SIGNATUR)?;
    ratt_signatur(nyckel, sig, &att_signera_forst(slump, id, m))?;
    Some((nyckel, m))
}

/// Text från någon annan, som ska visas för den som bestämmer. Styrtecken och
/// tecken som vänder eller gömmer text kan vilseleda.
pub fn ren_text(t: &str, max: usize) -> String {
    t.chars().filter(|c| !c.is_control() && !matches!(*c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')).take(max).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enhet {
    /// Okomprimerad punkt.
    pub nyckel: Vec<u8>,
    /// Vad enheten kallar sig. Går inte att lita på, bara att visa.
    pub namn: String,
}

impl Enhet {
    pub fn koda(nyckel: &[u8], signatur: &[u8], namn: &str) -> Vec<u8> {
        [nyckel, signatur, namn.as_bytes()].concat()
    }
    /// Läser och kontrollerar signaturen.
    pub fn ta(b: &[u8], hash: &[u8; 32]) -> Option<Self> {
        let (nyckel, r) = b.split_at_checked(NYCKEL)?;
        let (sig, namn) = r.split_at_checked(SIGNATUR)?;
        ratt_signatur(nyckel, sig, &att_signera(hash))?;
        let namn = ren_text(std::str::from_utf8(namn).ok()?, MAX_NAMN);
        Some(Enhet { nyckel: nyckel.to_vec(), namn })
    }
    /// Kort kod som går att jämföra för ögat.
    pub fn fingeravtryck(&self) -> String {
        let h = Sha256::digest(&self.nyckel);
        h[..10].chunks(2).map(|b| format!("{:02X}{:02X}", b[0], b[1])).collect::<Vec<_>>().join(" ")
    }
}

/// Vad klienten får göra. Kontrolleras hos värden.
pub mod ratt {
    pub const STYRA: u8 = 1;
    pub const URKLIPP: u8 = 2;
    pub const LJUD: u8 = 4;
    pub const FILER: u8 = 8;
    pub const ALLA: u8 = 15;
}

/// Värdens svar på `Enhet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Besked {
    /// Någon vid datorn ska godkänna. Ett till besked kommer.
    Vantar,
    /// Härefter gäller `protokoll`.
    Valkommen {
        ratt: u8,
        namn: String,
    },
    Nekad,
}
impl Besked {
    pub fn koda(&self) -> Vec<u8> {
        match self {
            Besked::Vantar => vec![0],
            Besked::Valkommen { ratt, namn } => [&[1, *ratt], namn.as_bytes()].concat(),
            Besked::Nekad => vec![2],
        }
    }
    pub fn avkoda(b: &[u8]) -> Option<Self> {
        match b {
            [0] => Some(Besked::Vantar),
            [1, ratt, namn @ ..] => {
                Some(Besked::Valkommen { ratt: *ratt, namn: String::from_utf8(namn.to_vec()).ok()? })
            }
            [2] => Some(Besked::Nekad),
            _ => None,
        }
    }
}

#[cfg(test)]
mod prov {
    use super::*;
    use p256::ecdsa::{signature::Signer, SigningKey};

    #[test]
    fn bara_ratt_signatur_for_ratt_anslutning() {
        let k = SigningKey::random(&mut rand::rngs::OsRng);
        let nyckel = k.verifying_key().to_encoded_point(false);
        let hash = [7; 32];
        let s: Signature = k.sign(&att_signera(&hash));
        let b = Enhet::koda(nyckel.as_bytes(), &s.to_bytes(), "Telefon\u{202e}\n");
        let e = Enhet::ta(&b, &hash).unwrap();
        assert_eq!((e.namn.as_str(), e.fingeravtryck().len()), ("Telefon", 24));
        assert_eq!(Enhet::ta(&b, &[8; 32]), None); // omspelad i en annan anslutning
        let annan = SigningKey::random(&mut rand::rngs::OsRng).verifying_key().to_encoded_point(false);
        assert_eq!(Enhet::ta(&Enhet::koda(annan.as_bytes(), &s.to_bytes(), ""), &hash), None);
        (0..b.len()).for_each(|n| assert!(n >= 129 || Enhet::ta(&b[..n], &hash).is_none()));
    }

    #[test]
    fn forsta_signaturen_galler_bara_har_och_nu() {
        let k = SigningKey::random(&mut rand::rngs::OsRng);
        let nyckel = k.verifying_key().to_encoded_point(false);
        let s: Signature = k.sign(&att_signera_forst(&[1; 32], "123456789", b"m1"));
        let b = koda_forst(nyckel.as_bytes(), &s.to_bytes(), b"m1");
        assert_eq!(ta_forst(&b, &[1; 32], "123456789"), Some((nyckel.as_bytes(), &b"m1"[..])));
        assert_eq!(ta_forst(&b, &[2; 32], "123456789"), None);
        assert_eq!(ta_forst(&b, &[1; 32], "987654321"), None);
        assert_eq!(
            ta_forst(&koda_forst(nyckel.as_bytes(), &s.to_bytes(), b"m2"), &[1; 32], "123456789"),
            None
        );
        assert_eq!(ta_forst(&[4; 100], &[1; 32], ""), None);
    }

    #[test]
    fn beskeden_gar_fram() {
        for b in
            [Besked::Vantar, Besked::Nekad, Besked::Valkommen { ratt: ratt::ALLA, namn: "Kontoret".into() }]
        {
            assert_eq!(Besked::avkoda(&b.koda()), Some(b));
        }
        assert_eq!(Besked::avkoda(&[]), None);
    }
}
