//! Muspekarens form, så att webbläsaren kan rita den själv utan fördröjning.
//!
//! GStreamer kastar pekaruppgifterna som Mutter skickar med bilderna. Därför
//! öppnas en andra ström mot samma skärm, läst direkt från PipeWire. Ur den
//! används bara pekaren; bilderna stannar orörda i grafikkortets minne.
//! Går den här strömmen sönder syns webbläsarens vanliga pil i stället.

use crate::mutter::{Fel, Mutter};
use pipewire as pw;
use protokoll::TillKlient;
use pw::spa::buffer::meta::MetaCursor;
use pw::spa::param::{format, video::VideoFormat, ParamType};
use pw::spa::pod::{self, object, property, serialize::PodSerializer, Pod, Property, PropertyFlags, Value};
use pw::spa::sys;
use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes};

/// Största pekare vi ber om plats för.
const MAX: u32 = 384;
/// "Drivrutinen väljer upplägg", ur drm_fourcc.h.
const MODIFIER_INVALID: i64 = 0x00ff_ffff_ffff_ffff;

enum Order {
    Stopp,
    Omrita,
}

pub struct Pekare {
    order: pw::channel::Sender<Order>,
    m: Mutter,
    session: String,
}

impl Drop for Pekare {
    fn drop(&mut self) {
        let _ = self.order.send(Order::Stopp);
        self.m.stoppa_fangst(&self.session);
    }
}

impl Pekare {
    pub fn starta(m: &Mutter, ny: impl Fn(TillKlient) + Send + 'static) -> Result<Self, Fel> {
        let (session, nod) = m.fanga_pekare()?;
        let (order, rx) = pw::channel::channel();
        std::thread::Builder::new().name("pekare".into()).spawn(move || {
            if let Err(e) = las(nod, rx, ny) {
                eprintln!("pekare: {e}");
            }
        })?;
        Ok(Pekare { order, m: m.clone(), session })
    }

    /// Får GNOME att rita om hela skärmen. Annars ritas bara det som ändrats,
    /// och då kan rester av stängda och flyttade fönster bli kvar. Mutter gör
    /// det när en ström mot skärmen startar, så vår pausas och startas.
    pub fn omritare(&self) -> impl Fn() + Send + 'static {
        let order = self.order.clone();
        move || {
            let _ = order.send(Order::Omrita);
        }
    }
}

fn packa(o: pod::Object) -> Result<Vec<u8>, Fel> {
    let ut = std::io::Cursor::new(Vec::new());
    Ok(PodSerializer::serialize(ut, &Value::Object(o)).map_err(|e| format!("{e:?}"))?.0.into_inner())
}

fn format(dmabuf: bool) -> Result<Vec<u8>, Fel> {
    use format::FormatProperties as F;
    let mut o = object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(F::MediaType, Id, format::MediaType::Video),
        property!(F::MediaSubtype, Id, format::MediaSubtype::Raw),
        property!(F::VideoFormat, Id, VideoFormat::BGRx),
        property!(
            F::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle { width: 1920, height: 1080 },
            Rectangle { width: 1, height: 1 },
            Rectangle { width: 16384, height: 16384 }
        ),
        property!(F::VideoFramerate, Fraction, Fraction { num: 0, denom: 1 }),
        property!(
            F::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 30, denom: 1 },
            Fraction { num: 1, denom: 1 },
            Fraction { num: 30, denom: 1 }
        ),
    );
    if dmabuf {
        let mut p = Property::new(F::VideoModifier.as_raw(), Value::Long(MODIFIER_INVALID));
        p.flags = PropertyFlags::MANDATORY;
        o.properties.insert(3, p);
    }
    packa(o)
}

fn metadata() -> Result<Vec<u8>, Fel> {
    let plats = |sida: u32| {
        (std::mem::size_of::<sys::spa_meta_cursor>() + std::mem::size_of::<sys::spa_meta_bitmap>()) as i32
            + (sida * sida * 4) as i32
    };
    let storlek = ChoiceEnum::Range { default: plats(MAX), min: plats(1), max: plats(1024) };
    packa(pod::Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(sys::SPA_PARAM_META_type, Value::Id(pw::spa::utils::Id(sys::SPA_META_Cursor))),
            Property::new(
                sys::SPA_PARAM_META_size,
                Value::Choice(pod::ChoiceValue::Int(Choice(ChoiceFlags::empty(), storlek))),
            ),
        ],
    })
}

