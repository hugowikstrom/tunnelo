//! Den krypterade kanalen mellan den som styr och datorn som styrs.
//!
//! Relät däremellan antas vara fientligt:
//!
//! 0. värd → klient: 32 slumpade byte (`enhet::att_signera_forst`)
//! 1. klient → värd: enhetens signatur, sätt (kod eller lösenord) och OPAQUE KE1
//! 2. värd → klient: OPAQUE KE2. Fel lösenord märks här, hos klienten
//! 3. klient → värd: OPAQUE KE3 och Noise e. Fel lösenord märks hos värden
//! 4. värd → klient: Noise e, ee
//!
//! OPAQUE visar att båda kan lösenordet utan att avslöja något som går att
//! gissa mot i efterhand. Nyckeln därifrån är psk i Noise (NNpsk0), som ger
//! nya nycklar varje gång. Allt efteråt går genom `Kanal`.
//!
//! Här finns ingen egen kryptografi, bara ordningen. Att begränsa antalet
//! försök är värdens sak: ett försök räknas som misslyckat från meddelande 1.

use opaque_ke::{
    CipherSuite, ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    ClientRegistrationFinishParameters, CredentialFinalization, CredentialRequest, CredentialResponse,
    Identifiers, ServerLogin, ServerLoginParameters, ServerRegistration, ServerSetup,
};
use rand::{rngs::OsRng, Rng};
use sha2::{Digest, Sha256};
use snow::{Builder, HandshakeState, StatelessTransportState};
use std::sync::Arc;

pub mod enhet;
pub mod losen;

pub struct Svit;
impl CipherSuite for Svit {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2_opaque::Sha512>;
    type Ksf = opaque_ke::argon2::Argon2<'static>;
}
use sha2 as sha2_opaque;

const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const VERSION: u8 = 1;
/// Klartext per Noise-meddelande. Taket är 65 535 med 16 byte sigill.
const STYCKE: usize = 60_000;
/// Ett stycke med sin byte och sitt sigill.
pub const MAX_PAKET: usize = STYCKE + 17;
/// Så stort får ett hopsatt meddelande bli.
pub const MAX: usize = 33 * 1024 * 1024;
/// Handskakningens meddelanden är alla små.
pub const MAX_HANDSKAKNING: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fel {
    /// Lösenordet eller koden stämmer inte.
    Losen,
    /// Den andra sidan har en annan version.
    Version,
    /// Avhugget, ändrat eller i fel ordning. Anslutningen ska stängas.
    Trasigt,
}
impl std::fmt::Display for Fel {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Fel {}
fn trasigt<E>(_: E) -> Fel {
    Fel::Trasigt
}

/// Vad användaren skrev in: en engångskod eller datorns fasta lösenord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Satt {
    Kod = 0,
    Losen = 1,
}

/// Dyrare än standard: 64 MB och tre varv. Räknas bara av klienten.
fn ksf() -> opaque_ke::argon2::Argon2<'static> {
    use opaque_ke::argon2::{Algorithm, Argon2, Params, Version};
    Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(64 * 1024, 3, 1, None).unwrap())
}

/// Binder inloggningen till just den här datorn och det här sättet.
fn sammanhang(id: &str, satt: Satt) -> Vec<u8> {
    format!("tunnelo-fjarr-{VERSION}|{id}|{}", satt as u8).into_bytes()
}

/// Det värden sparar i stället för lösenordet.
#[derive(Clone)]
pub struct Losenfil {
    setup: ServerSetup<Svit>,
    fil: ServerRegistration<Svit>,
}

impl Losenfil {
    pub fn ny(losen: &str) -> Self {
        let setup = ServerSetup::<Svit>::new(&mut OsRng);
        let k = ClientRegistration::<Svit>::start(&mut OsRng, losen.as_bytes()).expect("registrering");
        let s = ServerRegistration::<Svit>::start(&setup, k.message, b"tunnelo").expect("registrering");
        let ksf = ksf();
        let par = ClientRegistrationFinishParameters::new(Identifiers::default(), Some(&ksf));
        let k = k.state.finish(&mut OsRng, losen.as_bytes(), s.message, par).expect("registrering");
        Losenfil { setup, fil: ServerRegistration::finish(k.message) }
    }
    pub fn spara(&self) -> Vec<u8> {
        let (a, b) = (self.setup.serialize(), self.fil.serialize());
        [&(a.len() as u16).to_le_bytes()[..], &a, &b].concat()
    }
    pub fn las(b: &[u8]) -> Result<Self, Fel> {
        let (n, b) = b.split_at_checked(2).ok_or(Fel::Trasigt)?;
        let (a, b) = b.split_at_checked(u16::from_le_bytes([n[0], n[1]]) as usize).ok_or(Fel::Trasigt)?;
        Ok(Losenfil {
            setup: ServerSetup::deserialize(a).map_err(trasigt)?,
            fil: ServerRegistration::deserialize(b).map_err(trasigt)?,
        })
    }
}

