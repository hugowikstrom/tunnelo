//! tunnelo-skarm: visar GNOME-skrivbordet för Tunnelo.
//!
//! Lyssnar på en unix-socket som bara ägaren når. Inloggning, behörighet och
//! kryptering sköts av Tunnelo och Caddy. Den som kan öppna socketen styr
//! skrivbordet, och är redan samma användare.

mod ljud;
mod mik;
mod mutter;
mod pekare;
mod ror;

use karna::session::{self, Dator};
use karna::strom::Strom;
use mutter::{Fel, Mutter};
use protokoll::{TillKlient, MAX_FRAN_KLIENT};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;

fn las_ram(s: &mut UnixStream) -> Option<Vec<u8>> {
    let mut l = [0; 4];
    s.read_exact(&mut l).ok()?;
    let n = u32::from_le_bytes(l) as usize;
    if n > MAX_FRAN_KLIENT {
        return None;
    }
    let mut b = vec![0; n];
    s.read_exact(&mut b).ok()?;
    Some(b)
}

/// Ändrar storlek och skala. Returnerar skalan som gäller efteråt.
fn anpassa(s: &Strom, m: &Mutter, bredd: u16, hojd: u16, skala100: u16) -> f64 {
    if let Err(e) = ror::storlek(s, m, bredd, hojd) {
        eprintln!("storlek: {e}");
        std::process::exit(1);
    }
    // Skärmen dyker upp först när PipeWire förhandlat klart.
    let onskad = (skala100 as f64 / 100.0).clamp(1.0, 4.0);
    for _ in 0..40 {
        match m.skala(onskad) {
            Ok(v) => return v,
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
    eprintln!("kunde inte sätta skalan");
    1.0
}

fn pekare(s: &Strom, m: &Mutter) -> Option<pekare::Pekare> {
    let t = s.clone();
    let p = pekare::Pekare::starta(m, move |p| t.skicka(p)).inspect_err(|e| eprintln!("pekare: {e}")).ok()?;
    s.satt_omritare(Box::new(p.omritare()));
    Some(p)
}

/// GNOME-skrivbordet, för `karna`.
struct Skrivbord {
    s: Strom,
    m: Mutter,
    nod: mik::Nod,
    skala: f64,
    ansluten: bool,
    pek: Option<pekare::Pekare>,
    ljud: Option<ljud::Ljud>,
    mikrofon: Option<mik::Mik>,
}

impl Dator for Skrivbord {
    fn storlek(&mut self, bredd: u16, hojd: u16, skala100: u16) {
        // Pekarströmmen är bunden till skärmen som den såg ut.
        drop(self.pek.take());
        self.skala = anpassa(&self.s, &self.m, bredd, hojd, skala100);
        if self.ansluten {
            self.pek = pekare(&self.s, &self.m);
        }
    }
    /// Först nu: pekarens första form ska nå klienten.
    fn ansluten(&mut self) {
        self.ansluten = true;
        self.pek = pekare(&self.s, &self.m);
    }
    fn tangent(&mut self, kod: u16, ner: bool) {
        self.m.tangent(kod, ner);
    }
    fn text(&mut self, t: &str) {
        self.m.text(t);
    }
    /// Klienten räknar i bildpunkter, Mutter i skalade punkter.
    fn mus(&mut self, x: u16, y: u16) {
        self.m.mus(x as f64 / self.skala, y as f64 / self.skala);
    }
    fn knapp(&mut self, knapp: u8, ner: bool) {
        self.m.knapp(knapp, ner);
    }
    fn rulla(&mut self, dx: f32, dy: f32) {
        self.m.rulla(dx as f64, dy as f64);
    }
    fn slapp_allt(&mut self) {
        self.m.slapp_allt();
    }
    fn urklipp(&mut self, t: String) {
        self.m.satt_urklipp(t);
    }
    fn ljud(&mut self, pa: bool) {
        self.ljud = None;
        if pa {
            self.ljud = ljud::Ljud::starta(self.s.clone()).inspect_err(|e| eprintln!("ljud: {e}")).ok();
        }
    }
    fn mikrofon(&mut self, typ: u8, d: Vec<u8>) {
        if typ == protokoll::mik::AV {
            self.mikrofon = None;
            return;
        }
        if self.mikrofon.is_none() {
            self.mikrofon =
                mik::Mik::starta(self.nod.clone()).inspect_err(|e| eprintln!("mikrofon: {e}")).ok();
        }
        match &mut self.mikrofon {
            Some(k) if typ == protokoll::mik::OPUS => k.opus(d),
            Some(k) => k.ra(&d),
            None => {}
        }
    }
}

/// Returnerar om klienten kom så långt som till att se skrivbordet.
fn betjana(mut las: UnixStream, id: u64, s: Strom, m: Mutter, nod: mik::Nod) -> Result<bool, Fel> {
    let mut skriv = las.try_clone()?;
    let (ut, ko) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        for b in ko {
            if skriv.write_all(&(b.len() as u32).to_le_bytes()).and_then(|_| skriv.write_all(&b)).is_err() {
                break;
            }
        }
        let _ = skriv.shutdown(std::net::Shutdown::Both);
    });
    let mut d = Skrivbord {
        s: s.clone(),
        m,
        nod,
        skala: 1.0,
        ansluten: false,
        pek: None,
        ljud: None,
        mikrofon: None,
    };
    session::betjana(id, &s, &mut d, ut, || las_ram(&mut las))?;
    Ok(d.ansluten)
}

