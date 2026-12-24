//! Visar de förlustfria bilderna ur rutminnet. Själva minnet är gemensam kod,
//! se `protokoll::rutor`.

use crate::App;
use protokoll::rutor::{summa, Mottagare, FILM, LITET, RUTA, STORT};
use protokoll::{matt, FranKlient, TillKlient};
use std::cell::{Cell, RefCell};
use wasm_bindgen::{prelude::*, Clamped};
use web_sys::*;

#[derive(Default)]
pub struct Rutor {
    minne: RefCell<Mottagare>,
    /// Där film ska synas: x, y, bredd och höjd.
    film: RefCell<Vec<[f64; 4]>>,
    /// Vad duken visar, som `Mottagare::innehall`. 0 är okänt eller film.
    malat: RefCell<Vec<u64>>,
    /// Webbläsaren lämnar inte ut dukens riktiga punkter (skydd mot spårning).
    blind: Cell<bool>,
    /// Omtagningar i rad som inte hjälpt.
    omtag: Cell<u8>,
}

impl Rutor {
    pub fn ny(stort: bool) -> Self {
        let m = Mottagare::ny(if stort { STORT } else { LITET });
        Rutor { minne: RefCell::new(m), ..Default::default() }
    }
    /// Det agenten behöver för att fortsätta efter ett avbrott.
    pub fn lage(&self) -> (u32, u32) {
        let m = self.minne.borrow();
        (m.id, m.serie)
    }
    pub fn duken_andrad(&self) {
        self.malat.borrow_mut().clear();
    }

    /// Ritar videobilden där det spelas film. Falskt om det inte gör det.
    pub fn rita_film(&self, ctx: &CanvasRenderingContext2d, f: &VideoFrame) -> bool {
        let film = self.film.borrow();
        if film.is_empty() {
            return false;
        }
        // Ett svep: varje ritning kan kosta en flytt av hela videobilden.
        ctx.save();
        ctx.begin_path();
        for &[x, y, b, h] in film.iter() {
            ctx.rect(x, y, b, h);
        }
        ctx.clip();
        let _ = ctx.draw_image_with_video_frame(f, 0.0, 0.0);
        ctx.restore();
        true
    }

    /// Agentens kontrollsumma för hela bilden. Först jämförs minnet och sedan
    /// det som faktiskt ligger på duken.
    pub fn facit(&self, a: &App, lage: (u32, u32), ska: u64) {
        if lage != self.lage() {
            return; // minnet är redan på väg att bytas
        }
        if summa(&self.minne.borrow().bild.px) != ska {
            let n = self.omtag.get();
            console::warn_1(&format!("skarm: minnet stämmer inte, omtag {n}").into());
            if n < 3 {
                self.omtag.set(n + 1);
                a.skicka(FranKlient::GlomRutor);
            }
            return;
        }
        self.omtag.set(0);
        if let Err(e) = self.granska_duken(a, ska) {
            console::warn_2(&"skarm: granska".into(), &e);
        }
    }

    /// När webbläsaren kan ha tappat duken: fliken visas igen, eller
    /// grafikkortet startade om.
    pub fn kontrollera(&self, a: &App) {
        // Allt är inte framme än, eller så spelas det film.
        if self.malat.borrow().is_empty() || self.malat.borrow().contains(&0) {
            return;
        }
        let ska = summa(&self.minne.borrow().bild.px);
        if let Err(e) = self.granska_duken(a, ska) {
            console::warn_2(&"skarm: granska".into(), &e);
        }
    }

    /// Grafikkortet startade om och duken är tom. Filmrutorna fylls av nästa
    /// videobild.
    pub fn mala_om(&self, a: &App) {
        if self.malat.borrow().is_empty() {
            return;
        }
        self.duken_andrad();
        let karta: Vec<u16> = {
            let (m, film) = (self.minne.borrow(), self.film.borrow());
            let kol = m.bild.kolumner();
            let ar_film = |x: f64, y: f64| film.iter().any(|f| f[1] == y && f[0] <= x && x < f[0] + f[2]);
            (0..m.bild.antal()).map(|i| if ar_film((i % kol * RUTA) as f64, (i / kol * RUTA) as f64) { FILM } else { 0 }).collect()
        };
        if let Err(e) = self.mala(a, &karta) {
            console::warn_2(&"skarm: måla om".into(), &e);
        }
    }

