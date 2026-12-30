//! Rutminnet, mottagarens halva. Körs i webbläsaren och i agentens tester.
//!
//! `data` är ett stycke av en enda lång zstd-ström per minne. Allt som skickats
//! nyss (`Storlek::fonster`) fungerar därför som ordbok: samma bokstäver i ny
//! text, eller samma karta som nyss, kostar nästan inget. Uppackat innehåller det
//!
//! 1. antal `nya` och rutor i `karta` (u16, u16)
//! 2. nya: `(plats, x | FORM, y | FORM | FOLJER)`. x = TOM: hela rutan kommer i
//!    punkterna, eller i `foto` om y har FOTO. Annars kopieras den från x,y i
//!    förra bilden. Med FORM på x byts sedan punkterna i en mask. Med FORM på y
//!    tas de först från ett andra ställe, och bara de i en andra mask kommer
//!    som punkter
//! 3. karta: en plats per skärmruta, TOM = inte känd än, FILM = se video. Sedan x,y för de andra
//!    ställena, och en `Yta` (två u16) för varje FILM i kartan. Utanför den
//!    gäller det som låg i rutan sist den var skarp
//! 4. masker, en bit per punkt: första och eventuell andra för varje ruta
//! 5. punkter som RGB. Rutor med FOLJER sitter till höger om föregående nya
//!    ruta med punkter, och skickas rad för rad tillsammans med den
//!
//! `foto` är fotografier, se `crate::foto`. De går vid sidan av strömmen, eftersom de aldrig
//! liknar något tidigare och bara skulle tränga ut det som gör det.

use zstd::stream::raw::{DParameter, Decoder, InBuffer, Operation, OutBuffer};

pub const RUTA: usize = 64;
pub const TOM: u16 = u16::MAX;
pub const FORM: u16 = 0x8000;
pub const FOLJER: u16 = 0x4000;
pub const FOTO: u16 = 0x2000;
/// I kartan: här spelas film, och videon ska synas.
pub const FILM: u16 = u16::MAX - 1;
/// Den del av en filmruta där något rör sig: x0, y0, x1, y1 i steg om
/// `YTSTEG` punkter, slutet inte med.
pub type Yta = [u8; 4];
pub const YTSTEG: usize = 8;
pub const HELA: Yta = [0, 0, (RUTA / YTSTEG) as u8, (RUTA / YTSTEG) as u8];
pub fn yta_ryms(liten: Yta, stor: Yta) -> bool {
    liten[0] >= stor[0] && liten[1] >= stor[1] && liten[2] <= stor[2] && liten[3] <= stor[3]
}
pub const MASK: usize = RUTA * RUTA / 8;
/// Hur mycket båda sidor minns. Mätningarna bakom talen står i README.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Storlek {
    /// Platser i förrådet, högst FILM.
    pub platser: usize,
    /// Så många byte får rutorna i förrådet ta i webbläsaren, se `vikt`.
    pub byte: usize,
    /// Ordbokens storlek som tvåpotens.
    pub fonster: u32,
}
pub const STORT: Storlek = Storlek { platser: 65534, byte: 384 << 20, fonster: 27 };
/// För telefoner. En skärm på 4096 × 4096 ryms precis, även med bara foton.
pub const LITET: Storlek = Storlek { platser: 8192, byte: 64 << 20, fonster: 23 };
const MAX_UPPACKAT: usize = 80 * 1024 * 1024;

/// Bildpunkter som R, G, B, 255 i minnesordning, alltså som webbläsaren vill ha dem.
#[derive(Clone, Default)]
pub struct Ram {
    pub b: usize,
    pub h: usize,
    pub px: Vec<u32>,
}
pub type Bitar = [u32; RUTA * RUTA];
pub const SVART: u32 = 0xff00_0000;

impl Ram {
    pub fn svart(b: usize, h: usize) -> Self {
        Ram { b, h, px: vec![SVART; b * h] }
    }
    pub fn kolumner(&self) -> usize {
        self.b.div_ceil(RUTA)
    }
    pub fn antal(&self) -> usize {
        self.kolumner() * self.h.div_ceil(RUTA)
    }
    /// Rutan vid x,y. Det som sticker utanför är svart.
    pub fn ruta(&self, x: usize, y: usize, ut: &mut Bitar) {
        ut.fill(SVART);
        let n = RUTA.min(self.b.saturating_sub(x));
        for r in 0..RUTA.min(self.h.saturating_sub(y)) {
            let i = (y + r) * self.b + x;
            ut[r * RUTA..r * RUTA + n].copy_from_slice(&self.px[i..i + n]);
        }
    }
    pub fn lagg(&mut self, x: usize, y: usize, ruta: &Bitar) {
        let n = RUTA.min(self.b - x);
        for r in 0..RUTA.min(self.h - y) {
            let i = (y + r) * self.b + x;
            self.px[i..i + n].copy_from_slice(&ruta[r * RUTA..r * RUTA + n]);
        }
    }
}

