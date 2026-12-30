//! Webbläsarens halva av skrivbordet.
//!
//! Tar emot förlustfria rutor, och H.264 där det spelas film, och ritar på en
//! canvas. Skickar tillbaka tangenter och mus. Sidans JavaScript
//! sköter bara menyn och inloggningen.

mod fjarr;
mod ljud;
mod rutor;

use protokoll::{matt, tangenter, FranKlient, TillKlient, Val, VERSION};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::*;

const ALTGR: u16 = 100;
const VANSTER_CTRL: u16 = 29;
const META: [u16; 2] = [125, 126];

struct App {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    /// Lagret ovanpå, där film visas. Gömt annars.
    film: HtmlCanvasElement,
    film_ctx: CanvasRenderingContext2d,
    /// `(händelse, text)`: "ansluten", "bild" (den första), "bruten", "hejdad", "urklipp", "fel".
    beratta: js_sys::Function,
    ws: RefCell<Option<(WebSocket, Vec<Closure<dyn FnMut(MessageEvent)>>)>>,
    /// Krypteringen till en dator utanför servern. `None` för det egna skrivbordet.
    fjarr: RefCell<Option<fjarr::Fjarr>>,
    avkodare: RefCell<Option<VideoDecoder>>,
    avkodarfel: Cell<u8>,
    /// Hoppar över allt till nästa nyckelbild.
    vantar_nyckel: Cell<bool>,
    vantar_forsta: Cell<bool>,
    rutor: rutor::Rutor,
    bilder: Cell<u32>,
    byte: Cell<f64>,
    senast_hord: Cell<f64>,
    pong_ms: Cell<f64>,
    /// Tider till statistiken sedan förra pulsen, videobilder på väg genom
    /// avkodaren, och tangenten eller klicket som väntar på en bild.
    prov: RefCell<Vec<(u8, u16)>>,
    pa_vag: RefCell<VecDeque<(u32, f64)>>,
    tryckt: Cell<Option<f64>>,
    stort: bool,
    onskad: Cell<(u16, u16, u16)>,
    mus: Cell<Option<(u16, u16)>>,
    rulla: Cell<(f32, f32)>,
    nere: RefCell<BTreeSet<u16>>,
    fingrar: RefCell<Vec<(i32, f64, f64)>>,
    ljud: RefCell<Option<ljud::Ljud>>,
    /// Pekarens bild: adress, träffpunkt och bredd i bildpunkter.
    pekare: RefCell<Option<Form>>,
}

enum Form {
    Gomd,
    Bild { url: String, x: f64, y: f64, sida: f64 },
}

fn nu() -> f64 {
    window().unwrap().performance().unwrap().now()
}

impl App {
    fn skicka(&self, m: FranKlient) {
        if let Some((ws, _)) = &*self.ws.borrow() {
            if ws.ready_state() != WebSocket::OPEN {
                return;
            }
            let m = match &mut *self.fjarr.borrow_mut() {
                Some(f) => f.las_in(&m.koda()),
                None => vec![m.koda()],
            };
            for m in m {
                let _ = ws.send_with_u8_array(&m);
            }
        }
    }
    fn beratta(&self, vad: &str, text: &str) {
        let _ = self.beratta.call2(&JsValue::NULL, &vad.into(), &text.into());
    }

    fn skicka_ra(&self, m: &[u8]) {
        if let Some((ws, _)) = &*self.ws.borrow() {
            let _ = ws.send_with_u8_array(m);
        }
    }

    /// Bilden börjar här, för det egna skrivbordet direkt och annars när datorn
    /// sagt välkommen.
    fn borja(&self) {
        let (bredd, hojd, skala100) = self.onskad.get();
        // Agenten kan ha startat om och räknar då bilderna från noll.
        self.pa_vag.borrow_mut().clear();
        self.rutor.duken_andrad();
        self.rutor.rensa_film(self);
        self.skicka(FranKlient::Start {
            version: VERSION,
            bredd,
            hojd,
            skala100,
            minne: self.rutor.lage(),
            stort: self.stort,
        });
        self.beratta("ansluten", "");
    }

