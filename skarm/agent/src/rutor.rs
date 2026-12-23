//! Rutminnet: den skarpa stillbilden utan att skicka samma sak två gånger.
//!
//! Skärmen delas i rutor. Klienten har ett förråd med numrerade platser, och
//! det är agenten som bestämmer vad som ligger var. För varje ruta väljs det
//! billigaste som går:
//!
//! 1. den finns i förrådet: bara numret
//! 2. den har flyttats, till exempel i ett draget fönster: kopiera
//! 3. den liknar något i förra bilden: kopiera och byt punkterna som skiljer
//! 4. annars alla punkter
//!
//! Punkterna går genom en zstd-ström som aldrig börjar om, så allt som skickats
//! nyss fungerar som ordbok. Formatet står i `protokoll::rutor`.
//!
//! Båda sidor gör samma sak med samma meddelanden i samma ordning, så de kan
//! inte glida isär. Meddelandena är numrerade. Kommer en klient tillbaka efter
//! ett avbrott och har läst allt fortsätter minnet, annars börjar båda om.

use protokoll::rutor::{Bitar, Ram, FOLJER, FONSTER, FORM, MASK, PLATSER, RUTA, TOM};
use protokoll::TillKlient;
use std::collections::HashMap;
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::io;
use zstd::stream::raw::{CParameter, Encoder, InBuffer, Operation, OutBuffer};

/// Uppmätt: 3 ger 10–25 % mer data, 19 är tio gånger långsammare.
const NIVA: i32 = 9;

pub struct Rutminne {
    id: u32,
    serie: u32,
    zstd: Option<Encoder<'static>>,
    /// Ruta → (plats, senast använd).
    platser: HashMap<u64, (u16, u32)>,
    lediga: Vec<u16>,
    /// Klientens senaste stillbild, så långt den är känd.
    forra: Ram,
}

pub struct Svar {
    pub m: TillKlient,
    /// Rutor som ännu inte fått plats.
    pub kvar: usize,
    pub nya: usize,
    /// Bara för testerna.
    #[allow(dead_code)]
    pub kopior: usize,
}

struct Saknad {
    nyckel: u64,
    bit: Box<Bitar>,
    /// Platserna på skärmen där rutan ska in.
    var: Vec<usize>,
}

impl Rutminne {
    pub fn ny() -> Self {
        // Slumpat, så att en klient aldrig förväxlar två minnen. 0 är "inget".
        let id = RandomState::new().hash_one(0) as u32 | 1;
        Rutminne {
            id, serie: 0, zstd: None, platser: HashMap::new(), lediga: (0..PLATSER as u16).rev().collect(), forra: Ram::default(),
        }
    }
    pub fn lage(&self) -> (u32, u32) {
        (self.id, self.serie)
    }