/// Kontrollsumma över en hel bild, som R, G, B, 255. Fyra spår i bredd håller
/// den under ett par millisekunder även i webbläsaren.
pub fn summa(px: &[u32]) -> u64 {
    const P: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut s = [1u64, 2, 3, 4];
    let blanda = |s: u64, p: u32| (s ^ p as u64).wrapping_mul(P).rotate_left(29);
    let mut delar = px.chunks_exact(4);
    for d in &mut delar {
        for i in 0..4 {
            s[i] = blanda(s[i], d[i]);
        }
    }
    let s = s.into_iter().fold(px.len() as u64, |a, b| (a ^ b).wrapping_mul(P).rotate_left(31));
    delar.remainder().iter().fold(s, |a, p| blanda(a, *p))
}

pub fn i_mask(m: &[u8], i: usize) -> bool {
    m[i / 8] >> (i % 8) & 1 == 1
}

/// En ruta som den ligger i förrådet. De flesta har få färger och tar då en
/// åttondel eller en tredjedel så mycket plats, så att förrådet rymmer fler.
enum Lagrad {
    Fa(Box<[u32]>, Box<[u8; RUTA * RUTA / 2]>),
    Nagra(Box<[u32]>, Box<[u8; RUTA * RUTA]>),
    Alla(Box<[u8; RUTA * RUTA * 3]>),
}

/// Rutans färger och varje punkts nummer, om de är högst 256.
fn palett(bit: &Bitar) -> Option<(Vec<u32>, Box<[u8; RUTA * RUTA]>)> {
    let (mut f, mut nr) = (Vec::with_capacity(256), Box::new([0u8; RUTA * RUTA]));
    // Öppen hashtabell: färg → nummer. Färgerna har alltid 255 överst, så 0 är ledigt.
    let mut tab = [(0u32, 0u8); 1024];
    let mut forra = (0, 0);
    for (n, &p) in nr.iter_mut().zip(bit) {
        if p != forra.0 {
            let mut i = (p.wrapping_mul(0x9E37_79B1) >> 22) as usize;
            while tab[i].0 != p {
                if tab[i].0 == 0 {
                    if f.len() == 256 {
                        return None;
                    }
                    tab[i] = (p, f.len() as u8);
                    f.push(p);
                    break;
                }
                i = (i + 1) % 1024;
            }
            forra = tab[i];
        }
        *n = forra.1;
    }
    Some((f, nr))
}

/// Byte som rutan tar i förrådet. Agenten räknar med samma tal som webbläsaren.
pub fn vikt(bit: &Bitar) -> usize {
    match palett(bit) {
        Some((f, _)) if f.len() <= 16 => RUTA * RUTA / 2 + f.len() * 4 + 64,
        Some((f, _)) => RUTA * RUTA + f.len() * 4 + 64,
        None => RUTA * RUTA * 3 + 64,
    }
}

impl Lagrad {
    fn ny(bit: &Bitar) -> Self {
        match palett(bit) {
            Some((f, nr)) if f.len() <= 16 => {
                let mut tva = Box::new([0; RUTA * RUTA / 2]);
                tva.iter_mut().zip(nr.chunks_exact(2)).for_each(|(u, n)| *u = n[0] | n[1] << 4);
                Lagrad::Fa(f.into(), tva)
            }
            Some((f, nr)) => Lagrad::Nagra(f.into(), nr),
            None => {
                let mut b = Box::new([0; RUTA * RUTA * 3]);
                b.chunks_exact_mut(3).zip(bit).for_each(|(u, p)| u.copy_from_slice(&p.to_le_bytes()[..3]));
                Lagrad::Alla(b)
            }
        }
    }
    fn las(&self, ut: &mut Bitar) {
        match self {
            Lagrad::Fa(f, nr) => ut
                .chunks_exact_mut(2)
                .zip(nr.iter())
                .for_each(|(u, n)| (u[0], u[1]) = (f[(n & 15) as usize], f[(n >> 4) as usize])),
            Lagrad::Nagra(f, nr) => ut.iter_mut().zip(nr.iter()).for_each(|(u, n)| *u = f[*n as usize]),
            Lagrad::Alla(b) => ut
                .iter_mut()
                .zip(b.chunks_exact(3))
                .for_each(|(u, p)| *u = u32::from_le_bytes([p[0], p[1], p[2], 255])),
        }
    }
}

