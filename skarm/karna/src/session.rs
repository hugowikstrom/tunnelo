//! En ansluten klient: läser dess meddelanden och utför dem.
//!
//! Vet inget om hur meddelandena kommer fram. Den som anropar har redan
//! kontrollerat att klienten får vara här.

use crate::strom::{Klient, Strom};
use crate::Fel;
use protokoll::{FranKlient, TillKlient, VERSION};
use std::sync::mpsc::Sender;

/// Datorn som styrs. Koordinater är bildpunkter i den fångade bilden.
pub trait Dator {
    /// Ny storlek och skala önskas. En fysisk skärm behåller sin.
    fn storlek(&mut self, _bredd: u16, _hojd: u16, _skala100: u16) {}
    /// Klienten tar nu emot det som skickas med `Strom::skicka`.
    fn ansluten(&mut self) {}
    fn tangent(&mut self, kod: u16, ner: bool);
    fn text(&mut self, t: &str);
    fn mus(&mut self, x: u16, y: u16);
    fn knapp(&mut self, knapp: u8, ner: bool);
    fn rulla(&mut self, dx: f32, dy: f32);
    fn slapp_allt(&mut self);
    fn urklipp(&mut self, t: String);
    fn ljud(&mut self, _pa: bool) {}
    fn mikrofon(&mut self, _typ: u8, _data: Vec<u8>) {}
}

/// Kör tills klienten försvinner, någon annan tar över eller något är fel.
/// `las` ger nästa meddelande, `ut` skickar till klienten.
pub fn betjana(
    id: u64,
    s: &Strom,
    d: &mut dyn Dator,
    ut: Sender<Vec<u8>>,
    mut las: impl FnMut() -> Option<Vec<u8>>,
) -> Result<(), Fel> {
    // Tunnelos lägeskontroll kopplar bara upp och ner igen. Det är inget fel.
    let Some(forsta) = las() else {
        return Ok(());
    };
    let Some(FranKlient::Start { version, bredd, hojd, skala100, minne, stort }) =
        FranKlient::avkoda(&forsta)
    else {
        return Err("första meddelandet var inte Start".into());
    };
    if version != VERSION {
        ut.send(TillKlient::Hejda("Tunnelo har uppdaterats. Ladda om sidan.".into()).koda())?;
        return Ok(());
    }
    d.slapp_allt();
    d.storlek(bredd, hojd, skala100);
    s.anslut(Klient { id, ut, paus: false, stort }, minne);
    d.ansluten();
    let r = utfor(id, s, d, &mut las);
    // Ingen tangent får bli hängande, hur anslutningen än tog slut.
    if s.lamna(id) {
        d.slapp_allt();
    }
    r
}

fn utfor(
    id: u64,
    s: &Strom,
    d: &mut dyn Dator,
    las: &mut impl FnMut() -> Option<Vec<u8>>,
) -> Result<(), Fel> {
    while let Some(b) = las() {
        // Någon annan har tagit över: sluta styra.
        if !s.ar_aktiv(id) {
            break;
        }
        match FranKlient::avkoda(&b) {
            Some(FranKlient::Storlek { bredd, hojd, skala100 }) => {
                d.slapp_allt();
                d.storlek(bredd, hojd, skala100);
            }
            Some(FranKlient::Kvitto(n, ms)) => s.kvitto(n, ms),
            Some(FranKlient::Matt(v)) => s.matt(&v),
            Some(FranKlient::Tangent { kod, ner }) => {
                if ner {
                    s.tryck();
                }
                d.tangent(kod, ner);
            }
            Some(FranKlient::Mus { x, y }) => d.mus(x, y),
            Some(FranKlient::Knapp { knapp, ner }) => {
                if ner {
                    s.tryck();
                }
                d.knapp(knapp, ner);
            }
            Some(FranKlient::Rulla { dx, dy }) => d.rulla(dx, dy),
            Some(FranKlient::SlappAllt) => d.slapp_allt(),
            Some(FranKlient::Text(t)) => d.text(&t),
            Some(FranKlient::Urklipp(t)) => d.urklipp(t),
            Some(FranKlient::Ping(t)) => s.skicka(TillKlient::Pong(t)),
            Some(FranKlient::RutKvitto(ms)) => s.rut_kvitto(ms),
            Some(FranKlient::GlomRutor) => s.glom_rutor(),
            Some(FranKlient::Bildlage(v)) => s.bildlage(v),
            Some(FranKlient::NyckelbildTack) => s.nyckelbild(),
            Some(FranKlient::Paus(p)) => s.paus(p),
            Some(FranKlient::Ljud(pa)) => d.ljud(pa),
            Some(FranKlient::Mikrofon(typ, data)) => d.mikrofon(typ, data),
            Some(FranKlient::Start { .. }) | None => return Err("oväntat meddelande".into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod prov {
    use super::*;

    struct Ingen;
    impl Dator for Ingen {
        fn tangent(&mut self, _: u16, _: bool) {}
        fn text(&mut self, _: &str) {}
        fn mus(&mut self, _: u16, _: u16) {}
        fn knapp(&mut self, _: u8, _: bool) {}
        fn rulla(&mut self, _: f32, _: f32) {}
        fn slapp_allt(&mut self) {}
        fn urklipp(&mut self, _: String) {}
    }

    fn kor(mut forsta: Option<Vec<u8>>) -> Result<(), Fel> {
        betjana(0, &Strom::ny(), &mut Ingen, std::sync::mpsc::channel().0, || forsta.take())
    }

    #[test]
    fn lageskontroll_ar_inget_fel() {
        assert!(kor(None).is_ok());
    }

    #[test]
    fn annat_an_start_avvisas() {
        assert!(kor(Some(FranKlient::SlappAllt.koda())).is_err());
        assert!(kor(Some(vec![255])).is_err());
    }
}
