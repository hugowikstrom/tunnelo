//! Mutters D-Bus-gränssnitt för skärmfångst och inmatning.
//!
//! Gränssnitten är interna för GNOME och lovar ingen kompatibilitet, därför
//! samlas allt som rör dem här. gnome-remote-desktop använder samma.

use gio::prelude::*;
use glib::{Variant, VariantDict};
use protokoll::tangenter;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::{mpsc, Arc, Mutex};

const RD: &str = "org.gnome.Mutter.RemoteDesktop";
const RDS: &str = "org.gnome.Mutter.RemoteDesktop.Session";
const SC: &str = "org.gnome.Mutter.ScreenCast";
const DC: &str = "org.gnome.Mutter.DisplayConfig";
const TEXTTYPER: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const ANDRUM: std::time::Duration = std::time::Duration::from_millis(20);
const MAX_URKLIPP: u64 = 1024 * 1024;

pub type Fel = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub struct Mutter {
    c: gio::DBusConnection,
    rd: String,
    strom: String,
    pub nod: u32,
    nere: Arc<Mutex<Nere>>,
    urklipp: Arc<Mutex<String>>,
}

#[derive(Default)]
struct Nere {
    tangenter: BTreeSet<u16>,
    knappar: BTreeSet<u8>,
}

fn ring(
    c: &gio::DBusConnection,
    till: &str,
    vag: &str,
    gr: &str,
    m: &str,
    a: Option<Variant>,
) -> Result<Variant, glib::Error> {
    c.call_sync(
        Some(till),
        vag,
        gr,
        m,
        a.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    )
}
fn uppslag(par: &[(&str, Variant)]) -> Variant {
    let d = VariantDict::new(None);
    for (k, v) in par {
        d.insert_value(k, v);
    }
    d.end()
}
/// Skrivbordets tangentbordslayout, till exempel "se".
fn layout() -> Option<String> {
    let schema = "org.gnome.desktop.input-sources";
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?; // saknas det avbryter GIO processen
    let kallor = gio::Settings::new(schema).value("sources").get::<Vec<(String, String)>>()?;
    kallor.into_iter().next().map(|k| k.1)
}
fn vag(v: &Variant) -> String {
    v.child_value(0).str().unwrap_or_default().to_owned()
}

impl Mutter {
    /// Öppnar en session med en virtuell skärm. Kräver att glibs huvudloop
    /// körs i standardkontexten — signalerna levereras där.
    pub fn anslut(nytt_urklipp: impl Fn(String) + Send + Sync + 'static) -> Result<Self, Fel> {
        let c = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
        let rd = vag(&ring(&c, RD, "/org/gnome/Mutter/RemoteDesktop", RD, "CreateSession", None)?);
        let id = ring(
            &c,
            RD,
            &rd,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some((RDS, "SessionId").to_variant()),
        )?
        .child_value(0)
        .as_variant()
        .ok_or("SessionId saknas")?;
        let arg = Variant::tuple_from_iter([uppslag(&[("remote-desktop-session-id", id)])]);
        let sc = vag(&ring(&c, SC, "/org/gnome/Mutter/ScreenCast", SC, "CreateSession", Some(arg))?);
        // cursor-mode 0: ingen pekare i bilden. Webbläsaren ritar den, se pekare.rs.
        let arg = Variant::tuple_from_iter([uppslag(&[("cursor-mode", 0u32.to_variant())])]);
        let strom = vag(&ring(&c, SC, &sc, &format!("{SC}.Session"), "RecordVirtual", Some(arg))?);

        let (tx, rx) = mpsc::channel();
        let flaggor = gio::DBusSignalFlags::NONE;
        // Prenumerationerna ska leva lika länge som processen.
        std::mem::forget(c.subscribe_to_signal(
            Some(SC),
            Some(&format!("{SC}.Stream")),
            Some("PipeWireStreamAdded"),
            Some(&strom),
            None,
            flaggor,
            move |s| {
                let _ = tx.send(s.parameters.child_value(0).get::<u32>());
            },
        ));
        // Stänger GNOME sessionen (utloggning, omstart av skalet) finns inget
        // att rädda. systemd startar om oss mot den nya sessionen.
        std::mem::forget(c.subscribe_to_signal(
            Some(RD),
            Some(RDS),
            Some("Closed"),
            Some(&rd),
            None,
            flaggor,
            |_| {
                eprintln!("GNOME stängde sessionen");
                std::process::exit(1);
            },
        ));
        c.set_exit_on_close(true);

        let mut m = Mutter { c, rd, strom, nod: 0, nere: Default::default(), urklipp: Default::default() };
        m.lyssna_urklipp(nytt_urklipp);
        m.rd("Start", None)?;
        m.nod = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .ok()
            .flatten()
            .ok_or("Mutter gav ingen PipeWire-nod")?;
        if let Err(e) = m.rd("EnableClipboard", Some(Variant::tuple_from_iter([uppslag(&[])]))) {
            eprintln!("urklipp av: {e}");
        }
        Ok(m)
    }

