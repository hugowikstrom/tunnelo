//! Rutminnet: den skarpa stillbilden utan att skicka samma sak två gånger.
//!
//! Skärmen delas i rutor. Klienten har ett förråd med numrerade platser, och
//! det är agenten som bestämmer vad som ligger var. En ruta som redan finns
//! kostar två byte. En som flyttats, till exempel i ett fönster som dragits,
//! hittas i förra stillbilden och kopieras därifrån. Bara resten skickas.
//!
//! Båda sidor gör samma sak med samma meddelanden i samma ordning, så de kan
//! inte glida isär. Vid ny anslutning, eller om klienten tappat sitt minne,
//! börjar båda om från tomt.

use protokoll::{TillKlient, ARK, PLATSER, RUTA, TOM};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Bildpunkter som 0x00BBGGRR.
#[derive(Clone, Default)]
pub struct Ram {
    pub b: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

impl Ram {
    pub fn svart(b: usize, h: usize) -> Self {
        Ram { b, h, px: vec![0; b * h] }
    }
    fn kolumner(&self) -> usize {
        self.b.div_ceil(RUTA)
    }
    /// Rutan vid x,y. Det som sticker utanför är svart.
    fn ruta(&self, x: usize, y: usize, ut: &mut [u32]) {
        ut.fill(0);
        let n = RUTA.min(self.b - x);
        for r in 0..RUTA.min(self.h - y) {
            let i = (y + r) * self.b + x;
            ut[r * RUTA..r * RUTA + n].copy_from_slice(&self.px[i..i + n]);
        }
    }
    fn lagg(&mut self, x: usize, y: usize, ruta: &[u32]) {
        let n = RUTA.min(self.b - x);
        for r in 0..RUTA.min(self.h - y) {
            let i = (y + r) * self.b + x;
            self.px[i..i + n].copy_from_slice(&ruta[r * RUTA..r * RUTA + n]);
        }
    }
}

#[derive(Default)]
pub struct Rutminne {
    /// Ruta → (plats, senast använd).
    platser: HashMap<u64, (u16, u32)>,
    lediga: Vec<u16>,
    tid: u32,
    /// Klientens senaste stillbild, så långt den är känd.
    forra: Ram,
    borja_om: bool,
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

type Bitar = [u32; RUTA * RUTA];

impl Rutminne {
    pub fn ny() -> Self {
        Rutminne { lediga: (0..PLATSER as u16).rev().collect(), borja_om: true, ..Default::default() }
    }

    /// Nästa meddelande för att visa `ram`, med högst `max` nya rutor.
    /// `sok` letar efter flyttat innehåll och behövs bara första gången per bild.
    pub fn nasta(&mut self, ram: &Ram, max: usize, sok: bool) -> Result<Svar, png::EncodingError> {
        self.tid += 1;
        if (self.forra.b, self.forra.h) != (ram.b, ram.h) {
            self.forra = Ram::svart(ram.b, ram.h);
        }
        let kol = ram.kolumner();
        let antal = kol * ram.h.div_ceil(RUTA);
        let mut karta = vec![TOM; antal];
        // Unika rutor som saknas, med platserna på skärmen där de ska in.
        let mut saknas: Vec<(u64, Box<Bitar>, Vec<usize>)> = Vec::new();
        let mut sedda: HashMap<u64, usize> = HashMap::new();
        let mut bit: Bitar = [0; RUTA * RUTA];
        for (i, k) in karta.iter_mut().enumerate() {
            ram.ruta(i % kol * RUTA, i / kol * RUTA, &mut bit);
            let mut s = DefaultHasher::new();
            bit.hash(&mut s);
            let nyckel = s.finish();
            if let Some((plats, tid)) = self.platser.get_mut(&nyckel) {
                *tid = self.tid;
                *k = *plats;
            } else if let Some(&j) = sedda.get(&nyckel) {
                saknas[j].2.push(i);
            } else {
                sedda.insert(nyckel, saknas.len());
                saknas.push((nyckel, Box::new(bit), vec![i]));
            }
        }
        let fynd = if sok && !saknas.is_empty() { hitta(&self.forra, &saknas) } else { vec![None; saknas.len()] };

        let (mut nya, mut ark, mut kopior, mut kvar) = (Vec::new(), Vec::new(), 0, 0);
        for ((nyckel, bit, var), fynd) in saknas.iter().zip(fynd) {
            let kalla = match fynd {
                Some(p) => {
                    kopior += 1;
                    p
                }
                None if ark.len() < max => {
                    ark.push(bit);
                    (TOM, TOM)
                }
                None => {
                    kvar += 1;
                    continue;
                }
            };
            let plats = self.ta_plats();
            self.platser.insert(*nyckel, (plats, self.tid));
            nya.push((plats, kalla.0, kalla.1));
            var.iter().for_each(|&i| karta[i] = plats);
        }
        for (i, _) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            let (x, y) = (i % kol * RUTA, i / kol * RUTA);
            ram.ruta(x, y, &mut bit);
            self.forra.lagg(x, y, &bit);
        }
        let m = TillKlient::Rutor {
            efter: 0,
            borja_om: std::mem::take(&mut self.borja_om),
            bredd: ram.b as u16,
            hojd: ram.h as u16,
            nya,
            karta,
            png: packa(&ark)?,
        };
        Ok(Svar { m, kvar, nya: ark.len(), kopior })
    }