    fn ta_ram(self: &Rc<Self>, b: &[u8]) {
        let nytt = match &mut *self.fjarr.borrow_mut() {
            Some(f) => f.ta(b),
            None => Ok(fjarr::Nytt::Skarm(vec![])),
        };
        use fjarr::Nytt::*;
        match nytt {
            Ok(Skarm(m)) if m.is_empty() => self.ta_emot(b),
            Ok(Skarm(m)) => self.ta_emot(&m),
            Ok(Skicka(m)) => self.skicka_ra(&m),
            Ok(Inget) => self.senast_hord.set(nu()),
            Ok(Signera) => self.beratta("signera", ""),
            Ok(Vantar) => self.beratta("vantar", ""),
            Ok(Nekad) => self.beratta("nekad", ""),
            Ok(Valkommen { ratt, namn }) => {
                self.beratta("valkommen", &format!("{ratt} {namn}"));
                self.borja();
            }
            Err(e) => {
                self.koppla_ner();
                self.beratta("fjarrfel", &e.to_string());
            }
        }
    }

    fn mat(&self, vad: u8, ms: f64) {
        let mut p = self.prov.borrow_mut();
        if p.len() < matt::MEST {
            p.push((vad, (ms * 10.0).clamp(0.0, u16::MAX as f64) as u16));
        }
    }
    /// Något gick fel. Räknas i statistiken.
    fn rakna(&self, vad: u8) {
        self.prov.borrow_mut().push((vad, 1));
    }
    /// Något nytt syns. Var det svaret på ett tryck? Efter en sekund är det
    /// inte troligt.
    fn svarat(&self) {
        if let Some(ms) = self.tryckt.take().map(|t| nu() - t).filter(|ms| *ms < 1000.0) {
            self.mat(matt::SVAR, ms);
        }
    }
    fn tryck(&self) {
        if self.tryckt.get().is_none_or(|t| nu() - t > 1000.0) {
            self.tryckt.set(Some(nu()));
        }
    }

    // --- Bild ------------------------------------------------------------

    fn ta_emot(self: &Rc<Self>, b: &[u8]) {
        self.senast_hord.set(nu());
        self.byte.set(self.byte.get() + b.len() as f64);
        match TillKlient::avkoda(b) {
            Some(TillKlient::Strom { bredd, hojd }) => {
                // Canvasen töms när storleken sätts. Vänta till första rutorna.
                self.vantar_nyckel.set(true);
                self.avkodare.replace(None).map(|a| a.close());
                let _ = (bredd, hojd);
            }
            Some(TillKlient::Bild { nyckel, nr, data }) => {
                if let Err(e) = self.avkoda_bild(nyckel, nr, &data) {
                    console::warn_2(&"skarm: avkodning".into(), &e);
                    self.borja_om(nr);
                }
            }
            Some(m @ TillKlient::Rutor { .. }) => self.rutor.ta(self, m),
            Some(TillKlient::Facit { id, serie, summa }) => self.rutor.facit(self, (id, serie), summa),
            Some(TillKlient::Ljud(d)) => {
                if let Some(l) = &*self.ljud.borrow() {
                    l.paket(&d);
                }
            }
            Some(TillKlient::Urklipp(t)) => self.beratta("urklipp", &t),
            Some(TillKlient::Pong(t)) => {
                self.pong_ms.set(nu() - t as f64);
                self.mat(matt::NAT, nu() - t as f64);
            }
            Some(TillKlient::Hejda(t)) => {
                self.koppla_ner();
                self.beratta("hejdad", &t);
            }
            Some(TillKlient::Pekare { x, y, png }) => {
                *self.pekare.borrow_mut() =
                    Some(if png.is_empty() { Form::Gomd } else { Form::ny(x, y, &png) });
                self.visa_pekare();
            }
            Some(TillKlient::Farger(f)) => self.beratta("farger", &f.to_string()),
            None => console::warn_1(&"skarm: okänt meddelande".into()),
        }
    }

