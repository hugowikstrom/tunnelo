//! Fotografier utan förlust, som PNG men mindre: varje punkt gissas ur sina
//! grannar och bara felet skickas.
//!
//! Hur stort felet brukar bli beror på hur oroligt det är runt punkten. Därför
//! delas felen upp i fyra strömmar per färg efter oron, som mottagaren kan räkna
//! ut själv, och varje ström har sin egen kodtabell. Tabellerna används med rANS:
//! som Huffman, men utan att varje tecken måste ta ett helt antal bitar. Mätt på
//! film blir det 17 % mindre än samma fel genom zstd, och lika snabbt.

use crate::rutor::{Bitar, RUTA};
use crate::Las;

const N: usize = RUTA * RUTA;
const ORO: usize = 4;
const STROMMAR: usize = 3 * ORO;
const BITAR: u32 = 12;
const HEL: u32 = 1 << BITAR;
const LAGST: u32 = 1 << 23;

type Plan = [u8; N];

/// Grönt, och rött och blått som skillnad mot grönt med noll i mitten.
fn farger(bit: &Bitar) -> [Plan; 3] {
    let mut f = [[0; N]; 3];
    for (i, p) in bit.iter().enumerate() {
        let [r, g, b, _] = p.to_le_bytes();
        (f[0][i], f[1][i], f[2][i]) = (g, r.wrapping_sub(g) ^ 0x80, b.wrapping_sub(g) ^ 0x80);
    }
    f
}

/// Gissningen för punkt `i` och vilken ström felet hör till. Läser bara det som
/// kommit före, och för rött och blått hela det gröna.
#[inline(always)]
fn gissa(f: &[Plan; 3], n: usize, i: usize) -> (u8, usize) {
    let v = |j: usize| f[n][j] as i32;
    let (x, y) = (i % RUTA, i / RUTA);
    let a = if x > 0 {
        v(i - 1)
    } else if y > 0 {
        v(i - RUTA)
    } else {
        128
    };
    let b = if y > 0 { v(i - RUTA) } else { a };
    let c = if x > 0 && y > 0 { v(i - RUTA - 1) } else { b };
    let d = if y > 0 && x < RUTA - 1 { v(i - RUTA + 1) } else { b };
    let mut oro = (a - c).abs() + (c - b).abs() + (b - d).abs();
    if n > 0 {
        let g = |j: usize| f[0][j] as i32;
        let har = g(i);
        let v = if x > 0 { g(i - 1) } else { har };
        let o = if y > 0 { g(i - RUTA) } else { har };
        oro = (oro * 2 + (har - v).abs() + (har - o).abs()) / 2;
    }
    let q = (oro > 2) as usize + (oro > 8) as usize + (oro > 20) as usize;
    // Medianen av vänster, ovanför och lutningen mellan dem, som i JPEG-LS.
    ((a + b - c).clamp(a.min(b), a.max(b)) as u8, n * ORO + q)
}

pub fn packa(rutor: &[&Bitar]) -> Vec<u8> {
    let mut strommar = vec![Vec::new(); STROMMAR];
    for bit in rutor {
        let f = farger(bit);
        for n in 0..3 {
            for i in 0..N {
                let (g, s) = gissa(&f, n, i);
                strommar[s].push(f[n][i].wrapping_sub(g));
            }
        }
    }
    let mut ut = Vec::new();
    strommar.iter().for_each(|s| koda(s, &mut ut));
    ut
}

pub fn packa_upp(data: &[u8], antal: usize) -> Option<Vec<Box<Bitar>>> {
    let mut l = Las(data);
    let mut strommar: Vec<Avkodare> = (0..STROMMAR).map(|_| Avkodare::ny(&mut l)).collect::<Option<_>>()?;
    let mut ut = Vec::with_capacity(antal);
    for _ in 0..antal {
        let mut f = [[0; N]; 3];
        for n in 0..3 {
            for i in 0..N {
                let (g, s) = gissa(&f, n, i);
                f[n][i] = strommar[s].nasta().wrapping_add(g);
            }
        }
        let mut bit = Box::new([0; N]);
        for (i, p) in bit.iter_mut().enumerate() {
            let g = f[0][i];
            *p = u32::from_le_bytes([
                (f[1][i] ^ 0x80).wrapping_add(g),
                g,
                (f[2][i] ^ 0x80).wrapping_add(g),
                255,
            ]);
        }
        ut.push(bit);
    }
    Some(ut)
}

/// Hur vanligt varje tecken är, i 4096-delar. Allt som finns får minst en.
fn frekvenser(s: &[u8]) -> [u16; 256] {
    let mut n = [0u64; 256];
    s.iter().for_each(|b| n[*b as usize] += 1);
    let mut f = n.map(|n| if n > 0 { ((n * HEL as u64 / s.len() as u64) as u16).max(1) } else { 0 });
    let mut fattas = HEL as i32 - f.iter().map(|f| *f as i32).sum::<i32>();
    while fattas != 0 {
        let storst = f.iter_mut().max().unwrap();
        let steg = fattas.max(-(*storst as i32 / 2));
        *storst = (*storst as i32 + steg) as u16;
        fattas -= steg;
    }
    f
}

