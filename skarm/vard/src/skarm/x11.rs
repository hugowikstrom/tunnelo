//! Linux med X11: MIT-SHM för bilden, DAMAGE för när den ändras, XFixes för
//! pekaren och XTEST för tangenter och mus.

use super::{Fangst, Pekarform};
use crate::Fel;
use karna::session::Dator;
use std::collections::BTreeSet;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    Arc,
};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, ConnectionExt as _, ImageFormat};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// Minne som delas med X-servern.
struct Delat {
    p: *mut u8,
    n: usize,
}
impl Delat {
    fn ny(n: usize) -> Result<(Self, OwnedFd), Fel> {
        // Säkert: namnet är en C-sträng, och fd:n ägs av oss.
        unsafe {
            let fd = libc::memfd_create(c"tunnelo".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            use std::os::fd::AsRawFd;
            if libc::ftruncate(fd.as_raw_fd(), n as i64) < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let p = libc::mmap(
                std::ptr::null_mut(),
                n,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if p == libc::MAP_FAILED {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok((Delat { p: p.cast(), n }, fd))
        }
    }
}
impl Drop for Delat {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.p.cast(), self.n) };
    }
}

pub struct Fanga {
    c: RustConnection,
    rot: u32,
    b: usize,
    h: usize,
    minne: Delat,
    seg: u32,
    skada: u32,
    ut: Vec<u8>,
    ny_pekare: bool,
}

