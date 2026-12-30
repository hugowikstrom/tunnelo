//! Opus-paket → högtalare, med en liten buffert mot ryck i nätet.

use std::cell::Cell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use web_sys::*;

const BUFFERT: f64 = 0.06;
/// Hamnar vi längre efter än så här hoppas paket över.
const MAX_EFTER: f64 = 0.3;

pub struct Ljud {
    ctx: AudioContext,
    avk: AudioDecoder,
    nr: Cell<f64>,
}

impl Ljud {
    pub fn ny() -> Result<Self, JsValue> {
        let ctx = AudioContext::new()?;
        let _ = ctx.resume()?;
        let nasta = Rc::new(Cell::new(0.0));
        let c = ctx.clone();
        let ut = Closure::<dyn FnMut(AudioData)>::new(move |d: AudioData| {
            let _ = spela(&c, &nasta, &d);
            d.close();
        });
        let fel = Closure::<dyn FnMut(JsValue)>::new(|e: JsValue| console::warn_2(&"skarm: ljud".into(), &e));
        let avk = AudioDecoder::new(&AudioDecoderInit::new(
            fel.into_js_value().unchecked_ref(),
            ut.into_js_value().unchecked_ref(),
        ))?;
        avk.configure(&AudioDecoderConfig::new("opus", 2, 48_000))?;
        Ok(Ljud { ctx, avk, nr: Cell::new(0.0) })
    }

    pub fn paket(&self, d: &[u8]) {
        let t = self.nr.replace(self.nr.get() + 20_000.0);
        let init = EncodedAudioChunkInit::new_with_u8_array(
            &js_sys::Uint8Array::from(d),
            0,
            EncodedAudioChunkType::Key,
        );
        init.set_timestamp_f64(t);
        if let Ok(b) = EncodedAudioChunk::new(&init) {
            let _ = self.avk.decode(&b);
        }
    }
}

fn spela(ctx: &AudioContext, nasta: &Cell<f64>, d: &AudioData) -> Result<(), JsValue> {
    let n = d.number_of_frames();
    let nu = ctx.current_time();
    let mut t = nasta.get();
    if t < nu {
        t = nu + BUFFERT;
    } else if t > nu + MAX_EFTER {
        return Ok(());
    }
    let buf = ctx.create_buffer(d.number_of_channels(), n, d.sample_rate())?;
    let mut prov = vec![0u8; n as usize * 4];
    for k in 0..d.number_of_channels() {
        let o = AudioDataCopyToOptions::new(k);
        o.set_format(AudioSampleFormat::F32Planar);
        d.copy_to_with_u8_slice(&mut prov, &o)?;
        let f: Vec<f32> = prov.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        buf.copy_to_channel(&f, k as i32)?;
    }
    let s = ctx.create_buffer_source()?;
    s.set_buffer(Some(&buf));
    s.connect_with_audio_node(&ctx.destination())?;
    s.start_with_when(t)?;
    nasta.set(t + n as f64 / d.sample_rate() as f64);
    Ok(())
}

impl Drop for Ljud {
    fn drop(&mut self) {
        let _ = self.avk.close();
        let _ = self.ctx.close();
    }
}
