//! tunnelo-skarm: visar GNOME-skrivbordet för Tunnelo.
//!
//! Lyssnar på en unix-socket som bara ägaren når. Inloggning, behörighet och
//! kryptering sköts av Tunnelo och Caddy. Den som kan öppna socketen styr
//! skrivbordet, och är redan samma användare.

mod bildlage;
mod farg;
mod flode;
mod ljud;
mod mik;
mod mutter;
mod pekare;
mod rutor;
mod statistik;
mod tecken;
mod strom;

use mutter::{Fel, Mutter};
use protokoll::{FranKlient, TillKlient, MAX_FRAN_KLIENT, VERSION};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use strom::{Klient, Strom};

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
    if let Err(e) = s.storlek(m, bredd, hojd) {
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

fn betjana(mut las: UnixStream, id: u64, s: Strom, m: Mutter, nod: mik::Nod) -> Result<(), Fel> {
    let mut skriv = las.try_clone()?;
    let (ut, ko) = mpsc::channel::<Vec<u8>>();
    let forsta = las_ram(&mut las).and_then(|b| FranKlient::avkoda(&b));
    let Some(FranKlient::Start { version, bredd, hojd, skala100, minne, stort }) = forsta else {
        return Err("första meddelandet var inte Start".into());
    };
    std::thread::spawn(move || {
        for b in ko {
            if skriv.write_all(&(b.len() as u32).to_le_bytes()).and_then(|_| skriv.write_all(&b)).is_err() {
                break;
            }
        }
        let _ = skriv.shutdown(std::net::Shutdown::Both);
    });
    if version != VERSION {
        ut.send(TillKlient::Hejda("Tunnelo har uppdaterats. Ladda om sidan.".into()).koda())?;
        return Ok(());
    }
    m.slapp_allt();
    let mut skala = anpassa(&s, &m, bredd, hojd, skala100);
    s.anslut(Klient { id, ut, paus: false, stort }, minne);
    let mut pek = pekare(&s, &m);
    let mut ljud = None;
    let mut mikrofon: Option<mik::Mik> = None;
    while let Some(b) = las_ram(&mut las) {
        // Någon annan har tagit över: sluta styra.
        if !s.ar_aktiv(id) {
            break;
        }
        match FranKlient::avkoda(&b) {
            Some(FranKlient::Storlek { bredd, hojd, skala100 }) => {
                m.slapp_allt();
                // Pekarströmmen är bunden till skärmen som den såg ut.
                drop(pek.take());
                skala = anpassa(&s, &m, bredd, hojd, skala100);
                pek = pekare(&s, &m);
            }
            Some(FranKlient::Kvitto(n, ms)) => s.kvitto(n, ms),
            Some(FranKlient::Matt(v)) => s.matt(&v),
            Some(FranKlient::Tangent { kod, ner }) => m.tangent(kod, ner),
            // Klienten räknar i bildpunkter, Mutter i skalade punkter.
            Some(FranKlient::Mus { x, y }) => m.mus(x as f64 / skala, y as f64 / skala),
            Some(FranKlient::Knapp { knapp, ner }) => m.knapp(knapp, ner),
            Some(FranKlient::Rulla { dx, dy }) => m.rulla(dx as f64, dy as f64),
            Some(FranKlient::SlappAllt) => m.slapp_allt(),
            Some(FranKlient::Text(t)) => m.text(&t),
            Some(FranKlient::Urklipp(t)) => m.satt_urklipp(t),
            Some(FranKlient::Ping(t)) => s.skicka(TillKlient::Pong(t)),
            Some(FranKlient::RutKvitto(ms)) => s.rut_kvitto(ms),
            Some(FranKlient::GlomRutor) => s.glom_rutor(),
            Some(FranKlient::Bildlage(v)) => s.bildlage(v),
            Some(FranKlient::NyckelbildTack) => s.nyckelbild(),
            Some(FranKlient::Paus(p)) => s.paus(p),
            Some(FranKlient::Ljud(true)) => {
                ljud = ljud::Ljud::starta(s.clone()).inspect_err(|e| eprintln!("ljud: {e}")).ok()
            }
            Some(FranKlient::Ljud(false)) => ljud = None,
            Some(FranKlient::Mikrofon(protokoll::mik::AV, _)) => mikrofon = None,
            Some(FranKlient::Mikrofon(typ, d)) => {
                if mikrofon.is_none() {
                    mikrofon = mik::Mik::starta(nod.clone()).inspect_err(|e| eprintln!("mikrofon: {e}")).ok();
                }
                match &mut mikrofon {
                    Some(k) if typ == protokoll::mik::OPUS => k.opus(d),
                    Some(k) => k.ra(&d),
                    None => {}
                }
            }
            Some(FranKlient::Start { .. }) | None => return Err("oväntat meddelande".into()),
        }
    }
    drop((ljud, mikrofon, pek));
    Ok(())
}

fn main() -> Result<(), Fel> {
    gstreamer::init()?;
    let s = Strom::ny();
    let slinga = glib::MainLoop::new(None, false);
    let t = s.clone();
    std::thread::spawn(move || {
        let kor = || -> Result<(), Fel> {
            let katalog = std::env::var("XDG_RUNTIME_DIR")?;
            let bana = std::env::var("TUNNELO_SKARM_SOCKET").unwrap_or(format!("{katalog}/tunnelo-skarm.sock"));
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
                    if let Err(e) = betjana(c, id, s.clone(), m.clone(), nod) {
                        eprintln!("klient {id}: {e}");
                    }
                    if s.lamna(id) {
                        m.slapp_allt();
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