    /// Nästa meddelande för att visa `ram`, med högst `max` nya rutor.
    /// `sok` letar efter flyttat innehåll och behövs bara första gången per bild.
    pub fn nasta(&mut self, ram: &Ram, max: usize, sok: bool) -> io::Result<Svar> {
        self.serie += 1;
        if (self.forra.b, self.forra.h) != (ram.b, ram.h) {
            self.forra = Ram::svart(ram.b, ram.h);
        }
        let kol = ram.kolumner();
        let xy = |i: usize| (i % kol * RUTA, i / kol * RUTA);
        let mut karta = vec![TOM; ram.antal()];
        let mut saknas: Vec<Saknad> = Vec::new();
        let mut sedda: HashMap<u64, usize> = HashMap::new();
        let mut bit: Bitar = [0; RUTA * RUTA];
        for (i, k) in karta.iter_mut().enumerate() {
            let (x, y) = xy(i);
            ram.ruta(x, y, &mut bit);
            let mut s = DefaultHasher::new();
            bit.hash(&mut s);
            let nyckel = s.finish();
            if let Some((plats, tid)) = self.platser.get_mut(&nyckel) {
                *tid = self.serie;
                *k = *plats;
            } else if let Some(&j) = sedda.get(&nyckel) {
                saknas[j].var.push(i);
            } else {
                sedda.insert(nyckel, saknas.len());
                saknas.push(Saknad { nyckel, bit: Box::new(bit), var: vec![i] });
            }
        }
        let fynd = if sok && !saknas.is_empty() { hitta(&self.forra, &saknas) } else { vec![None; saknas.len()] };
        let flyttar = flyttar(&saknas, &fynd, xy);

        let (mut nya, mut masker, mut punkter) = (Vec::new(), Vec::new(), Vec::new());
        let (mut antal, mut kopior, mut kvar) = (0, 0, 0);
        // Rutor i rad packas rad för rad, så att text löper vidare.
        let mut band: Vec<(&Bitar, Option<[u8; MASK]>)> = Vec::new();
        let mut forra_plats = usize::MAX;
        for (s, fynd) in saknas.iter().zip(fynd) {
            let i = s.var[0];
            let mut foljer = 0;
            let kalla = if let Some(p) = fynd {
                kopior += 1;
                p
            } else if antal < max {
                antal += 1;
                if !band.is_empty() && i % kol != 0 && i == forra_plats + 1 {
                    foljer = FOLJER;
                } else {
                    tom_band(&mut band, &mut punkter);
                }
                forra_plats = i;
                match self.likast(&s.bit, xy(i), &flyttar) {
                    Some(((x, y), mask)) => {
                        masker.extend_from_slice(&mask);
                        band.push((&s.bit, Some(mask)));
                        (x | FORM, y)
                    }
                    None => {
                        band.push((&s.bit, None));
                        (TOM, 0)
                    }
                }
            } else {
                kvar += 1;
                continue;
            };
            let plats = self.ta_plats();
            self.platser.insert(s.nyckel, (plats, self.serie));
            nya.extend([plats | foljer, kalla.0, kalla.1]);
            s.var.iter().for_each(|&i| karta[i] = plats);
        }
        tom_band(&mut band, &mut punkter);
        for (i, _) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            let (x, y) = xy(i);
            ram.ruta(x, y, &mut bit);
            self.forra.lagg(x, y, &bit);
        }

        let mut ra: Vec<u8> = [(nya.len() / 3) as u16, karta.len() as u16].iter().chain(&nya).chain(&karta).flat_map(|v| v.to_le_bytes()).collect();
        ra.extend(masker);
        ra.extend(punkter);
        let m = TillKlient::Rutor {
            efter: 0, id: self.id, serie: self.serie, bredd: ram.b as u16, hojd: ram.h as u16, langd: ra.len() as u32, data: self.packa(&ra)?,
        };
        Ok(Svar { m, kvar, nya: antal, kopior })
    }

    /// Stället i förra bilden som delar flest punkter med rutan, och en mask
    /// över dem som skiljer. Provar samma plats och de vanligaste flyttarna.
    fn likast(&self, bit: &Bitar, (x, y): (usize, usize), flyttar: &[(i32, i32)]) -> Option<((u16, u16), [u8; MASK])> {
        let mut bast = None;
        let mut minst = RUTA * RUTA * 7 / 8;
        let mut b: Bitar = [0; RUTA * RUTA];
        for (dx, dy) in [(0, 0)].iter().chain(flyttar) {
            let (sx, sy) = (x as i32 - dx, y as i32 - dy);
            if sx < 0 || sy < 0 || sx as usize >= self.forra.b || sy as usize >= self.forra.h {
                continue;
            }
            self.forra.ruta(sx as usize, sy as usize, &mut b);
            let skiljer = bit.iter().zip(&b).filter(|(a, b)| a != b).count();
            if skiljer < minst {
                minst = skiljer;
                let mut mask = [0; MASK];
                for (i, _) in bit.iter().zip(&b).enumerate().filter(|(_, (a, b))| a != b) {
                    mask[i / 8] |= 1 << (i % 8);
                }
                bast = Some(((sx as u16, sy as u16), mask));
            }
        }
        bast
    }

    fn packa(&mut self, ra: &[u8]) -> io::Result<Vec<u8>> {
        if self.zstd.is_none() {
            let mut z = Encoder::new(NIVA)?;
            z.set_parameter(CParameter::WindowLog(FONSTER))?;
            z.set_parameter(CParameter::EnableLongDistanceMatching(true))?;
            self.zstd = Some(z);
        }
        let z = self.zstd.as_mut().unwrap();
        let mut ut = Vec::with_capacity(ra.len() / 4 + 1024);
        let mut del = vec![0; 128 * 1024];
        let mut i = InBuffer::around(ra);
        loop {
            let klart = i.pos() == ra.len();
            let mut o = OutBuffer::around(&mut del[..]);
            // Efter sista biten: tvinga ut allt, men behåll ordboken.
            let kvar = if klart { z.flush(&mut o)? } else { z.run(&mut i, &mut o)? };
            ut.extend_from_slice(o.as_slice());
            if klart && kvar == 0 {
                return Ok(ut);
            }
        }
    }

    fn ta_plats(&mut self) -> u16 {
        if self.lediga.is_empty() {
            // Släng den äldsta åttondelen. Rutor i den här bilden är yngst
            // och en bild ryms alltid, så de rörs aldrig.
            let mut a: Vec<(u32, u64)> = self.platser.iter().filter(|(_, v)| v.1 != self.serie).map(|(k, v)| (v.1, *k)).collect();
            a.sort_unstable();
            for (_, k) in a.iter().take(PLATSER / 8) {
                self.lediga.push(self.platser.remove(k).unwrap().0);
            }
        }
        self.lediga.pop().expect("en bild har fler rutor än förrådet")
    }
}