    /// Avkodaren tål inte luckor. Kvittera ändå, annars stannar flödet.
    fn borja_om(&self, nr: u32) {
        self.avkodare.replace(None).map(|a| {
            if a.state() != CodecState::Closed {
                let _ = a.close();
            }
        });
        self.vantar_nyckel.set(true);
        self.skicka(FranKlient::Kvitto(nr, 0));
        self.skicka(FranKlient::NyckelbildTack);
    }

    fn avkoda_bild(self: &Rc<Self>, nyckel: bool, nr: u32, data: &[u8]) -> Result<(), JsValue> {
        if self.vantar_nyckel.get() {
            if !nyckel {
                self.skicka(FranKlient::Kvitto(nr, 0));
                return Ok(());
            }
            let kodek = avc_namn(data).ok_or("nyckelbild utan SPS")?;
            *self.avkodare.borrow_mut() = Some(self.ny_avkodare(&kodek)?);
            self.vantar_nyckel.set(false);
        }
        let typ = if nyckel { EncodedVideoChunkType::Key } else { EncodedVideoChunkType::Delta };
        let init = EncodedVideoChunkInit::new_with_u8_array(&js_sys::Uint8Array::from(data), 0, typ);
        init.set_timestamp_f64(nr as f64);
        let bit = EncodedVideoChunk::new(&init)?;
        let mut p = self.pa_vag.borrow_mut();
        while p.len() >= 60 {
            p.pop_front();
        }
        p.push_back((nr, nu()));
        drop(p);
        self.avkodare.borrow().as_ref().ok_or("ingen avkodare")?.decode(&bit)
    }

