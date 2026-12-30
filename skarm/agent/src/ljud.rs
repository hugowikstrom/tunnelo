//! Skrivbordets ljud som Opus. Körs bara medan klienten bett om det.

use crate::mutter::Fel;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks};
use karna::strom::Strom;
use protokoll::TillKlient;

pub struct Ljud(gst::Element);

impl Ljud {
    pub fn starta(s: Strom) -> Result<Self, Fel> {
        let p = gst::parse::launch(
            "pulsesrc device=@DEFAULT_MONITOR@ buffer-time=60000 latency-time=10000 ! audioconvert ! audioresample ! \
             audio/x-raw,rate=48000,channels=2 ! opusenc bitrate=96000 frame-size=20 ! appsink name=ut sync=false",
        )?;
        let ut = p
            .downcast_ref::<gst::Bin>()
            .and_then(|b| b.by_name("ut"))
            .and_then(|e| e.downcast::<AppSink>().ok())
            .ok_or("ut")?;
        ut.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buf = b.buffer().ok_or(gst::FlowError::Error)?;
                    s.skicka(TillKlient::Ljud(
                        buf.map_readable().map_err(|_| gst::FlowError::Error)?.to_vec(),
                    ));
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        p.set_state(gst::State::Playing)?;
        Ok(Ljud(p))
    }
}
impl Drop for Ljud {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}
