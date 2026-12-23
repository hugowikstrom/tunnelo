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

use protokoll::rutor::{Bitar, Ram, Storlek, FOLJER, FORM, MASK, RUTA, TOM};
use protokoll::TillKlient;
use std::collections::{HashMap, HashSet};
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
    forra_karta: Vec<u16>,
    /// Plats → ruta.
    nycklar: Vec<u64>,
    /// Förflyttningarna i den senaste bilden, vanligast först.
    flytt: Vec<(i32, i32)>,
    storlek: Storlek,
    /// Byte som gått genom zstd.
    packat: u64,
    /// Rutor som trängts ut ur förrådet. Bara för statistiken.
    utslangda: HashSet<u64>,
}

pub struct Svar {
    pub m: TillKlient,
    /// Rutor som ännu inte fått plats.
    pub kvar: usize,
    pub nya: usize,
    /// Bara för testerna.
    #[allow(dead_code)]
    pub kopior: usize,
    /// Skärmrutor: orörda, kända, flyttade, liknande, helt nya.
    pub rutor: [u32; 5],
    /// Nya rutor som funnits i förrådet tidigare.
    pub glomda: u32,
}

struct Saknad {
    nyckel: u64,
    bit: Box<Bitar>,
    /// Platserna på skärmen där rutan ska in.
    var: Vec<usize>,
    kalla: Kalla,
}

enum Kalla {
    Kopia((u16, u16)),
    /// Kopiera från `fran`, sedan maskens punkter från det andra stället, och
    /// skicka de som ändå skiljer.
    Form { fran: (u16, u16), mask: Box<[u8; MASK]>, andra: Option<((u16, u16), Box<[u8; MASK]>)> },
    Punkter,
}

pub struct Plan {
    karta: Vec<u16>,
    saknas: Vec<Saknad>,
    lika: bool,
    /// Bildpunkter som måste skickas: avgör om det är värt det.
    pub punkter: usize,
}

impl Plan {
    /// Finns inget att skicka? Mutter lämnar ibland samma bild igen.
    pub fn tom(&self) -> bool {
        self.lika
    }

    /// Ungefärlig storlek i byte. Utan ordboken, alltså oftast för högt.
    pub fn pris(&self) -> io::Result<usize> {
        const PROV: usize = 64 * 1024;
        let mut ut = Vec::with_capacity(PROV * 3);
        for s in &self.saknas {
            if ut.len() >= PROV * 3 {
                break;
            }
            match &s.kalla {
                Kalla::Kopia(_) => {}
                Kalla::Form { mask, andra, .. } => tom_band(&mut vec![(&s.bit, Some(andra.as_ref().map_or(mask, |a| &a.1)))], &mut ut),
                Kalla::Punkter => tom_band(&mut vec![(&s.bit, None)], &mut ut),
            }
        }
        if ut.is_empty() {
            return Ok(0);
        }
        let n = zstd::bulk::compress(&ut, 1)?.len();
        Ok((n as u64 * self.punkter as u64 * 3 / ut.len() as u64) as usize)
    }
}

impl Rutminne {
    pub fn ny(storlek: Storlek) -> Self {
        // Slumpat, så att en klient aldrig förväxlar två minnen. 0 är "inget".
        let id = RandomState::new().hash_one(0) as u32 | 1;
        Rutminne {
            id, serie: 0, zstd: None, platser: HashMap::new(), lediga: (0..storlek.platser as u16).rev().collect(), forra: Ram::default(),
            forra_karta: Vec::new(), nycklar: vec![0; storlek.platser], flytt: Vec::new(), storlek,
            packat: 0, utslangda: HashSet::new(),
        }
    }
    pub fn lage(&self) -> (u32, u32) {
        (self.id, self.serie)
    }

    pub fn storlek(&self) -> Storlek {
        self.storlek
    }
    /// Använda platser, alla platser, byte i ordboken och dess tak.
    pub fn fyllnad(&self) -> [u64; 4] {
        let tak = 1 << self.storlek.fonster;
        [self.platser.len() as u64, self.storlek.platser as u64, self.packat.min(tak), tak]
    }

    /// Hela bilden som klienten har den, enligt oss.
    pub fn facit(&self, efter: u32) -> TillKlient {
        TillKlient::Facit { efter, id: self.id, serie: self.serie, summa: protokoll::rutor::summa(&self.forra.px) }
    }

