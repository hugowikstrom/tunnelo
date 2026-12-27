//! Vem som ansluter, och svaret. Skickas i kanalen, före skärmen.
//!
//! Enhetens nyckel är ECDSA P-256 för att webbläsaren kan hålla den så att inte
//! ens sidan själv kan läsa ut den. Den signerar anslutningens hash, så en
//! signatur duger bara en gång.

use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use sha2::{Digest, Sha256};

const MARKE: &[u8] = b"tunnelo-enhet-1";
pub const NYCKEL: usize = 65;
const SIGNATUR: usize = 64;
const MAX_NAMN: usize = 200;

/// Det som enheten ska signera.
pub fn att_signera(hash: &[u8; 32]) -> Vec<u8> {
    [MARKE, hash].concat()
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
        let v = VerifyingKey::from_sec1_bytes(nyckel).ok()?;
        v.verify(&att_signera(hash), &Signature::from_slice(sig).ok()?).ok()?;
        // Styrtecken i ett namn kan vilseleda den som ska godkänna.
        let namn: String = std::str::from_utf8(namn).ok()?.chars()
            .filter(|c| !c.is_control() && !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            .take(MAX_NAMN).collect();
        Some(Enhet { nyckel: nyckel.to_vec(), namn })
    }
    /// Kort kod som går att jämföra för ögat.
    pub fn fingeravtryck(&self) -> String {
        let h = Sha256::digest(&self.nyckel);
        h[..6].chunks(2).map(|b| format!("{:02X}{:02X}", b[0], b[1])).collect::<Vec<_>>().join(" ")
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
    Valkommen { ratt: u8, namn: String },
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
            [1, ratt, namn @ ..] => Some(Besked::Valkommen { ratt: *ratt, namn: String::from_utf8(namn.to_vec()).ok()? }),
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
        assert_eq!((e.namn.as_str(), e.fingeravtryck().len()), ("Telefon", 14));
        assert_eq!(Enhet::ta(&b, &[8; 32]), None); // omspelad i en annan anslutning
        let annan = SigningKey::random(&mut rand::rngs::OsRng).verifying_key().to_encoded_point(false);
        assert_eq!(Enhet::ta(&Enhet::koda(annan.as_bytes(), &s.to_bytes(), ""), &hash), None);
        (0..b.len()).for_each(|n| assert!(n >= 129 || Enhet::ta(&b[..n], &hash).is_none()));
    }

    #[test]
    fn beskeden_gar_fram() {
        for b in [Besked::Vantar, Besked::Nekad, Besked::Valkommen { ratt: ratt::ALLA, namn: "Kontoret".into() }] {
            assert_eq!(Besked::avkoda(&b.koda()), Some(b));
        }
        assert_eq!(Besked::avkoda(&[]), None);
    }
}