/// Längd (u32, 0 = tom ström), kodtabell, slutläge (u32) och byte.
fn koda(s: &[u8], ut: &mut Vec<u8>) {
    if s.is_empty() {
        return ut.extend([0; 4]);
    }
    let f = frekvenser(s);
    let mut start = [0u32; 256];
    (1..256).for_each(|i| start[i] = start[i - 1] + f[i - 1] as u32);
    // Baklänges, för den som läser får tecknen i omvänd ordning.
    let (mut x, mut byte) = (LAGST, Vec::with_capacity(s.len()));
    for b in s.iter().rev() {
        let fr = f[*b as usize] as u32;
        while x >= (LAGST >> BITAR << 8) * fr {
            byte.push(x as u8);
            x >>= 8;
        }
        x = (x / fr << BITAR) + x % fr + start[*b as usize];
    }
    byte.reverse();
    ut.extend((byte.len() as u32 + 1).to_le_bytes());
    // En eller två byte per tecken. Noll följs av hur många nollor till.
    let mut i = 0;
    while i < 256 {
        match f[i] {
            0 => {
                let n = f[i..].iter().take_while(|f| **f == 0).count();
                ut.extend([0, (n - 1) as u8]);
                i += n;
                continue;
            }
            v @ 1..=127 => ut.push(v as u8),
            v => ut.extend([v as u8 | 0x80, (v >> 7) as u8]),
        }
        i += 1;
    }
    ut.extend(x.to_le_bytes());
    ut.extend(byte);
}

struct Avkodare<'a> {
    x: u32,
    byte: std::slice::Iter<'a, u8>,
    /// Läge → tecken, dess frekvens och avståndet till dess början.
    tab: Vec<(u8, u16, u16)>,
}

impl<'a> Avkodare<'a> {
    fn ny(l: &mut Las<'a>) -> Option<Self> {
        let n = l.u32()? as usize;
        if n == 0 {
            // Tom ström. Frågar någon ändå är datan trasig, och då duger nollor.
            return Some(Avkodare { x: LAGST, byte: [].iter(), tab: vec![(0, HEL as u16, 0); HEL as usize] });
        }
        let (mut tab, mut i) = (Vec::with_capacity(HEL as usize), 0);
        while i < 256 {
            let v = match l.u8()? {
                0 => {
                    i += l.u8()? as usize + 1;
                    continue;
                }
                v @ 1..=127 => v as u16,
                v => (v & 0x7f) as u16 | (l.u8()? as u16) << 7,
            };
            if tab.len() + v as usize > HEL as usize {
                return None;
            }
            tab.extend((0..v).map(|k| (i as u8, v, k)));
            i += 1;
        }
        (tab.len() == HEL as usize).then_some(())?;
        Some(Avkodare { x: l.u32()?, byte: l.ta(n - 1)?.iter(), tab })
    }
    #[inline(always)]
    fn nasta(&mut self) -> u8 {
        let (b, f, k) = self.tab[(self.x & (HEL - 1)) as usize];
        self.x = (f as u32).wrapping_mul(self.x >> BITAR).wrapping_add(k as u32);
        while self.x < LAGST {
            let Some(b) = self.byte.next() else { break };
            self.x = self.x << 8 | *b as u32;
        }
        b
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    fn ruta(fro: u32, oro: u32) -> Bitar {
        let mut s = fro | 1;
        std::array::from_fn(|i| {
            (s ^= s << 13, s ^= s >> 17, s ^= s << 5);
            let v = |k: u32| {
                ((i as u32 % 64 * 2 + i as u32 / 64 + k * 20) + (s >> (k * 8) & 0xff) * oro / 256) & 0xff
            };
            v(0) | v(1) << 8 | v(2) << 16 | 0xff00_0000
        })
    }

    #[test]
    fn exakt_och_mindre() {
        for (oro, mest) in [(0, 0.2), (8, 1.6), (256, 3.2)] {
            let r: Vec<Bitar> = (0..5).map(|i| ruta(i * 2 + 1, oro)).collect();
            let b = packa(&r.iter().collect::<Vec<_>>());
            let ut = packa_upp(&b, 5).unwrap();
            assert!(ut.iter().zip(&r).all(|(a, b)| **a == *b), "oro {oro}");
            let per_punkt = b.len() as f64 / (5 * N) as f64;
            assert!(per_punkt < mest, "oro {oro}: {per_punkt}");
        }
    }

    #[test]
    fn skrap_ger_ingen_panik() {
        let r = ruta(3, 20);
        let b = packa(&[&r]);
        for i in 0..400 {
            let mut c = b.clone();
            c[i * 7 % b.len()] ^= (i as u8) | 1;
            let _ = packa_upp(&c, 2);
            let _ = packa_upp(&b[..i * b.len() / 400], 1);
        }
    }
}
