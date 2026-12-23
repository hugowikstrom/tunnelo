//! Rutminnet, mottagarens halva. Körs i webbläsaren och i agentens tester.
//!
//! `data` är ett stycke av en enda lång zstd-ström per minne. Allt som skickats
//! de senaste 128 MB (8 på små enheter) fungerar därför som ordbok: samma bokstäver i ny text, eller
//! samma karta som nyss, kostar nästan inget. Uppackat innehåller det
//!
//! 1. antal `nya` och rutor i `karta` (u16, u16)
//! 2. nya: `(plats | FOLJER, x | FORM, y)`. x = TOM: hela rutan kommer i
//!    punkterna. Annars kopieras den från x,y i förra bilden. Med FORM på x byts
//!    sedan punkterna i en mask. Med FORM på y tas de först från ett andra
//!    ställe, och bara de i en andra mask kommer som punkter
//! 3. karta: en plats per skärmruta, TOM = inte känd än. Sedan x,y för de andra
//!    ställena
//! 4. masker, en bit per punkt: första och eventuell andra för varje ruta
//! 5. punkter som RGB. Rutor med FOLJER sitter till höger om föregående nya
//!    ruta med punkter, och skickas rad för rad tillsammans med den

use zstd::stream::raw::{DParameter, Decoder, InBuffer, Operation, OutBuffer};

pub const RUTA: usize = 64;
pub const TOM: u16 = u16::MAX;
pub const FOLJER: u16 = 0x8000;
pub const FORM: u16 = 0x8000;
pub const MASK: usize = RUTA * RUTA / 8;
/// Hur mycket båda sidor minns. Uppmätt på 381 bilder från 24 sidor: det stora
/// gör en växling till en tidigare sida 25 gånger billigare och allt 16 %
/// mindre, utan att ta längre tid.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Storlek {
    /// Platser i förrådet, högst 32768. Varje plats tar 16 kB i webbläsaren.
    pub platser: usize,
    /// Ordbokens storlek som tvåpotens.
    pub fonster: u32,
}
/// 256 + 128 MB när det är fullt.
pub const STORT: Storlek = Storlek { platser: 16384, fonster: 27 };
/// 64 + 8 MB, för telefoner. En skärm på 4096 × 4096 ryms precis.
pub const LITET: Storlek = Storlek { platser: 4096, fonster: 23 };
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

pub struct Mottagare {
    pub id: u32,
    pub serie: u32,
    zstd: Option<Decoder<'static>>,
    storlek: Storlek,
    /// Rutan och numret på meddelandet som fyllde platsen.
    forrad: Vec<Option<(u32, Box<Bitar>)>>,
    pub bild: Ram,
    /// Vad `bild` består av, se `innehall`.
    visar: Vec<u64>,
}

impl Default for Mottagare {
    fn default() -> Self {
        Mottagare::ny(LITET)
    }
}

impl Mottagare {
    /// `storlek` måste vara den som agenten fått veta.
    pub fn ny(storlek: Storlek) -> Self {
        Mottagare { id: 0, serie: 0, zstd: None, storlek, forrad: Vec::new(), bild: Ram::default(), visar: Vec::new() }
    }

    /// Returnerar kartan. Vid `Err` är minnet förbrukat och nästa meddelande
    /// måste komma ur ett nytt.
    pub fn ta(&mut self, id: u32, serie: u32, b: usize, h: usize, langd: usize, data: &[u8]) -> Result<Vec<u16>, String> {
        let r = self.forsok(id, serie, b, h, langd, data);
        if r.is_err() {
            *self = Mottagare::ny(self.storlek);
        }
        r
    }

    fn forsok(&mut self, id: u32, serie: u32, b: usize, h: usize, langd: usize, data: &[u8]) -> Result<Vec<u16>, String> {
        if id != self.id && serie == 1 {
            let mut z = Decoder::new().map_err(|e| e.to_string())?;
            z.set_parameter(DParameter::WindowLogMax(self.storlek.fonster)).map_err(|e| e.to_string())?;
            *self = Mottagare { id, zstd: Some(z), forrad: vec![None; self.storlek.platser], ..Mottagare::ny(self.storlek) };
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
        let (nya, karta, andra) = (|| {
            let (n, k) = (l.u16()? as usize, l.u16()? as usize);
            let nya = l.u16n(n * 3)?;
            let andra = nya.chunks_exact(3).filter(|n| n[1] != TOM && n[2] & FORM != 0).count();
            Some((nya, l.u16n(k)?, l.u16n(andra * 2)?))
        })()
        .ok_or("avhugget")?;
        if karta.len() != self.bild.antal() {
            return Err("fel antal rutor".into());
        }
        // Rutorna byggs klart först: kopior läser ur den förra bilden.
        let mut andra = andra.chunks_exact(2);
        let mut rutor: Vec<(usize, Box<Bitar>, Option<Option<&[u8]>>)> = Vec::new();
        let mut tva: Bitar = [0; RUTA * RUTA];
        for n in nya.chunks_exact(3) {
            let mut bit = Box::new([SVART; RUTA * RUTA]);
            let med = if n[1] == TOM {
                Some(None)
            } else {
                self.bild.ruta((n[1] & !FORM) as usize, (n[2] & !FORM) as usize, &mut bit);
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
            rutor.push(((n[0] & !FOLJER) as usize, bit, med));
        }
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
            *self.forrad.get_mut(plats).ok_or("okänd plats")? = Some((serie, bit));
        }
        let kol = self.bild.kolumner();
        for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            let (nr, bit) = self.forrad.get(*k as usize).and_then(|b| b.as_ref()).ok_or("tom plats")?;
            let nu = (*nr as u64) << 16 | *k as u64;
            if self.visar[i] != nu {
                self.visar[i] = nu;
                self.bild.lagg(i % kol * RUTA, i / kol * RUTA, bit);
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