    fn duken_stammer(&self, a: &App, ska: u64) -> Result<bool, JsValue> {
        let (b, h) = (a.canvas.width(), a.canvas.height());
        let d = a.ctx.get_image_data(0, 0, b as i32, h as i32)?.data().0;
        let px: Vec<u32> = d.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
        Ok(summa(&px) == ska)
    }

    fn granska_duken(&self, a: &App, ska: u64) -> Result<(), JsValue> {
        if self.blind.get() || self.duken_stammer(a, ska)? {
            return Ok(());
        }
        console::warn_1(&"skarm: duken stämde inte, målar om".into());
        self.duken_andrad();
        let allt = vec![0; self.minne.borrow().bild.antal()];
        self.mala(a, &allt)?;
        self.blind.set(!self.duken_stammer(a, ska)?);
        Ok(())
    }

    pub fn ta(&self, a: &App, m: TillKlient) {
        let TillKlient::Rutor { id, serie, bredd, hojd, langd, foto, data } = m else { return };
        let borjan = crate::nu();
        let r = self.minne.borrow_mut().ta(id, serie, bredd as usize, hojd as usize, langd as usize, &foto, &data);
        match r {
            Ok(karta) => {
                if a.matt(bredd as u32, hojd as u32) {
                    self.duken_andrad();
                }
                match self.mala(a, &karta) {
                    Ok(()) => {
                        a.bilder.set(a.bilder.get() + 1);
                        a.svarat();
                        if a.vantar_forsta.replace(false) {
                            a.beratta("bild", "");
                        }
                    }
                    Err(e) => console::warn_2(&"skarm: rutor".into(), &e),
                }
                a.mat(matt::MALA, crate::nu() - borjan);
            }
            Err(e) => {
                console::warn_2(&"skarm: rutor".into(), &e.into());
                a.skicka(FranKlient::GlomRutor);
            }
        }
        a.skicka(FranKlient::RutKvitto((crate::nu() - borjan) as u16));
    }

    /// Målar kända rutor som inte redan syns, en rad av rutor i taget.
    fn mala(&self, a: &App, karta: &[u16]) -> Result<(), JsValue> {
        let m = self.minne.borrow();
        let bild = &m.bild;
        let ska = m.innehall();
        let mut malat = self.malat.borrow_mut();
        malat.resize(ska.len(), 0);
        let nya: Vec<bool> = (0..ska.len()).map(|i| karta[i] < FILM && malat[i] != ska[i]).collect();
        for (rad, rutor) in nya.chunks(bild.kolumner()).enumerate().filter(|(_, r)| r.contains(&true)) {
            let y = rad * RUTA;
            let h = RUTA.min(bild.h - y);
            let px = &bild.px[y * bild.b..(y + h) * bild.b];
            // SAFETY: u32 till byte är alltid giltigt. Ordningen är R, G, B, A
            // eftersom WebAssembly är little endian.
            let byte = unsafe { std::slice::from_raw_parts(px.as_ptr().cast::<u8>(), px.len() * 4) };
            let data = ImageData::new_with_u8_clamped_array_and_sh(Clamped(byte), bild.b as u32, h as u32)?;
            let mut i = 0;
            while i < rutor.len() {
                let j = i + rutor[i..].iter().take_while(|p| **p).count();
                if j > i {
                    let (x, b) = ((i * RUTA) as i32, ((j - i) * RUTA) as i32);
                    a.ctx.put_image_data_with_dirty_x_and_dirty_y_and_dirty_width_and_dirty_height(
                        &data, 0, y as i32, x, 0, b, h as i32,
                    )?;
                }
                i = j + 1;
            }
        }
        let mut film: Vec<[f64; 4]> = Vec::new();
        for (i, k) in karta.iter().enumerate() {
            if *k == FILM {
                malat[i] = 0;
                let (x, y) = ((i % bild.kolumner() * RUTA) as f64, (i / bild.kolumner() * RUTA) as f64);
                let (b, h) = ((bild.b as f64 - x).min(RUTA as f64), (bild.h as f64 - y).min(RUTA as f64));
                match film.last_mut().filter(|f| f[1] == y && f[0] + f[2] == x) {
                    Some(f) => f[2] += b,
                    None => film.push([x, y, b, h]),
                }
            } else if nya[i] {
                malat[i] = ska[i];
            }
        }
        *self.film.borrow_mut() = film;
        Ok(())
    }
}
