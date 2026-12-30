//! Meddelandena mellan agenten och webbläsaren. Samma kod i båda ändar, så
//! formatet kan inte glida isär.
//!
//! Första byten är typen, resten fält i little endian. Över websocket är ett
//! meddelande en ram. Över unix-socketen föregås det av längden som u32.

pub mod foto;
pub mod rutor;
pub mod tangenter;

/// Höjs när formatet ändras. En flik med gammal klient får då ett besked om
/// att ladda om i stället för obegripliga fel.
pub const VERSION: u8 = 11;
/// Tak för ett enskilt meddelande. Skyddar mot en trasig längd.
pub const MAX_MEDDELANDE: usize = 32 * 1024 * 1024;
/// Klienten skickar aldrig något större än urklippet.
pub const MAX_FRAN_KLIENT: usize = 1024 * 1024 + 64;

#[derive(Debug, Clone, PartialEq)]
pub enum TillKlient {
    /// Ny ström: kommande bilder har den här storleken och börjar med nyckelbild.
    Strom {
        bredd: u16,
        hojd: u16,
    },
    /// Video av hela skärmen. Bara rutorna som kartan anger som film ska visas.
    Bild {
        nyckel: bool,
        nr: u32,
        data: Vec<u8>,
    },
    /// Förlustfri bild av skärmen, utom rutor med film, se `rutor`. `id` är
    /// minnet och `serie` räknar meddelandena i det från 1.
    Rutor {
        id: u32,
        serie: u32,
        bredd: u16,
        hojd: u16,
        langd: u32,
        foto: Vec<u8>,
        data: Vec<u8>,
    },
    Ljud(Vec<u8>),
    Urklipp(String),
    Pong(u32),
    /// Avsluta och återanslut inte av sig självt.
    Hejda(String),
    /// Muspekarens form och träffpunkt i bildpunkter. Tom PNG: pekaren är gömd.
    Pekare {
        x: u16,
        y: u16,
        png: Vec<u8>,
    },
    /// Så här ska hela bilden se ut efter meddelande `serie`, se `rutor::summa`.
    /// Klienten jämför med det den faktiskt visar.
    Facit {
        id: u32,
        serie: u32,
        summa: u64,
    },
    /// Så många färger visas nu: 0 alla, 1 några tusen, 2 256, 3 bara grått.
    Farger(u8),
}

/// Vad användaren valt: skarp bild eller mindre trafik.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Val {
    /// Efter linan.
    #[default]
    Auto,
    Skarp,
    /// Film och andra foton som rör sig går tidigare som video.
    Snabb,
    /// Få färger och färre bilder i sekunden.
    Snal,
    Gra,
}
impl Val {
    pub fn fran(b: u8) -> Option<Self> {
        [Val::Auto, Val::Skarp, Val::Snabb, Val::Snal, Val::Gra].get(b as usize).copied()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FranKlient {
    /// `minne` är rutminnet klienten har kvar sedan ett avbrott: (id, serie).
    /// `stort`: webbläsaren har råd med `rutor::STORT`.
    Start {
        version: u8,
        bredd: u16,
        hojd: u16,
        skala100: u16,
        minne: (u32, u32),
        stort: bool,
    },
    Storlek {
        bredd: u16,
        hojd: u16,
        skala100: u16,
    },
    /// Bildens nummer, och millisekunderna webbläsaren själv behövde. De säger
    /// inget om linan.
    Kvitto(u32, u16),
    Tangent {
        kod: u16,
        ner: bool,
    },
    Mus {
        x: u16,
        y: u16,
    },
    Knapp {
        knapp: u8,
        ner: bool,
    },
    Rulla {
        dx: f32,
        dy: f32,
    },
    SlappAllt,
    Text(String),
    Urklipp(String),
    Ping(u32),
    NyckelbildTack,
    Paus(bool),
    Ljud(bool),
    /// Rutorna är mottagna, nästa portion får komma.
    /// Med webbläsarens egna millisekunder, som `Kvitto`.
    RutKvitto(u16),
    /// Rutminnet gick förlorat i webbläsaren. Börja om.
    GlomRutor,
    /// Tider sedan förra pulsen: vad, och tiondels millisekunder. Se `matt`.
    Matt(Vec<(u8, u16)>),
    /// 20 ms ur webbläsarens mikrofon, se `mik`. Första paketet slår på.
    Mikrofon(u8, Vec<u8>),
    Bildlage(Val),
}

pub mod mik {
    pub const AV: u8 = 0;
    pub const OPUS: u8 = 1;
    /// 24 kHz s16le mono, från webbläsare utan ljudkodare.
    pub const RA: u8 = 2;
}

/// Det webbläsaren mäter.
pub mod matt {
    /// Fram och tillbaka på linan.
    pub const NAT: u8 = 0;
    /// Videobild: från mottagen till ritad.
    pub const AVKODA: u8 = 1;
    /// Rutor: från mottagna till målade.
    pub const MALA: u8 = 2;
    /// Från tangent eller klick till nästa ritade bild.
    pub const SVAR: u8 = 3;
    /// Inte tider: hur många gånger rutminnet respektive duken inte stämde med
    /// agentens kontrollsumma, och skalan bilden visas i, i promille.
    pub const FEL_MINNE: u8 = 100;
    pub const FEL_DUK: u8 = 101;
    pub const VISAS: u8 = 102;
    /// Avkodaren stannade, eller grafikkortet startade om.
    pub const FEL_VIDEO: u8 = 103;
    /// Tak per meddelande.
    pub const MEST: usize = 500;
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
            Rutor { id, serie, bredd, hojd, langd, foto, data } => med(
                3,
                &[
                    &id.to_le_bytes(),
                    &serie.to_le_bytes(),
                    &bredd.to_le_bytes(),
                    &hojd.to_le_bytes(),
                    &langd.to_le_bytes(),
                    &(foto.len() as u32).to_le_bytes(),
                    foto,
                    data,
                ],
            ),
            Ljud(d) => med(4, &[d]),
            Urklipp(t) => med(5, &[t.as_bytes()]),
            Pong(t) => med(6, &[&t.to_le_bytes()]),
            Hejda(t) => med(7, &[t.as_bytes()]),
            Pekare { x, y, png } => med(8, &[&x.to_le_bytes(), &y.to_le_bytes(), png]),
            Facit { id, serie, summa } => {
                med(9, &[&id.to_le_bytes(), &serie.to_le_bytes(), &summa.to_le_bytes()])
            }
            Farger(f) => med(10, &[&[*f]]),
        }
    }
    pub fn avkoda(b: &[u8]) -> Option<Self> {
        use TillKlient::*;
        let mut l = Las(b);
        Some(match l.u8()? {
            1 => Strom { bredd: l.u16()?, hojd: l.u16()? },
            2 => Bild { nyckel: l.bool()?, nr: l.u32()?, data: l.rest() },
            3 => Rutor {
                id: l.u32()?,
                serie: l.u32()?,
                bredd: l.u16()?,
                hojd: l.u16()?,
                langd: l.u32()?,
                foto: {
                    let n = l.u32()? as usize;
                    l.ta(n)?.to_vec()
                },
                data: l.rest(),
            },
            4 => Ljud(l.rest()),
            5 => Urklipp(l.text()?),
            6 => Pong(l.u32()?),
            7 => Hejda(l.text()?),
            8 => Pekare { x: l.u16()?, y: l.u16()?, png: l.rest() },
            9 => Facit { id: l.u32()?, serie: l.u32()?, summa: l.u32()? as u64 | (l.u32()? as u64) << 32 },
            10 => Farger(l.u8()?),
            _ => return None,
        })
    }
}

