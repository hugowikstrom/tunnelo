//! Urklippet, bara text. Läses bara medan någon är ansluten.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::Duration;

const MAX: usize = 1024 * 1024;

enum Vill {
    Lyssna(bool),
    Satt(String),
}

#[derive(Clone)]
pub struct Urklipp(Sender<Vill>);

impl Urklipp {
    pub fn ny(nytt: impl Fn(String) + Send + 'static) -> Self {
        let (till, fran) = channel();
        std::thread::spawn(move || {
            let mut u = None;
            let (mut lyssnar, mut kant) = (false, None::<String>);
            loop {
                let v = if lyssnar {
                    fran.recv_timeout(Duration::from_millis(500))
                } else {
                    fran.recv().map_err(|_| RecvTimeoutError::Disconnected)
                };
                if u.is_none() {
                    u = arboard::Clipboard::new().ok();
                }
                let las = |u: &mut Option<arboard::Clipboard>| {
                    u.as_mut().and_then(|u| u.get_text().ok()).filter(|t| !t.is_empty() && t.len() <= MAX)
                };
                match v {
                    // Det som låg där före anslutningen är inte menat för klienten.
                    Ok(Vill::Lyssna(l)) => (lyssnar, kant) = (l, las(&mut u)),
                    Ok(Vill::Satt(t)) => {
                        if u.as_mut().is_some_and(|u| u.set_text(t.clone()).is_ok()) {
                            kant = Some(t);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let nu = las(&mut u);
                        if nu.is_some() && nu != kant {
                            nytt(nu.clone().unwrap());
                            kant = nu;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Urklipp(till)
    }
    pub fn lyssna(&self, pa: bool) {
        let _ = self.0.send(Vill::Lyssna(pa));
    }
    pub fn satt(&self, t: String) {
        let _ = self.0.send(Vill::Satt(t));
    }
}