    /// Nästa meddelande för att visa `ram`, med högst `max` nya rutor.
    /// `sok` letar efter flyttat innehåll och behövs bara första gången per bild.
    pub fn nasta(&mut self, ram: &Ram, max: usize, sok: bool) -> io::Result<Svar> {
        let p = self.planera(ram, sok);
        self.utfor(ram, p, max)
    }

    /// Räknar ut vad som behövs, utan att ändra vad någon sida minns.
    pub fn planera(&mut self, ram: &Ram, sok: bool) -> Plan {
        if (self.forra.b, self.forra.h) != (ram.b, ram.h) {
            self.forra = Ram::svart(ram.b, ram.h);
            self.forra_karta = vec![TOM; ram.antal()];
        }
        let kol = ram.kolumner();
        let xy = |i: usize| (i % kol * RUTA, i / kol * RUTA);
        let mut karta = vec![TOM; ram.antal()];
        let mut saknas: Vec<Saknad> = Vec::new();
        let mut sedda: HashMap<u64, usize> = HashMap::new();
        let mut bit: Bitar = [0; RUTA * RUTA];
        for (i, k) in karta.iter_mut().enumerate() {
            let (x, y) = xy(i);
            // Det mesta har inte ändrats: jämför med förra bilden på plats.
            let fk = self.forra_karta[i];
            let n = RUTA.min(ram.b - x);
            if fk != TOM && (y..(y + RUTA).min(ram.h)).all(|r| ram.px[r * ram.b + x..][..n] == self.forra.px[r * ram.b + x..][..n]) {
                if let Some(p) = self.platser.get(&self.nycklar[fk as usize]).filter(|p| p.0 == fk) {
                    *k = p.0;
                    continue;
                }
            }
            ram.ruta(x, y, &mut bit);
            let mut s = DefaultHasher::new();
            bit.hash(&mut s);
            let nyckel = s.finish();
            if let Some(p) = self.platser.get(&nyckel) {
                *k = p.0;
            } else if let Some(&j) = sedda.get(&nyckel) {
                saknas[j].var.push(i);
            } else {
                sedda.insert(nyckel, saknas.len());
                saknas.push(Saknad { nyckel, bit: Box::new(bit), var: vec![i], kalla: Kalla::Punkter });
            }
        }
        let mut fynd = vec![None; saknas.len()];
        if sok && !saknas.is_empty() {
            // En rörelse fortsätter oftast likadant. Annars letar vi överallt
            // där något ändrats. Enstaka rutor är nästan aldrig en flytt.
            for (s, f) in saknas.iter().zip(&mut fynd) {
                let (x, y) = xy(s.var[0]);
                *f = self.flytt.iter().filter_map(|d| self.fran((x, y), *d)).find(|&(x, y)| {
                    self.forra.ruta(x as usize, y as usize, &mut bit);
                    bit == *s.bit
                });
            }
            if saknas.len() > 3 && fynd.iter().flatten().count() * 3 < saknas.len() {
                let alla = || saknas.iter().flat_map(|s| &s.var).map(|&i| xy(i));
                let (x0, y0) = (alla().map(|p| p.0).min().unwrap(), alla().map(|p| p.1).min().unwrap());
                let (x1, y1) = (alla().map(|p| p.0).max().unwrap() + RUTA, alla().map(|p| p.1).max().unwrap() + RUTA);
                fynd = hitta(&self.forra, (x0, y0, x1.min(ram.b), y1.min(ram.h)), &saknas);
            }
            self.flytt = flyttar(&saknas, &fynd, xy);
        }
        let mut punkter = 0;
        for (s, f) in saknas.iter_mut().zip(fynd) {
            s.kalla = match f {
                Some(p) => Kalla::Kopia(p),
                None => self.likast(&s.bit, xy(s.var[0])),
            };
            punkter += match &s.kalla {
                Kalla::Kopia(_) => 0,
                Kalla::Form { mask, andra, .. } => andra.as_ref().map_or(mask, |a| &a.1).iter().map(|b| b.count_ones() as usize).sum(),
                Kalla::Punkter => RUTA * RUTA,
            };
        }
        let lika = karta == self.forra_karta;
        Plan { karta, saknas, punkter, lika }
    }