impl FranKlient {
    pub fn koda(&self) -> Vec<u8> {
        use FranKlient::*;
        match self {
            Start { version, bredd, hojd, skala100, minne, stort } => med(
                1,
                &[
                    &[*version],
                    &bredd.to_le_bytes(),
                    &hojd.to_le_bytes(),
                    &skala100.to_le_bytes(),
                    &minne.0.to_le_bytes(),
                    &minne.1.to_le_bytes(),
                    &[*stort as u8],
                ],
            ),
            Storlek { bredd, hojd, skala100 } => {
                med(2, &[&bredd.to_le_bytes(), &hojd.to_le_bytes(), &skala100.to_le_bytes()])
            }
            Kvitto(n, ms) => med(3, &[&n.to_le_bytes(), &ms.to_le_bytes()]),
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
            RutKvitto(ms) => med(15, &[&ms.to_le_bytes()]),
            GlomRutor => med(16, &[]),
            Matt(v) => {
                let b: Vec<u8> = v.iter().flat_map(|(t, v)| [*t, *v as u8, (*v >> 8) as u8]).collect();
                med(17, &[&b])
            }
            Mikrofon(typ, d) => med(18, &[&[*typ], d]),
            Bildlage(v) => med(19, &[&[*v as u8]]),
        }
    }
    pub fn avkoda(b: &[u8]) -> Option<Self> {
        use FranKlient::*;
        let mut l = Las(b);
        Some(match l.u8()? {
            1 => Start {
                // Äldre klienter saknar minnet. De ska få besked, inte ett fel.
                version: l.u8()?,
                bredd: l.u16()?,
                hojd: l.u16()?,
                skala100: l.u16()?,
                minne: (l.u32().unwrap_or(0), l.u32().unwrap_or(0)),
                stort: l.bool().unwrap_or(false),
            },
            2 => Storlek { bredd: l.u16()?, hojd: l.u16()?, skala100: l.u16()? },
            3 => Kvitto(l.u32()?, l.u16()?),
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
            15 => RutKvitto(l.u16()?),
            16 => GlomRutor,
            17 => {
                let r = l.rest();
                if r.len() % 3 != 0 || r.len() > matt::MEST * 3 {
                    return None;
                }
                Matt(r.chunks_exact(3).map(|p| (p[0], u16::from_le_bytes([p[1], p[2]]))).collect())
            }
            18 => Mikrofon(l.u8()?, l.rest()),
            19 => Bildlage(Val::fran(l.u8()?)?),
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
            F::Start { version: VERSION, bredd: 1920, hojd: 1080, skala100: 125, minne: (5, 6), stort: true },
            F::Storlek { bredd: 1, hojd: 65535, skala100: 200 },
            F::Kvitto(u32::MAX, 258),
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
            F::RutKvitto(513),
            F::GlomRutor,
            F::Mikrofon(mik::OPUS, vec![1, 2]),
            F::Mikrofon(mik::AV, vec![]),
            F::Matt(vec![(0, 123), (3, u16::MAX)]),
            F::Bildlage(Val::Auto),
            F::Bildlage(Val::Gra),
        ] {
            assert_eq!(F::avkoda(&m.koda()), Some(m));
        }
        use TillKlient as T;
        for m in [
            T::Strom { bredd: 1366, hojd: 768 },
            T::Bild { nyckel: true, nr: 9, data: vec![0, 0, 0, 1] },
            T::Rutor { id: 77, serie: 1, bredd: 100, hojd: 64, langd: 5, foto: vec![3], data: vec![1, 2] },
            T::Ljud(vec![5]),
            T::Urklipp("å".into()),
            T::Pong(1),
            T::Hejda("tagen".into()),
            T::Pekare { x: 4, y: 7, png: vec![1] },
            T::Facit { id: 2, serie: 3, summa: 0x0123_4567_89ab_cdef },
            T::Farger(2),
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