    /// Öppnar en andra ström mot den virtuella skärmen, med pekaren som
    /// metadata. Returnerar sessionen och PipeWire-noden.
    pub fn fanga_pekare(&self) -> Result<(String, u32), Fel> {
        let s = ring(&self.c, DC, "/org/gnome/Mutter/DisplayConfig", DC, "GetCurrentState", None)?;
        let kontakt: String = s
            .child_value(1)
            .try_child_value(0)
            .and_then(|m| m.child_value(0).child_value(0).get())
            .ok_or("ingen skärm")?;
        let arg = Variant::tuple_from_iter([uppslag(&[])]);
        let sc = vag(&ring(&self.c, SC, "/org/gnome/Mutter/ScreenCast", SC, "CreateSession", Some(arg))?);
        let nod = (|| -> Result<u32, Fel> {
            let arg = Variant::tuple_from_iter([
                kontakt.to_variant(),
                uppslag(&[("cursor-mode", 2u32.to_variant())]),
            ]);
            let strom = vag(&ring(&self.c, SC, &sc, &format!("{SC}.Session"), "RecordMonitor", Some(arg))?);
            let (tx, rx) = mpsc::channel();
            let _lyssnar = self.c.subscribe_to_signal(
                Some(SC),
                Some(&format!("{SC}.Stream")),
                Some("PipeWireStreamAdded"),
                Some(&strom),
                None,
                gio::DBusSignalFlags::NONE,
                move |s| {
                    let _ = tx.send(s.parameters.child_value(0).get::<u32>());
                },
            );
            ring(&self.c, SC, &sc, &format!("{SC}.Session"), "Start", None)?;
            Ok(rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .ok()
                .flatten()
                .ok_or("ingen PipeWire-nod")?)
        })();
        if nod.is_err() {
            self.stoppa_fangst(&sc);
        }
        Ok((sc, nod?))
    }
    /// Sessionen kan redan vara borta: Mutter stänger den när skärmen byter storlek.
    pub fn stoppa_fangst(&self, session: &str) {
        let _ = ring(&self.c, SC, session, &format!("{SC}.Session"), "Stop", None);
    }

    fn rd(&self, metod: &str, a: Option<Variant>) -> Result<Variant, glib::Error> {
        ring(&self.c, RD, &self.rd, RDS, metod, a)
    }
    /// Inmatning får aldrig fälla anslutningen: ett enstaka nekat anrop loggas.
    fn mata(&self, metod: &str, a: Variant) {
        if let Err(e) = self.rd(metod, Some(a)) {
            eprintln!("{metod}: {e}");
        }
    }