    fn ny_avkodare(self: &Rc<Self>, kodek: &str) -> Result<VideoDecoder, JsValue> {
        let a = Rc::downgrade(self);
        // Bildnumret följer med som tidsstämpel genom avkodaren.
        let ut = Closure::<dyn FnMut(VideoFrame)>::new(move |f: VideoFrame| {
            if let Some(a) = a.upgrade() {
                a.rita(&f);
            }
            f.close();
        });
        let a = Rc::downgrade(self);
        let fel = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
            console::warn_2(&"skarm: avkodaren stannade".into(), &e);
            if let Some(a) = a.upgrade() {
                a.rakna(matt::FEL_VIDEO);
                a.avkodarfel.set(a.avkodarfel.get().saturating_add(1));
                // Bilderna i avkodaren kommer aldrig ut. Kvittera dem, annars
                // väntar agenten på dem för evigt.
                let sist = a.pa_vag.borrow_mut().drain(..).last();
                a.borja_om(sist.map_or(0, |p| p.0));
            }
        });
        let d = VideoDecoder::new(&VideoDecoderInit::new(
            fel.into_js_value().unchecked_ref(),
            ut.into_js_value().unchecked_ref(),
        ))?;
        let k = VideoDecoderConfig::new(kodek);
        k.set_optimize_for_latency(true);
        // Går det fel gång på gång duger inte grafikkortets avkodare.
        if self.avkodarfel.get() >= 2 {
            js_sys::Reflect::set(&k, &"hardwareAcceleration".into(), &"prefer-software".into())?;
        }
        // Kodaren skriver inte ut färgrymden i strömmen. Utan besked gissar
        // webbläsaren efter upplösningen, och färgerna skiftar med fönstret.
        let f = VideoColorSpaceInit::new();
        f.set_matrix(Some(VideoMatrixCoefficients::Bt709));
        f.set_primaries(Some(VideoColorPrimaries::Bt709));
        f.set_transfer(Some(VideoTransferCharacteristics::Bt709));
        f.set_full_range(Some(false));
        k.set_color_space(&f);
        d.configure(&k)?;
        Ok(d)
    }

    /// Ger duken rätt storlek. Sant om den byttes, och då är den tom.
    fn matt(&self, b: u32, h: u32) -> bool {
        let ny = (self.canvas.width(), self.canvas.height()) != (b, h);
        if ny {
            self.canvas.set_width(b);
            self.canvas.set_height(h);
        }
        ny
    }

    fn rita(&self, f: &VideoFrame) {
        let nr = f.timestamp() as u32;
        let synlig = (f.display_width(), f.display_height()) == (self.canvas.width(), self.canvas.height())
            && self.rutor.rita_film(&self.film_ctx, f);
        let borjan = self.pa_vag.borrow().iter().rev().find(|p| p.0 == nr).map(|p| p.1);
        if let Some(t) = borjan {
            self.pa_vag.borrow_mut().retain(|p| p.0.wrapping_sub(nr) as i32 > 0);
            self.mat(matt::AVKODA, nu() - t);
        }
        if synlig {
            self.svarat();
            self.bilder.set(self.bilder.get() + 1);
        }
        self.skicka(FranKlient::Kvitto(nr, borjan.map_or(0, |t| (nu() - t) as u16)));
    }

    /// Ger webbläsaren pekaren att rita. Då följer den handen direkt, i stället
    /// för att vänta på en bild från servern.
    fn visa_pekare(&self) {
        let stil = match &*self.pekare.borrow() {
            None => "default".into(),
            Some(Form::Gomd) => "none".into(),
            Some(Form::Bild { url, x, y, sida }) => {
                // Bildpunkter på skrivbordet per CSS-punkt i fönstret.
                // Webbläsare vägrar pekare över 128 CSS-punkter.
                let bredd = self.canvas.get_bounding_client_rect().width();
                let skala = if bredd > 0.0 { self.canvas.width() as f64 / bredd } else { 1.0 };
                let skala = skala.max(sida / 128.0);
                let (x, y) = ((x / skala).floor(), (y / skala).floor());
                format!("image-set(url({url}) {skala:.4}x) {x} {y}, default")
            }
        };
        let _ = js_sys::Reflect::get(&self.canvas, &"style".into())
            .and_then(|s| js_sys::Reflect::set(&s, &"cursor".into(), &stil.into()));
    }

    fn koppla_ner(&self) {
        if let Some((ws, _haller)) = self.ws.borrow_mut().take() {
            for h in ["open", "message", "close"] {
                let _ = js_sys::Reflect::set(&ws, &format!("on{h}").into(), &JsValue::NULL);
            }
            let _ = ws.close();
        }
        self.fjarr.borrow_mut().take();
        if let Some(a) = self.avkodare.borrow_mut().take() {
            if a.state() != CodecState::Closed {
                let _ = a.close();
            }
        }
        self.nere.borrow_mut().clear();
        self.ljud.borrow_mut().take();
        self.pekare.borrow_mut().take();
        self.visa_pekare();
    }

    // --- Inmatning -------------------------------------------------------

    fn tangent(&self, kod: u16, ner: bool) {
        let mut n = self.nere.borrow_mut();
        // Upprepning sköter GNOME själv; webbläsarens egen filtreras bort.
        let andrad = if ner { n.insert(kod) } else { n.remove(&kod) };
        drop(n);
        if andrad {
            if ner {
                self.tryck();
            }
            self.skicka(FranKlient::Tangent { kod, ner });
        }
    }
    fn slapp(&self) {
        self.nere.borrow_mut().clear();
        self.skicka(FranKlient::SlappAllt);
    }

    fn vid_tangent(&self, e: &KeyboardEvent, ner: bool) {
        // Menyns egna fält ska gå att skriva i.
        let i_falt = e
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .is_some_and(|t| t.closest("[data-egen]").ok().flatten().is_some());
        if i_falt || self.ws.borrow().is_none() {
            return;
        }
        let Some(kod) = tangenter::evdev(&e.code()) else { return };
        e.prevent_default();
        e.stop_propagation();
        // Windows skickar AltGr som vänster Ctrl följt av höger Alt. Låg Ctrl
        // kvar skulle AltGr+2 bli Ctrl+@.
        if kod == ALTGR && ner && e.key() == "AltGraph" {
            self.tangent(VANSTER_CTRL, false);
        }
        self.tangent(kod, ner);
        // macOS skickar aldrig släpp för tangenter som trycks medan Cmd hålls.
        if META.contains(&kod) && !ner {
            self.slapp();
        }
    }

    /// Fönsterkoordinat → bildpunkt på skrivbordet.
    fn punkt(&self, x: f64, y: f64) -> (u16, u16) {
        let r = self.canvas.get_bounding_client_rect();
        let (b, h) = (self.canvas.width() as f64, self.canvas.height() as f64);
        let f = |v: f64, start: f64, langd: f64, max: f64| {
            ((v - start) / langd.max(1.0) * max).clamp(0.0, max - 1.0) as u16
        };
        (f(x, r.left(), r.width(), b), f(y, r.top(), r.height(), h))
    }

    /// Mus och rullning samlas ihop och skickas en gång per bildruta. En
    /// spelmus rapporterar annars tusen gånger i sekunden.
    fn tom_mus(&self) {
        if let Some((x, y)) = self.mus.take() {
            self.skicka(FranKlient::Mus { x, y });
        }
        let (dx, dy) = self.rulla.take();
        if dx != 0.0 || dy != 0.0 {
            self.skicka(FranKlient::Rulla { dx, dy });
        }
    }

    fn pekare(&self, typ: &str, e: &PointerEvent) {
        e.prevent_default();
        let (x, y, id) = (e.client_x() as f64, e.client_y() as f64, e.pointer_id());
        if e.pointer_type() == "touch" && self.finger(typ, id, x, y) {
            return;
        }
        self.mus.set(Some(self.punkt(x, y)));
        match typ {
            "pointerdown" | "pointerup" => {
                self.tom_mus();
                let ner = typ == "pointerdown";
                if ner {
                    self.tryck();
                    let _ = self.canvas.set_pointer_capture(id);
                }
                self.skicka(FranKlient::Knapp { knapp: e.button().max(0) as u8, ner });
            }
            // Med flera knappar nere kommer nästa tryck som pointermove.
            "pointermove" if e.button() >= 0 => {
                self.tom_mus();
                let bit = [1, 4, 2, 8, 16].get(e.button() as usize).copied().unwrap_or(0);
                self.skicka(FranKlient::Knapp { knapp: e.button() as u8, ner: e.buttons() & bit != 0 });
            }
            "pointercancel" => self.slapp(),
            _ => {}
        }
    }

    /// Två fingrar rullar. Returnerar true om händelsen är förbrukad.
    fn finger(&self, typ: &str, id: i32, x: f64, y: f64) -> bool {
        let mut f = self.fingrar.borrow_mut();
        match typ {
            "pointerdown" => {
                f.push((id, x, y));
                if f.len() == 2 {
                    self.slapp(); // släpp knappen som första fingret tryckte
                }
                f.len() > 1
            }
            "pointermove" => {
                let flera = f.len() > 1;
                if let Some(p) = f.iter_mut().find(|p| p.0 == id) {
                    if flera {
                        let (dx, dy) = self.rulla.get();
                        self.rulla.set((dx + (p.1 - x) as f32 * 0.5, dy + (p.2 - y) as f32 * 0.5));
                    }
                    (p.1, p.2) = (x, y);
                }
                flera
            }
            _ => {
                let flera = f.len() > 1;
                f.retain(|p| p.0 != id);
                flera
            }
        }
    }

    fn hjul(&self, e: &WheelEvent) {
        e.prevent_default();
        let enhet = match e.delta_mode() {
            WheelEvent::DOM_DELTA_LINE => 1.7,
            WheelEvent::DOM_DELTA_PAGE => 60.0,
            _ => 0.1,
        };
        let (dx, dy) = self.rulla.get();
        self.rulla.set((dx + (e.delta_x() * enhet) as f32, dy + (e.delta_y() * enhet) as f32));
    }
}