fn tom_band(band: &mut Vec<(&Bitar, Option<[u8; MASK]>)>, ut: &mut Vec<u8>) {
    for rad in 0..RUTA {
        for (bit, mask) in band.iter() {
            for p in rad * RUTA..(rad + 1) * RUTA {
                if mask.as_ref().is_none_or(|m| protokoll::rutor::i_mask(m, p)) {
                    ut.extend_from_slice(&bit[p].to_le_bytes()[..3]);
                }
            }
        }
    }
    band.clear();
}

/// De två vanligaste förflyttningarna bland rutorna som hittades.
fn flyttar(saknas: &[Saknad], fynd: &[Option<(u16, u16)>], xy: impl Fn(usize) -> (usize, usize)) -> Vec<(i32, i32)> {
    let mut n: HashMap<(i32, i32), usize> = HashMap::new();
    for (s, f) in saknas.iter().zip(fynd) {
        if let Some((fx, fy)) = f {
            let (x, y) = xy(s.var[0]);
            *n.entry((x as i32 - *fx as i32, y as i32 - *fy as i32)).or_default() += 1;
        }
    }
    let mut v: Vec<_> = n.into_iter().filter(|(d, _)| *d != (0, 0)).map(|(d, n)| (n, d)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.into_iter().take(2).map(|(_, d)| d).collect()
}

const A: u64 = 0x9E37_79B9_7F4A_7C15;
const B: u64 = 0xC2B2_AE3D_27D4_EB4F;

/// Var i `forra` finns rutorna, på valfri bildpunkt? Ett rullande
/// fingeravtryck räknas ut för varje läge, och en träff jämförs punkt för punkt.
fn hitta(forra: &Ram, saknas: &[Saknad]) -> Vec<Option<(u16, u16)>> {
    let mut ut = vec![None; saknas.len()];
    if forra.b < RUTA || forra.h < RUTA {
        return ut;
    }
    let mut sokta: HashMap<u64, usize> = HashMap::new();
    let mut filter = vec![0u64; 1024];
    for (i, Saknad { bit, .. }) in saknas.iter().enumerate() {
        let f = bit.chunks_exact(RUTA).fold(0u64, |v, rad| {
            v.wrapping_mul(B).wrapping_add(rad.iter().fold(0u64, |h, &p| h.wrapping_mul(A).wrapping_add(p as u64 + 1)))
        });
        sokta.insert(f, i);
        filter[(f >> 48 & 0x3ff) as usize] |= 1 << (f >> 58);
    }
    let (an, bn) = (A.wrapping_pow(RUTA as u32), B.wrapping_pow(RUTA as u32));
    let n = forra.b - RUTA + 1;
    let mut rader = vec![0u64; n * RUTA];
    let mut v = vec![0u64; n];
    for y in 0..forra.h {
        let rad = &forra.px[y * forra.b..(y + 1) * forra.b];
        let ring = &mut rader[y % RUTA * n..][..n];
        let mut h = rad[..RUTA].iter().fold(0u64, |h, &p| h.wrapping_mul(A).wrapping_add(p as u64 + 1));
        for x in 0..n {
            if x > 0 {
                h = h.wrapping_mul(A).wrapping_add(rad[x + RUTA - 1] as u64 + 1).wrapping_sub((rad[x - 1] as u64 + 1).wrapping_mul(an));
            }
            v[x] = v[x].wrapping_mul(B).wrapping_add(h).wrapping_sub(ring[x].wrapping_mul(bn));
            ring[x] = h;
        }
        if y + 1 < RUTA {
            continue;
        }
        let topp = y + 1 - RUTA;
        for (x, f) in v.iter().enumerate() {
            if filter[(f >> 48 & 0x3ff) as usize] & 1 << (f >> 58) == 0 {
                continue;
            }
            let Some(&i) = sokta.get(f).filter(|i| ut[**i].is_none()) else { continue };
            let lika = (0..RUTA).all(|r| {
                let k = (topp + r) * forra.b + x;
                forra.px[k..k + RUTA] == saknas[i].bit[r * RUTA..(r + 1) * RUTA]
            });
            if lika {
                ut[i] = Some((x as u16, topp as u16));
            }
        }
    }
    ut
}

#[cfg(test)]
mod prov {
    use super::*;
    use protokoll::rutor::Mottagare;

    /// Genom hela protokollet, som till webbläsaren.
    fn skicka(k: &mut Mottagare, m: &TillKlient) -> Result<Vec<u16>, String> {
        let TillKlient::Rutor { id, serie, bredd, hojd, langd, data, .. } = TillKlient::avkoda(&m.koda()).unwrap() else { panic!() };
        k.ta(id, serie, bredd as usize, hojd as usize, langd as usize, &data)
    }

    fn brus(b: usize, h: usize, fro: u32) -> Ram {
        let mut s = fro | 1;
        let px = (0..b * h).map(|_| { s ^= s << 13; s ^= s >> 17; s ^= s << 5; s | 0xff00_0000 }).collect();
        Ram { b, h, px }
    }
    fn klistra(mal: &mut Ram, kalla: &Ram, x: usize, y: usize) {
        for r in 0..kalla.h {
            let i = (y + r) * mal.b + x;
            mal.px[i..i + kalla.b].copy_from_slice(&kalla.px[r * kalla.b..(r + 1) * kalla.b]);
        }
    }
    fn visa(m: &mut Rutminne, k: &mut Mottagare, r: &Ram, max: usize) -> (usize, usize) {
        let (mut nya, mut kopior, mut sok) = (0, 0, true);
        loop {
            let s = m.nasta(r, max, sok).unwrap();
            skicka(k, &s.m).unwrap();
            (nya, kopior, sok) = (nya + s.nya, kopior + s.kopior, false);
            if s.kvar == 0 {
                break;
            }
        }
        assert!(k.bild.px == r.px, "klienten visar inte samma bild");
        (nya, kopior)
    }

    #[test]
    fn exakt_bild_och_inget_i_onodan() {
        let (mut m, mut k) = (Rutminne::ny(), Mottagare::default());
        let bakgrund = brus(1000, 700, 1);
        let fonster = brus(400, 300, 2);
        let mut ett = bakgrund.clone();
        klistra(&mut ett, &fonster, 100, 100);
        assert_eq!(visa(&mut m, &mut k, &ett, 20).0, 16 * 11);
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (0, 0), "samma bild igen är gratis");
        // Dra fönstret till ett udda läge: insidan kopieras.
        let mut tva = bakgrund.clone();
        klistra(&mut tva, &fonster, 333, 217);
        let (nya, kopior) = visa(&mut m, &mut k, &tva, 20);
        // 5 × 4 rutor ligger helt inne i fönstret.
        assert!(kopior == 20 && nya < 60, "{nya} nya, {kopior} kopior");
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (0, 0), "tillbaka igen är gratis");
        // En ändrad punkt är en ruta.
        ett.px[5000] ^= 1;
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (1, 0));
    }

    #[test]
    fn storleksbyte_avbrott_och_fullt_forrad() {
        let (mut m, mut k) = (Rutminne::ny(), Mottagare::default());
        for i in 0..12 {
            let r = brus(1920 - i * 50, 1080 + i * 30, 100 + i as u32);
            // Avbruten halvvägs: nästa bild ska ändå bli rätt.
            skicka(&mut k, &m.nasta(&r, 100, true).unwrap().m).unwrap();
            visa(&mut m, &mut k, &brus(1920 - i * 50, 1080 + i * 30, 200 + i as u32), 4096);
        }
        assert!(m.platser.len() <= PLATSER);
        // Största möjliga skärm fyller förrådet precis.
        visa(&mut m, &mut k, &brus(4096, 4096, 7), 4096);
        // Klienten byts ut: agenten börjar om.
        visa(&mut Rutminne::ny(), &mut k, &brus(640, 480, 9), 4096);
    }

    #[test]
    fn liknande_innehall_kostar_lite() {
        let (mut m, mut k) = (Rutminne::ny(), Mottagare::default());
        let a = brus(1280, 720, 3);
        visa(&mut m, &mut k, &a, 4096);
        let storlek = |m: &mut Rutminne, k: &mut Mottagare, r: &Ram| {
            let s = m.nasta(r, 4096, true).unwrap();
            skicka(k, &s.m).unwrap();
            assert!(k.bild.px == r.px);
            s.m.koda().len()
        };
        // Ett streck tvärs över tio rutor: bara strecket skickas.
        let mut b = a.clone();
        b.px[1280 * 100 + 5..1280 * 100 + 600].fill(0xff00_00ff);
        let n = storlek(&mut m, &mut k, &b);
        assert!(n < 700, "{n} byte");
        // Rullning med ny rad: kanterna fylls ur flytten.
        let mut c = brus(1280, 720, 4);
        c.px[..1280 * 700].copy_from_slice(&b.px[1280 * 20..]);
        let n = storlek(&mut m, &mut k, &c);
        assert!(n < 1280 * 20 * 3 * 12 / 10, "{n} byte");
    }

    #[test]
    fn tappade_meddelanden_upptacks_och_minnet_kan_fortsatta() {
        let (mut m, mut k) = (Rutminne::ny(), Mottagare::default());
        let (a, b) = (brus(640, 480, 1), brus(640, 480, 2));
        visa(&mut m, &mut k, &a, 4096);
        // Avbrott där allt hunnit fram: samma läge, så minnet gäller.
        assert_eq!((k.id, k.serie), m.lage());
        assert_eq!(visa(&mut m, &mut k, &a, 4096), (0, 0));
        // Ett meddelande försvinner.
        m.nasta(&b, 4096, true).unwrap();
        assert_ne!((k.id, k.serie), m.lage());
        assert!(skicka(&mut k, &m.nasta(&a, 4096, true).unwrap().m).is_err());
        visa(&mut Rutminne::ny(), &mut k, &b, 4096);
        // Skräp får aldrig ge panik.
        let mut s = Rutminne::ny().nasta(&a, 4096, true).unwrap().m;
        if let TillKlient::Rutor { data, .. } = &mut s {
            data.iter_mut().skip(40).step_by(97).for_each(|b| *b ^= 0x5a);
        }
        let _ = skicka(&mut k, &s);
    }

    /// `cargo test --release -- --ignored --nocapture tid`
    #[test]
    #[ignore]
    fn tid() {
        let (a, mut c) = (brus(1920, 1080, 1), brus(1920, 1080, 1));
        let f = brus(800, 600, 5);
        klistra(&mut c, &f, 301, 203);
        let mut m = Rutminne::ny();
        for (namn, r) in [("allt nytt", &a), ("fönster", &c), ("oförändrat", &c)] {
            let t = std::time::Instant::now();
            let s = m.nasta(r, 4096, true).unwrap();
            println!("{namn}: {:?}, {} nya, {} kopior", t.elapsed(), s.nya, s.kopior);
        }
    }
}
