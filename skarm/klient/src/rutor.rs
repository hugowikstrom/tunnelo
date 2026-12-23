//! Visar de förlustfria bilderna ur rutminnet. Själva minnet är gemensam kod,
//! se `protokoll::rutor`.

use crate::App;
use protokoll::rutor::{summa, Mottagare, LITET, RUTA, STORT, TOM};
use protokoll::{matt, FranKlient, TillKlient};
use std::cell::{Cell, RefCell};
use wasm_bindgen::{prelude::*, Clamped};
use web_sys::*;

#[derive(Default)]
pub struct Rutor {
    minne: RefCell<Mottagare>,
    /// Stillbild som väntar på att videobilden den hör till ska ritas.
    vantar: RefCell<Option<(u32, Vec<u16>)>>,
    /// Vad duken visar, som `Mottagare::innehall`. Tomt efter en videobild.
    malat: RefCell<Vec<u64>>,
    /// Kontrollsumma som väntar på samma videobild.
    facit: Cell<Option<(u32, u64)>>,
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
    pub fn glom_vantande(&self) {
        *self.vantar.borrow_mut() = None;
        self.facit.set(None);
    }

    /// Agentens kontrollsumma för hela bilden. Först jämförs minnet och sedan
    /// det som faktiskt ligger på duken.
    pub fn facit(&self, a: &App, efter: u32, lage: (u32, u32), ska: u64) {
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
        self.facit.set(Some((efter, ska)));
        self.efter_video(a);
    }

    /// När webbläsaren kan ha tappat duken: fliken visas igen, eller
    /// grafikkortet startade om.
    pub fn kontrollera(&self, a: &App) {
        // Tomt: duken visar en videobild, och den skarpa är på väg.
        if self.malat.borrow().is_empty() || self.malat.borrow().contains(&0) || self.vantar.borrow().is_some() {
            return;
        }
        let ska = summa(&self.minne.borrow().bild.px);
        if let Err(e) = self.granska_duken(a, ska) {
            console::warn_2(&"skarm: granska".into(), &e);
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
        let TillKlient::Rutor { efter, id, serie, bredd, hojd, langd, data } = m else { return };
        let borjan = crate::nu();
        let r = self.minne.borrow_mut().ta(id, serie, bredd as usize, hojd as usize, langd as usize, &data);
        match r {
            Ok(karta) => {
                *self.vantar.borrow_mut() = Some((efter, karta));
                self.efter_video(a);
                a.mat(matt::MALA, crate::nu() - borjan);
            }
            Err(e) => {
                console::warn_2(&"skarm: rutor".into(), &e.into());
                a.skicka(FranKlient::GlomRutor);
            }
        }
        a.skicka(FranKlient::RutKvitto);
    }

    /// Visar den väntande stillbilden om videon hunnit fram till den. Har
    /// videon gått förbi är den för gammal.
    pub fn efter_video(&self, a: &App) {
        let Some(ritad) = a.ritad.get() else { return };
        let forbi = |efter: u32| ritad.wrapping_sub(efter) as i32;
        let mut v = self.vantar.borrow_mut();
        if let Some((efter, karta)) = v.as_ref().filter(|v| forbi(v.0) >= 0) {
            if forbi(*efter) == 0 {
                match self.mala(a, karta) {
                    Ok(()) => {
                        a.bilder.set(a.bilder.get() + 1);
                        a.svarat();
                    }
                    Err(e) => console::warn_2(&"skarm: rutor".into(), &e),
                }
            }
            *v = None;
        }
        if let Some((efter, ska)) = self.facit.get().filter(|f| forbi(f.0) >= 0) {
            self.facit.set(None);
            if forbi(efter) == 0 {
                if let Err(e) = self.granska_duken(a, ska) {
                    console::warn_2(&"skarm: granska".into(), &e);
                }
            }
        }
    }

    /// Målar kända rutor som inte redan syns, en rad av rutor i taget.
    fn mala(&self, a: &App, karta: &[u16]) -> Result<(), JsValue> {
        let m = self.minne.borrow();
        let bild = &m.bild;
        if (a.canvas.width() as usize, a.canvas.height() as usize) != (bild.b, bild.h) {
            return Ok(());
        }
        let ska = m.innehall();
        let mut malat = self.malat.borrow_mut();
        malat.resize(ska.len(), 0);
        let nya: Vec<bool> = (0..ska.len()).map(|i| karta[i] != TOM && malat[i] != ska[i]).collect();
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
        (0..ska.len()).filter(|&i| nya[i]).for_each(|i| malat[i] = ska[i]);
        Ok(())
    }
}
