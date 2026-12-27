//! Skärmen på en vanlig dator: fångas till minnet och kodas i processorn.

mod h264;
#[cfg(target_os = "linux")]
pub mod x11;
#[cfg(target_os = "linux")]
use x11 as plattform;

use crate::Fel;
use karna::session::{self, Dator};
use karna::strom::{Kalla, Strom};
use protokoll::TillKlient;
use sakerhet::enhet::ratt;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Vad varje plattform måste kunna. Bor i en egen tråd.
pub trait Fangst: Sized {
    fn ny() -> Result<Self, Fel>;
    fn matt(&self) -> (usize, usize);
    /// Har skärmen ändrats sedan sist? `Err` när den bytt storlek eller försvunnit.
    fn andrad(&mut self) -> Result<bool, Fel>;
    /// Skärmen som R G B x. Returnerar byte per rad.
    fn hamta(&mut self) -> Result<(&[u8], usize), Fel>;
    /// Muspekarens form, om den bytts.
    fn pekare(&mut self) -> Option<Pekarform>;
}
pub struct Pekarform {
    pub b: usize,
    pub h: usize,
    /// Träffpunkten.
    pub x: u16,
    pub y: u16,
    /// R G B A, inte förmultiplicerat.
    pub px: Vec<u8>,
}

enum Vill {
    Las,
    Koda(bool),
}

struct Program {
    matt: (u16, u16),
    till: Sender<Vill>,
    kbit: Arc<Mutex<u32>>,
}
impl Kalla for Program {
    fn matt(&self) -> (u16, u16) {
        self.matt
    }
    fn las(&self) -> bool {
        self.till.send(Vill::Las).is_ok()
    }
    fn koda(&self, nyckel: bool) {
        let _ = self.till.send(Vill::Koda(nyckel));
    }
    fn bithastighet(&self, kbit: u32) {
        *self.kbit.lock().unwrap() = kbit;
    }
}

#[derive(Clone)]
pub struct Skarm {
    s: Strom,
    /// Skickas igen till varje ny klient.
    pekare: Arc<Mutex<Option<TillKlient>>>,
    urklipp: crate::urklipp::Urklipp,
}

impl Skarm {
    pub fn ny() -> Self {
        let s = Strom::ny();
        let t = s.clone();
        let sk = Skarm { urklipp: crate::urklipp::Urklipp::ny(move |u| t.skicka(TillKlient::Urklipp(u))), s, pekare: Arc::default() };
        let t = sk.clone();
        std::thread::Builder::new().name("fangst".into()).spawn(move || loop {
            if let Err(e) = t.fanga::<plattform::Fanga>() {
                eprintln!("skärmen: {e}");
            }
            std::thread::sleep(Duration::from_millis(500));
        }).unwrap();
        sk
    }

    /// Fångar tills skärmen byter storlek eller försvinner.
    fn fanga<F: Fangst>(&self) -> Result<(), Fel> {
        let mut f = F::ny()?;
        // Jämna tal för videon. En udda sista rad eller kolumn får stå utanför.
        let (b, h) = (f.matt().0.min(4096) & !1, f.matt().1.min(4096) & !1);
        let (_, slakt) = self.s.riv();
        let (till, vill) = channel();
        let kbit = Arc::new(Mutex::new(5000));
        let (video, bilder) = channel::<(Vec<u8>, bool)>();
        let (s, k) = (self.s.clone(), kbit.clone());
        std::thread::Builder::new().name("h264".into()).spawn(move || h264::kor(s, slakt, (b, h), k, bilder))?;
        self.s.satt_kalla(Arc::new(Program { matt: (b as u16, h as u16), till, kbit }));
        self.s.ny_bild(slakt);
        let r = self.slinga(&mut f, slakt, (b, h), &vill, &video);
        self.s.riv();
        r
    }

    fn slinga(&self, f: &mut impl Fangst, slakt: u32, (b, h): (usize, usize), vill: &Receiver<Vill>, video: &Sender<(Vec<u8>, bool)>) -> Result<(), Fel> {
        let mut sist = Instant::now();
        loop {
            match vill.recv_timeout(Duration::from_millis(4)) {
                Ok(Vill::Las) => {
                    let (px, steg) = f.hamta()?;
                    self.s.ram_klar(slakt, b, h, steg, px);
                }
                Ok(Vill::Koda(nyckel)) => {
                    let (px, steg) = f.hamta()?;
                    let mut ut = Vec::with_capacity(b * h * 4);
                    px.chunks(steg).take(h).for_each(|r| ut.extend_from_slice(&r[..b * 4]));
                    video.send((ut, nyckel))?;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(e) => return Err(e.into()),
            }
            // Oftare än 60 gånger i sekunden är bortkastat.
            if sist.elapsed() < Duration::from_millis(15) {
                continue;
            }
            sist = Instant::now();
            if f.andrad()? {
                self.s.ny_bild(slakt);
            }
            if let Some(p) = f.pekare() {
                let m = TillKlient::Pekare { x: p.x, y: p.y, png: png(&p)? };
                *self.pekare.lock().unwrap() = Some(m.clone());
                self.s.skicka(m);
            }
        }
    }

    pub fn betjana(&self, id: u64, ratter: u8, ut: Sender<Vec<u8>>, las: impl FnMut() -> Option<Vec<u8>>) -> Result<(), Fel> {
        let mut d = Vakt { d: plattform::Styr::ny()?, ratter, sk: self.clone() };
        session::betjana(id, &self.s, &mut d, ut, las)
    }
}

fn png(p: &Pekarform) -> Result<Vec<u8>, Fel> {
    let mut ut = vec![];
    let mut k = png::Encoder::new(&mut ut, p.b as u32, p.h as u32);
    k.set_color(png::ColorType::Rgba);
    k.set_depth(png::BitDepth::Eight);
    k.write_header()?.write_image_data(&p.px)?;
    Ok(ut)
}

/// Släpper bara igenom det klienten har rätt till.
struct Vakt<D: Dator> {
    d: D,
    ratter: u8,
    sk: Skarm,
}
impl<D: Dator> Vakt<D> {
    fn far(&self, r: u8) -> bool {
        self.ratter & r != 0
    }
}
impl<D: Dator> Dator for Vakt<D> {
    fn ansluten(&mut self) {
        if let Some(p) = self.sk.pekare.lock().unwrap().clone() {
            self.sk.s.skicka(p);
        }
        self.sk.urklipp.lyssna(self.far(ratt::URKLIPP));
    }
    fn tangent(&mut self, kod: u16, ner: bool) {
        if self.far(ratt::STYRA) {
            self.d.tangent(kod, ner);
        }
    }
    fn text(&mut self, t: &str) {
        if self.far(ratt::STYRA) {
            self.d.text(t);
        }
    }
    fn mus(&mut self, x: u16, y: u16) {
        if self.far(ratt::STYRA) {
            self.d.mus(x, y);
        }
    }
    fn knapp(&mut self, knapp: u8, ner: bool) {
        if self.far(ratt::STYRA) {
            self.d.knapp(knapp, ner);
        }
    }
    fn rulla(&mut self, dx: f32, dy: f32) {
        if self.far(ratt::STYRA) {
            self.d.rulla(dx, dy);
        }
    }
    fn slapp_allt(&mut self) {
        self.d.slapp_allt();
    }
    fn urklipp(&mut self, t: String) {
        if self.far(ratt::URKLIPP) {
            self.sk.urklipp.satt(t);
        }
    }
}
impl<D: Dator> Drop for Vakt<D> {
    fn drop(&mut self) {
        self.sk.urklipp.lyssna(false);
    }
}