impl Form {
    fn ny(x: u16, y: u16, png: &[u8]) -> Self {
        // Bredd och höjd står på fast plats i en PNG:s huvud.
        let tal = |i: usize| png.get(i..i + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
        let binart: String = png.iter().map(|&b| b as char).collect();
        let url = format!("data:image/png;base64,{}", window().unwrap().btoa(&binart).unwrap_or_default());
        Form::Bild { url, x: x as f64, y: y as f64, sida: tal(16).max(tal(20)) as f64 }
    }
}

/// Kodeknamnet ("avc1.64002a") står i strömmens första parameterblock.
fn avc_namn(data: &[u8]) -> Option<String> {
    data.windows(7)
        .find(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7)
        .map(|w| format!("avc1.{:02x}{:02x}{:02x}", w[4], w[5], w[6]))
}

fn lyssna<E: JsCast + 'static>(mal: &EventTarget, namn: &str, mut f: impl FnMut(E) + 'static) {
    let c = Closure::<dyn FnMut(Event)>::new(move |e: Event| f(e.unchecked_into()));
    let o = AddEventListenerOptions::new();
    o.set_capture(true);
    o.set_passive(false);
    let _ = mal.add_event_listener_with_callback_and_add_event_listener_options(
        namn,
        c.as_ref().unchecked_ref(),
        &o,
    );
    c.forget(); // lever lika länge som sidan
}

