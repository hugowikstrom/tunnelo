//! Linux har två sorters skrivbord. Vilken det är avgörs när programmet kör.

use super::{wayland, x11, Fangst, Pekarform};
use crate::Fel;
use karna::session::Dator;
use std::sync::{atomic::AtomicBool, Arc};

fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Kan skärmen visas utan att någon vid datorn tillfrågas?
pub fn far_visas() -> bool {
    !wayland() || wayland::har_lov()
}

pub enum Fanga {
    X11(x11::Fanga),
    Wayland(wayland::Fanga),
}
impl Fangst for Fanga {
    fn ny() -> Result<Self, Fel> {
        Ok(if wayland() { Fanga::Wayland(wayland::Fanga::ny()?) } else { Fanga::X11(x11::Fanga::ny()?) })
    }
    fn matt(&self) -> (usize, usize) {
        match self {
            Fanga::X11(f) => f.matt(),
            Fanga::Wayland(f) => f.matt(),
        }
    }
    fn andrad(&mut self) -> Result<bool, Fel> {
        match self {
            Fanga::X11(f) => f.andrad(),
            Fanga::Wayland(f) => f.andrad(),
        }
    }
    fn hamta(&mut self) -> Result<(&[u8], usize), Fel> {
        match self {
            Fanga::X11(f) => f.hamta(),
            Fanga::Wayland(f) => f.hamta(),
        }
    }
    fn pekare(&mut self) -> Option<Pekarform> {
        match self {
            Fanga::X11(f) => f.pekare(),
            Fanga::Wayland(f) => f.pekare(),
        }
    }
}

pub struct Styr;
impl Styr {
    /// Efter `stopp` når inget mer datorn, utom att det som hålls nere släpps.
    pub fn ny(stopp: Arc<AtomicBool>) -> Result<Box<dyn Dator>, Fel> {
        Ok(if wayland() { Box::new(wayland::Styr::ny(stopp)) } else { Box::new(x11::Styr::ny(stopp)?) })
    }
}
