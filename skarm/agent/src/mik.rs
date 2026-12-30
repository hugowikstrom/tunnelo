//! Webbläsarens mikrofon som en mikrofon på skrivbordet.
//!
//! Noden finns så länge agenten kör, så att program kan välja den i förväg.
//! Den är tyst tills någon slår på mikrofonen i Tunnelo. Agenten är själv
//! ljudkällan i PipeWire: går ljudet via en uppspelning kan det hamna i
//! högtalarna i stället.

use crate::mutter::Fel;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use pipewire as pw;
use pw::spa::{param::audio, pod, utils::Direction};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TAKT: usize = 48_000;
/// Så mycket samlas innan det spelas, mot ryck i nätet.
const BUFFERT: usize = TAKT * 60 / 1000;
/// Mer än så blir märkbar fördröjning i ett samtal. Då hoppas det fram.
const MEST: usize = TAKT * 250 / 1000;

#[derive(Default)]
struct Ko {
    prov: VecDeque<f32>,
    spelar: bool,
}

impl Ko {
    fn in_(&mut self, prov: impl Iterator<Item = f32>) {
        self.prov.extend(prov);
        if self.prov.len() > MEST {
            self.prov.drain(..self.prov.len() - BUFFERT);
        }
    }
    fn ut(&mut self) -> f32 {
        if !self.spelar && self.prov.len() < BUFFERT {
            return 0.0;
        }
        let p = self.prov.pop_front();
        self.spelar = p.is_some();
        p.unwrap_or(0.0)
    }
}

/// Mikrofonen som programmen på skrivbordet ser.
#[derive(Clone, Default)]
pub struct Nod(Arc<Mutex<Ko>>);

impl Nod {
    pub fn starta() -> Self {
        let n = Nod::default();
        // Provmiljöer ska inte lägga till mikrofoner på det riktiga skrivbordet.
        if std::env::var("TUNNELO_SKARM_MIKROFON").as_deref() == Ok("nej") {
            return n;
        }
        let k = n.0.clone();
        let kor = move || loop {
            if let Err(e) = nod(k.clone()) {
                eprintln!("mikrofon: {e}");
            }
            std::thread::sleep(Duration::from_secs(5)); // PipeWire startar kanske om
        };
        let _ = std::thread::Builder::new().name("mikrofon".into()).spawn(kor);
        n
    }
}

