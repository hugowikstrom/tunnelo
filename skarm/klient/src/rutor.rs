//! Rutminnet på webbläsarens sida, spegelbilden av `agent/src/rutor.rs`.
//!
//! Två dolda ytor: `forrad` med plats för 4096 rutor och `forra`, den senaste
//! stillbilden. Agenten säger vad som ska läggas var. Meddelandena måste
//! utföras i ordning, även när den här bilden redan är för gammal att visa.

use crate::App;
use protokoll::{FranKlient, TillKlient, ARK, PLATSER, RUTA, TOM};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::*;

const KOL: usize = 64;
const R: f64 = RUTA as f64;

struct Yta(HtmlCanvasElement, CanvasRenderingContext2d);
impl Yta {
    fn ny() -> Result<Self, JsValue> {
        let c: HtmlCanvasElement = window().unwrap().document().unwrap().create_element("canvas")?.unchecked_into();
        c.set_width(1);
        c.set_height(1);
        let val = js_sys::Object::new();
        js_sys::Reflect::set(&val, &"alpha".into(), &false.into())?;
        let x = c.get_context_with_context_options("2d", &val)?.ok_or("ingen 2d-yta")?.unchecked_into();
        Ok(Yta(c, x))
    }
    /// Sätter storleken och gör ytan svart.
    fn tom(&self, b: u32, h: u32) {
        self.0.set_width(b);
        self.0.set_height(h);
    }
}

pub struct Rutor {
    forrad: Yta,
    forra: Yta,
    ko: RefCell<VecDeque<TillKlient>>,
    arbetar: Cell<bool>,
    /// Stillbild som väntar på att videobilden den hör till ska ritas.
    vantar: RefCell<Option<(u32, Vec<u16>)>>,
}

impl Rutor {
    pub fn ny() -> Result<Self, JsValue> {
        Ok(Rutor {
            forrad: Yta::ny()?,
            forra: Yta::ny()?,
            ko: Default::default(),
            arbetar: Cell::new(false),
            vantar: Default::default(),
        })
    }

    /// Webbläsaren får tömma ytorna, till exempel när datorn vaknat.
    pub fn vakta(&self, a: &Rc<App>) {
        for y in [&self.forrad, &self.forra] {
            let a = a.clone();
            crate::lyssna(&y.0, "contextrestored", move |_: Event| a.skicka(FranKlient::GlomRutor));
        }
    }

    pub fn ta(self: &Rc<Self>, a: &Rc<App>, m: TillKlient) {
        self.ko.borrow_mut().push_back(m);
        if self.arbetar.replace(true) {
            return;
        }
        let (r, a) = (self.clone(), a.clone());
        spawn_local(async move {
            loop {
                let Some(m) = r.ko.borrow_mut().pop_front() else { break };
                if let Err(e) = r.utfor(&a, m).await {
                    console::warn_2(&"skarm: rutor".into(), &e);
                    a.skicka(FranKlient::GlomRutor);
                }
                a.skicka(FranKlient::RutKvitto);
            }
            r.arbetar.set(false);
        });
    }

    async fn utfor(&self, a: &App, m: TillKlient) -> Result<(), JsValue> {
        let TillKlient::Rutor { efter, borja_om, bredd, hojd, nya, karta, png } = m else { return Ok(()) };
        let ark = if png.is_empty() { None } else { Some(avkoda(&png).await?) };
        let (b, h) = (bredd as u32, hojd as u32);
        if borja_om {
            self.forrad.tom((KOL * RUTA) as u32, (PLATSER / KOL * RUTA) as u32);
        }
        if borja_om || (self.forra.0.width(), self.forra.0.height()) != (b, h) {
            self.forra.tom(b, h);
        }
        let mut n = 0;
        for (plats, x, y) in nya {
            let (px, py) = plats_xy(plats);
            match &ark {
                _ if x != TOM => kopiera(&self.forrad.1, &self.forra.0, x as f64, y as f64, px, py)?,
                Some(ark) => {
                    let (x, y) = ((n % ARK) as f64 * R, (n / ARK) as f64 * R);
                    self.forrad.1.draw_image_with_image_bitmap_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(ark, x, y, R, R, px, py, R, R)?;
                    n += 1;
                }
                None => return Err("arket saknas".into()),
            }
        }
        if let Some(ark) = ark {
            ark.close();
        }
        let kol = (b as usize).div_ceil(RUTA);
        for (i, &plats) in karta.iter().enumerate().filter(|(_, p)| **p != TOM) {
            let (px, py) = plats_xy(plats);
            kopiera(&self.forra.1, &self.forrad.0, px, py, (i % kol) as f64 * R, (i / kol) as f64 * R)?;
        }
        *self.vantar.borrow_mut() = Some((efter, karta));
        self.efter_video(a);
        Ok(())
    }

    /// Visar den väntande stillbilden om videon hunnit fram till den. Har
    /// videon gått förbi är den för gammal.
    pub fn efter_video(&self, a: &App) {
        let mut v = self.vantar.borrow_mut();
        let Some((efter, karta)) = &*v else { return };
        let (b, h) = (a.canvas.width(), a.canvas.height());
        let forbi = a.ritad.get().wrapping_sub(*efter) as i32;
        if forbi < 0 {
            return;
        }
        if forbi == 0 && (self.forra.0.width(), self.forra.0.height()) == (b, h) {
            let kol = (b as usize).div_ceil(RUTA);
            for (i, _) in karta.iter().enumerate().filter(|(_, p)| **p != TOM) {
                let (x, y) = ((i % kol) as f64 * R, (i / kol) as f64 * R);
                let _ = kopiera(&a.ctx, &self.forra.0, x, y, x, y);
            }
        }
        *v = None;
    }
}

fn plats_xy(p: u16) -> (f64, f64) {
    ((p as usize % KOL) as f64 * R, (p as usize / KOL) as f64 * R)
}
fn kopiera(till: &CanvasRenderingContext2d, fran: &HtmlCanvasElement, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), JsValue> {
    till.draw_image_with_html_canvas_element_and_sw_and_sh_and_dx_and_dy_and_dw_and_dh(fran, x, y, R, R, dx, dy, R, R)
}
async fn avkoda(png: &[u8]) -> Result<ImageBitmap, JsValue> {
    let typ = BlobPropertyBag::new();
    typ.set_type("image/png");
    let b = Blob::new_with_u8_array_sequence_and_options(&js_sys::Array::of1(&js_sys::Uint8Array::from(png)), &typ)?;
    Ok(JsFuture::from(window().unwrap().create_image_bitmap_with_blob(&b)?).await?.unchecked_into())
}
