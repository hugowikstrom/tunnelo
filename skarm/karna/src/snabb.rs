//! Avläsningen av skärmbilden, skriven för hand med processorns egna
//! instruktioner. Det är den enda slingan i kärnan där det lönar sig.
//!
//! Uppmätt i skarp drift 2027-01-01, en nästan stilla skärm på 2880 × 1800 med
//! åtta nya bilder i sekunden: agenten tog 71 % av en kärna. En tredjedel var
//! kopieringen ur grafikkortets bild, och hälften var jämförelsen med förra
//! bilden, ruta för ruta. Inget av det var räknearbete. Det var minnet som inte
//! hann med: varje bild lästes och skrevs fem gånger om, 100 MB per bild, och
//! fler trådar gjorde bara att fler stod och väntade på samma minne.
//!
//! Därför görs två saker i samma svep, medan bildpunkterna ändå är i processorn:
//!
//! - De skrivs förbi cachen (`movntdq`). Annars läser processorn först in det
//!   minne den strax ska skriva över.
//! - Varje ruta får ett avtryck, räknat med AES-instruktionen. Rutminnet kan
//!   då se vad som ändrats utan att läsa vare sig den nya eller den förra
//!   bilden en gång till.
//!
//! Avtrycket är 64 bitar, som `protokoll::rutor::summa` som redan avgör om två
//! rutor är samma. Det går inte över nätet och får se olika ut i olika
//! versioner och på olika processorer.
//!
//! Finns inte instruktionerna, eller är det inte en x86-processor, kopieras
//! bilden som förut och inget avtryck lämnas. Då jämför rutminnet bildpunkterna.

use protokoll::rutor::RUTA;

/// Läser ett band av hela rader ur grafikkortets bild: fyra byte per bildpunkt,
/// R G B och en som inte används, `steg` byte per rad. Bildpunkterna hamnar i
/// `ut` med full täckning, `b` per rad.
///
/// Med `avtryck` lämnas också ett tal per ruta i bandet, rad för rad. Bandet ska
/// då börja på en rutgräns. Två lika rutor på samma plats har samma avtryck, och
/// två olika har i praktiken aldrig det. Noll förekommer inte.
pub fn las_band(ut: &mut [u32], in_: &[u8], b: usize, steg: usize, avtryck: bool) -> Option<Vec<u64>> {
    if b == 0 || ut.is_empty() {
        return avtryck.then(Vec::new);
    }
    let rader = ut.len() / b;
    assert!(ut.len() == rader * b && steg >= b * 4 && in_.len() >= (rader - 1) * steg + b * 4);
    #[cfg(target_arch = "x86_64")]
    if avtryck && std::is_x86_feature_detected!("aes") && std::is_x86_feature_detected!("sse2") {
        // SAFETY: instruktionerna finns, och längderna är kontrollerade ovan.
        return Some(unsafe { x86::las_band(ut, in_, b, steg) });
    }
    for (ut, rad) in ut.chunks_exact_mut(b).zip(in_.chunks(steg)) {
        for (u, p) in ut.iter_mut().zip(rad.chunks_exact(4)) {
            *u = u32::from_le_bytes([p[0], p[1], p[2], 255]);
        }
    }
    None
}

