//! Fångst och kodning i grafikkortet med GStreamer. Skärmbilderna är pekare till
//! GPU-minne och kopieras först när `karna` ber om dem.

use crate::mutter::{Fel, Mutter};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use gstreamer_video::prelude::*;
use karna::strom::{Kalla, Strom};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Så lång tid får ett rör på sig att stängas.
const NERTID: std::time::Duration = std::time::Duration::from_secs(8);

/// Avslutar direkt, så att systemd startar en ny agent. `process::exit` städar
/// först, och städningen väntar på samma grafikkort.
fn avbryt(varfor: &str) -> ! {
    extern "C" {
        fn _exit(kod: i32) -> !;
    }
    eprintln!("startar om: {varfor}");
    unsafe { _exit(1) }
}

type Senast = Arc<Mutex<Option<gst::Sample>>>;

struct Ror {
    p: gst::Pipeline,
    kod_in: AppSrc,
    kodare: gst::Element,
    still_in: AppSrc,
    matt: (u16, u16),
    senast: Senast,
    pts: AtomicU64,
}

impl Kalla for Ror {
    fn matt(&self) -> (u16, u16) {
        self.matt
    }
    fn las(&self) -> bool {
        self.senast.lock().unwrap().as_ref().is_some_and(|s| self.still_in.push_sample(s).is_ok())
    }
    fn bithastighet(&self, kbit: u32) {
        self.kodare.set_property("bitrate", kbit);
    }
    fn hanger(&self) {
        avbryt("grafikkortet svarar inte");
    }
    fn koda(&self, nyckel: bool) {
        let s = self.senast.lock().unwrap();
        // Grund kopia: samma GPU-minne, egen tidsstämpel.
        let Some((mut b, caps)) = s.as_ref().and_then(|s| Some((s.buffer_owned()?, s.caps_owned()?))) else {
            return;
        };
        {
            let b = b.make_mut();
            b.set_pts(gst::ClockTime::from_nseconds(self.pts.fetch_add(16_666_667, Ordering::Relaxed)));
            b.set_dts(None);
            b.set_duration(gst::ClockTime::from_nseconds(16_666_667));
        }
        if nyckel {
            self.kodare
                .send_event(gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build());
        }
        if let Err(e) = self.kod_in.push_sample(&gst::Sample::builder().buffer(&b).caps(&caps).build()) {
            eprintln!("mata kodaren: {e}");
        }
    }
}

impl Drop for Ror {
    fn drop(&mut self) {
        let _ = self.p.set_state(gst::State::Null);
    }
}

/// De GPU-format som både Mutter och bildomvandlaren klarar. Fångsten slutar i
/// en appsink, som inte har några egna krav, och då vet PipeWire inte vad den
/// ska välja. Listan frågas ur drivrutinen eftersom den beror på grafikkortet.
fn fangstformat(b: u16, h: u16) -> Result<gst::Caps, Fel> {
    let mall = gst::ElementFactory::make("vapostproc")
        .build()?
        .static_pad("sink")
        .ok_or("sink")?
        .pad_template_caps();
    let mut ut = gst::Caps::new_empty();
    for (st, egenskaper) in mall.iter_with_features().filter(|(_, e)| e.contains("memory:DMABuf")) {
        let mut st = st.to_owned();
        st.set("width", b as i32);
        st.set("height", h as i32);
        st.set("max-framerate", gst::Fraction::new(60, 1));
        ut.get_mut().unwrap().append_structure_full(st, Some(egenskaper.to_owned()));
    }
    if ut.is_empty() {
        return Err("grafikkortet tar inte emot DMABuf".into());
    }
    Ok(ut)
}

/// Ställer in skärmens storlek. Mutter tar storleken från mottagaren, och
/// ett byte under gång får fångsten att stanna, så röret byggs om.
pub fn storlek(s: &Strom, m: &Mutter, bredd: u16, hojd: u16) -> Result<(), Fel> {
    // Jämna tal för 4:2:0, och inom kodarens gränser.
    let matt = (bredd.clamp(320, 4096) & !1, hojd.clamp(240, 4096) & !1);
    if s.kallans_matt() == Some(matt) {
        return Ok(());
    }
    let (gammal, slakt) = s.riv();
    // Har grafikkortet hängt sig blir det gamla röret aldrig klart, och då
    // väntar varje ny klient för evigt.
    let (klart, vanta) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if vanta.recv_timeout(NERTID) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            avbryt("det gamla röret gick inte att stänga");
        }
    });
    drop(gammal);
    drop(klart);
    let ror = bygg(s, m.nod, matt, slakt)?;
    ror.p.set_state(gst::State::Playing)?;
    s.satt_kalla(Arc::new(ror));
    Ok(())
}