    pub fn utfor(&mut self, ram: &Ram, plan: Plan, max: usize) -> io::Result<Svar> {
        let Plan { mut karta, saknas, .. } = plan;
        self.serie += 1;
        for k in karta.iter().filter(|k| **k != TOM) {
            if let Some(p) = self.platser.get_mut(&self.nycklar[*k as usize]) {
                p.1 = self.serie;
            }
        }
        let mut rutor = [0u32; 5];
        let mut glomda = 0;
        for (k, f) in karta.iter().zip(&self.forra_karta).filter(|(k, _)| **k != TOM) {
            rutor[(k != f) as usize] += 1;
        }
        let kol = ram.kolumner();
        let (mut nya, mut andra, mut masker, mut punkter) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut antal, mut kopior, mut kvar) = (0, 0, 0);
        // Rutor i rad packas rad för rad, så att text löper vidare.
        let mut band: Vec<(&Bitar, Option<&[u8; MASK]>)> = Vec::new();
        let mut forra_plats = usize::MAX;
        for s in &saknas {
            let i = s.var[0];
            let mut foljer = 0;
            let kalla = if let Kalla::Kopia(p) = s.kalla {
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
                match &s.kalla {
                    Kalla::Form { fran: (x, y), mask, andra: None } => {
                        masker.extend_from_slice(&mask[..]);
                        band.push((&s.bit, Some(mask)));
                        (x | FORM, *y)
                    }
                    Kalla::Form { fran: (x, y), mask, andra: Some((fran, mask2)) } => {
                        masker.extend_from_slice(&mask[..]);
                        masker.extend_from_slice(&mask2[..]);
                        andra.extend([fran.0, fran.1]);
                        band.push((&s.bit, Some(mask2)));
                        (x | FORM, y | FORM)
                    }
                    _ => {
                        band.push((&s.bit, None));
                        (TOM, 0)
                    }
                }
            } else {
                kvar += 1;
                continue;
            };
            rutor[match s.kalla {
                Kalla::Kopia(_) => 2,
                Kalla::Form { .. } => 3,
                Kalla::Punkter => 4,
            }] += 1;
            rutor[1] += s.var.len() as u32 - 1;
            glomda += self.utslangda.remove(&s.nyckel) as u32;
            let plats = self.ta_plats();
            self.platser.insert(s.nyckel, (plats, self.serie));
            self.nycklar[plats as usize] = s.nyckel;
            nya.extend([plats | foljer, kalla.0, kalla.1]);
            s.var.iter().for_each(|&i| karta[i] = plats);
        }
        tom_band(&mut band, &mut punkter);
        for s in &saknas {
            for &i in s.var.iter().filter(|&&i| karta[i] != TOM) {
                self.forra.lagg(i % kol * RUTA, i / kol * RUTA, &s.bit);
            }
        }
        // Kända rutor som bytt plats på skärmen.
        let mut bit: Bitar = [0; RUTA * RUTA];
        for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            if self.forra_karta[i] != *k {
                self.forra_karta[i] = *k;
                let (x, y) = (i % kol * RUTA, i / kol * RUTA);
                ram.ruta(x, y, &mut bit);
                self.forra.lagg(x, y, &bit);
            }
        }

        let huvud = [(nya.len() / 3) as u16, karta.len() as u16];
        let mut ra: Vec<u8> = huvud.iter().chain(&nya).chain(&karta).chain(&andra).flat_map(|v| v.to_le_bytes()).collect();
        ra.extend(masker);
        ra.extend(punkter);
        let m = TillKlient::Rutor {
            efter: 0, id: self.id, serie: self.serie, bredd: ram.b as u16, hojd: ram.h as u16, langd: ra.len() as u32, data: self.packa(&ra)?,
        };
        Ok(Svar { m, kvar, nya: antal, kopior, rutor, glomda })
    }

    /// Stället i förra bilden som hamnar på x,y efter flytten, om det finns.
    fn fran(&self, (x, y): (usize, usize), (dx, dy): (i32, i32)) -> Option<(u16, u16)> {
        let (x, y) = (x as i32 - dx, y as i32 - dy);
        (x >= 0 && y >= 0 && (x as usize) < self.forra.b && (y as usize) < self.forra.h).then_some((x as u16, y as u16))
    }

    /// Letar upp det som liknar rutan mest i förra bilden, på samma plats och
    /// dit senaste flytten pekar. I kanten av något som rör sig behövs båda.
    fn likast(&self, bit: &Bitar, plats: (usize, usize)) -> Kalla {
        let mut b: Bitar = [0; RUTA * RUTA];
        let mut bast: Option<(usize, (u16, u16), Box<[u8; MASK]>)> = None;
        let stallen: Vec<_> = [(0, 0)].iter().chain(&self.flytt).filter_map(|d| self.fran(plats, *d)).collect();
        for &(x, y) in &stallen {
            self.forra.ruta(x as usize, y as usize, &mut b);
            let mask = Box::new(skiljer(bit, &b));
            let n = mask.iter().map(|b| b.count_ones() as usize).sum();
            if bast.as_ref().is_none_or(|b| n < b.0) {
                bast = Some((n, (x, y), mask));
            }
        }
        let Some((n, fran, mask)) = bast else { return Kalla::Punkter };
        let mut andra: Option<(usize, (u16, u16), Box<[u8; MASK]>)> = None;
        for &(x, y) in stallen.iter().filter(|s| **s != fran) {
            self.forra.ruta(x as usize, y as usize, &mut b);
            let mut m = Box::new(skiljer(bit, &b));
            m.iter_mut().zip(mask.iter()).for_each(|(a, b)| *a &= b);
            let n = m.iter().map(|b| b.count_ones() as usize).sum();
            if andra.as_ref().is_none_or(|a| n < a.0) {
                andra = Some((n, (x, y), m));
            }
        }
        // En mask till ska löna sig.
        let andra = andra.filter(|a| a.0 + 64 < n);
        if andra.as_ref().map_or(n, |a| a.0) > RUTA * RUTA * 7 / 8 {
            return Kalla::Punkter;
        }
        Kalla::Form { fran, mask, andra: andra.map(|a| (a.1, a.2)) }
    }

    fn packa(&mut self, ra: &[u8]) -> io::Result<Vec<u8>> {
        if self.zstd.is_none() {
            let mut z = Encoder::new(NIVA)?;
            z.set_parameter(CParameter::WindowLog(self.storlek.fonster))?;
            z.set_parameter(CParameter::EnableLongDistanceMatching(true))?;
            self.zstd = Some(z);
        }
        self.packat += ra.len() as u64;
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
            if self.utslangda.len() > 500_000 {
                self.utslangda.clear();
            }
            // Släng den äldsta åttondelen. Rutor i den här bilden är yngst
            // och en bild ryms alltid, så de rörs aldrig.
            let mut a: Vec<(u32, u64)> = self.platser.iter().filter(|(_, v)| v.1 != self.serie).map(|(k, v)| (v.1, *k)).collect();
            a.sort_unstable();
            for (_, k) in a.iter().take(self.storlek.platser / 8) {
                self.lediga.push(self.platser.remove(k).unwrap().0);
                self.utslangda.insert(*k);
            }
        }
        self.lediga.pop().expect("en bild har fler rutor än förrådet")
    }
}