pub struct Mottagare {
    pub id: u32,
    pub serie: u32,
    zstd: Option<Decoder<'static>>,
    storlek: Storlek,
    /// Rutan och numret på meddelandet som fyllde platsen.
    forrad: Vec<Option<(u32, Lagrad)>>,
    pub bild: Ram,
    /// Vad `bild` består av, se `innehall`.
    visar: Vec<u64>,
    /// Ytorna till filmrutorna i den senaste kartan, i samma ordning.
    pub film: Vec<Yta>,
}

impl Default for Mottagare {
    fn default() -> Self {
        Mottagare::ny(LITET)
    }
}

impl Mottagare {
    /// `storlek` måste vara den som agenten fått veta.
    pub fn ny(storlek: Storlek) -> Self {
        Mottagare {
            id: 0,
            serie: 0,
            zstd: None,
            storlek,
            forrad: Vec::new(),
            bild: Ram::default(),
            visar: Vec::new(),
            film: Vec::new(),
        }
    }

    /// Returnerar kartan. Vid `Err` är minnet förbrukat och nästa meddelande
    /// måste komma ur ett nytt.
    #[allow(clippy::too_many_arguments)]
    pub fn ta(
        &mut self,
        id: u32,
        serie: u32,
        b: usize,
        h: usize,
        langd: usize,
        foto: &[u8],
        data: &[u8],
    ) -> Result<Vec<u16>, String> {
        let r = self.forsok(id, serie, b, h, langd, foto, data);
        if r.is_err() {
            *self = Mottagare::ny(self.storlek);
        }
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn forsok(
        &mut self,
        id: u32,
        serie: u32,
        b: usize,
        h: usize,
        langd: usize,
        foto: &[u8],
        data: &[u8],
    ) -> Result<Vec<u16>, String> {
        if id != self.id && serie == 1 {
            let mut z = Decoder::new().map_err(|e| e.to_string())?;
            z.set_parameter(DParameter::WindowLogMax(self.storlek.fonster)).map_err(|e| e.to_string())?;
            *self = Mottagare {
                id,
                zstd: Some(z),
                forrad: (0..self.storlek.platser).map(|_| None).collect(),
                ..Mottagare::ny(self.storlek)
            };
        }
        if id != self.id || serie != self.serie + 1 {
            return Err(format!("väntade nummer {}, fick {serie}", self.serie + 1));
        }
        if b == 0 || h == 0 || b > 4096 || h > 4096 {
            return Err("orimlig storlek".into());
        }
        self.serie = serie;
        if (self.bild.b, self.bild.h) != (b, h) {
            self.bild = Ram::svart(b, h);
            self.visar = vec![0; self.bild.antal()];
        }
        let ut = self.packa_upp(langd, data)?;
        let mut l = crate::Las(&ut);
        let (nya, karta, andra, film) = (|| {
            let (n, k) = (l.u16()? as usize, l.u16()? as usize);
            let nya = l.u16n(n * 3)?;
            let andra = nya.chunks_exact(3).filter(|n| n[1] != TOM && n[2] & FORM != 0).count();
            let karta = l.u16n(k)?;
            let film = karta.iter().filter(|k| **k == FILM).count();
            Some((nya, karta, l.u16n(andra * 2)?, l.u16n(film * 2)?))
        })()
        .ok_or("avhugget")?;
        if karta.len() != self.bild.antal() {
            return Err("fel antal rutor".into());
        }
        self.film = film
            .chunks_exact(2)
            .map(|f| {
                let (a, b) = (f[0].to_le_bytes(), f[1].to_le_bytes());
                [a[0], a[1], b[0], b[1]]
            })
            .collect();
        if !self.film.iter().all(|y| yta_ryms(*y, HELA)) {
            return Err("orimlig filmyta".into());
        }
        // Rutorna byggs klart först: kopior läser ur den förra bilden.
        let mut andra = andra.chunks_exact(2);
        let mut rutor: Vec<(usize, Box<Bitar>, Option<Option<&[u8]>>)> = Vec::new();
        let mut tva: Bitar = [0; RUTA * RUTA];
        let fel =
            packa_upp_foto(foto, nya.chunks_exact(3).filter(|n| n[1] == TOM && n[2] & FOTO != 0).count())?;
        let mut fel = fel.into_iter();
        for n in nya.chunks_exact(3) {
            let mut bit = Box::new([SVART; RUTA * RUTA]);
            let med = if n[1] == TOM && n[2] & FOTO != 0 {
                bit = fel.next().ok_or("avhugget")?;
                None
            } else if n[1] == TOM {
                Some(None)
            } else {
                self.bild.ruta((n[1] & !FORM) as usize, (n[2] & !(FORM | FOLJER)) as usize, &mut bit);
                if n[1] & FORM == 0 {
                    None
                } else {
                    let mut mask = l.ta(MASK).ok_or("avhugget")?;
                    if n[2] & FORM != 0 {
                        let fran = andra.next().ok_or("avhugget")?;
                        self.bild.ruta(fran[0] as usize, fran[1] as usize, &mut tva);
                        (0..RUTA * RUTA).filter(|&p| i_mask(mask, p)).for_each(|p| bit[p] = tva[p]);
                        mask = l.ta(MASK).ok_or("avhugget")?;
                    }
                    Some(Some(mask))
                }
            };
            rutor.push((n[0] as usize, bit, med));
        }
        let med: Vec<usize> = (0..rutor.len()).filter(|&i| rutor[i].2.is_some()).collect();
        let mut i = 0;
        while i < med.len() {
            let mut j = i + 1;
            while j < med.len() && nya[med[j] * 3 + 2] & FOLJER != 0 {
                j += 1;
            }
            for rad in 0..RUTA {
                for &k in &med[i..j] {
                    let (_, bit, m) = &mut rutor[k];
                    let m = m.unwrap();
                    for p in rad * RUTA..(rad + 1) * RUTA {
                        if m.is_none_or(|m| i_mask(m, p)) {
                            let c = l.ta(3).ok_or("avhugget")?;
                            bit[p] = u32::from_le_bytes([c[0], c[1], c[2], 255]);
                        }
                    }
                }
            }
            i = j;
        }
        for (plats, bit, _) in rutor {
            *self.forrad.get_mut(plats).ok_or("okänd plats")? = Some((serie, Lagrad::ny(&bit)));
        }
        let kol = self.bild.kolumner();
        for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k < FILM) {
            let (nr, bit) = self.forrad.get(*k as usize).and_then(|b| b.as_ref()).ok_or("tom plats")?;
            let nu = (*nr as u64) << 16 | *k as u64;
            if self.visar[i] != nu {
                self.visar[i] = nu;
                bit.las(&mut tva);
                self.bild.lagg(i % kol * RUTA, i / kol * RUTA, &tva);
            }
        }
        Ok(karta)
    }

