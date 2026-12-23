//! Meddelandena mellan agenten och webbläsaren. Samma kod i båda ändar, så
//! formatet kan inte glida isär.
//!
//! Första byten är typen, resten fält i little endian. Över websocket är ett
//! meddelande en ram. Över unix-socketen föregås det av längden som u32.

pub mod tangenter;

/// Höjs när formatet ändras. En flik med gammal klient får då ett besked om
/// att ladda om i stället för obegripliga fel.
pub const VERSION: u8 = 3;
/// Tak för ett enskilt meddelande. Skyddar mot en trasig längd.
pub const MAX_MEDDELANDE: usize = 32 * 1024 * 1024;
/// Rutminnet: sidan på en ruta, antal platser i klientens förråd (64 × 64
/// rutor), och hur många nya rutor som ligger i bredd på arket.
pub const RUTA: usize = 64;
pub const PLATSER: usize = 4096;
pub const ARK: usize = 32;
/// Ingen ruta, eller "kommer på arket".
pub const TOM: u16 = u16::MAX;
/// Klienten skickar aldrig något större än urklippet.
pub const MAX_FRAN_KLIENT: usize = 1024 * 1024 + 64;

#[derive(Debug, Clone, PartialEq)]
pub enum TillKlient {
    /// Ny ström: kommande bilder har den här storleken och börjar med nyckelbild.
    Strom { bredd: u16, hojd: u16 },
    Bild { nyckel: bool, nr: u32, data: Vec<u8> },
    /// Förlustfri bild av samma skärm som video nr `efter`. Först fylls `nya`
    /// platser `(plats, x, y)`: från x,y i förra stillbilden, eller från nästa
    /// ruta på arket `png` om x är TOM. Sedan ritas `karta`, en plats per
    /// skärmruta. TOM i kartan: videon får stå kvar tills vidare.
    Rutor { efter: u32, borja_om: bool, bredd: u16, hojd: u16, nya: Vec<(u16, u16, u16)>, karta: Vec<u16>, png: Vec<u8> },
    Ljud(Vec<u8>),
    Urklipp(String),
    Pong(u32),
    /// Avsluta och återanslut inte av sig självt.
    Hejda(String),
    /// Muspekarens form och träffpunkt i bildpunkter. Tom PNG: pekaren är gömd.
    Pekare { x: u16, y: u16, png: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FranKlient {
    Start { version: u8, bredd: u16, hojd: u16, skala100: u16 },
    Storlek { bredd: u16, hojd: u16, skala100: u16 },
    Kvitto(u32),
    Tangent { kod: u16, ner: bool },
    Mus { x: u16, y: u16 },
    Knapp { knapp: u8, ner: bool },
    Rulla { dx: f32, dy: f32 },
    SlappAllt,
    Text(String),
    Urklipp(String),
    Ping(u32),
    NyckelbildTack,
    Paus(bool),
    Ljud(bool),
    /// Rutorna är mottagna, nästa portion får komma.
    RutKvitto,
    /// Rutminnet gick förlorat i webbläsaren. Börja om.
    GlomRutor,
}

struct Las<'a>(&'a [u8]);
impl<'a> Las<'a> {
    fn ta(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.ta(1).map(|b| b[0])
    }
    fn bool(&mut self) -> Option<bool> {
        self.u8().map(|b| b != 0)
    }
    fn u16(&mut self) -> Option<u16> {
        self.ta(2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
    }
    fn u16n(&mut self, n: usize) -> Option<Vec<u16>> {
        Some(self.ta(n * 2)?.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
    }
    fn u32(&mut self) -> Option<u32> {
        self.ta(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    /// Ändliga tal bara: NaN får aldrig nå Mutter.
    fn f32(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits).filter(|v| v.is_finite())
    }
    fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0).to_vec()
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.rest()).ok()
    }
}

fn med(typ: u8, delar: &[&[u8]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(1 + delar.iter().map(|d| d.len()).sum::<usize>());
    v.push(typ);
    for d in delar {
        v.extend_from_slice(d);
    }
    v
}

impl TillKlient {
    pub fn koda(&self) -> Vec<u8> {
        use TillKlient::*;
        match self {
            Strom { bredd, hojd } => med(1, &[&bredd.to_le_bytes(), &hojd.to_le_bytes()]),
            Bild { nyckel, nr, data } => med(2, &[&[*nyckel as u8], &nr.to_le_bytes(), data]),
            Rutor { efter, borja_om, bredd, hojd, nya, karta, png } => {
                let n: Vec<u8> = nya.iter().flat_map(|n| [n.0, n.1, n.2]).flat_map(u16::to_le_bytes).collect();
                let k: Vec<u8> = karta.iter().copied().flat_map(u16::to_le_bytes).collect();
                med(3, &[
                    &efter.to_le_bytes(), &[*borja_om as u8], &bredd.to_le_bytes(), &hojd.to_le_bytes(),
                    &(nya.len() as u16).to_le_bytes(), &(karta.len() as u16).to_le_bytes(), &n, &k, png,
                ])
            }
            Ljud(d) => med(4, &[d]),
            Urklipp(t) => med(5, &[t.as_bytes()]),
            Pong(t) => med(6, &[&t.to_le_bytes()]),
            Hejda(t) => med(7, &[t.as_bytes()]),
            Pekare { x, y, png } => med(8, &[&x.to_le_bytes(), &y.to_le_bytes(), png]),
        }
    }
    pub fn avkoda(b: &[u8]) -> Option<Self> {
        use TillKlient::*;
        let mut l = Las(b);
        Some(match l.u8()? {
            1 => Strom { bredd: l.u16()?, hojd: l.u16()? },
            2 => Bild { nyckel: l.bool()?, nr: l.u32()?, data: l.rest() },
            3 => {
                let (efter, borja_om, bredd, hojd) = (l.u32()?, l.bool()?, l.u16()?, l.u16()?);
                let (n, k) = (l.u16()? as usize, l.u16()? as usize);
                let nya = l.u16n(n * 3)?.chunks_exact(3).map(|c| (c[0], c[1], c[2])).collect();
                Rutor { efter, borja_om, bredd, hojd, nya, karta: l.u16n(k)?, png: l.rest() }
            }
            4 => Ljud(l.rest()),
            5 => Urklipp(l.text()?),
            6 => Pong(l.u32()?),
            7 => Hejda(l.text()?),
            8 => Pekare { x: l.u16()?, y: l.u16()?, png: l.rest() },
            _ => return None,
        })
    }
}

impl FranKlient {
    pub fn koda(&self) -> Vec<u8> {
        use FranKlient::*;
        match self {
            Start { version, bredd, hojd, skala100 } => med(
                1,
                &[&[*version], &bredd.to_le_bytes(), &hojd.to_le_bytes(), &skala100.to_le_bytes()],
            ),
            Storlek { bredd, hojd, skala100 } => {
                med(2, &[&bredd.to_le_bytes(), &hojd.to_le_bytes(), &skala100.to_le_bytes()])
            }
            Kvitto(n) => med(3, &[&n.to_le_bytes()]),
            Tangent { kod, ner } => med(4, &[&kod.to_le_bytes(), &[*ner as u8]]),
            Mus { x, y } => med(5, &[&x.to_le_bytes(), &y.to_le_bytes()]),
            Knapp { knapp, ner } => med(6, &[&[*knapp, *ner as u8]]),
            Rulla { dx, dy } => med(7, &[&dx.to_le_bytes(), &dy.to_le_bytes()]),
            SlappAllt => med(8, &[]),
            Text(t) => med(9, &[t.as_bytes()]),
            Urklipp(t) => med(10, &[t.as_bytes()]),
            Ping(t) => med(11, &[&t.to_le_bytes()]),
            NyckelbildTack => med(12, &[]),
            Paus(p) => med(13, &[&[*p as u8]]),
            Ljud(p) => med(14, &[&[*p as u8]]),
            RutKvitto => med(15, &[]),
            GlomRutor => med(16, &[]),
        }
    }
    pub fn avkoda(b: &[u8]) -> Option<Self> {
        use FranKlient::*;
        let mut l = Las(b);
        Some(match l.u8()? {
            1 => Start { version: l.u8()?, bredd: l.u16()?, hojd: l.u16()?, skala100: l.u16()? },
            2 => Storlek { bredd: l.u16()?, hojd: l.u16()?, skala100: l.u16()? },
            3 => Kvitto(l.u32()?),
            4 => Tangent { kod: l.u16()?, ner: l.bool()? },
            5 => Mus { x: l.u16()?, y: l.u16()? },
            6 => Knapp { knapp: l.u8()?, ner: l.bool()? },
            7 => Rulla { dx: l.f32()?, dy: l.f32()? },
            8 => SlappAllt,
            9 => Text(l.text()?),
            10 => Urklipp(l.text()?),
            11 => Ping(l.u32()?),
            12 => NyckelbildTack,
            13 => Paus(l.bool()?),
            14 => Ljud(l.bool()?),
            15 => RutKvitto,
            16 => GlomRutor,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn fram_och_tillbaka() {
        use FranKlient as F;
        for m in [
            F::Start { version: VERSION, bredd: 1920, hojd: 1080, skala100: 125 },
            F::Storlek { bredd: 1, hojd: 65535, skala100: 200 },
            F::Kvitto(u32::MAX),
            F::Tangent { kod: 125, ner: true },
            F::Mus { x: 3, y: 4 },
            F::Knapp { knapp: 2, ner: false },
            F::Rulla { dx: -1.5, dy: 12.0 },
            F::SlappAllt,
            F::Text("åäö €".into()),
            F::Urklipp("rad\nrad".into()),
            F::Ping(7),
            F::NyckelbildTack,
            F::Paus(true),
            F::Ljud(false),
            F::RutKvitto,
            F::GlomRutor,
        ] {
            assert_eq!(F::avkoda(&m.koda()), Some(m));
        }
        use TillKlient as T;
        for m in [
            T::Strom { bredd: 1366, hojd: 768 },
            T::Bild { nyckel: true, nr: 9, data: vec![0, 0, 0, 1] },
            T::Rutor { efter: 9, borja_om: true, bredd: 100, hojd: 64, nya: vec![(1, TOM, TOM), (7, 3, 4)], karta: vec![7, TOM], png: vec![1, 2] },
            T::Ljud(vec![5]),
            T::Urklipp("å".into()),
            T::Pong(1),
            T::Hejda("tagen".into()),
            T::Pekare { x: 4, y: 7, png: vec![1] },
        ] {
            assert_eq!(T::avkoda(&m.koda()), Some(m));
        }
    }

    #[test]
    fn skrap_ger_none_och_ingen_panik() {
        for typ in 0..=255u8 {
            for n in 0..12 {
                let mut b = vec![typ];
                b.extend(std::iter::repeat(0xff).take(n));
                let _ = FranKlient::avkoda(&b);
                let _ = TillKlient::avkoda(&b);
            }
        }
        assert_eq!(FranKlient::avkoda(&[]), None);
        assert_eq!(FranKlient::avkoda(&[4, 1]), None);
        let mut nan = vec![7];
        nan.extend(f32::NAN.to_le_bytes());
        nan.extend(1f32.to_le_bytes());
        assert_eq!(FranKlient::avkoda(&nan), None);
    }
}