fn skiljer(a: &Bitar, b: &Bitar) -> [u8; MASK] {
    let mut m = [0; MASK];
    for (m, (a, b)) in m.iter_mut().zip(a.chunks_exact(8).zip(b.chunks_exact(8))) {
        *m = (0..8).fold(0, |v, i| v | ((a[i] != b[i]) as u8) << i);
    }
    m
}

fn tom_band(band: &mut Vec<(&Bitar, Option<&[u8; MASK]>)>, ut: &mut Vec<u8>) {
    for rad in 0..RUTA {
        for (bit, mask) in band.iter() {
            for p in rad * RUTA..(rad + 1) * RUTA {
                if mask.is_none_or(|m| protokoll::rutor::i_mask(m, p)) {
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

/// Var i området av `forra` finns rutorna, på valfri bildpunkt? Ett rullande
/// fingeravtryck räknas ut för varje läge, och en träff jämförs punkt för punkt.
fn hitta(forra: &Ram, (x0, y0, x1, y1): (usize, usize, usize, usize), saknas: &[Saknad]) -> Vec<Option<(u16, u16)>> {
    let mut ut = vec![None; saknas.len()];
    if x1 - x0 < RUTA || y1 - y0 < RUTA {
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
    let n = x1 - x0 - RUTA + 1;
    let mut rader = vec![0u64; n * RUTA];
    let mut v = vec![0u64; n];
    for y in 0..y1 - y0 {
        let rad = &forra.px[(y0 + y) * forra.b + x0..(y0 + y) * forra.b + x1];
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
                let k = (y0 + topp + r) * forra.b + x0 + x;
                forra.px[k..k + RUTA] == saknas[i].bit[r * RUTA..(r + 1) * RUTA]
            });
            if lika {
                ut[i] = Some(((x0 + x) as u16, (y0 + topp) as u16));
            }
        }
    }
    ut
}

#[cfg(test)]
mod prov {
    use super::*;
    use protokoll::rutor::{Mottagare, LITET, STORT};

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
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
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
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        for i in 0..12 {
            let r = brus(1920 - i * 50, 1080 + i * 30, 100 + i as u32);
            // Avbruten halvvägs: nästa bild ska ändå bli rätt.
            skicka(&mut k, &m.nasta(&r, 100, true).unwrap().m).unwrap();
            visa(&mut m, &mut k, &brus(1920 - i * 50, 1080 + i * 30, 200 + i as u32), 4096);
        }
        assert!(m.platser.len() <= LITET.platser);
        // Största möjliga skärm fyller förrådet precis.
        visa(&mut m, &mut k, &brus(4096, 4096, 7), 4096);
        // Klienten byts ut: agenten börjar om.
        visa(&mut Rutminne::ny(LITET), &mut k, &brus(640, 480, 9), 4096);
    }

    #[test]
    fn det_stora_minnet_minns_langre() {
        for (st, ater) in [(LITET, false), (STORT, true)] {
            let (mut m, mut k) = (Rutminne::ny(st), Mottagare::ny(st));
            let sida = |i: u32| brus(1920, 1080, 50 + 2 * i);
            // 510 rutor per sida: tolv sidor ryms bara i det stora.
            (0..12).for_each(|i| { visa(&mut m, &mut k, &sida(i), 4096); });
            let s = m.nasta(&sida(0), 4096, true).unwrap();
            skicka(&mut k, &s.m).unwrap();
            assert!(k.bild.px == sida(0).px);
            assert_eq!(s.nya == 0, ater, "{st:?}");
            // Statistiken ska säga samma sak.
            assert_eq!((s.glomda == 510, s.rutor[1] == 510), (!ater, ater), "{:?} {}", s.rutor, s.glomda);
            assert_eq!(s.rutor.iter().sum::<u32>(), 510);
        }
    }

    #[test]
    fn liknande_innehall_kostar_lite() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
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
    fn rullning_och_drag_bild_for_bild() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let (bakgrund, sida, fonster) = (brus(900, 700, 1), brus(500, 3000, 2), brus(310, 270, 3));
        let mut mest = 0;
        for i in 0..60 {
            let mut r = bakgrund.clone();
            let mut utsnitt = Ram::svart(500, 400);
            utsnitt.px.copy_from_slice(&sida.px[500 * i * 11..500 * (i * 11 + 400)]);
            klistra(&mut r, &utsnitt, 37, 53);
            klistra(&mut r, &fonster, 40 + i * 7, 300 + i * 2);
            let p = m.planera(&r, true);
            if i > 1 {
                mest = mest.max(p.punkter);
            }
            let s = m.utfor(&r, p, 4096).unwrap();
            skicka(&mut k, &s.m).unwrap();
            assert!(k.bild.px == r.px, "bild {i}");
        }
        // 11 nya rader à 500 punkter, och remsorna som fönstret blottar.
        assert!(mest < 40_000, "{mest} punkter");
    }

    #[test]
    fn tappade_meddelanden_upptacks_och_minnet_kan_fortsatta() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let (a, b) = (brus(640, 480, 1), brus(640, 480, 2));
        visa(&mut m, &mut k, &a, 4096);
        // Avbrott där allt hunnit fram: samma läge, så minnet gäller.
        assert_eq!((k.id, k.serie), m.lage());
        assert_eq!(visa(&mut m, &mut k, &a, 4096), (0, 0));
        // Ett meddelande försvinner.
        m.nasta(&b, 4096, true).unwrap();
        assert_ne!((k.id, k.serie), m.lage());
        assert!(skicka(&mut k, &m.nasta(&a, 4096, true).unwrap().m).is_err());
        visa(&mut Rutminne::ny(LITET), &mut k, &b, 4096);
        // Skräp får aldrig ge panik.
        let mut s = Rutminne::ny(LITET).nasta(&a, 4096, true).unwrap().m;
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
        let mut m = Rutminne::ny(LITET);
        for (namn, r) in [("allt nytt", &a), ("fönster", &c), ("oförändrat", &c)] {
            let t = std::time::Instant::now();
            let s = m.nasta(r, 4096, true).unwrap();
            println!("{namn}: {:?}, {} nya, {} kopior", t.elapsed(), s.nya, s.kopior);
        }
    }
}