    /// Ett tal per skärmruta som ändras när innehållet gör det. 0 = okänt.
    pub fn innehall(&self) -> &[u64] {
        &self.visar
    }

    fn packa_upp(&mut self, langd: usize, data: &[u8]) -> Result<Vec<u8>, String> {
        if langd > MAX_UPPACKAT {
            return Err("för stort".into());
        }
        let z = self.zstd.as_mut().ok_or("inget minne")?;
        let mut ut = vec![0; langd];
        let mut i = InBuffer::around(data);
        let mut o = OutBuffer::around(&mut ut[..]);
        loop {
            let fore = (i.pos(), o.pos());
            z.run(&mut i, &mut o).map_err(|e| e.to_string())?;
            if (i.pos(), o.pos()) == fore {
                break;
            }
        }
        if i.pos() != data.len() || o.pos() != langd {
            return Err("strömmen gick inte jämnt ut".into());
        }
        Ok(ut)
    }
}

/// Så många fotorutor delar kodtabeller.
pub const FOTOSTYCKE: usize = 24;

/// Fotona ligger i stycken om `FOTOSTYCKE`, var och ett med sin längd (u32).
fn packa_upp_foto(foto: &[u8], antal: usize) -> Result<Vec<Box<Bitar>>, String> {
    let (mut l, mut ut) = (crate::Las(foto), Vec::new());
    while ut.len() < antal {
        let n = l.u32().ok_or("avhugget foto")? as usize;
        let bit = l.ta(n).ok_or("avhugget foto")?;
        ut.extend(crate::foto::packa_upp(bit, FOTOSTYCKE.min(antal - ut.len())).ok_or("trasigt foto")?);
    }
    Ok(ut)
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn lagringen_ar_exakt() {
        for farger in [1u32, 2, 16, 17, 256, 257, 1 << 24] {
            let mut s = 7u32;
            let mut bit: Bitar = [0; RUTA * RUTA];
            for (i, p) in bit.iter_mut().enumerate() {
                (s ^= s << 13, s ^= s >> 17, s ^= s << 5);
                let v = if (i as u32) < farger { i as u32 } else { s % farger };
                *p = v.wrapping_mul(0x0061_c887) & 0xff_ffff | SVART;
            }
            let mut ut = [0; RUTA * RUTA];
            let l = Lagrad::ny(&bit);
            l.las(&mut ut);
            assert!(ut == bit, "lagring, {farger} färger");
            let tog = match &l {
                Lagrad::Fa(f, b) => f.len() * 4 + b.len(),
                Lagrad::Nagra(f, b) => f.len() * 4 + b.len(),
                Lagrad::Alla(b) => b.len(),
            };
            assert_eq!(vikt(&bit), tog + 64);
        }
    }
}