impl Fangst for Fanga {
    fn ny() -> Result<Self, Fel> {
        let (c, nr) = x11rb::connect(None)?;
        let sk = &c.setup().roots[nr];
        let (rot, b, h, djup) =
            (sk.root, sk.width_in_pixels as usize, sk.height_in_pixels as usize, sk.root_depth);
        let bpp = c.setup().pixmap_formats.iter().find(|f| f.depth == djup).map(|f| f.bits_per_pixel);
        if bpp != Some(32) || c.setup().image_byte_order != xproto::ImageOrder::LSB_FIRST {
            return Err("skärmens färgformat stöds inte".into());
        }
        for (e, namn) in [
            (damage::X11_EXTENSION_NAME, "DAMAGE"),
            (shm::X11_EXTENSION_NAME, "MIT-SHM"),
            (xfixes::X11_EXTENSION_NAME, "XFIXES"),
        ] {
            c.extension_information(e)?.ok_or(format!("X-servern saknar {namn}"))?;
        }
        c.damage_query_version(1, 1)?.reply()?;
        c.xfixes_query_version(5, 0)?.reply()?;
        let skada = c.generate_id()?;
        c.damage_create(skada, rot, damage::ReportLevel::NON_EMPTY)?.check()?;
        c.xfixes_select_cursor_input(rot, xfixes::CursorNotifyMask::DISPLAY_CURSOR)?.check()?;
        c.change_window_attributes(
            rot,
            &xproto::ChangeWindowAttributesAux::new().event_mask(xproto::EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
        let (minne, fd) = Delat::ny(b * h * 4)?;
        let seg = c.generate_id()?;
        c.shm_attach_fd(seg, fd, false)?.check()?;
        Ok(Fanga { c, rot, b, h, minne, seg, skada, ut: vec![0; b * h * 4], ny_pekare: true })
    }
    fn matt(&self) -> (usize, usize) {
        (self.b, self.h)
    }
    fn andrad(&mut self) -> Result<bool, Fel> {
        let mut ny = false;
        while let Some(e) = self.c.poll_for_event()? {
            match e {
                Event::DamageNotify(_) => ny = true,
                Event::XfixesCursorNotify(_) => self.ny_pekare = true,
                Event::ConfigureNotify(e)
                    if e.window == self.rot && (e.width as usize, e.height as usize) != (self.b, self.h) =>
                {
                    return Err("skärmen bytte storlek".into());
                }
                Event::Error(e) => return Err(format!("X: {e:?}").into()),
                _ => {}
            }
        }
        if ny {
            // Härifrån räknas nya ändringar. Bilden hämtas alltid efteråt.
            self.c.damage_subtract(self.skada, x11rb::NONE, x11rb::NONE)?;
            self.c.flush()?;
        }
        Ok(ny)
    }
    fn hamta(&mut self) -> Result<(&[u8], usize), Fel> {
        self.c
            .shm_get_image(
                self.rot,
                0,
                0,
                self.b as u16,
                self.h as u16,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                self.seg,
                0,
            )?
            .reply()?;
        // Säkert: servern skriver bara medan den svarar på frågan ovan.
        let px = unsafe { std::slice::from_raw_parts(self.minne.p, self.minne.n) };
        for (u, p) in self.ut.chunks_exact_mut(4).zip(px.chunks_exact(4)) {
            u.copy_from_slice(&[p[2], p[1], p[0], 255]);
        }
        Ok((&self.ut, self.b * 4))
    }
    fn pekare(&mut self) -> Option<Pekarform> {
        if !std::mem::take(&mut self.ny_pekare) {
            return None;
        }
        let r = self.c.xfixes_get_cursor_image().ok()?.reply().ok()?;
        let px = r
            .cursor_image
            .iter()
            .flat_map(|p| {
                let [b, g, r, a] = p.to_le_bytes();
                let hel = |v: u8| if a == 0 { 0 } else { (v as u32 * 255 / a as u32).min(255) as u8 };
                [hel(r), hel(g), hel(b), a]
            })
            .collect();
        (r.width > 0 && r.height > 0).then_some(Pekarform {
            b: r.width as usize,
            h: r.height as usize,
            x: r.xhot,
            y: r.yhot,
            px,
        })
    }
}

pub struct Styr {
    c: RustConnection,
    rot: u32,
    nere: BTreeSet<(u8, u8)>,
    /// Rullning som ännu inte räcker till ett klick på hjulet.
    rull: (f32, f32),
    /// En tangent utan tecken, som lånas till det layouten saknar.
    ledig: Option<u8>,
    per: u8,
    stopp: Arc<AtomicBool>,
}
/// Klienten räknar 10 för ett hack på hjulet, som Mutter.
const KLICK: f32 = 10.0;

impl Styr {
    pub fn ny(stopp: Arc<AtomicBool>) -> Result<Self, Fel> {
        let (c, nr) = x11rb::connect(None)?;
        let rot = c.setup().roots[nr].root;
        c.xtest_get_version(2, 2)?.reply().map_err(|_| "X-servern saknar XTEST")?;
        let (min, max) = (c.setup().min_keycode, c.setup().max_keycode);
        let k = c.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        let per = k.keysyms_per_keycode;
        let ledig =
            k.keysyms.chunks(per as usize).rposition(|k| k.iter().all(|s| *s == 0)).map(|n| min + n as u8);
        Ok(Styr { c, rot, nere: BTreeSet::new(), rull: (0.0, 0.0), ledig, per, stopp })
    }
    fn mata(&self, typ: u8, vad: u8, x: i16, y: i16) {
        let _ = self.c.xtest_fake_input(typ, vad, 0, self.rot, x, y, 0);
        let _ = self.c.flush();
    }
    fn tryck(&mut self, typ: u8, vad: u8, ner: bool) {
        if ner {
            self.nere.insert((typ, vad));
        } else {
            self.nere.remove(&(typ, vad));
        }
        self.mata(if ner { typ } else { typ + 1 }, vad, 0, 0);
    }
    fn klick(&self, vad: u8) {
        self.mata(xproto::BUTTON_PRESS_EVENT, vad, 0, 0);
        self.mata(xproto::BUTTON_RELEASE_EVENT, vad, 0, 0);
    }
    /// Skriver ett tecken oavsett layout, genom att låna den lediga tangenten.
    fn tecken(&self, t: char) -> Result<(), Fel> {
        let sym = match t {
            '\u{8}' => 0xff08,
            '\n' | '\r' => 0xff0d,
            '\t' => 0xff09,
            t if (' '..='~').contains(&t) || ('\u{a0}'..='\u{ff}').contains(&t) => t as u32,
            t => 0x0100_0000 | t as u32,
        };
        let kod = self.ledig.ok_or("ingen ledig tangent")?;
        self.c.change_keyboard_mapping(1, kod, self.per, &vec![sym; self.per as usize])?.check()?;
        // Programmen måste hinna läsa om layouten innan tangenten kommer.
        std::thread::sleep(std::time::Duration::from_millis(12));
        self.mata(xproto::KEY_PRESS_EVENT, kod, 0, 0);
        self.mata(xproto::KEY_RELEASE_EVENT, kod, 0, 0);
        self.c.get_input_focus()?.reply()?;
        std::thread::sleep(std::time::Duration::from_millis(12));
        Ok(())
    }
}

impl Dator for Styr {
    fn tangent(&mut self, kod: u16, ner: bool) {
        // X räknar åtta högre än evdev.
        if let Ok(k) = u8::try_from(kod + 8) {
            self.tryck(xproto::KEY_PRESS_EVENT, k, ner);
        }
    }
    fn text(&mut self, t: &str) {
        for c in t.chars() {
            if self.stopp.load(Relaxed) {
                break;
            }
            if let Err(e) = self.tecken(c) {
                eprintln!("tecken: {e}");
                break;
            }
        }
        if let Some(k) = self.ledig {
            let _ = self.c.change_keyboard_mapping(1, k, self.per, &vec![0; self.per as usize]);
            let _ = self.c.flush();
        }
    }
    fn mus(&mut self, x: u16, y: u16) {
        self.mata(xproto::MOTION_NOTIFY_EVENT, 0, x as i16, y as i16);
    }
    fn knapp(&mut self, knapp: u8, ner: bool) {
        // Webbläsaren: vänster, mitten, höger, bakåt, framåt.
        if let Some(k) = [1, 2, 3, 8, 9].get(knapp as usize) {
            self.tryck(xproto::BUTTON_PRESS_EVENT, *k, ner);
        }
    }
    fn rulla(&mut self, dx: f32, dy: f32) {
        self.rull = (self.rull.0 + dx.clamp(-500.0, 500.0), self.rull.1 + dy.clamp(-500.0, 500.0));
        for _ in 0..50 {
            let k = match self.rull {
                (_, y) if y >= KLICK => {
                    self.rull.1 -= KLICK;
                    5
                }
                (_, y) if y <= -KLICK => {
                    self.rull.1 += KLICK;
                    4
                }
                (x, _) if x >= KLICK => {
                    self.rull.0 -= KLICK;
                    7
                }
                (x, _) if x <= -KLICK => {
                    self.rull.0 += KLICK;
                    6
                }
                _ => return,
            };
            self.klick(k);
        }
        self.rull = (0.0, 0.0);
    }
    fn slapp_allt(&mut self) {
        for (typ, vad) in std::mem::take(&mut self.nere) {
            self.mata(typ + 1, vad, 0, 0);
        }
        // Vänta in servern. Stängs förbindelsen med olästa händelser kvar kastar
        // den det sista vi skickade, och tangenten blir hängande.
        let _ = self.c.get_input_focus().map(|r| r.reply());
    }
    fn urklipp(&mut self, _: String) {}
}
impl Drop for Styr {
    fn drop(&mut self) {
        self.slapp_allt();
    }
}
