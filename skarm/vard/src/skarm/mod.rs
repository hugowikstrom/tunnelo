//! Skärmen på en vanlig dator: fångas till minnet och kodas i processorn.

mod h264;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
use linux as plattform;

use crate::Fel;
use karna::session::{self, Dator};
use karna::strom::{Kalla, Strom};
use protokoll::TillKlient;
use sakerhet::enhet::ratt;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Den vid datorn vill inte visa skärmen. Då ska den inte fångas igen av sig
/// själv, till skillnad från efter andra fel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slut {
    /// Slutade dela med skrivbordets egen knapp.
    Stoppad,
    /// Nekade, eller svarade inte på, frågan om att dela.
    Nekad,
}
impl std::fmt::Display for Slut {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Slut::Stoppad => "delningen stoppades vid datorn",
            Slut::Nekad => "skrivbordets fråga om att dela skärmen fick inget ja",
        })
    }
}
impl std::error::Error for Slut {}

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
    /// Hur många som vill se skärmen. Den fångas bara medan någon gör det.
    tittar: Arc<(Mutex<usize>, Condvar)>,
    vid_slut: Arc<Mutex<Option<Box<dyn Fn(Slut) + Send>>>>,
}

/// Skärmen fångas så länge den här finns.
struct Tittar(Arc<(Mutex<usize>, Condvar)>);
impl Tittar {
    fn ny(t: &Arc<(Mutex<usize>, Condvar)>) -> Self {
        *t.0.lock().unwrap() += 1;
        t.1.notify_all();
        Tittar(t.clone())
    }
}
impl Drop for Tittar {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap() -= 1;
        self.0 .1.notify_all();
    }
}
/// Så länge fångas skärmen efter att den siste gått, ifall det bara var ett avbrott.
const KVAR: Duration = Duration::from_secs(15);

impl Skarm {
    pub fn ny() -> Self {
        let s = Strom::ny();
        let t = s.clone();
        let sk = Skarm {
            urklipp: crate::urklipp::Urklipp::ny(move |u| t.skicka(TillKlient::Urklipp(u))),
            s,
            pekare: Arc::default(),
            tittar: Arc::default(),
            vid_slut: Arc::default(),
        };
        let t = sk.clone();
        std::thread::Builder::new()
            .name("fangst".into())
            .spawn(move || {
                let mut paus = 500;
                loop {
                    let vanta = |medan: fn(&mut usize) -> bool| {
                        drop(t.tittar.1.wait_while(t.tittar.0.lock().unwrap(), medan).unwrap())
                    };
                    vanta(|n| *n == 0);
                    let borjan = Instant::now();
                    if let Err(e) = t.fanga::<plattform::Fanga>() {
                        eprintln!("skärmen: {e}");
                        if let Some(s) = e.downcast_ref::<Slut>() {
                            if let Some(f) = &*t.vid_slut.lock().unwrap() {
                                f(*s);
                            }
                            // Fråga eller fånga inte igen förrän alla gått och någon ny kommer.
                            vanta(|n| *n > 0);
                        }
                    }
                    paus =
                        if borjan.elapsed() > Duration::from_secs(20) { 500 } else { (paus * 2).min(30_000) };
                    std::thread::sleep(Duration::from_millis(paus));
                }
            })
            .unwrap();
        sk
    }
    /// Anropas när någon vid datorn slutar dela genom skrivbordet.
    pub fn vid_slut(&self, f: impl Fn(Slut) + Send + 'static) {
        *self.vid_slut.lock().unwrap() = Some(Box::new(f));
    }

    /// På Wayland frågar skrivbordet en gång om skärmen får delas. Det måste ske
    /// medan någon sitter där, alltså när obevakad åtkomst slås på.
    pub fn be_om_lov(&self) {
        if plattform::far_visas() {
            return;
        }
        let t = Tittar::ny(&self.tittar);
        std::thread::spawn(move || {
            for _ in 0..120 {
                std::thread::sleep(Duration::from_secs(1));
                if plattform::far_visas() {
                    break;
                }
            }
            drop(t);
        });
    }

    /// Fångar tills skärmen byter storlek eller försvinner, eller ingen tittar.
    fn fanga<F: Fangst>(&self) -> Result<(), Fel> {
        let mut f = F::ny()?;
        // Jämna tal för videon. En udda sista rad eller kolumn får stå utanför.
        let (b, h) = (f.matt().0.min(4096) & !1, f.matt().1.min(4096) & !1);
        let (_, slakt) = self.s.riv();
        let (till, vill) = channel();
        let kbit = Arc::new(Mutex::new(5000));
        let (video, bilder) = channel::<(Vec<u8>, bool)>();
        let (s, k) = (self.s.clone(), kbit.clone());
        std::thread::Builder::new()
            .name("h264".into())
            .spawn(move || h264::kor(s, slakt, (b, h), k, bilder))?;
        self.s.satt_kalla(Arc::new(Program { matt: (b as u16, h as u16), till, kbit }));
        self.s.ny_bild(slakt);
        let r = self.slinga(&mut f, slakt, (b, h), &vill, &video);
        self.s.riv();
        r
    }

    fn slinga(
        &self,
        f: &mut impl Fangst,
        slakt: u32,
        (b, h): (usize, usize),
        vill: &Receiver<Vill>,
        video: &Sender<(Vec<u8>, bool)>,
    ) -> Result<(), Fel> {
        let mut sist = Instant::now();
        let mut sedd = Instant::now();
        loop {
            if *self.tittar.0.lock().unwrap() > 0 {
                sedd = Instant::now();
            } else if sedd.elapsed() > KVAR {
                return Ok(());
            }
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

    pub fn betjana(
        &self,
        id: u64,
        ratter: u8,
        stopp: Arc<AtomicBool>,
        ut: Sender<Vec<u8>>,
        las: impl FnMut() -> Option<Vec<u8>>,
    ) -> Result<(), Fel> {
        let _tittar = Tittar::ny(&self.tittar);
        let mut d = Vakt { d: plattform::Styr::ny(stopp.clone())?, ratter, stopp, sk: self.clone() };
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

/// Långa texter går via urklippet i stället.
const MAX_TEXT: usize = 4096;

/// Släpper bara igenom det klienten har rätt till.
struct Vakt {
    d: Box<dyn Dator>,
    ratter: u8,
    /// Någon tryckte Avbryt. Inget mer får nå datorn.
    stopp: Arc<AtomicBool>,
    sk: Skarm,
}
impl Vakt {
    fn far(&self, r: u8) -> bool {
        self.ratter & r != 0 && !self.stopp.load(Relaxed)
    }
}
impl Dator for Vakt {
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
        // Text skrivs tecken för tecken och tar tid: titta efter Avbryt ofta.
        let t: Vec<char> = t.chars().take(MAX_TEXT).collect();
        for bit in t.chunks(16) {
            if !self.far(ratt::STYRA) {
                return;
            }
            self.d.text(&bit.iter().collect::<String>());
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
impl Drop for Vakt {
    fn drop(&mut self) {
        self.sk.urklipp.lyssna(false);
    }
}