fn bygg(s0: &Strom, nod: u32, (b, h): (u16, u16), slakt: u32) -> Result<Ror, Fel> {
    // colorimetry (omfång:matris:kurva:primärfärger): kurvan 4 är samma
    // gamma 2,2 som Mutter lämnar. Med "bt709" räknar grafikkortet om
    // ljusstyrkan, och allt mörkt blir märkbart ljusare.
    // vbr och min-qp: med cbr fyller kodaren ut till full bithastighet med
    // nollor. Vid 22 blev text i filmrutorna märkbart mjuk.
    // Fler referensbilder sparar några procent men fördubblar kodtiden.
    // async=false: annars väntar hela röret på att varje utgång fått sin
    // första bild, och stillbilden får ingen förrän långt senare.
    let p = gst::parse::launch(&format!(
        "pipewiresrc path={nod} do-timestamp=true ! \
         capsfilter name=form ! \
         appsink name=fangst sync=false async=false max-buffers=1 drop=true \
         appsrc name=kod format=time is-live=true max-buffers=2 ! vapostproc ! \
         video/x-raw(memory:VAMemory),format=NV12,colorimetry=2:3:4:1 ! \
         vah264enc name=kodare target-usage=6 b-frames=0 ref-frames=1 rate-control=vbr target-percentage=90 min-qp=17 key-int-max=1024 cpb-size=2000 ! \
         video/x-h264,stream-format=byte-stream,alignment=au ! appsink name=ut sync=false async=false \
         appsrc name=still format=time is-live=true max-buffers=1 ! vapostproc ! video/x-raw,format=RGBx,colorimetry=1:1:4:1 ! \
         appsink name=still_ut sync=false async=false max-buffers=1 drop=true"
    ))?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "inte en pipeline")?;
    fn hitta<T: IsA<gst::Element>>(p: &gst::Pipeline, n: &str) -> Result<T, Fel> {
        p.by_name(n).and_then(|e| e.downcast::<T>().ok()).ok_or_else(|| format!("{n} saknas").into())
    }
    hitta::<gst::Element>(&p, "form")?.set_property("caps", fangstformat(b, h)?);
    let senast = Senast::default();
    let plats = senast.clone();
    let s = s0.clone();
    hitta::<AppSink>(&p, "fangst")?.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |a| {
                let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                *plats.lock().unwrap() = Some(b);
                s.ny_bild(slakt);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    let s = s0.clone();
    hitta::<AppSink>(&p, "ut")?.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |a| {
                let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let buf = b.buffer().ok_or(gst::FlowError::Error)?;
                let data = buf.map_readable().map_err(|_| gst::FlowError::Error)?.to_vec();
                let nyckel = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
                s.video_klar(slakt, nyckel, data);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    let s = s0.clone();
    hitta::<AppSink>(&p, "still_ut")?.set_callbacks(
        AppSinkCallbacks::builder()
            .new_sample(move |a| {
                let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                if let Err(e) = lamna(&s, &b, slakt) {
                    eprintln!("stillbild: {e}");
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    // En trasig GPU-kontext eller ett försvunnet PipeWire läker inte av
    // sig självt. Börja om från början i en ny process.
    let s = s0.clone();
    let buss = p.bus().ok_or("buss saknas")?;
    std::thread::spawn(move || {
        for m in buss.iter_timed(gst::ClockTime::NONE) {
            match m.view() {
                gst::MessageView::Error(e) => {
                    if s.galler(slakt) {
                        eprintln!("GStreamer: {} ({:?})", e.error(), e.debug());
                        std::process::exit(1);
                    }
                    return;
                }
                gst::MessageView::StateChanged(t) if t.current() == gst::State::Null || !s.galler(slakt) => {
                    return;
                }
                _ => {}
            }
        }
    });
    Ok(Ror {
        kod_in: hitta(&p, "kod")?,
        kodare: hitta(&p, "kodare")?,
        still_in: hitta(&p, "still")?,
        p,
        matt: (b, h),
        senast,
        pts: AtomicU64::new(0),
    })
}

fn lamna(s: &Strom, b: &gst::Sample, slakt: u32) -> Result<(), Fel> {
    let info = gstreamer_video::VideoInfo::from_caps(b.caps().ok_or("caps")?)?;
    let ram = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(b.buffer().ok_or("buffert")?, &info)?;
    s.ram_klar(
        slakt,
        info.width() as usize,
        info.height() as usize,
        ram.plane_stride()[0] as usize,
        ram.plane_data(0)?,
    );
    Ok(())
}