    fn ta_plats(&mut self) -> u16 {
        if self.lediga.is_empty() {
            // Släng den äldsta åttondelen. Rutor i den här bilden är yngst
            // och en bild ryms alltid, så de rörs aldrig.
            let mut a: Vec<(u32, u64)> = self.platser.iter().filter(|(_, v)| v.1 != self.tid).map(|(k, v)| (v.1, *k)).collect();
            a.sort_unstable();
            for (_, k) in a.iter().take(PLATSER / 8) {
                self.lediga.push(self.platser.remove(k).unwrap().0);
            }
        }
        self.lediga.pop().expect("en bild har fler rutor än förrådet")
    }
}

const A: u64 = 0x9E37_79B9_7F4A_7C15;
const B: u64 = 0xC2B2_AE3D_27D4_EB4F;

/// Var i `forra` finns rutorna, på valfri bildpunkt? Ett rullande
/// fingeravtryck räknas ut för varje läge, och en träff jämförs punkt för punkt.
fn hitta(forra: &Ram, saknas: &[(u64, Box<Bitar>, Vec<usize>)]) -> Vec<Option<(u16, u16)>> {
    let mut ut = vec![None; saknas.len()];
    if forra.b < RUTA || forra.h < RUTA {
        return ut;
    }
    let mut sokta: HashMap<u64, usize> = HashMap::new();
    let mut filter = vec![0u64; 1024];
    for (i, (_, bit, _)) in saknas.iter().enumerate() {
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
                forra.px[k..k + RUTA] == saknas[i].1[r * RUTA..(r + 1) * RUTA]
            });
            if lika {
                ut[i] = Some((x as u16, topp as u16));
            }
        }
    }
    ut
}

