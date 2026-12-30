//! Film som H.264, kodad i processorn med OpenH264. BT.709 med begränsat
//! omfång, som klienten väntar sig.

use karna::strom::Strom;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType,
    VuiConfig,
};
use openh264::formats::YUVSource;
use openh264::OpenH264API;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

const TRADAR: usize = 4;

struct I420 {
    b: usize,
    h: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}
impl YUVSource for I420 {
    fn dimensions(&self) -> (usize, usize) {
        (self.b, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.b, self.b / 2, self.b / 2)
    }
    fn y(&self) -> &[u8] {
        &self.y
    }
    fn u(&self) -> &[u8] {
        &self.u
    }
    fn v(&self) -> &[u8] {
        &self.v
    }
}

impl I420 {
    fn ny(b: usize, h: usize) -> Self {
        I420 { b, h, y: vec![0; b * h], u: vec![0; b * h / 4], v: vec![0; b * h / 4] }
    }
    fn fyll(&mut self, px: &[u8]) {
        let b = self.b;
        let rader = self.h.div_ceil(TRADAR).next_multiple_of(2);
        std::thread::scope(|t| {
            let delar = self
                .y
                .chunks_mut(rader * b)
                .zip(self.u.chunks_mut(rader * b / 4))
                .zip(self.v.chunks_mut(rader * b / 4))
                .zip(px.chunks(rader * b * 4));
            for (((y, u), v), px) in delar {
                t.spawn(move || {
                    for (y, p) in y.iter_mut().zip(px.chunks_exact(4)) {
                        let [r, g, b] = [p[0] as i32, p[1] as i32, p[2] as i32];
                        *y = (16 + ((11966 * r + 40254 * g + 4064 * b + 32768) >> 16)) as u8;
                    }
                    for (rad, tva) in px.chunks_exact(b * 8).enumerate() {
                        let (a, c) = tva.split_at(b * 4);
                        for x in 0..b / 2 {
                            let s = |k: usize| {
                                a[x * 8 + k] as i32
                                    + a[x * 8 + 4 + k] as i32
                                    + c[x * 8 + k] as i32
                                    + c[x * 8 + 4 + k] as i32
                            };
                            let (r, g, bl) = (s(0), s(1), s(2));
                            u[rad * b / 2 + x] =
                                (128 + ((-6596 * r - 22189 * g + 28784 * bl + (1 << 17)) >> 18)) as u8;
                            v[rad * b / 2 + x] =
                                (128 + ((28784 * r - 26145 * g - 2639 * bl + (1 << 17)) >> 18)) as u8;
                        }
                    }
                });
            }
        });
    }
}

fn kodare(kbit: u32) -> Result<Encoder, openh264::Error> {
    let k = EncoderConfig::new()
        .bitrate(BitRate::from_bps(kbit * 1000))
        .max_frame_rate(FrameRate::from_hz(60.0))
        .rate_control_mode(RateControlMode::Bitrate)
        .usage_type(UsageType::CameraVideoRealTime)
        .complexity(Complexity::Low)
        .skip_frames(false) // varje bild ska ge ett svar
        .scene_change_detect(false)
        .intra_frame_period(IntraFramePeriod::from_num_frames(0))
        .num_threads(4)
        .vui(VuiConfig::bt709());
    let mut k = Encoder::with_api_config(OpenH264API::from_source(), k)?;
    // Annars skriver den en varning till terminalen vid varje start.
    let mut tyst = 0;
    // Säkert: kodaren lever, och pekaren gäller under anropet.
    unsafe { k.raw_api().set_option(openh264_sys2::ENCODER_OPTION_TRACE_LEVEL, (&raw mut tyst).cast()) };
    Ok(k)
}

/// Byter bithastighet utan att börja om med en ny nyckelbild.
fn satt_kbit(k: &mut Encoder, kbit: u32) -> bool {
    let mut b = openh264_sys2::TagBitrateInfo {
        iLayer: openh264_sys2::SPATIAL_LAYER_ALL,
        iBitrate: kbit as i32 * 1000,
    };
    // Säkert: som ovan. Före första bilden är kodaren inte startad och svarar fel.
    unsafe { k.raw_api().set_option(openh264_sys2::ENCODER_OPTION_BITRATE, (&raw mut b).cast()) == 0 }
}

pub fn kor(
    s: Strom,
    slakt: u32,
    (b, h): (usize, usize),
    kbit: Arc<Mutex<u32>>,
    bilder: Receiver<(Vec<u8>, bool)>,
) {
    let mut yuv = I420::ny(b, h);
    let mut k: Option<(u32, Encoder)> = None;
    for (px, nyckel) in bilder {
        let vill = *kbit.lock().unwrap();
        if let Some((har, k)) = &mut k {
            if *har != vill && satt_kbit(k, vill) {
                *har = vill;
            }
        }
        if k.as_ref().is_none_or(|k| k.0 != vill) {
            k = kodare(vill).inspect_err(|e| eprintln!("h264: {e}")).ok().map(|k| (vill, k));
        }
        let Some((_, enk)) = &mut k else { continue };
        if nyckel {
            enk.force_intra_frame();
        }
        yuv.fyll(&px);
        match enk.encode(&yuv) {
            Ok(ut) => {
                use openh264::encoder::FrameType;
                let nyckel = matches!(ut.frame_type(), FrameType::IDR | FrameType::I);
                s.video_klar(slakt, nyckel, ut.to_vec());
            }
            Err(e) => {
                eprintln!("h264: {e}");
                k = None;
            }
        }
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn fargerna_ar_bt709_med_begransat_omfang() {
        let mut i = I420::ny(4, 4);
        for (rgb, yuv) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255; 3], [235, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 0, 255], [32, 240, 118]),
        ] {
            i.fyll(&[rgb[0], rgb[1], rgb[2], 0].repeat(16));
            for (a, b) in [i.y[5], i.u[3], i.v[0]].iter().zip(yuv) {
                assert!(a.abs_diff(b) <= 1, "{rgb:?}: {:?}", [i.y[5], i.u[3], i.v[0]]);
            }
        }
    }

    #[test]
    fn kodaren_ger_ett_svar_per_bild_och_nyckel_nar_man_ber() {
        let mut i = I420::ny(320, 240);
        let mut k = kodare(2000).unwrap();
        for n in 0..20u32 {
            i.fyll(
                &(0..320 * 240u32)
                    .flat_map(|p| [(p + n * 9) as u8, (p / 320) as u8, n as u8, 0])
                    .collect::<Vec<_>>(),
            );
            if n == 10 {
                k.force_intra_frame();
            }
            if n == 5 {
                assert!(satt_kbit(&mut k, 500));
            }
            let b = k.encode(&i).unwrap().to_vec();
            assert!(b.starts_with(&[0, 0, 0, 1]), "bild {n}");
            assert_eq!(b[4] & 31 == 7, n == 0 || n == 10, "bild {n}");
        }
    }
}
