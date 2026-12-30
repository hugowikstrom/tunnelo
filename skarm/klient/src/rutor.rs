//! Visar de förlustfria bilderna ur rutminnet. Själva minnet är gemensam kod,
//! se `protokoll::rutor`.

use crate::App;
use protokoll::rutor::{summa, yta_ryms, Mottagare, Yta, FILM, LITET, RUTA, STORT, TOM, YTSTEG};
use protokoll::{matt, FranKlient, TillKlient};
use std::cell::{Cell, RefCell};
use wasm_bindgen::{prelude::*, Clamped};
use web_sys::*;

/// Så länge väntar en bild som kommer i delar på resten, innan det som finns
/// visas. Annars syns gammalt och nytt om vartannat.
const HEL_BILD: f64 = 350.0;

#[derive(Default)]
pub struct Rutor {
    minne: RefCell<Mottagare>,
    /// Där film ska synas: x, y, bredd och höjd.
    film: RefCell<Vec<[f64; 4]>>,
    /// Vad duken visar, som `Mottagare::innehall`. 0 är okänt.
    malat: RefCell<Vec<u64>>,
    /// Var i varje ruta det kan ligga video i filmlagret.
    filmat: RefCell<Vec<Option<Yta>>>,
    /// Den senaste kartan från agenten.
    karta: RefCell<Vec<u16>>,
    /// Webbläsaren lämnar inte ut dukens riktiga punkter (skydd mot spårning).
    blind: Cell<bool>,
    /// Kartan över en bild som inte är hel än, och när den började komma.
    halv: RefCell<Option<(f64, Vec<u16>)>>,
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
        self.halv.take();
        self.malat.borrow_mut().clear();
    }
    /// Tömmer och gömmer filmlagret.
    pub fn rensa_film(&self, a: &App) {
        self.film.borrow_mut().clear();
        self.filmat.borrow_mut().clear();
        a.film.set_hidden(true);
        a.film_ctx.clear_rect(0.0, 0.0, a.film.width() as f64, a.film.height() as f64);
    }

    /// Ritar videobilden där det spelas film, i ett eget lager. Den skarpa duken
    /// rörs aldrig av video, så det kan inte bli något kvar av den där. Falskt
    /// om det inte spelas film.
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
            a.rakna(matt::FEL_MINNE);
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
        if self.malat.borrow().is_empty()
            || self.halv.borrow().is_some()
            || self.malat.borrow()[..] != *self.minne.borrow().innehall()
        {
            return;
        }
        let ska = summa(&self.minne.borrow().bild.px);
        if let Err(e) = self.granska_duken(a, ska) {
            console::warn_2(&"skarm: granska".into(), &e);
        }
    }

    /// Grafikkortet startade om och duken är tom. Filmlagret fylls av nästa
    /// videobild.
    pub fn mala_om(&self, a: &App) {
        if self.malat.borrow().is_empty() {
            return;
        }
        self.duken_andrad();
        let karta = self.karta.borrow().clone();
        a.rakna(matt::FEL_VIDEO);
        if let Err(e) = self.mala(a, &karta) {
            console::warn_2(&"skarm: måla om".into(), &e);
        }
    }

    /// En gång per bildruta: en halv bild som väntat för länge visas som den är.
    pub fn visa_halv(&self, a: &App) {
        if !self.halv.borrow().as_ref().is_some_and(|h| crate::nu() - h.0 >= HEL_BILD) {
            return;
        }
        let (_, karta) = self.halv.take().unwrap();
        if let Err(e) = self.mala(a, &karta) {
            console::warn_2(&"skarm: halv bild".into(), &e);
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
        a.rakna(matt::FEL_DUK);
        self.duken_andrad();
        let allt = vec![0; self.minne.borrow().bild.antal()];
        self.mala(a, &allt)?;
        self.blind.set(!self.duken_stammer(a, ska)?);
        Ok(())
    }

    pub fn ta(&self, a: &App, m: TillKlient) {
        let TillKlient::Rutor { id, serie, bredd, hojd, langd, foto, data } = m else { return };
        let borjan = crate::nu();
        let r = self.minne.borrow_mut().ta(
            id,
            serie,
            bredd as usize,
            hojd as usize,
            langd as usize,
            &foto,
            &data,
        );
        match r {
            Ok(karta) => {
                self.karta.replace(karta.clone());
                // Ett nytt minne börjar om numren: de gamla säger inget om duken.
                if a.matt(bredd as u32, hojd as u32) || serie == 1 {
                    self.duken_andrad();
                    self.rensa_film(a);
                }
                let nu = crate::nu();
                let sedan = self.halv.take().map_or(nu, |h| h.0);
                // En tom duk får gärna fyllas efter hand.
                let tom = self.malat.borrow().is_empty();
                if karta.contains(&TOM) && !tom && nu - sedan < HEL_BILD {
                    self.halv.replace(Some((sedan, karta)));
                    a.skicka(FranKlient::RutKvitto((nu - borjan) as u16));
                    return;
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
        // Filmrutornas ytor ligger i samma ordning som i kartan.
        let mut ytor = m.film.iter();
        let film: Vec<Option<Yta>> =
            karta.iter().map(|k| (*k == FILM).then(|| ytor.next().copied().unwrap_or_default())).collect();
        let nya: Vec<bool> =
            (0..ska.len()).map(|i| karta[i] != TOM && ska[i] != 0 && malat[i] != ska[i]).collect();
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
        for i in (0..ska.len()).filter(|&i| karta[i] != TOM) {
            malat[i] = ska[i];
        }
        drop(malat);
        // Där filmen tagit slut, eller fått en annan yta, tas videon bort. En
        // ruta vars nya innehåll inte kommit än får ha den kvar.
        let mut filmat = self.filmat.borrow_mut();
        filmat.resize(ska.len(), None);
        for i in (0..ska.len()).filter(|&i| karta[i] != TOM) {
            if let Some(g) = filmat[i].filter(|g| !film[i].is_some_and(|ny| yta_ryms(*g, ny))) {
                let g = g.map(|v| (v as usize * YTSTEG) as f64);
                let (rx, ry) = ((i % bild.kolumner() * RUTA) as f64, (i / bild.kolumner() * RUTA) as f64);
                a.film_ctx.clear_rect(rx + g[0], ry + g[1], g[2] - g[0], g[3] - g[1]);
            }
            filmat[i] = film[i];
        }
        if filmat.iter().any(|f| f.is_some()) {
            if (a.film.width(), a.film.height()) != (bild.b as u32, bild.h as u32) {
                a.film.set_width(bild.b as u32);
                a.film.set_height(bild.h as u32);
            }
            a.film.set_hidden(false);
        } else if !a.film.hidden() {
            a.film.set_hidden(true);
            a.film_ctx.clear_rect(0.0, 0.0, bild.b as f64, bild.h as f64);
        }
        let mut svep: Vec<[f64; 4]> = Vec::new();
        for (i, y) in
            film.iter().enumerate().filter_map(|(i, y)| Some((i, (*y)?.map(|v| v as usize * YTSTEG))))
        {
            let (rx, ry) = (i % bild.kolumner() * RUTA, i / bild.kolumner() * RUTA);
            let (x, x1) = ((rx + y[0]).min(bild.b) as f64, (rx + y[2]).min(bild.b) as f64);
            let (y, y1) = ((ry + y[1]).min(bild.h) as f64, (ry + y[3]).min(bild.h) as f64);
            match svep.last_mut().filter(|f| f[1] == y && f[3] == y1 - y && f[0] + f[2] == x) {
                Some(f) => f[2] += x1 - x,
                None => svep.push([x, y, x1 - x, y1 - y]),
            }
        }
        *self.film.borrow_mut() = svep;
        Ok(())
    }
}