fn main() -> Result<(), Fel> {
    gstreamer::init()?;
    let s = Strom::ny();
    let slinga = glib::MainLoop::new(None, false);
    let t = s.clone();
    std::thread::spawn(move || {
        let kor = || -> Result<(), Fel> {
            let katalog = std::env::var("XDG_RUNTIME_DIR")?;
            let bana =
                std::env::var("TUNNELO_SKARM_SOCKET").unwrap_or(format!("{katalog}/tunnelo-skarm.sock"));
            // Kör redan en agent ska den få vara i fred. Före GNOME: annars dyker en extra skärm upp där.
            if UnixStream::connect(&bana).is_ok() {
                return Err(format!("en annan agent lyssnar redan på {bana}").into());
            }
            let u = t.clone();
            let m = Mutter::anslut(move |text| u.skicka(TillKlient::Urklipp(text)))?;
            // Skärmen finns även utan klient, så att program har någonstans
            // att vara och ligger kvar mellan besöken.
            anpassa(&t, &m, 1920, 1080, 100);
            let _ = std::fs::remove_file(&bana);
            let l = UnixListener::bind(&bana)?;
            std::fs::set_permissions(&bana, std::fs::Permissions::from_mode(0o600))?;
            eprintln!("redo på {bana}");
            let nod = mik::Nod::starta();
            for (id, c) in l.incoming().enumerate() {
                let (c, s, m, nod) = (c?, t.clone(), m.clone(), nod.clone());
                std::thread::spawn(move || {
                    let id = id as u64;
                    let fore = s.lage().0;
                    let start = std::time::Instant::now();
                    match betjana(c, id, s.clone(), m, nod) {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(e) => eprintln!("klient {id}: {e}"),
                    }
                    let (r, kbit, rtt) = s.lage();
                    eprintln!(
                        "klient {id} klar efter {} s: {} skarpa bilder, {} filmbilder, rutor {} kB, film {} kB, {kbit} kbit/s, kvitto {} ms",
                        start.elapsed().as_secs(), r.skarpa - fore.skarpa, r.bilder - fore.bilder, (r.still - fore.still) / 1000, (r.byte - fore.byte) / 1000, rtt.as_millis()
                    );
                });
            }
            Ok(())
        };
        if let Err(e) = kor() {
            eprintln!("avslutar: {e}");
        }
        std::process::exit(1);
    });
    slinga.run();
    Ok(())
}
