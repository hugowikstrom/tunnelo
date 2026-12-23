//! Rutminnet, mottagarens halva. Körs i webbläsaren och i agentens tester.
//!
//! `data` är ett stycke av en enda lång zstd-ström per minne. Allt som skickats
//! de senaste 8 MB fungerar därför som ordbok: samma bokstäver i ny text, eller
//! samma karta som nyss, kostar nästan inget. Uppackat innehåller det
//!
//! 1. antal `nya` och rutor i `karta` (u16, u16)
//! 2. nya: `(plats | FOLJER, x | FORM, y)`. x = TOM: hela rutan kommer i
//!    punkterna. Annars kopieras den från x,y i förra bilden, och med FORM byts
//!    sedan de punkter som masken pekar ut
//! 3. karta: en plats per skärmruta, TOM = inte känd än
//! 4. masker, en bit per punkt, för rutor med FORM
//! 5. punkter som RGB. Rutor med FOLJER sitter till höger om föregående nya
//!    ruta med punkter, och skickas rad för rad tillsammans med den

use zstd::stream::raw::{DParameter, Decoder, InBuffer, Operation, OutBuffer};

pub const RUTA: usize = 64;
/// Platser i förrådet: en skärm på 4096 × 4096 ryms precis.
pub const PLATSER: usize = 4096;
pub const TOM: u16 = u16::MAX;
pub const FOLJER: u16 = 0x8000;
pub const FORM: u16 = 0x8000;
pub const MASK: usize = RUTA * RUTA / 8;
/// Ordbokens storlek som tvåpotens: 8 MB.
pub const FONSTER: u32 = 23;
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

pub fn i_mask(m: &[u8], i: usize) -> bool {
    m[i / 8] >> (i % 8) & 1 == 1
}

#[derive(Default)]
pub struct Mottagare {
    pub id: u32,
    pub serie: u32,
    zstd: Option<Decoder<'static>>,
    forrad: Vec<Option<Box<Bitar>>>,
    pub bild: Ram,
}

impl Mottagare {
    /// Returnerar kartan. Vid `Err` är minnet förbrukat och nästa meddelande
    /// måste komma ur ett nytt.
    pub fn ta(&mut self, id: u32, serie: u32, b: usize, h: usize, langd: usize, data: &[u8]) -> Result<Vec<u16>, String> {
        let r = self.forsok(id, serie, b, h, langd, data);
        if r.is_err() {
            *self = Mottagare::default();
        }
        r
    }

    fn forsok(&mut self, id: u32, serie: u32, b: usize, h: usize, langd: usize, data: &[u8]) -> Result<Vec<u16>, String> {
        if id != self.id && serie == 1 {
            let mut z = Decoder::new().map_err(|e| e.to_string())?;
            z.set_parameter(DParameter::WindowLogMax(FONSTER)).map_err(|e| e.to_string())?;
            *self = Mottagare { id, serie: 0, zstd: Some(z), forrad: vec![None; PLATSER], bild: Ram::default() };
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
        }
        let ut = self.packa_upp(langd, data)?;
        let mut l = crate::Las(&ut);
        let (nya, karta) = (|| {
            let (n, k) = (l.u16()? as usize, l.u16()? as usize);
            Some((l.u16n(n * 3)?, l.u16n(k)?))
        })()
        .ok_or("avhugget")?;
        if karta.len() != self.bild.antal() {
            return Err("fel antal rutor".into());
        }
        // Rutorna byggs klart först: kopior läser ur den förra bilden.
        let mut masker = Vec::new();
        let mut rutor: Vec<(usize, Box<Bitar>, Option<Option<usize>>)> = Vec::new();
        for n in nya.chunks_exact(3) {
            let mut bit = Box::new([SVART; RUTA * RUTA]);
            let med = if n[1] == TOM {
                Some(None)
            } else {
                self.bild.ruta((n[1] & !FORM) as usize, n[2] as usize, &mut bit);
                (n[1] & FORM != 0).then(|| {
                    masker.push(());
                    Some(masker.len() - 1)
                })
            };
            rutor.push(((n[0] & !FOLJER) as usize, bit, med));
        }
        let masker = l.ta(masker.len() * MASK).ok_or("avhugget")?;
        let mask = |m: Option<usize>| m.map(|m| &masker[m * MASK..(m + 1) * MASK]);
        let med: Vec<usize> = (0..rutor.len()).filter(|&i| rutor[i].2.is_some()).collect();
        let mut i = 0;
        while i < med.len() {
            let mut j = i + 1;
            while j < med.len() && nya[med[j] * 3] & FOLJER != 0 {
                j += 1;
            }
            for rad in 0..RUTA {
                for &k in &med[i..j] {
                    let (_, bit, m) = &mut rutor[k];
                    let m = mask(m.unwrap());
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
            *self.forrad.get_mut(plats).ok_or("okänd plats")? = Some(bit);
        }
        let kol = self.bild.kolumner();
        for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            let bit = self.forrad.get(*k as usize).and_then(|b| b.as_ref()).ok_or("tom plats")?;
            self.bild.lagg(i % kol * RUTA, i / kol * RUTA, bit);
        }
        Ok(karta)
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