/// Avtrycken för en bild som redan ligger i minnet, eller inget om processorn
/// inte kan.
pub fn avtryck(px: &[u32], b: usize) -> Option<Vec<u64>> {
    let byte: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
    las_band(&mut vec![0; px.len()], &byte, b, b * 4, true)
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::RUTA;
    use std::arch::x86_64::*;

    const TACKNING: u32 = 0xff00_0000;

    /// Fyra bildpunkter i taget: läs, sätt täckningen, skriv, och blanda in dem
    /// i rutans tillstånd. Varje ruta har två tillstånd som turas om, så att
    /// processorn kan räkna på båda samtidigt.
    ///
    /// Bildpunkterna går in som nyckel i ett AES-varv (`s = aesenc(s, v)`). Då
    /// sprids en ändrad byte över tolv byte redan i nästa steg, med täckningens
    /// byte bland dem, och den byten är aldrig olika i två bilder. En ändring
    /// kan alltså inte tas ut av nästa.
    #[target_feature(enable = "aes,sse2")]
    pub unsafe fn las_band(ut: &mut [u32], in_: &[u8], b: usize, steg: usize) -> Vec<u64> {
        let (rader, kol) = (ut.len() / b, b.div_ceil(RUTA));
        let mut avtryck = Vec::with_capacity(kol * rader.div_ceil(RUTA));
        let tackning = _mm_set1_epi32(TACKNING as i32);
        let noll = [_mm_setzero_si128(); 2];
        let mut lage = vec![noll; kol];
        for r in 0..rader {
            let (p, u) = (in_.as_ptr().add(r * steg), ut.as_mut_ptr().add(r * b));
            // Skrivning förbi cachen kräver jämn adress. Minnet börjar jämnt, så
            // det gäller varje rad när bredden går jämnt upp i fyra.
            let forbi = u as usize % 16 == 0;
            for (t, lage) in lage.iter_mut().enumerate() {
                let (x0, n) = (t * RUTA, RUTA.min(b - t * RUTA));
                let [mut s0, mut s1] = *lage;
                let mut x = 0;
                while x + 8 <= n {
                    let q = p.add((x0 + x) * 4) as *const __m128i;
                    let v0 = _mm_or_si128(_mm_loadu_si128(q), tackning);
                    let v1 = _mm_or_si128(_mm_loadu_si128(q.add(1)), tackning);
                    let w = u.add(x0 + x) as *mut __m128i;
                    if forbi {
                        _mm_stream_si128(w, v0);
                        _mm_stream_si128(w.add(1), v1);
                    } else {
                        _mm_storeu_si128(w, v0);
                        _mm_storeu_si128(w.add(1), v1);
                    }
                    s0 = _mm_aesenc_si128(s0, v0);
                    s1 = _mm_aesenc_si128(s1, v1);
                    x += 8;
                }
                if x < n {
                    // Bildens högra kant: fyll ut med nollor, som aldrig är en bildpunkt.
                    let mut rest = [0u32; 8];
                    for (j, rest) in rest.iter_mut().enumerate().take(n - x) {
                        *rest = (p.add((x0 + x + j) * 4) as *const u32).read_unaligned() | TACKNING;
                        *u.add(x0 + x + j) = *rest;
                    }
                    let q = rest.as_ptr() as *const __m128i;
                    s0 = _mm_aesenc_si128(s0, _mm_loadu_si128(q));
                    s1 = _mm_aesenc_si128(s1, _mm_loadu_si128(q.add(1)));
                }
                *lage = [s0, s1];
            }
            if (r + 1) % RUTA == 0 || r + 1 == rader {
                for lage in lage.iter_mut() {
                    // Tre varv till: då beror varje bit i svaret på hela rutan.
                    let mut s = _mm_aesenc_si128(lage[0], lage[1]);
                    s = _mm_aesenc_si128(s, _mm_set_epi64x(0x243F_6A88_85A3_08D3, 0x1319_8A2E_0370_7344));
                    s = _mm_aesenc_si128(
                        s,
                        _mm_set_epi64x(0xA409_3822_299F_31D0u64 as i64, 0x082E_FA98_EC4E_6C89),
                    );
                    avtryck.push((_mm_cvtsi128_si64(s) as u64).max(1));
                    *lage = noll;
                }
            }
        }
        // Det som skrivits förbi cachen ska vara framme innan någon annan tråd läser.
        _mm_sfence();
        avtryck
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    fn slump(n: usize, mut fro: u64) -> Vec<u8> {
        (0..n)
            .map(|_| {
                fro = fro.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (fro >> 56) as u8
            })
            .collect()
    }

    /// Bilden som den ska bli, räknad på det enkla sättet.
    fn facit(in_: &[u8], b: usize, h: usize, steg: usize) -> Vec<u32> {
        (0..h)
            .flat_map(|r| in_[r * steg..][..b * 4].chunks_exact(4))
            .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255]))
            .collect()
    }

    #[test]
    fn bilden_blir_densamma_med_och_utan_avtryck() {
        // Bredder kring registrens och rutornas gränser, luft mellan raderna,
        // och alla lägen mot jämn adress i båda ändar.
        let data = slump(300 * 4 * 70 + 64, 1);
        for (b, h) in
            [(1, 1), (2, 3), (7, 2), (8, 65), (9, 64), (63, 5), (64, 64), (65, 66), (130, 3), (200, 70)]
        {
            for luft in [0, 4, 12] {
                let steg = b * 4 + luft;
                for skev in [0, 1, 4, 16, 17] {
                    let in_ = &data[skev..skev + (h - 1) * steg + b * 4];
                    let facit = facit(in_, b, h, steg);
                    for med in [false, true] {
                        for ut_skev in 0..5 {
                            let mut ut = vec![0; b * h + ut_skev];
                            let a = las_band(&mut ut[ut_skev..], in_, b, steg, med);
                            assert_eq!(&ut[ut_skev..], facit, "{b} × {h}, luft {luft}, {skev} in");
                            if let Some(a) = a {
                                assert_eq!(a.len(), b.div_ceil(RUTA) * h.div_ceil(RUTA));
                                assert_eq!(Some(a), avtryck(&facit, b), "{b} × {h}: adressen får inte synas");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn avtrycket_ser_varje_bildpunkt_och_bara_sin_egen_ruta() {
        let (b, h) = (150, 140); // tre rutor i bredd och höjd, med kanter som sticker ut
        let data = slump(b * h * 4, 2);
        let px = facit(&data, b, h, b * 4);
        let Some(fore) = avtryck(&px, b) else { return }; // den här processorn kan inte
        assert!(fore.iter().all(|a| *a != 0));
        // Alla rutor i slumpbilden är olika.
        let mut unika = fore.clone();
        unika.sort();
        unika.dedup();
        assert_eq!(unika.len(), fore.len());
        let mut prov = 0;
        for y in (0..h).step_by(3).chain([63, 64, 127, 128, h - 1]) {
            for x in (0..b).step_by(5).chain([63, 64, 127, 128, b - 1]) {
                for bit in [0, 7, 8, 15, 16, 23] {
                    let mut ny = px.clone();
                    ny[y * b + x] ^= 1 << bit;
                    let efter = avtryck(&ny, b).unwrap();
                    let ruta = y / RUTA * b.div_ceil(RUTA) + x / RUTA;
                    for (i, (a, e)) in fore.iter().zip(&efter).enumerate() {
                        assert_eq!(a != e, i == ruta, "punkten {x},{y}, bit {bit}, ruta {i}");
                    }
                    prov += 1;
                }
            }
        }
        assert!(prov > 5000);
    }

    #[test]
    fn avtrycket_beror_inte_pa_hur_bilden_delas_i_band() {
        let (b, h) = (200, 300);
        let data = slump(b * h * 4, 3);
        let mut ut = vec![0; b * h];
        let Some(hel) = las_band(&mut ut, &data, b, b * 4, true) else { return };
        for del in [64, 128, 192] {
            let mut ut = vec![0; b * h];
            let delar: Vec<u64> = ut
                .chunks_mut(del * b)
                .zip(data.chunks(del * b * 4))
                .flat_map(|(ut, in_)| las_band(ut, in_, b, b * 4, true).unwrap())
                .collect();
            assert_eq!(delar, hel);
        }
        // Byten som inte används syns inte.
        let mut annan = data.clone();
        annan.iter_mut().skip(3).step_by(4).for_each(|x| *x = !*x);
        assert_eq!(las_band(&mut ut, &annan, b, b * 4, true).unwrap(), hel);
    }

    /// Två bildpunkter som ändras samtidigt, på de sätt som en enkel summa
    /// skulle missa.
    #[test]
    fn tva_andringar_tar_inte_ut_varandra() {
        let (b, h) = (64, 64);
        let px = facit(&slump(b * h * 4, 4), b, h, b * 4);
        let Some(fore) = avtryck(&px, b) else { return };
        for (i, j) in [(0, 1), (0, 4), (0, 8), (3, 4), (0, 64), (5, 69), (0, 128), (7, 8)] {
            for (da, db) in
                [(1u32, 1u32), (1, 0xff_ffff), (0x80_0000, 0x80_0000), (0x01_0101, 0x01_0101), (0xff, 0xff00)]
            {
                let mut ny = px.clone();
                ny[i] ^= da;
                ny[j] ^= db;
                assert_ne!(avtryck(&ny, b).unwrap(), fore, "{i} och {j}");
                ny.swap(i, j);
                assert_ne!(avtryck(&ny, b).unwrap(), fore, "{i} och {j} ombytta");
            }
        }
    }
}
