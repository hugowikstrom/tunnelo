//! Visar de förlustfria bilderna ur rutminnet. Själva minnet är gemensam kod,
//! se `protokoll::rutor`.

use crate::App;
use protokoll::rutor::{Mottagare, RUTA, TOM};
use protokoll::{FranKlient, TillKlient};
use std::cell::RefCell;
use wasm_bindgen::{prelude::*, Clamped};
use web_sys::*;

#[derive(Default)]
pub struct Rutor {
    minne: RefCell<Mottagare>,
    /// Stillbild som väntar på att videobilden den hör till ska ritas.
    vantar: RefCell<Option<(u32, Vec<u16>)>>,
    /// Vad duken visar, som `Mottagare::innehall`. Tomt efter en videobild.
    malat: RefCell<Vec<u64>>,
}

impl Rutor {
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
    }

    pub fn ta(&self, a: &App, m: TillKlient) {
        let TillKlient::Rutor { efter, id, serie, bredd, hojd, langd, data } = m else { return };
        let r = self.minne.borrow_mut().ta(id, serie, bredd as usize, hojd as usize, langd as usize, &data);
        match r {
            Ok(karta) => {
                *self.vantar.borrow_mut() = Some((efter, karta));
                self.efter_video(a);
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
        let mut v = self.vantar.borrow_mut();
        let Some((efter, karta)) = &*v else { return };
        let forbi = a.ritad.get().wrapping_sub(*efter) as i32;
        if forbi < 0 {
            return;
        }
        if forbi == 0 {
            match self.mala(a, karta) {
                Ok(()) => a.bilder.set(a.bilder.get() + 1),
                Err(e) => console::warn_2(&"skarm: rutor".into(), &e),
            }
        }
        *v = None;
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