#[wasm_bindgen]
pub struct Skarm(Rc<App>);

#[wasm_bindgen]
impl Skarm {
    #[wasm_bindgen(constructor)]
    pub fn new(
        canvas: HtmlCanvasElement,
        film: HtmlCanvasElement,
        beratta: js_sys::Function,
        stort: bool,
    ) -> Result<Skarm, JsValue> {
        let val = js_sys::Object::new();
        js_sys::Reflect::set(&val, &"alpha".into(), &false.into())?;
        // Utan ett uttryckligt nej flyttar Chrome duken till processorn när
        // kontrollsummorna läst den några gånger. Då tog en filmbild 73 ms.
        js_sys::Reflect::set(&val, &"willReadFrequently".into(), &false.into())?;
        // Inte "desynchronized": då visas duken förbi webbläsarens vanliga väg,
        // och ändringar i bara en del av den är inte säkra att synas.
        let ctx =
            canvas.get_context_with_context_options("2d", &val)?.ok_or("ingen 2d-yta")?.unchecked_into();
        let film_ctx = film.get_context("2d")?.ok_or("inget filmlager")?.unchecked_into();
        film.set_hidden(true);
        let a = Rc::new(App {
            canvas: canvas.clone(),
            ctx,
            film,
            film_ctx,
            beratta,
            ws: Default::default(),
            fjarr: Default::default(),
            avkodare: Default::default(),
            avkodarfel: Cell::new(0),
            vantar_nyckel: Cell::new(true),
            vantar_forsta: Cell::new(true),
            rutor: rutor::Rutor::ny(stort),
            stort,
            prov: Default::default(),
            pa_vag: Default::default(),
            tryckt: Cell::new(None),
            bilder: Cell::new(0),
            byte: Cell::new(0.0),
            senast_hord: Cell::new(0.0),
            pong_ms: Cell::new(0.0),
            onskad: Cell::new((0, 0, 100)),
            mus: Cell::new(None),
            rulla: Cell::new((0.0, 0.0)),
            nere: Default::default(),
            fingrar: Default::default(),
            ljud: Default::default(),
            pekare: Default::default(),
        });
        let w = window().unwrap();
        for ner in [true, false] {
            let b = a.clone();
            lyssna(&w, if ner { "keydown" } else { "keyup" }, move |e: KeyboardEvent| b.vid_tangent(&e, ner));
        }
        for typ in ["pointerdown", "pointerup", "pointermove", "pointercancel"] {
            let b = a.clone();
            lyssna(&canvas, typ, move |e: PointerEvent| b.pekare(typ, &e));
        }
        let b = a.clone();
        lyssna(&canvas, "wheel", move |e: WheelEvent| b.hjul(&e));
        let b = a.clone();
        lyssna(&canvas, "contextrestored", move |_: Event| b.rutor.mala_om(&b));
        let b = a.clone();
        lyssna(&w.document().unwrap(), "visibilitychange", move |_: Event| {
            if !window().unwrap().document().unwrap().hidden() {
                b.rutor.kontrollera(&b);
            }
        });
        lyssna(&canvas, "contextmenu", |e: Event| e.prevent_default());
        let b = a.clone();
        lyssna(&w, "blur", move |_: Event| b.slapp());

        // En gång per bildruta: skicka samlad mus. Slingan lever med sidan.
        let slinga = Rc::new(RefCell::new(None::<Closure<dyn FnMut()>>));
        let (b, s) = (a.clone(), slinga.clone());
        *slinga.borrow_mut() = Some(Closure::new(move || {
            b.tom_mus();
            b.rutor.visa_halv(&b);
            let _ = window()
                .unwrap()
                .request_animation_frame(s.borrow().as_ref().unwrap().as_ref().unchecked_ref());
        }));
        w.request_animation_frame(slinga.borrow().as_ref().unwrap().as_ref().unchecked_ref())?;
        Ok(Skarm(a))
    }

