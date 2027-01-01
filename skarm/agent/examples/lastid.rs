//! Mäter avläsningen av en skärmbild ur grafikkortet, på samma väg som agenten:
//! `cargo run --release -p tunnelo-skarm --example lastid`
//!
//! Rör inte skrivbordet. Bilden kommer från en testkälla, går upp i
//! grafikkortet och läses tillbaka som agentens stillbild gör.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;
use gstreamer_video::prelude::*;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gst::init()?;
    let (b, h) = (2880usize, 1800usize);
    let p = gst::parse::launch(&format!(
        "videotestsrc pattern=smpte num-buffers=40 ! video/x-raw,format=NV12,width={b},height={h},framerate=10/1 ! \
         vapostproc ! video/x-raw(memory:VAMemory),format=NV12 ! \
         vapostproc ! video/x-raw,format=RGBx ! appsink name=ut sync=false max-buffers=1"
    ))?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "inte en pipeline")?;
    let ut = p.by_name("ut").unwrap().downcast::<AppSink>().unwrap();
    p.set_state(gst::State::Playing)?;
    let mut px = vec![0u32; b * h];
    let mut tider = [0.0f64; 4];
    let mut n = 0;
    while let Ok(s) = ut.pull_sample() {
        let info = gstreamer_video::VideoInfo::from_caps(s.caps().ok_or("caps")?)?;
        let t = Instant::now();
        let ram =
            gstreamer_video::VideoFrameRef::from_buffer_ref_readable(s.buffer().ok_or("buffert")?, &info)?;
        let karta = t.elapsed().as_secs_f64() * 1e3;
        let (steg, data) = (ram.plane_stride()[0] as usize, ram.plane_data(0)?);
        let t = Instant::now();
        for (ut, rad) in px.chunks_mut(b).zip(data.chunks(steg)) {
            let rad = rad[..b * 4].chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255]));
            ut.iter_mut().zip(rad).for_each(|(u, p)| *u = p);
        }
        let forut = t.elapsed().as_secs_f64() * 1e3;
        let summa: u64 = px.iter().map(|p| *p as u64).sum();
        let mut rad = String::new();
        let mut tva = 0.0;
        for tr in [1usize, 2, 4] {
            let del = h.div_ceil(tr).next_multiple_of(64);
            let t = Instant::now();
            let avtryck: usize = std::thread::scope(|t| {
                let tradar: Vec<_> = px
                    .chunks_mut(del * b)
                    .zip(data.chunks(del * steg))
                    .map(|(ut, in_)| {
                        t.spawn(move || karna::snabb::las_band(ut, in_, b, steg, true).map_or(0, |a| a.len()))
                    })
                    .collect();
                tradar.into_iter().map(|t| t.join().unwrap()).sum()
            });
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if tr == 2 {
                tva = ms;
            }
            rad += &format!("{tr} trådar {ms:.1} ms ({avtryck} avtryck)  ");
        }
        assert_eq!(summa, px.iter().map(|p| *p as u64).sum::<u64>());
        if n % 8 == 7 {
            println!("{rad}");
        }
        let (nu, tradar) = (tva, 0.0);
        if n == 0 {
            println!("adress {:p}, steg {steg}", data.as_ptr());
        }
        n += 1;
        // De första bilderna värmer upp.
        if n > 5 {
            for (s, v) in tider.iter_mut().zip([karta, forut, nu, tradar]) {
                *s += v;
            }
        }
    }
    p.set_state(gst::State::Null)?;
    let m = (n - 5).max(1) as f64;
    println!(
        "{b} × {h}, {} bilder: öppna {:.2} ms, läsa förut i en tråd {:.2} ms, nu med avtryck i två trådar {:.2} ms{}",
        n - 5,
        tider[0] / m,
        tider[1] / m,
        tider[2] / m,
        if tider[3] > 0.0 { "?" } else { "" }
    );
    Ok(())
}