    pub fn tangent(&self, kod: u16, ner: bool) {
        if !tangenter::tillaten(kod) {
            return;
        }
        let mut n = self.nere.lock().unwrap();
        // Släpp av en tangent som inte är nere, eller tryck på en som redan
        // är det, betyder att ett meddelande kom dubbelt.
        let andrad = if ner { n.tangenter.insert(kod) } else { n.tangenter.remove(&kod) };
        if andrad {
            self.mata("NotifyKeyboardKeycode", (kod as u32, ner).to_variant());
        }
    }
    pub fn text(&self, t: &str) {
        let doda = !t.is_ascii() || t.contains(['~', '^', '`']);
        let doda = doda && layout().is_some_and(|l| karna::tecken::doda_tangenter(&l));
        for syms in t.chars().take(4096).map(|c| karna::tecken::keysymer(c, doda)) {
            // Ett sammansatt tecken kan gå om det som skrevs strax före.
            let ihop = karna::tecken::sammansatt(&syms) && t.chars().nth(1).is_some();
            if ihop {
                std::thread::sleep(ANDRUM);
            }
            for sym in syms {
                self.mata("NotifyKeyboardKeysym", (sym, true).to_variant());
                self.mata("NotifyKeyboardKeysym", (sym, false).to_variant());
            }
            if ihop {
                std::thread::sleep(ANDRUM);
            }
        }
    }
    pub fn mus(&self, x: f64, y: f64) {
        self.mata("NotifyPointerMotionAbsolute", (&self.strom, x, y).to_variant());
    }
    pub fn knapp(&self, knapp: u8, ner: bool) {
        // Webbläsarens numrering → evdevs BTN_*.
        let kod: i32 = match knapp {
            0 => 0x110,
            1 => 0x112,
            2 => 0x111,
            3 => 0x113,
            4 => 0x114,
            _ => return,
        };
        let mut n = self.nere.lock().unwrap();
        let andrad = if ner { n.knappar.insert(knapp) } else { n.knappar.remove(&knapp) };
        if andrad {
            self.mata("NotifyPointerButton", (kod, ner).to_variant());
        }
    }
    pub fn rulla(&self, dx: f64, dy: f64) {
        const KONTINUERLIG: u32 = 8;
        self.mata(
            "NotifyPointerAxis",
            (dx.clamp(-500., 500.), dy.clamp(-500., 500.), KONTINUERLIG).to_variant(),
        );
    }
    pub fn slapp_allt(&self) {
        let (t, k) = {
            let n = self.nere.lock().unwrap();
            (n.tangenter.clone(), n.knappar.clone())
        };
        t.into_iter().for_each(|k| self.tangent(k, false));
        k.into_iter().for_each(|k| self.knapp(k, false));
    }

    // --- Urklipp ---------------------------------------------------------