/// Nya rutor läggs på ett ark, `ARK` i bredd, och blir en PNG.
fn packa(ark: &[&Box<Bitar>]) -> Result<Vec<u8>, png::EncodingError> {
    if ark.is_empty() {
        return Ok(Vec::new());
    }
    let b = ark.len().min(ARK) * RUTA;
    let h = ark.len().div_ceil(ARK) * RUTA;
    let mut rgb = vec![0u8; b * h * 3];
    for (i, bit) in ark.iter().enumerate() {
        let (x, y) = (i % ARK * RUTA, i / ARK * RUTA);
        for (r, rad) in bit.chunks_exact(RUTA).enumerate() {
            let start = ((y + r) * b + x) * 3;
            for (ut, p) in rgb[start..start + RUTA * 3].chunks_exact_mut(3).zip(rad) {
                ut.copy_from_slice(&p.to_le_bytes()[..3]);
            }
        }
    }
    let mut png = Vec::new();
    let mut e = png::Encoder::new(&mut png, b as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_compression(png::Compression::Balanced);
    e.write_header()?.write_image_data(&rgb)?;
    Ok(png)
}

#[cfg(test)]
mod prov {
    use super::*;

    /// Gör det webbläsaren gör, med vanliga minnesrutor.
    #[derive(Default)]
    struct Klient {
        forrad: Vec<Bitar>,
        forra: Ram,
    }
    impl Klient {
        fn ta(&mut self, m: &TillKlient) {
            let m = TillKlient::avkoda(&m.koda()).unwrap();
            let TillKlient::Rutor { borja_om, bredd, hojd, nya, karta, png, .. } = m else { panic!() };
            let (b, h) = (bredd as usize, hojd as usize);
            if borja_om || (self.forra.b, self.forra.h) != (b, h) {
                self.forra = Ram::svart(b, h);
            }
            if borja_om {
                self.forrad = vec![[0xdead; RUTA * RUTA]; PLATSER];
            }
            let mut ark = Ram::default();
            if !png.is_empty() {
                let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
                let mut d = vec![0; r.output_buffer_size().unwrap()];
                let i = r.next_frame(&mut d).unwrap();
                let px = d.chunks_exact(3).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect();
                ark = Ram { b: i.width as usize, h: i.height as usize, px };
            }
            let mut n = 0;
            for (plats, x, y) in nya {
                let bit = &mut self.forrad[plats as usize];
                if x == TOM {
                    ark.ruta(n % ARK * RUTA, n / ARK * RUTA, bit);
                    n += 1;
                } else {
                    self.forra.ruta(x as usize, y as usize, bit);
                }
            }
            let kol = b.div_ceil(RUTA);
            for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
                self.forra.lagg(i % kol * RUTA, i / kol * RUTA, &self.forrad[*k as usize]);
            }
        }
    }
    fn brus(b: usize, h: usize, fro: u32) -> Ram {
        let mut s = fro | 1;
        let px = (0..b * h).map(|_| { s ^= s << 13; s ^= s >> 17; s ^= s << 5; s & 0xffffff }).collect();
        Ram { b, h, px }
    }
    fn klistra(mal: &mut Ram, kalla: &Ram, x: usize, y: usize) {
        for r in 0..kalla.h {
            let i = (y + r) * mal.b + x;
            mal.px[i..i + kalla.b].copy_from_slice(&kalla.px[r * kalla.b..(r + 1) * kalla.b]);
        }
    }
    fn visa(m: &mut Rutminne, k: &mut Klient, r: &Ram, max: usize) -> (usize, usize) {
        let (mut nya, mut kopior, mut sok) = (0, 0, true);
        loop {
            let s = m.nasta(r, max, sok).unwrap();
            k.ta(&s.m);
            (nya, kopior, sok) = (nya + s.nya, kopior + s.kopior, false);
            if s.kvar == 0 {
                break;
            }
        }
        assert!(k.forra.px == r.px, "klienten visar inte samma bild");
        (nya, kopior)
    }

    #[test]
    fn exakt_bild_och_inget_i_onodan() {
        let (mut m, mut k) = (Rutminne::ny(), Klient::default());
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
        let (mut m, mut k) = (Rutminne::ny(), Klient::default());
        for i in 0..12 {
            let r = brus(1920 - i * 50, 1080 + i * 30, 100 + i as u32);
            // Avbruten halvvägs: nästa bild ska ändå bli rätt.
            k.ta(&m.nasta(&r, 100, true).unwrap().m);
            visa(&mut m, &mut k, &brus(1920 - i * 50, 1080 + i * 30, 200 + i as u32), 4096);
        }
        assert!(m.platser.len() <= PLATSER);
        // Klienten byts ut: agenten börjar om.
        visa(&mut Rutminne::ny(), &mut k, &brus(640, 480, 9), 4096);
        // Största möjliga skärm fyller förrådet precis.
        visa(&mut m, &mut k, &brus(4096, 4096, 7), 4096);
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