fn las(nod: u32, rx: pw::channel::Receiver<Order>, ny: impl Fn(TillKlient) + 'static) -> Result<(), Fel> {
    pw::init();
    let slinga = pw::main_loop::MainLoopRc::new(None)?;
    let karna = pw::context::ContextRc::new(&slinga, None)?.connect_rc(None)?;
    let strom = pw::stream::StreamRc::new(
        karna.clone(),
        "tunnelo-pekare",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
        },
    )?;
    let (s, st) = (slinga.clone(), strom.clone());
    let _rx = rx.attach(slinga.loop_(), move |o| match o {
        Order::Stopp => s.quit(),
        Order::Omrita => {
            if let Err(e) = st.set_active(false).and_then(|_| st.set_active(true)) {
                eprintln!("omritning: {e}");
            }
        }
    });
    let s = slinga.clone();
    let mut senast = None;
    let _lyssnare = strom
        .add_local_listener::<()>()
        .state_changed(move |_, _, _, nytt| match nytt {
            pw::stream::StreamState::Error(e) => {
                eprintln!("pekare: {e}");
                s.quit();
            }
            pw::stream::StreamState::Unconnected => s.quit(),
            _ => {}
        })
        .param_changed(|strom, _, id, p| {
            if id == ParamType::Format.as_raw() && p.is_some() {
                let r = metadata()
                    .and_then(|b| Ok(strom.update_params(&mut [Pod::from_bytes(&b).ok_or("metadata")?])?));
                if let Err(e) = r {
                    eprintln!("pekare: {e}");
                }
            }
        })
        .process(move |strom, _| {
            // Alla väntande gås igenom: formen följer bara med när den byts.
            while let Some(b) = strom.dequeue_buffer() {
                let Some(form) = b.find_meta::<MetaCursor>().and_then(tolka) else { continue };
                if senast.as_ref() != Some(&form) {
                    ny(form.clone());
                    senast = Some(form);
                }
            }
        })
        .register()?;
    let (a, b) = (format(true)?, format(false)?);
    strom.connect(
        pw::spa::utils::Direction::Input,
        Some(nod),
        pw::stream::StreamFlags::AUTOCONNECT,
        &mut [Pod::from_bytes(&a).ok_or("format")?, Pod::from_bytes(&b).ok_or("format")?],
    )?;
    slinga.run();
    Ok(())
}

/// `None` när bilden inte säger något nytt om pekarens form.
fn tolka(c: &MetaCursor) -> Option<TillKlient> {
    let bild = c.bitmap()?;
    let (b, h) = (bild.size().width, bild.size().height);
    let Some(data) = bild.bitmap_data().filter(|_| b > 0 && h > 0) else {
        // Programmet har gömt pekaren.
        return Some(TillKlient::Pekare { x: 0, y: 0, png: Vec::new() });
    };
    if b > 1024 || h > 1024 || (bild.stride() as i64) < b as i64 * 4 {
        return None;
    }
    let ordning = match bild.format() {
        VideoFormat::RGBA => [0, 1, 2, 3],
        VideoFormat::BGRA => [2, 1, 0, 3],
        VideoFormat::ARGB => [1, 2, 3, 0],
        VideoFormat::ABGR => [3, 2, 1, 0],
        _ => return None,
    };
    let rgba = rak_alfa(data, b as usize, bild.stride() as usize, ordning);
    if rgba.chunks_exact(4).all(|p| p[3] == 0) {
        return Some(TillKlient::Pekare { x: 0, y: 0, png: Vec::new() });
    }
    let mut png = Vec::new();
    let mut e = png::Encoder::new(&mut png, b, h);
    e.set_color(png::ColorType::Rgba);
    e.write_header().ok()?.write_image_data(&rgba).ok()?;
    let p = c.hotspot();
    Some(TillKlient::Pekare {
        x: p.x.clamp(0, b as i32 - 1) as u16,
        y: p.y.clamp(0, h as i32 - 1) as u16,
        png,
    })
}

/// Mutters färger är redan multiplicerade med genomskinligheten, PNG vill ha
/// dem raka. Utan omräkningen får skuggan en mörk kant.
fn rak_alfa(data: &[u8], b: usize, steg: usize, o: [usize; 4]) -> Vec<u8> {
    let rak =
        |v: u8, a: u8| if a == 0 { 0 } else { ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
    data.chunks(steg)
        .flat_map(|rad| rad[..b * 4].chunks_exact(4))
        .flat_map(|p| {
            let a = p[o[3]];
            [rak(p[o[0]], a), rak(p[o[1]], a), rak(p[o[2]], a), a]
        })
        .collect()
}

#[cfg(test)]
mod prov {
    #[test]
    fn alfa_ordning_och_radsteg() {
        // Två rader à en punkt, fyra byte utfyllnad per rad, BGRA.
        let d = [10, 20, 40, 128, 9, 9, 9, 9, 1, 2, 3, 0, 9, 9, 9, 9];
        assert_eq!(super::rak_alfa(&d, 1, 8, [2, 1, 0, 3]), [80, 40, 20, 128, 0, 0, 0, 0]);
    }
}