/// OPAQUE-nyckeln till Noise. Handskakningens id binds också in.
fn noise(nyckel: &[u8], id: &str, satt: Satt, klient: bool) -> Result<HandshakeState, Fel> {
    let psk: [u8; 32] =
        Sha256::new().chain_update(b"tunnelo-fjarr psk").chain_update(nyckel).finalize().into();
    let pro = sammanhang(id, satt);
    let b =
        Builder::new(NOISE.parse().unwrap()).prologue(&pro).and_then(|b| b.psk(0, &psk)).map_err(trasigt)?;
    if klient { b.build_initiator() } else { b.build_responder() }.map_err(trasigt)
}

// --- Klienten --------------------------------------------------------------

pub struct Klient1 {
    state: ClientLogin<Svit>,
    losen: String,
    id: String,
    satt: Satt,
}
pub struct Klient2(HandshakeState);

impl Klient1 {
    pub fn ny(id: &str, satt: Satt, losen: &str) -> (Self, Vec<u8>) {
        let losen = if satt == Satt::Kod { losen::stada_kod(losen) } else { losen.to_owned() };
        let r = ClientLogin::<Svit>::start(&mut OsRng, losen.as_bytes()).expect("slump");
        let m = [&[VERSION, satt as u8][..], &r.message.serialize()].concat();
        (Klient1 { state: r.state, losen, id: id.into(), satt }, m)
    }
    pub fn svar(self, m: &[u8]) -> Result<(Klient2, Vec<u8>), Fel> {
        let svar = CredentialResponse::deserialize(m).map_err(trasigt)?;
        let (ksf, sam) = (ksf(), sammanhang(&self.id, self.satt));
        let par = ClientLoginFinishParameters::new(Some(&sam), Identifiers::default(), Some(&ksf));
        let r = self.state.finish(&mut OsRng, self.losen.as_bytes(), svar, par).map_err(|_| Fel::Losen)?;
        let mut n = noise(&r.session_key, &self.id, self.satt, true)?;
        let mut e = [0; 256];
        let l = n.write_message(&[], &mut e).map_err(trasigt)?;
        let ke3 = r.message.serialize();
        Ok((Klient2(n), [&(ke3.len() as u16).to_le_bytes()[..], &ke3, &e[..l]].concat()))
    }
}
impl Klient2 {
    pub fn svar(mut self, m: &[u8]) -> Result<Kanal, Fel> {
        self.0.read_message(m, &mut [0; 256]).map_err(trasigt)?;
        Kanal::ny(self.0)
    }
}

// --- Värden ----------------------------------------------------------------

/// Vad den som ansluter vill använda. Läs innan `Vard1::ny`.
pub fn vilket_satt(m: &[u8]) -> Result<Satt, Fel> {
    match m {
        [VERSION, 0, ..] => Ok(Satt::Kod),
        [VERSION, 1, ..] => Ok(Satt::Losen),
        [VERSION, ..] | [] => Err(Fel::Trasigt),
        _ => Err(Fel::Version),
    }
}

pub struct Vard1 {
    state: ServerLogin<Svit>,
    id: String,
    satt: Satt,
}

impl Vard1 {
    pub fn ny(id: &str, m: &[u8], fil: &Losenfil) -> Result<(Self, Vec<u8>), Fel> {
        let satt = vilket_satt(m)?;
        let begaran = CredentialRequest::deserialize(&m[2..]).map_err(trasigt)?;
        let sam = sammanhang(id, satt);
        let par = ServerLoginParameters { context: Some(&sam), identifiers: Identifiers::default() };
        let r = ServerLogin::start(&mut OsRng, &fil.setup, Some(fil.fil.clone()), begaran, b"tunnelo", par)
            .map_err(trasigt)?;
        Ok((Vard1 { state: r.state, id: id.into(), satt }, r.message.serialize().to_vec()))
    }
    /// `Ok` betyder att klienten kan lösenordet.
    pub fn svar(self, m: &[u8]) -> Result<(Kanal, Vec<u8>), Fel> {
        let (n, m) = m.split_at_checked(2).ok_or(Fel::Trasigt)?;
        let (ke3, e) = m.split_at_checked(u16::from_le_bytes([n[0], n[1]]) as usize).ok_or(Fel::Trasigt)?;
        let ke3 = CredentialFinalization::deserialize(ke3).map_err(trasigt)?;
        let sam = sammanhang(&self.id, self.satt);
        let par = ServerLoginParameters { context: Some(&sam), identifiers: Identifiers::default() };
        let r = self.state.finish(ke3, par).map_err(|_| Fel::Losen)?;
        let mut n = noise(&r.session_key, &self.id, self.satt, false)?;
        n.read_message(e, &mut [0; 256]).map_err(trasigt)?;
        let mut ut = [0; 256];
        let l = n.write_message(&[], &mut ut).map_err(trasigt)?;
        Ok((Kanal::ny(n)?, ut[..l].to_vec()))
    }
}