    pub fn anslut(&self, url: &str, bredd: u16, hojd: u16, skala100: u16) -> Result<(), JsValue> {
        self.oppna(url, (bredd, hojd, skala100), None)
    }

    /// Till en dator med Tunnelo Värd. Lösenordet används här och skickas aldrig.
    /// Händelserna: "signera" (svara med `enhet`, två gånger), "vantar", "nekad",
    /// "valkommen" (rättigheter och namn), "fjarrfel" (`Losen`, `Version`, `Trasigt`).
    pub fn anslut_fjarr(&self, url: &str, id: &str, kod: bool, hemlighet: &str) -> Result<(), JsValue> {
        self.oppna(url, (0, 0, 100), Some(fjarr::Fjarr::ny(id, kod, hemlighet)))
    }
    /// Det som enhetens nyckel ska signera (ECDSA P-256, SHA-256).
    pub fn att_signera(&self) -> Vec<u8> {
        self.0.fjarr.borrow().as_ref().map_or(vec![], |f| f.att_signera())
    }
    pub fn enhet(&self, nyckel: Vec<u8>, signatur: Vec<u8>, namn: &str) {
        let m = self.0.fjarr.borrow_mut().as_mut().map_or(vec![], |f| f.enhet(&nyckel, &signatur, namn));
        m.iter().for_each(|m| self.0.skicka_ra(m));
    }