fn nod(ko: Arc<Mutex<Ko>>) -> Result<(), Fel> {
    pw::init();
    let slinga = pw::main_loop::MainLoopRc::new(None)?;
    let karna = pw::context::ContextRc::new(&slinga, None)?.connect_rc(None)?;
    let strom = pw::stream::StreamRc::new(
        karna,
        "tunnelo-mikrofon",
        pw::properties::properties! {
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::NODE_NAME => "tunnelo_mikrofon",
            *pw::keys::NODE_DESCRIPTION => "Mikrofonen i Tunnelo",
            *pw::keys::NODE_LATENCY => "480/48000",
            // Förval när datorn saknar egen mikrofon. Användarens eget val går alltid före.
            "priority.session" => "1500",
        },
    )?;
    let s = slinga.clone();
    let _lyssnare = strom
        .add_local_listener::<()>()
        .state_changed(move |_, _, _, nytt| match nytt {
            pw::stream::StreamState::Error(e) => {
                eprintln!("mikrofon: {e}");
                s.quit();
            }
            pw::stream::StreamState::Unconnected => s.quit(),
            _ => {}
        })
        .process(move |strom, _| {
            let Some(mut b) = strom.dequeue_buffer() else { return };
            let vill = b.requested() as usize;
            let Some(d) = b.datas_mut().first_mut() else { return };
            let mut n = 0;
            if let Some(ut) = d.data() {
                let mut ko = ko.lock().unwrap();
                n = ut.len() / 4;
                if vill > 0 {
                    n = n.min(vill);
                }
                ut.chunks_exact_mut(4).take(n).for_each(|u| u.copy_from_slice(&ko.ut().to_le_bytes()));
            }
            let c = d.chunk_mut();
            *c.offset_mut() = 0;
            *c.stride_mut() = 4;
            *c.size_mut() = n as u32 * 4;
        })
        .register()?;
    let mut info = audio::AudioInfoRaw::new();
    info.set_format(audio::AudioFormat::F32LE);
    info.set_rate(TAKT as u32);
    info.set_channels(1);
    let mut plats = [0; audio::MAX_CHANNELS];
    plats[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(plats);
    let form = pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: pw::spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let ut = std::io::Cursor::new(Vec::new());
    let byte = pod::serialize::PodSerializer::serialize(ut, &pod::Value::Object(form))
        .map_err(|e| format!("{e:?}"))?
        .0
        .into_inner();
    strom.connect(
        Direction::Output,
        None,
        pw::stream::StreamFlags::MAP_BUFFERS,
        &mut [pod::Pod::from_bytes(&byte).ok_or("format")?],
    )?;
    slinga.run();
    Ok(())
}

/// Så länge klienten har mikrofonen på.
pub struct Mik {
    ror: gst::Element,
    in_: AppSrc,
    nod: Nod,
    pts: u64,
}

impl Mik {
    pub fn starta(nod: Nod) -> Result<Self, Fel> {
        let ror = gst::parse::launch(
            "appsrc name=in format=time is-live=true max-bytes=65536 leaky-type=upstream caps=audio/x-opus,channel-mapping-family=0,rate=48000,channels=1 ! \
             opusdec ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,rate=48000,channels=1,layout=interleaved ! appsink name=ut sync=false",
        )?;
        let bin = ror.downcast_ref::<gst::Bin>().ok_or("bin")?;
        let in_ = bin.by_name("in").and_then(|e| e.downcast::<AppSrc>().ok()).ok_or("in")?;
        let ut = bin.by_name("ut").and_then(|e| e.downcast::<AppSink>().ok()).ok_or("ut")?;
        *nod.0.lock().unwrap() = Ko::default();
        let n = nod.clone();
        ut.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buf = b
                        .buffer()
                        .ok_or(gst::FlowError::Error)?
                        .map_readable()
                        .map_err(|_| gst::FlowError::Error)?;
                    n.0.lock()
                        .unwrap()
                        .in_(buf.chunks_exact(4).map(|p| f32::from_le_bytes([p[0], p[1], p[2], p[3]])));
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        ror.set_state(gst::State::Playing)?;
        Ok(Mik { ror, in_, nod, pts: 0 })
    }

    pub fn opus(&mut self, d: Vec<u8>) {
        let mut b = gst::Buffer::from_mut_slice(d);
        let m = b.get_mut().unwrap();
        m.set_pts(gst::ClockTime::from_mseconds(self.pts));
        m.set_duration(gst::ClockTime::from_mseconds(20));
        self.pts += 20;
        let _ = self.in_.push_buffer(b);
    }

    /// Webbläsare utan ljudkodare skickar 24 kHz s16le.
    pub fn ra(&mut self, d: &[u8]) {
        let v: Vec<f32> =
            d.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).collect();
        let nasta = v.iter().skip(1).chain(v.last());
        self.nod.0.lock().unwrap().in_(v.iter().zip(nasta).flat_map(|(a, b)| [*a, (a + b) / 2.0]));
    }
}

impl Drop for Mik {
    fn drop(&mut self) {
        let _ = self.ror.set_state(gst::State::Null);
        *self.nod.0.lock().unwrap() = Ko::default(); // inget av samtalet blir kvar
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn bufferten_jamnar_ut_ryck_men_vaxer_inte() {
        let mut k = Ko::default();
        k.in_(std::iter::repeat_n(1.0, BUFFERT - 1));
        assert_eq!(k.ut(), 0.0); // väntar in mer
        k.in_([1.0].into_iter());
        assert!((0..BUFFERT).all(|_| k.ut() == 1.0));
        assert_eq!(k.ut(), 0.0); // slut: tyst, och samlar på nytt
        k.in_([1.0].into_iter());
        assert_eq!(k.ut(), 0.0);
        k.in_(std::iter::repeat_n(1.0, MEST));
        assert_eq!(k.prov.len(), BUFFERT);
    }
}
