//! Skärmfångst och kodning.
//!
//! Två led i samma pipeline. Fångsten levererar skärmbilder som pekare till
//! GPU-minne, och bara den senaste sparas. En egen tråd (`pumpa`) matar
//! kodaren när flödeskontrollen säger att det finns plats. Därför kan sista
//! bilden före en stillastående skärm aldrig gå förlorad, och överhoppade
//! bilder kostar ingen kodning.
//!
//! Har klienten den skarpa bilden provas nästa ändring först som rutor, utan
//! video: `direkt`. Det passar text som skrivs eller rullas. Blir rutorna för
//! dyra tar videon över tills skärmen stannat och den skarpa bilden är framme.

use crate::flode::Flode;
use crate::mutter::{Fel, Mutter};
use crate::rutor::{Rutminne, Svar};
use crate::statistik::{self, Lage, Logg, Sekund, Tid};
use protokoll::rutor::{Ram, LITET, STORT};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use protokoll::TillKlient;
use std::collections::VecDeque;
use std::sync::{mpsc::Sender, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Bilder som kodas om efter att skärmen stannat. En räcker för att hämta upp
/// det grövsta; den förlustfria stillbilden kommer strax efter.
const PUTS: u8 = 1;
const PUTS_PAUS: Duration = Duration::from_millis(40);
/// Så länge ska skärmen vara stilla innan den görs skarp. Kortare än en
/// blinkande textmarkör, annars blir en editor aldrig skarp.
const STILL_EFTER: Duration = Duration::from_millis(300);
/// På en snabb lina: några bilders uppehåll. Var det för tidigt kostar det en
/// portion, som ändå ligger kvar i klientens minne.
const STILL_SNABBT: Duration = Duration::from_millis(60);
/// Från så här många kbit/s räknas linan som snabb.
const SNABB: u32 = 12_000;
/// Så lång tid får en portion rutor ta på linan. Rör sig skärmen under tiden
/// väntar videon som mest så här länge.
const PORTION: Duration = Duration::from_millis(120);
/// Så mycket får rutorna kosta i längden. Över det är videon billigare, till
/// exempel när ett fönster dras. Halva linan är också ett tak. Finns det gott
/// om plats är det skarpa värt mer, men högst en tredjedel av linan.
const DIREKT_KBIT: u32 = 3_000;
const DIREKT_SNABB: u32 = 20_000;
/// Tar rutorna längre än så att räkna fram, bild efter bild, flyter video bättre.
const DIREKT_TID: f64 = 15.0;

/// GNOME ritar bara om det som ändrats, och lämnar ibland rester efter fönster.
/// När det varit lugnt så här länge begärs en hel omritning, och klienten får
/// en kontrollsumma att jämföra sin bild med.
const LUGNT: Duration = Duration::from_millis(400);
/// Så ofta som mest, till exempel när en textmarkör blinkar.
const GRANSKA_GLEST: Duration = Duration::from_secs(2);
/// Så sällan som minst när något rör sig hela tiden.
const GRANSKA_OFTA: Duration = Duration::from_secs(3);
/// Så länge får omritningen på sig innan kontrollsumman räknas.
const OMRITNING: Duration = Duration::from_millis(150);

pub struct Klient {
    pub id: u64,
    pub ut: Sender<Vec<u8>>,
    pub paus: bool,
    /// Har råd med det stora rutminnet.
    pub stort: bool,
}

struct Ror {
    p: gst::Pipeline,
    kod_in: AppSrc,
    kodare: gst::Element,
    still_in: AppSrc,
    matt: (u16, u16),
}

struct Inre {
    ror: Option<Ror>,
    /// Räknas upp vid varje ombyggnad: sena svar från ett rivet rör känns igen.
    slakt: u32,
    klient: Option<Klient>,
    flode: Flode,
    senast: Option<gst::Sample>,
    ny: bool,
    andrad: Instant,
    putsat: u8,
    pushad: Instant,
    still: bool,
    /// Videobilden som stillbilden hör till, och skärmen på väg till `rutor`.
    still_nr: u32,
    still_ram: Option<Ram>,
    /// Storleken på rutmeddelanden som klienten inte kvitterat.
    /// Med tiden den skickades och allt som då var på väg.
    rut_ute: VecDeque<(usize, Instant, usize)>,
    /// Klienten visar, eller får strax, exakt det `rutor` tror.
    direkt: bool,
    /// En skärmbild är på väg tillbaka från grafikkortet.
    laser: bool,
    glom: bool,
    /// Minnet en återvändande klient säger sig ha.
    minne: (u32, u32),
    nr: u32,
    i_kodaren: VecDeque<(u32, Instant)>,
    vill_nyckel: bool,
    omrita: Option<Box<dyn Fn() + Send>>,
    /// Bilden har ändrats sedan senaste granskningen.
    ogranskad: bool,
    granskad: Instant,
    /// Omritningen är begärd; kontrollsumman ska räknas därefter.
    facit_vid: Option<Instant>,
    vill_facit: bool,
    pts: u64,
    rakna: Rakna,
    sek: Sekund,
    lage: Lage,
}

#[derive(Default, Clone, Copy)]
pub struct Rakna {
    pub bilder: u64,
    pub byte: u64,
    pub still: u64,
    /// Bilder som gått som rutor i stället för video.
    pub direkt: u64,
}

impl Inre {
    /// En ny skärmbild går iväg.
    fn ny_bild(&mut self) {
        self.sek.nya += 1;
        let (b, h) = self.ror.as_ref().map_or((0, 0), |r| r.matt);
        self.sek.ra += b as u64 * h as u64 * 3;
    }
    /// `forsta`: meddelandet är bildens första, så de orörda är inte räknade.
    fn rutor_raknade(&mut self, s: &Svar, byte: usize, fyllnad: [u64; 4], forsta: bool, tid: Duration) {
        let TillKlient::Rutor { langd, .. } = &s.m else { return };
        self.sek.rutmedd += 1;
        self.sek.rut_byte += byte as u64;
        self.sek.rut_upp += *langd as u64;
        self.sek.glomda += s.glomda;
        let ut = &mut self.sek.rutor;
        ut.iter_mut().zip(s.rutor).skip(!forsta as usize).for_each(|(a, b)| *a += b);
        self.sek.tid(Tid::Rakna, tid);
        self.lage.minne = fyllnad;
    }
    fn rutor_ut(&mut self, b: Vec<u8>) {
        let ute = b.len() + self.rut_ute.iter().map(|r| r.0).sum::<usize>();
        self.rut_ute.push_back((b.len(), Instant::now(), ute));
        if let Some(k) = &self.klient {
            let _ = k.ut.send(b);
        }
    }
}

/// Hur mycket rutorna får kosta. Fylls på med tiden, så att en enstaka stor
/// ändring går igenom men inte en ström av dem.
struct Kvot {
    byte: f64,
    tid: Instant,
    /// Räknetid per bild i ms, utjämnad över en pågående rörelse.
    ms: f64,
}

impl Kvot {
    fn rymmer(&mut self, pris: usize, kbit: u32, nu: Instant) -> bool {
        let tak = kbit as f64 * PORTION.as_millis() as f64 / 8.0;
        let takt = DIREKT_KBIT.min(kbit / 2).max((kbit / 3).min(DIREKT_SNABB)) as f64 * 125.0;
        self.byte = (self.byte + (nu - self.tid).as_secs_f64() * takt).min(tak);
        if nu - self.tid > Duration::from_millis(200) {
            self.ms = 0.0;
        }
        self.tid = nu;
        pris as f64 <= self.byte && self.ms <= DIREKT_TID
    }
    fn tog(&mut self, tid: Duration) {
        self.ms = self.ms * 0.8 + tid.as_secs_f64() * 200.0;
    }
}

/// De GPU-format som både Mutter och bildomvandlaren klarar. Fångsten slutar i
/// en appsink, som inte har några egna krav, och då vet PipeWire inte vad den
/// ska välja. Listan frågas ur drivrutinen eftersom den beror på grafikkortet.
fn fangstformat(b: u16, h: u16) -> Result<gst::Caps, Fel> {
    let mall = gst::ElementFactory::make("vapostproc").build()?.static_pad("sink").ok_or("sink")?.pad_template_caps();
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

#[derive(Clone)]
pub struct Strom(Arc<(Mutex<Inre>, Condvar)>);

impl Strom {
    pub fn ny() -> Self {
        let nu = Instant::now();
        let s = Strom(Arc::new((
            Mutex::new(Inre {
                ror: None, slakt: 0, klient: None, flode: Flode::ny(nu), senast: None, ny: false, andrad: nu, putsat: PUTS,
                pushad: nu, still: true, still_nr: 0, still_ram: None, rut_ute: VecDeque::new(), direkt: false, laser: false, glom: true, minne: (0, 0), nr: 0, i_kodaren: VecDeque::new(), vill_nyckel: true,
                omrita: None, ogranskad: true, granskad: nu, facit_vid: None, vill_facit: false, pts: 0, rakna: Rakna::default(),
                sek: Sekund::default(), lage: Lage::default(),
            }),
            Condvar::new(),
        )));
        let t = s.clone();
        std::thread::Builder::new().name("pump".into()).spawn(move || t.pumpa()).unwrap();
        let t = s.clone();
        std::thread::Builder::new().name("rutor".into()).spawn(move || t.rutor()).unwrap();
        let t = s.clone();
        std::thread::Builder::new().name("statistik".into()).spawn(move || t.statistik()).unwrap();
        s
    }

    /// Skriver en rad i sekunden medan någon tittar. Händer inget räcker var
    /// tionde, så att svarstiden ändå syns.
    fn statistik(&self) {
        let Some(mut logg) = Logg::ny() else { return };
        let mut tysta = 0;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let (s, l) = {
                let mut i = self.0 .0.lock().unwrap();
                if i.klient.is_none() {
                    i.sek = Sekund::default();
                    continue;
                }
                tysta = if i.sek.tyst() { tysta + 1 } else { 0 };
                if tysta % 10 != 0 {
                    continue;
                }
                let matt = i.ror.as_ref().map_or((0, 0), |r| r.matt);
                (std::mem::take(&mut i.sek), Lage { matt, kbit: i.flode.kbit, lina: i.flode.lina(), ..i.lage })
            };
            if let Err(e) = logg.skriv(&s, &l) {
                eprintln!("statistik: {e}");
            }
        }
    }

    fn med<T>(&self, f: impl FnOnce(&mut Inre) -> T) -> T {
        let r = f(&mut self.0 .0.lock().unwrap());
        self.0 .1.notify_all();
        r
    }

    /// Ställer in skärmens storlek. Mutter tar storleken från mottagaren, och
    /// ett byte under gång får fångsten att stanna, så röret byggs om.
    pub fn storlek(&self, m: &Mutter, bredd: u16, hojd: u16) -> Result<(), Fel> {
        // Jämna tal för 4:2:0, och inom kodarens gränser.
        let matt = (bredd.clamp(320, 4096) & !1, hojd.clamp(240, 4096) & !1);
        if self.med(|i| i.ror.as_ref().is_some_and(|r| r.matt == matt)) {
            return Ok(());
        }
        let gammal = self.med(|i| {
            i.slakt += 1;
            i.senast = None;
            i.ny = false;
            i.i_kodaren.clear();
            (i.direkt, i.laser, i.still_ram) = (false, false, None);
            i.ror.take()
        });
        if let Some(r) = gammal {
            r.p.set_state(gst::State::Null)?;
        }
        let slakt = self.med(|i| i.slakt);
        let ror = self.bygg(m.nod, matt, slakt)?;
        ror.p.set_state(gst::State::Playing)?;
        self.med(|i| {
            ror.kodare.set_property("bitrate", i.flode.kbit);
            i.vill_nyckel = true;
            if let Some(k) = &i.klient {
                let _ = k.ut.send(TillKlient::Strom { bredd: matt.0, hojd: matt.1 }.koda());
            }
            i.ror = Some(ror);
        });
        Ok(())
    }

    fn bygg(&self, nod: u32, (b, h): (u16, u16), slakt: u32) -> Result<Ror, Fel> {
        // colorimetry (omfång:matris:kurva:primärfärger): kurvan 4 är samma
        // gamma 2,2 som Mutter lämnar. Med "bt709" räknar grafikkortet om
        // ljusstyrkan, och allt mörkt blir märkbart ljusare.
        // vbr och min-qp: med cbr fyller kodaren ut till full bithastighet med
        // nollor. Finare än 22 syns knappt i rörelse, och stillbilden tar vid.
        // Fler referensbilder sparar några procent men fördubblar kodtiden.
        // async=false: annars väntar hela röret på att varje utgång fått sin
        // första bild, och stillbilden får ingen förrän långt senare.
        let p = gst::parse::launch(&format!(
            "pipewiresrc path={nod} do-timestamp=true ! \
             capsfilter name=form ! \
             appsink name=fangst sync=false async=false max-buffers=1 drop=true \
             appsrc name=kod format=time is-live=true max-buffers=2 ! vapostproc ! \
             video/x-raw(memory:VAMemory),format=NV12,colorimetry=2:3:4:1 ! \
             vah264enc name=kodare target-usage=6 b-frames=0 ref-frames=1 rate-control=vbr target-percentage=90 min-qp=22 key-int-max=1024 cpb-size=2000 ! \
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
        let s = self.clone();
        hitta::<AppSink>(&p, "fangst")?.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    s.med(|i| {
                        if i.slakt == slakt {
                            i.senast = Some(b);
                            i.sek.fangade += 1;
                            i.sek.hoppade += i.ny as u32;
                            i.ny = true;
                            i.andrad = Instant::now();
                            i.putsat = 0;
                            i.still &= i.direkt;
                        }
                    });
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let s = self.clone();
        hitta::<AppSink>(&p, "ut")?.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buf = b.buffer().ok_or(gst::FlowError::Error)?;
                    let data = buf.map_readable().map_err(|_| gst::FlowError::Error)?.to_vec();
                    let nyckel = !buf.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    s.med(|i| {
                        if i.slakt != slakt {
                            return;
                        }
                        let Some((nr, borjan)) = i.i_kodaren.pop_front() else { return };
                        i.sek.tid(Tid::Kod, borjan.elapsed());
                        i.sek.video += 1;
                        i.sek.video_byte += data.len() as u64;
                        i.sek.nycklar += nyckel as u32;
                        i.flode.kodad(data.len());
                        i.rakna.bilder += 1;
                        i.rakna.byte += data.len() as u64;
                        if let Some(k) = &i.klient {
                            let _ = k.ut.send(TillKlient::Bild { nyckel, nr, data }.koda());
                        }
                    });
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let s = self.clone();
        hitta::<AppSink>(&p, "still_ut")?.set_callbacks(
            AppSinkCallbacks::builder()
                .new_sample(move |a| {
                    let b = a.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Err(e) = s.still_klar(&b, slakt) {
                        eprintln!("stillbild: {e}");
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // En trasig GPU-kontext eller ett försvunnet PipeWire läker inte av
        // sig självt. Börja om från början i en ny process.
        let s = self.clone();
        let buss = p.bus().ok_or("buss saknas")?;
        std::thread::spawn(move || {
            for m in buss.iter_timed(gst::ClockTime::NONE) {
                match m.view() {
                    gst::MessageView::Error(e) => {
                        if s.med(|i| i.slakt == slakt) {
                            eprintln!("GStreamer: {} ({:?})", e.error(), e.debug());
                            std::process::exit(1);
                        }
                        return;
                    }
                    gst::MessageView::StateChanged(t)
                        if t.current() == gst::State::Null || s.med(|i| i.slakt != slakt) =>
                    {
                        return;
                    }
                    _ => {}
                }
            }
        });
        Ok(Ror { kod_in: hitta(&p, "kod")?, kodare: hitta(&p, "kodare")?, still_in: hitta(&p, "still")?, p, matt: (b, h) })
    }

    fn still_klar(&self, b: &gst::Sample, slakt: u32) -> Result<(), Fel> {
        let info = gstreamer_video::VideoInfo::from_caps(b.caps().ok_or("caps")?)?;
        let buf = b.buffer().ok_or("buffert")?;
        let ram = gstreamer_video::VideoFrameRef::from_buffer_ref_readable(buf, &info)?;
        let (br, ho, steg) = (info.width() as usize, info.height() as usize, ram.plane_stride()[0] as usize);
        let data = ram.plane_data(0)?;
        let mut px = Vec::with_capacity(br * ho);
        for rad in data.chunks(steg).take(ho) {
            px.extend(rad[..br * 4].chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255])));
        }
        self.med(|i| {
            if i.slakt != slakt {
                return;
            }
            i.laser = false;
            if i.still && (i.direkt || !i.ny) {
                i.still_ram = Some(Ram { b: br, h: ho, px });
            }
        });
        Ok(())
    }

    /// Skickar stillbilden i portioner. Avbryts så fort skärmen ändras; det
    /// som redan nått klienten ligger kvar i dess minne till nästa gång.
    fn rutor(&self) {
        let (m, cv) = &*self.0;
        let mut minne = Rutminne::ny(LITET);
        let mut per_ruta = 3000;
        let mut kvot = Kvot { byte: 0.0, tid: Instant::now(), ms: 0.0 };
        loop {
            let (ram, nr, direkt) = {
                let mut i = cv.wait_while(m.lock().unwrap(), |i| i.still_ram.is_none() && !i.vill_facit).unwrap();
                if std::mem::take(&mut i.vill_facit) && i.still_ram.is_none() {
                    // `direkt` och inget på väg: minnet är det klienten ska visa.
                    let nr = i.still_nr;
                    drop(i);
                    let facit = minne.facit(nr).koda();
                    let i = m.lock().unwrap();
                    if let Some(k) = i.klient.as_ref().filter(|_| i.direkt && !i.glom) {
                        let _ = k.ut.send(facit);
                    }
                    continue;
                }
                let Some(ram) = i.still_ram.take() else { continue };
                (ram, i.still_nr, i.direkt)
            };
            cv.notify_all(); // nästa bild kan läsas medan den här räknas
            if direkt {
                if let Err(e) = self.direkt(&mut minne, &mut kvot, &ram, nr) {
                    eprintln!("rutor: {e}");
                    self.glom_rutor();
                }
                continue;
            }
            let (mut sok, mut forsta) = (true, true);
            loop {
                let har = self.med(|i| {
                    let stort = i.klient.as_ref().is_some_and(|k| k.stort);
                    std::mem::take(&mut i.glom).then_some((i.minne, if stort { STORT } else { LITET }))
                });
                if let Some((_, storlek)) = har.filter(|har| *har != (minne.lage(), minne.storlek())) {
                    minne = Rutminne::ny(storlek);
                    sok = false;
                }
                let kbit = m.lock().unwrap().flode.lina() as usize;
                let max = (kbit * PORTION.as_millis() as usize / 8 / per_ruta).clamp(4, 512);
                let borjan = Instant::now();
                let mut s = match minne.nasta(&ram, max, std::mem::take(&mut sok)) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("rutor: {e}");
                        self.med(|i| (i.glom, i.minne) = (true, (0, 0)));
                        break;
                    }
                };
                if let TillKlient::Rutor { efter, data, .. } = &mut s.m {
                    *efter = nr;
                    if s.nya > 0 {
                        per_ruta = (per_ruta + data.len() / s.nya) / 2 + 1;
                    }
                }
                let b = s.m.koda();
                let tid = borjan.elapsed();
                // Minnet har redan räknat med rutorna, så de ska skickas även
                // om skärmen hunnit ändras. Undantaget är en ny klient.
                let mut i = m.lock().unwrap();
                if i.glom {
                    if i.still_nr == nr && i.still {
                        continue;
                    }
                    break;
                }
                i.rakna.still += b.len() as u64;
                i.rutor_raknade(&s, b.len(), minne.fyllnad(), std::mem::take(&mut forsta), tid);
                i.rutor_ut(b);
                if s.kvar == 0 && i.still && i.still_nr == nr && !i.vill_nyckel {
                    i.direkt = true;
                    cv.notify_all();
                    break;
                }
                let aktuell = |i: &Inre| i.still && i.still_nr == nr && !i.ny && i.klient.is_some();
                let (mut i, tid) = cv.wait_timeout_while(i, Duration::from_secs(10), |i| i.rut_ute.len() > 1 && !i.glom && i.klient.is_some()).unwrap();
                if tid.timed_out() {
                    i.rut_ute.clear();
                }
                if s.kvar == 0 || !aktuell(&i) {
                    break;
                }
            }
        }
    }

    /// En skärmbild som rutor, utan video. Ryms den inte i kvoten är det bara
    /// planen som kastas, och videon tar över.
    fn direkt(&self, minne: &mut Rutminne, kvot: &mut Kvot, ram: &Ram, nr: u32) -> Result<(), Fel> {
        let borjan = Instant::now();
        let plan = minne.planera(ram, true);
        if plan.tom() {
            return Ok(());
        }
        let pris = plan.pris()?;
        let far = self.med(|i| {
            let far = i.direkt && !i.glom && kvot.rymmer(pris, i.flode.lina(), Instant::now());
            if !far && i.direkt {
                (i.direkt, i.still, i.ny, i.still_ram, i.andrad) = (false, false, true, None, Instant::now());
            }
            far
        });
        if !far {
            return Ok(());
        }
        let mut s = minne.utfor(ram, plan, usize::MAX)?;
        if let TillKlient::Rutor { efter, .. } = &mut s.m {
            *efter = nr;
        }
        let b = s.m.koda();
        kvot.byte -= b.len() as f64;
        let tid = borjan.elapsed();
        kvot.tog(tid);
        self.med(|i| {
            // Minnet har räknat med rutorna. Bara en ny klient slipper dem.
            if i.glom {
                return;
            }
            i.rakna.still += b.len() as u64;
            i.rakna.direkt += 1;
            i.ny_bild();
            i.rutor_raknade(&s, b.len(), minne.fyllnad(), true, tid);
            i.ogranskad = true;
            i.rutor_ut(b);
        });
        Ok(())
    }

    fn pumpa(&self) {
        let (m, cv) = &*self.0;
        let mut i = m.lock().unwrap();
        loop {
            let nu = Instant::now();
            let aktiv = i.klient.as_ref().is_some_and(|k| !k.paus) && i.ror.is_some() && i.senast.is_some();
            let mut vanta = Duration::from_secs(5);
            if aktiv {
                vanta = self.granska(&mut i, nu);
            }
            if aktiv && i.direkt && !i.vill_nyckel {
                // Flera får vara på väg, annars styr linans svarstid takten.
                let ute: usize = i.rut_ute.iter().map(|r| r.0).sum();
                let ryms = i.flode.lina() as usize * (PORTION + i.flode.rtt).as_millis() as usize / 8;
                let plats = i.rut_ute.is_empty() || i.rut_ute.len() < i.flode.fonster() && ute < ryms;
                if i.ny && !i.laser && i.still_ram.is_none() && plats {
                    i.ny = false;
                    self.las_skarm(&mut i);
                    continue;
                }
            } else if aktiv {
                let snabb = i.flode.lina() >= SNABB;
                if snabb {
                    i.putsat = PUTS; // den skarpa bilden är framme lika fort
                }
                let still_efter = if snabb { STILL_SNABBT } else { STILL_EFTER };
                let puts = i.putsat < PUTS && nu - i.pushad >= PUTS_PAUS;
                if (i.ny || i.vill_nyckel || puts) && i.flode.plats() {
                    self.koda(&mut i, nu);
                    continue;
                }
                if i.putsat < PUTS {
                    vanta = vanta.min(PUTS_PAUS);
                } else if !i.still {
                    let sedan = nu - i.andrad;
                    if sedan >= still_efter {
                        self.las_skarm(&mut i);
                    } else {
                        vanta = vanta.min(still_efter - sedan);
                    }
                }
            }
            i = cv.wait_timeout(i, vanta).unwrap().0;
        }
    }

    /// Ser till att det klienten visar är hela sanningen. Returnerar hur länge
    /// det dröjer till nästa steg.
    fn granska(&self, i: &mut Inre, nu: Instant) -> Duration {
        let vila = i.direkt && !i.ny && !i.laser && i.still_ram.is_none() && i.rut_ute.is_empty();
        if let Some(t) = i.facit_vid {
            if nu < t {
                return t - nu;
            }
            if vila {
                (i.facit_vid, i.vill_facit) = (None, true);
                self.0 .1.notify_all();
            } else if !i.direkt {
                i.facit_vid = None; // videon tog över; det blir en ny granskning
            }
        }
        if !i.ogranskad {
            return Duration::from_secs(5);
        }
        let lugn = if vila { i.andrad + LUGNT } else { nu + GRANSKA_OFTA };
        let nar = lugn.max(i.granskad + GRANSKA_GLEST).min(i.granskad + GRANSKA_OFTA);
        if nu < nar {
            return nar - nu;
        }
        i.granskad = nu;
        i.facit_vid = Some(nu + OMRITNING);
        // Mitt i en rörelse räcker det inte: då granskas slutbilden också.
        i.ogranskad = !vila;
        if let Some(f) = &i.omrita {
            f();
        }
        OMRITNING
    }

    /// Hämtar skärmen från grafikkortet till `rutor`.
    fn las_skarm(&self, i: &mut Inre) {
        i.still = true;
        i.still_nr = i.nr.wrapping_sub(1);
        let (r, s) = (i.ror.as_ref().unwrap(), i.senast.as_ref().unwrap());
        i.laser = r.still_in.push_sample(s).is_ok();
        i.direkt &= i.laser;
    }

    fn koda(&self, i: &mut Inre, nu: Instant) {
        (i.direkt, i.still_ram) = (false, None);
        if i.ny {
            i.ny = false;
            i.ny_bild();
        } else {
            i.putsat += 1;
        }
        i.pushad = nu;
        i.ogranskad = true;
        i.still = false; // den nya videobilden ritas över stillbilden
        let nr = i.nr;
        i.nr = i.nr.wrapping_add(1);
        i.i_kodaren.push_back((nr, nu));
        i.flode.skickad(nr, nu);
        i.pts += 16_666_667;
        let s = i.senast.as_ref().unwrap();
        // Grund kopia: samma GPU-minne, egen tidsstämpel.
        let Some(mut b) = s.buffer_owned() else { return };
        {
            let b = b.make_mut();
            b.set_pts(gst::ClockTime::from_nseconds(i.pts));
            b.set_dts(None);
            b.set_duration(gst::ClockTime::from_nseconds(16_666_667));
        }
        let r = i.ror.as_ref().unwrap();
        if i.vill_nyckel {
            i.vill_nyckel = false;
            let h = gstreamer_video::UpstreamForceKeyUnitEvent::builder().all_headers(true).build();
            r.kodare.send_event(h);
        }
        let Some(caps) = s.caps_owned() else { return };
        let ny = gst::Sample::builder().buffer(&b).caps(&caps);
        if let Err(e) = r.kod_in.push_sample(&ny.build()) {
            eprintln!("mata kodaren: {e}");
        }
    }

    // --- Klienten --------------------------------------------------------

    /// En i taget. Den nya tar över och den gamla får veta varför.
    pub fn anslut(&self, k: Klient, minne: (u32, u32)) {
        self.med(|i| {
            if let Some(g) = i.klient.take() {
                let _ = g.ut.send(TillKlient::Hejda("Skrivbordet öppnades i ett annat fönster.".into()).koda());
            }
            if let Some(r) = &i.ror {
                let _ = k.ut.send(TillKlient::Strom { bredd: r.matt.0, hojd: r.matt.1 }.koda());
            }
            i.klient = Some(k);
            i.glom = true;
            i.minne = minne;
            i.sek = Sekund::default();
            i.lage = Lage { start: statistik::nu(), ..Lage::default() };
            i.ogranskad = true;
            i.direkt = false;
            i.rut_ute.clear();
            i.putsat = 0;
            i.flode = Flode::ny(Instant::now());
            i.vill_nyckel = true;
            i.still = false;
            i.andrad = Instant::now();
        });
    }
    pub fn lamna(&self, id: u64) -> bool {
        self.med(|i| {
            let min = i.klient.as_ref().is_some_and(|k| k.id == id);
            if min {
                i.klient = None;
            }
            min
        })
    }
    pub fn ar_aktiv(&self, id: u64) -> bool {
        self.med(|i| i.klient.as_ref().is_some_and(|k| k.id == id))
    }
    pub fn skicka(&self, m: TillKlient) {
        self.med(|i| {
            if let Some(k) = &i.klient {
                let _ = k.ut.send(m.koda());
            }
        });
    }
    pub fn matt(&self, prov: &[(u8, u16)]) {
        self.0 .0.lock().unwrap().sek.klient(prov);
    }
    pub fn kvitto(&self, nr: u32) {
        self.med(|i| {
            let ny = i.flode.kvitto(nr, Instant::now());
            if let Some(t) = i.flode.senaste.take() {
                i.sek.tid(Tid::Video, t);
            }
            if let Some(kbit) = ny {
                if let Some(r) = &i.ror {
                    r.kodare.set_property("bitrate", kbit);
                }
            }
        });
    }
    pub fn satt_omritare(&self, f: Box<dyn Fn() + Send>) {
        self.med(|i| i.omrita = Some(f));
    }
    pub fn rut_kvitto(&self) {
        self.med(|i| {
            if let Some((_, nar, ute)) = i.rut_ute.pop_front() {
                i.flode.rutor_framme(ute, nar.elapsed());
                i.sek.tid(Tid::Rutor, nar.elapsed());
            }
        });
    }
    pub fn glom_rutor(&self) {
        self.med(|i| {
            i.glom = true;
            i.minne = (0, 0);
            i.still = false;
            i.direkt = false;
        });
    }
    pub fn nyckelbild(&self) {
        self.med(|i| i.vill_nyckel = true);
    }
    pub fn paus(&self, p: bool) {
        self.med(|i| {
            if let Some(k) = &mut i.klient {
                k.paus = p;
            }
            if !p {
                i.flode = Flode::ny(Instant::now());
                i.vill_nyckel = true;
            }
        });
    }
    pub fn lage(&self) -> (Rakna, u32, Duration) {
        self.med(|i| (i.rakna, i.flode.kbit, i.flode.rtt))
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn kvoten_foljer_linan() {
        let t = Instant::now();
        let bild = Duration::from_micros(16_667);
        let hur_lange = |pris: usize, kbit| {
            let mut k = Kvot { byte: 0.0, tid: t, ms: 0.0 };
            k.rymmer(0, kbit, t + Duration::from_secs(2));
            (0..600).take_while(|n| {
                let ok = k.rymmer(pris, kbit, t + Duration::from_secs(2) + bild * *n);
                k.byte -= pris as f64;
                ok
            }).count()
        };
        assert_eq!(hur_lange(3_000, 5_000), 600);
        // Ett fönster som dras: skarpt på en snabb lina, annars video.
        assert_eq!(hur_lange(14_000, 100_000), 600);
        assert!(hur_lange(14_000, 5_000) < 60);
        // En enstaka stor ändring går, men aldrig mer än linan hinner svälja.
        assert!(hur_lange(60_000, 5_000) >= 1);
        assert_eq!(hur_lange(60_000, 800), 0);
    }
}