    fn oppna(&self, url: &str, onskad: (u16, u16, u16), fjarr: Option<fjarr::Fjarr>) -> Result<(), JsValue> {
        self.0.koppla_ner();
        self.0.vantar_nyckel.set(true);
        self.0.vantar_forsta.set(true);
        self.0.onskad.set(onskad);
        let egen = fjarr.is_none();
        *self.0.fjarr.borrow_mut() = fjarr;
        self.0.senast_hord.set(nu());
        let ws = WebSocket::new(url)?;
        ws.set_binary_type(BinaryType::Arraybuffer);
        let a = self.0.clone();
        let oppen = Closure::<dyn FnMut(MessageEvent)>::new(move |_| {
            // En annan dator börjar med ett slumptal.
            if egen {
                a.borja();
            }
        });
        let a = self.0.clone();
        let medd = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            if let Ok(b) = e.data().dyn_into::<js_sys::ArrayBuffer>() {
                a.ta_ram(&js_sys::Uint8Array::new(&b).to_vec());
            } else if let Some(t) = e.data().as_string() {
                a.beratta("fel", &t);
            }
        });
        let a = self.0.clone();
        let stangd = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let varfor = js_sys::Reflect::get(&e, &"reason".into())
                .ok()
                .and_then(|r| r.as_string())
                .unwrap_or_default();
            a.beratta("bruten", &varfor);
        });
        ws.set_onopen(Some(oppen.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(medd.as_ref().unchecked_ref()));
        ws.set_onclose(Some(stangd.as_ref().unchecked_ref()));
        *self.0.ws.borrow_mut() = Some((ws, vec![oppen, medd, stangd]));
        Ok(())
    }

    pub fn koppla_ner(&self) {
        self.0.koppla_ner();
    }

    pub fn storlek(&self, bredd: u16, hojd: u16, skala100: u16) {
        if self.0.onskad.replace((bredd, hojd, skala100)) != (bredd, hojd, skala100) {
            self.0.skicka(FranKlient::Storlek { bredd, hojd, skala100 });
        }
    }

    /// Trycker en kombination, till exempel `["AltLeft", "Tab"]`.
    pub fn kombination(&self, koder: Vec<String>) {
        let k: Vec<u16> = koder.iter().filter_map(|k| tangenter::evdev(k)).collect();
        for &kod in &k {
            self.0.skicka(FranKlient::Tangent { kod, ner: true });
        }
        for &kod in k.iter().rev() {
            self.0.skicka(FranKlient::Tangent { kod, ner: false });
        }
    }
    pub fn text(&self, t: String) {
        self.0.skicka(FranKlient::Text(t));
    }
    pub fn urklipp(&self, t: String) {
        self.0.skicka(FranKlient::Urklipp(t));
    }
    /// 0 auto, 1 skarp, 2 snabb, 3 snål, 4 grå. Skickas efter varje anslutning.
    pub fn bildlage(&self, val: u8) {
        if let Some(v) = Val::fran(val) {
            self.0.skicka(FranKlient::Bildlage(v));
        }
    }
    pub fn slapp(&self) {
        self.0.slapp();
    }
    pub fn paus(&self, p: bool) {
        self.0.skicka(FranKlient::Paus(p));
    }
    /// Måste anropas från ett klick, annars håller webbläsaren ljudet tyst.
    pub fn ljud(&self, pa: bool) -> Result<(), JsValue> {
        *self.0.ljud.borrow_mut() = if pa { Some(ljud::Ljud::ny()?) } else { None };
        self.0.skicka(FranKlient::Ljud(pa));
        Ok(())
    }

    /// Ett paket från mikrofonen, se `protokoll::mik`. Är linan full hoppas det
    /// över: sent ljud är sämre än inget.
    pub fn mikrofon(&self, typ: u8, data: Vec<u8>) {
        let full = self.0.ws.borrow().as_ref().is_some_and(|w| w.0.buffered_amount() > 32_000);
        if !full || typ == protokoll::mik::AV {
            self.0.skicka(FranKlient::Mikrofon(typ, data));
        }
    }

    /// Anropas när canvasens storlek på sidan ändrats.
    pub fn passa_pekare(&self) {
        self.0.visa_pekare();
    }

    /// Pulsen, en gång i sekunden från sidan. Returnerar
    /// `[bilder, kilobyte, svarstid ms, tystnad ms]` sedan förra anropet.
    pub fn puls(&self) -> Vec<f64> {
        self.0.skicka(FranKlient::Ping(nu() as u32));
        let mut prov = self.0.prov.take();
        if !prov.is_empty() {
            let c = &self.0.canvas;
            let bredd = c.get_bounding_client_rect().width() * window().unwrap().device_pixel_ratio();
            prov.push((matt::VISAS, (bredd / c.width().max(1) as f64 * 1000.0).round() as u16));
            self.0.skicka(FranKlient::Matt(prov));
        }
        vec![
            self.0.bilder.take() as f64,
            self.0.byte.take() / 1000.0,
            self.0.pong_ms.get(),
            nu() - self.0.senast_hord.get(),
        ]
    }
}