    fn lyssna_urklipp(&self, nytt: impl Fn(String) + Send + Sync + 'static) {
        let nytt = Arc::new(nytt);
        let m = self.clone();
        std::mem::forget(self.c.subscribe_to_signal(
            Some(RD),
            Some(RDS),
            Some("SelectionOwnerChanged"),
            Some(&self.rd),
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                let d = VariantDict::new(Some(&s.parameters.child_value(0)));
                if d.lookup::<bool>("session-is-owner").ok().flatten() == Some(true) {
                    return;
                }
                let Some(typer) = d.lookup_value("mime-types", None) else { return };
                // Mutter packar listan i en tupel i vissa versioner.
                let lista = typer
                    .get::<Vec<String>>()
                    .or_else(|| typer.try_child_value(0)?.get())
                    .unwrap_or_default();
                let Some(typ) = TEXTTYPER.iter().find(|t| lista.iter().any(|l| l == *t)) else { return };
                let (m, nytt) = (m.clone(), nytt.clone());
                // Läsningen väntar på programmet som äger urklippet.
                std::thread::spawn(move || match m.las_urklipp(typ) {
                    Ok(t) if !t.is_empty() => nytt(t),
                    Ok(_) => {}
                    Err(e) => eprintln!("läsa urklipp: {e}"),
                });
            },
        ));
        let m = self.clone();
        std::mem::forget(self.c.subscribe_to_signal(
            Some(RD),
            Some(RDS),
            Some("SelectionTransfer"),
            Some(&self.rd),
            None,
            gio::DBusSignalFlags::NONE,
            move |s| {
                let Some(serie) = s.parameters.child_value(1).get::<u32>() else { return };
                let m = m.clone();
                std::thread::spawn(move || {
                    let ok = m.skriv_urklipp(serie).inspect_err(|e| eprintln!("skriva urklipp: {e}")).is_ok();
                    m.mata("SelectionWriteDone", (serie, ok).to_variant());
                });
            },
        ));
    }
    fn fil(&self, metod: &str, a: Variant) -> Result<std::fs::File, Fel> {
        let (_, l) = self.c.call_with_unix_fd_list_sync(
            Some(RD),
            &self.rd,
            RDS,
            metod,
            Some(&a),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            None::<&gio::UnixFDList>,
            gio::Cancellable::NONE,
        )?;
        // Mutter lämnar en icke-blockerande ände. Vi läser i en egen tråd och
        // vill vänta. En dup via /proc hade gett samma flaggor, så de ändras.
        let fd = std::os::fd::OwnedFd::from(l.ok_or("ingen fil i svaret")?.get(0)?);
        let s = std::os::unix::net::UnixStream::from(fd);
        s.set_nonblocking(false)?;
        Ok(std::fs::File::from(std::os::fd::OwnedFd::from(s)))
    }
    fn las_urklipp(&self, typ: &str) -> Result<String, Fel> {
        let mut b = Vec::new();
        self.fil("SelectionRead", (typ,).to_variant())?.take(MAX_URKLIPP).read_to_end(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn skriv_urklipp(&self, serie: u32) -> Result<(), Fel> {
        let t = self.urklipp.lock().unwrap().clone();
        self.fil("SelectionWrite", (serie,).to_variant())?.write_all(t.as_bytes())?;
        Ok(())
    }
    pub fn satt_urklipp(&self, t: String) {
        *self.urklipp.lock().unwrap() = t;
        let typer: Vec<String> = TEXTTYPER.iter().map(|s| s.to_string()).collect();
        self.mata("SetSelection", Variant::tuple_from_iter([uppslag(&[("mime-types", typer.to_variant())])]));
    }

    // --- Skala -----------------------------------------------------------

    /// Sätter GNOME:s skala så att text blir lika stor som på klienten.
    /// Returnerar skalan som gäller.
    pub fn skala(&self, onskad: f64) -> Result<f64, Fel> {
        let bana = "/org/gnome/Mutter/DisplayConfig";
        let s = ring(&self.c, DC, bana, DC, "GetCurrentState", None)?;
        let serie: u32 = s.child_value(0).get().ok_or("serie")?;
        let skarmar = s.child_value(1);
        if skarmar.n_children() != 1 {
            return Err(format!("{} skärmar", skarmar.n_children()).into());
        }
        let skarm = skarmar.child_value(0);
        let kontakt: String = skarm.child_value(0).child_value(0).get().ok_or("kontakt")?;
        let lagen = skarm.child_value(1);
        let lage = lagen
            .iter()
            .find(|l| {
                VariantDict::new(Some(&l.child_value(6))).lookup::<bool>("is-current").ok().flatten()
                    == Some(true)
            })
            .ok_or("inget aktivt läge")?;
        let id: String = lage.child_value(0).get().ok_or("läge")?;
        let mojliga: Vec<f64> = lage.child_value(5).get().ok_or("skalor")?;
        let basta = mojliga
            .into_iter()
            .min_by(|a, b| (a - onskad).abs().total_cmp(&(b - onskad).abs()))
            .unwrap_or(1.0);
        let nu: f64 = s.child_value(2).try_child_value(0).and_then(|l| l.child_value(2).get()).unwrap_or(1.0);
        if (nu - basta).abs() > 0.01 {
            let tom = uppslag(&[]);
            let skarmar = Variant::array_from_iter_with_type(
                glib::VariantTy::new("(ssa{sv})").unwrap(),
                [Variant::tuple_from_iter([kontakt.to_variant(), id.to_variant(), tom.clone()])],
            );
            let logisk = Variant::tuple_from_iter([
                0i32.to_variant(),
                0i32.to_variant(),
                basta.to_variant(),
                0u32.to_variant(),
                true.to_variant(),
                skarmar,
            ]);
            let alla = Variant::array_from_iter_with_type(
                glib::VariantTy::new("(iiduba(ssa{sv}))").unwrap(),
                [logisk],
            );
            const TILLFALLIG: u32 = 1;
            let a = Variant::tuple_from_iter([serie.to_variant(), TILLFALLIG.to_variant(), alla, tom]);
            ring(&self.c, DC, bana, DC, "ApplyMonitorsConfig", Some(a))?;
        }
        Ok(basta)
    }
}