// --- Kanalen ---------------------------------------------------------------

/// Krypterar i båda riktningarna. Halvorna får bo i olika trådar.
pub struct Kanal {
    pub ut: Skriv,
    pub in_: Las,
    /// Unikt för just den här anslutningen, och lika i båda ändar.
    pub hash: [u8; 32],
}
pub struct Skriv(Arc<StatelessTransportState>, u64);
pub struct Las {
    t: Arc<StatelessTransportState>,
    nr: u64,
    max: usize,
    delar: Vec<u8>,
}

impl Kanal {
    fn ny(n: HandshakeState) -> Result<Self, Fel> {
        let hash = n.get_handshake_hash().try_into().map_err(trasigt)?;
        let t = Arc::new(n.into_stateless_transport_mode().map_err(trasigt)?);
        Ok(Kanal { ut: Skriv(t.clone(), 0), in_: Las { t, nr: 0, max: MAX, delar: vec![] }, hash })
    }
}

impl Skriv {
    /// Stora meddelanden delas i paket om högst `MAX_PAKET`, så att relät aldrig
    /// behöver hålla mer än så. Första byten i varje säger om det kommer fler.
    pub fn las_in(&mut self, m: &[u8]) -> Vec<Vec<u8>> {
        let antal = m.len().div_ceil(STYCKE).max(1);
        let mut klar = Vec::with_capacity(STYCKE.min(m.len()) + 1);
        (0..antal)
            .map(|i| {
                klar.clear();
                klar.push((i + 1 < antal) as u8);
                klar.extend_from_slice(&m[i * STYCKE..((i + 1) * STYCKE).min(m.len())]);
                let mut ut = vec![0; klar.len() + 16];
                self.0.write_message(self.1, &klar, &mut ut).expect("stycket ryms");
                self.1 += 1;
                ut
            })
            .collect()
    }
}

impl Las {
    /// Så stort får ett helt meddelande bli härifrån och framåt.
    pub fn tak(&mut self, max: usize) {
        self.max = max;
    }
    /// `None` medan det kommer mer. Vid `Err` är kanalen förbrukad: ändrat,
    /// omspelat, borttaget eller i oordning.
    pub fn las_upp(&mut self, p: &[u8]) -> Result<Option<Vec<u8>>, Fel> {
        if p.len() < 17 || p.len() > MAX_PAKET || self.delar.len() + p.len() - 17 > self.max {
            return Err(Fel::Trasigt);
        }
        let mut klar = vec![0; p.len() - 16];
        self.t.read_message(self.nr, p, &mut klar).map_err(trasigt)?;
        self.nr += 1;
        self.delar.extend_from_slice(&klar[1..]);
        match klar[0] {
            0 => Ok(Some(std::mem::take(&mut self.delar))),
            1 => Ok(None),
            _ => Err(Fel::Trasigt),
        }
    }
}

pub(crate) fn slump(tecken: &[u8], n: usize) -> String {
    (0..n).map(|_| tecken[OsRng.gen_range(0..tecken.len())] as char).collect()
}

#[cfg(test)]
mod prov {
    use super::*;

    fn koppla(id: &str, satt: Satt, losen: &str, vard_id: &str, f: &Losenfil) -> Result<(Kanal, Kanal), Fel> {
        let (k, m) = Klient1::ny(id, satt, losen);
        let (v, m) = Vard1::ny(vard_id, &m, f)?;
        let (k, m) = k.svar(&m)?;
        let (v, m) = v.svar(&m)?;
        Ok((k.svar(&m)?, v))
    }

    fn alla(l: &mut Las, p: &[Vec<u8>]) -> Result<Option<Vec<u8>>, Fel> {
        p.iter().try_fold(None, |forra: Option<Vec<u8>>, p| {
            assert!(forra.is_none());
            l.las_upp(p)
        })
    }

    #[test]
    fn ratt_losen_ger_samma_kanal_och_fel_ger_inget() {
        let f = Losenfil::las(&Losenfil::ny("rätt häst batteri").spara()).unwrap();
        let (mut k, mut v) = koppla("123456789", Satt::Losen, "rätt häst batteri", "123456789", &f).unwrap();
        assert_eq!(k.hash, v.hash);
        for n in [0, 1, STYCKE - 1, STYCKE, STYCKE + 1, 300_000] {
            let m: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            assert!(alla(&mut v.in_, &k.ut.las_in(&m)) == Ok(Some(m.clone())));
            assert!(alla(&mut k.in_, &v.ut.las_in(&m)) == Ok(Some(m)));
        }
        assert_eq!(
            koppla("123456789", Satt::Losen, "fel häst batteri", "123456789", &f).err(),
            Some(Fel::Losen)
        );
        // Relät kopplar till en annan dator med samma lösenord.
        assert_eq!(
            koppla("123456789", Satt::Losen, "rätt häst batteri", "987654321", &f).err(),
            Some(Fel::Losen)
        );
    }

    #[test]
    fn vard_utan_losenfilen_kan_inte_lata_ratt() {
        // Relät låtsas vara datorn, med en egen lösenordsfil.
        let (k, m) = Klient1::ny("1", Satt::Losen, "hemligheten");
        let (_, m) = Vard1::ny("1", &m, &Losenfil::ny("gissning")).unwrap();
        assert_eq!(k.svar(&m).err(), Some(Fel::Losen));
    }

    #[test]
    fn sattet_gar_inte_att_byta_pa_vagen() {
        let f = Losenfil::ny("ABCD2345");
        let (k, mut m) = Klient1::ny("1", Satt::Losen, "ABCD2345");
        m[1] = 0;
        let (_, m) = Vard1::ny("1", &m, &f).unwrap();
        assert_eq!(k.svar(&m).err(), Some(Fel::Losen));
        assert_eq!(vilket_satt(&[9, 0]), Err(Fel::Version));
    }

    #[test]
    fn koden_tal_smabokstaver_och_mellanslag() {
        let f = Losenfil::ny(&losen::stada_kod("ABCD-2345"));
        assert!(koppla("1", Satt::Kod, " abcd 2345", "1", &f).is_ok());
    }

    #[test]
    fn andrad_omspelad_och_avhuggen_trafik_nekas() {
        let f = Losenfil::ny("x");
        let ny = || koppla("1", Satt::Losen, "x", "1", &f).unwrap();
        let stor = vec![5u8; STYCKE * 2 + 9];
        for angrepp in 0..6 {
            let (mut k, mut v) = ny();
            let (a, b) = (k.ut.las_in(&stor), k.ut.las_in(b"b"));
            assert!(a.len() == 3 && a.iter().all(|p| p.len() <= MAX_PAKET));
            let p = match angrepp {
                0 => {
                    let mut a = a;
                    a[0][1000] ^= 1;
                    a
                } // ändrat
                1 => b,                                // ett borttaget
                2 => vec![a[0].clone(), a[2].clone()], // ett stycke borttaget
                3 => {
                    assert!(alla(&mut v.in_, &a).is_ok());
                    a
                } // omspelat
                4 => vec![a[1].clone(), a[0].clone()], // i oordning
                _ => v.ut.las_in(b"eko"),              // tillbaka till avsändaren
            };
            assert_eq!(alla(&mut v.in_, &p), Err(Fel::Trasigt), "angrepp {angrepp}");
        }
        // Avhugget blir aldrig ett helt meddelande, och taket gäller summan.
        let (mut k, mut v) = ny();
        let a = k.ut.las_in(&stor);
        assert_eq!(alla(&mut v.in_, &a[..2]), Ok(None));
        let (mut k, mut v) = ny();
        v.in_.tak(STYCKE + 10);
        assert_eq!(alla(&mut v.in_, &k.ut.las_in(&stor)), Err(Fel::Trasigt));
        // Förra anslutningens trafik duger inte i nästa.
        let ((mut k, _), (_, mut v)) = (ny(), ny());
        assert_eq!(alla(&mut v.in_, &k.ut.las_in(b"a")), Err(Fel::Trasigt));
    }

    #[test]
    fn omspelad_handskakning_nekas() {
        let f = Losenfil::ny("x");
        let (k, m1) = Klient1::ny("1", Satt::Losen, "x");
        let (v, m2) = Vard1::ny("1", &m1, &f).unwrap();
        let (_, m3) = k.svar(&m2).unwrap();
        assert!(v.svar(&m3).is_ok());
        let (v, _) = Vard1::ny("1", &m1, &f).unwrap();
        assert_eq!(v.svar(&m3).err(), Some(Fel::Losen));
    }

    #[test]
    fn skrap_ger_fel_och_ingen_panik() {
        let f = Losenfil::ny("x");
        for n in 0..200 {
            let mut b: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            let _ = Vard1::ny("1", &b, &f);
            if n > 1 {
                (b[0], b[1]) = (VERSION, 1);
                let _ = Vard1::ny("1", &b, &f);
            }
            assert!(Klient1::ny("1", Satt::Losen, "x").0.svar(&b).is_err());
            let (_, m) = Klient1::ny("1", Satt::Losen, "x");
            assert!(Vard1::ny("1", &m, &f).unwrap().0.svar(&b).is_err());
            assert!(Losenfil::las(&b).is_err());
        }
    }
}
