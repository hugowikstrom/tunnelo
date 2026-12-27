//! Skärmfångst och kodning.
//!
//! Fångsten levererar skärmbilder som pekare till GPU-minne, och bara den
//! senaste sparas. En egen tråd (`pumpa`) för den vidare när linan har plats.
//! Därför kan sista bilden före en stillastående skärm aldrig gå förlorad, och
//! överhoppade bilder kostar ingenting.
//!
//! Allt visas förlustfritt, som rutor (`crate::rutor`). Räcker linan inte till
//! blir det färre bilder i sekunden, aldrig suddigare. Undantaget är rutor där
//! det spelas film: så länge det finns sådana kodas skärmen också som video,
//! och webbläsaren visar den bara just där.

use crate::bildlage::Bildlage;
use crate::farg;
use crate::flode::Flode;
use crate::mutter::{Fel, Mutter};
use crate::rutor::{foton_i_band, Rutminne, Svar, FILM_SLUT};
use crate::statistik::{self, Lage, Logg, Sekund, Tid};
use protokoll::rutor::{Ram, LITET, RUTA, STORT};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video::prelude::*;
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc};
use protokoll::{TillKlient, Val};
use std::collections::VecDeque;
use std::sync::{mpsc::Sender, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Så lång tid får en portion rutor ta på linan, och att räkna fram.
const PORTION: Duration = Duration::from_millis(120);
const RAKNETID: f64 = 60.0;
/// Trådar som kopierar skärmbilden från grafikkortet.
const LASTRADAR: usize = 4;
/// Så länge får grafikkortet på sig att lämna ifrån sig en skärmbild.
const LASTID: Duration = Duration::from_millis(250);
/// Hinner en bild inte fram på den här tiden, och skärmen ändrats, tas den nya
/// bilden i stället. Det som inte kommit med går då först.
const FOR_GAMMAL: Duration = Duration::from_millis(300);

/// GNOME ritar bara om det som ändrats, och lämnar ibland rester efter fönster.
/// När det varit lugnt så här länge begärs en hel omritning, och klienten får
/// en kontrollsumma att jämföra sin bild med.
const LUGNT: Duration = Duration::from_millis(250);
/// Resterna städas snabbare än så. Det kostar en omritning men ingen
/// kontrollsumma: efter så här lång stillhet, och så här ofta som mest när det
/// är lugnt respektive rör sig.
const STADA: Duration = Duration::from_millis(80);
const STADA_GLEST: Duration = Duration::from_millis(300);
const STADA_OFTA: Duration = Duration::from_millis(600);
/// Så ofta som mest, till exempel när en textmarkör blinkar.
const GRANSKA_GLEST: Duration = Duration::from_millis(900);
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
    bild: Bildlage,
    /// När skärmen senast lästes respektive gick till videokodaren.
    last: Instant,
    kodad: Instant,
    /// Skärmen på väg till `rutor`.
    /// Med rutorna som var foton innan färgerna minskades.
    ram: Option<(Ram, Vec<bool>)>,
    /// Storleken på rutmeddelanden som klienten inte kvitterat.
    /// Med tiden den skickades och allt som då var på väg.
    rut_ute: VecDeque<(usize, Instant, usize)>,
    /// Klienten visar, eller får strax, exakt det `rutor` tror.
    klar: bool,
    /// Skärmrutor där det spelas film, och om skärmen ändrats sedan videon.
    film: usize,
    ny_film: bool,
    /// När filmen kan ha stannat: titta en gång till.
    slut_vid: Option<Instant>,
    /// En skärmbild är på väg tillbaka från grafikkortet.
    laser: Option<Instant>,
    /// Minnet från en färdigräknad bild, till nästa.
    ledig: Vec<u32>,
    glom: bool,
    /// Minnet en återvändande klient säger sig ha.
    minne: (u32, u32),
    nr: u32,
    i_kodaren: VecDeque<(u32, Instant)>,
    vill_nyckel: bool,
    omrita: Option<Box<dyn Fn() + Send>>,
    /// Bilden har ändrats sedan senaste granskningen.
    ogranskad: bool,
    /// Något har ändrats sedan den senaste städningen.
    ostadad: bool,
    stadad: Instant,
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
    /// Skärmbilder som gått förlustfritt.
    pub skarpa: u64,
}

impl Inre {
    /// Färgerna ändrades: allt som syns ska skickas på nytt.
    fn nya_farger(&mut self) {
        self.ny = self.senast.is_some();
        self.klar = false;
        self.beratta_farger();
    }
    fn beratta_farger(&self) {
        if let Some(k) = &self.klient {
            let _ = k.ut.send(TillKlient::Farger(self.bild.farger() as u8).koda());
        }
    }
    fn satt_kbit(&self) {
        if let Some(r) = &self.ror {
            r.kodare.set_property("bitrate", self.flode.kbit.min(self.bild.tak()));
        }
    }
    fn linan_mattes(&mut self) {
        if self.bild.linan(self.flode.matt_lina(), Instant::now()) {
            self.nya_farger();
        }
    }
    /// En ny skärmbild går iväg.
    fn ny_bild(&mut self) {
        self.sek.nya += 1;
        let (b, h) = self.ror.as_ref().map_or((0, 0), |r| r.matt);
        self.sek.ra += b as u64 * h as u64 * 3;
    }
    /// `forsta`: meddelandet är bildens första, så de orörda är inte räknade.
    fn rutor_raknade(&mut self, s: &Svar, byte: usize, fyllnad: [u64; 6], forsta: bool, tid: Duration) {
        let TillKlient::Rutor { langd, .. } = &s.m else { return };
        self.sek.rutmedd += 1;
        self.sek.rut_byte += byte as u64;
        self.sek.rut_upp += *langd as u64 + s.foto[0] * (RUTA * RUTA * 3) as u64;
        self.sek.glomda += s.glomda;
        (0..2).for_each(|i| self.sek.foto[i] += s.foto[i]);
        (0..6).for_each(|i| self.sek.behov[i] += s.behov[i]);
        self.sek.film += self.film as u32;
        let ut = &mut self.sek.rutor;
        ut.iter_mut().zip(s.rutor).skip(!forsta as usize).for_each(|(a, b)| *a += b);
        self.sek.tid(Tid::Rakna, tid);
        self.lage.minne = fyllnad;
    }
    /// Flera portioner får vara på väg, annars styr linans svarstid takten.
    fn plats(&self) -> bool {
        let ute: usize = self.rut_ute.iter().map(|r| r.0).sum();
        let ryms = self.flode.lina() as usize * (PORTION + self.flode.rtt).as_millis() as usize / 8;
        self.rut_ute.is_empty() || self.rut_ute.len() < self.flode.fonster() && ute < ryms
    }
    fn rutor_ut(&mut self, b: Vec<u8>) {
        let ute = b.len() + self.rut_ute.iter().map(|r| r.0).sum::<usize>();
        self.rut_ute.push_back((b.len(), Instant::now(), ute));
        if let Some(k) = &self.klient {
            let _ = k.ut.send(b);
        }
    }
}

/// Lär sig hur många nya rutor som ryms i en portion.
struct Takt {
    byte: f64,
    ms: f64,
}

impl Takt {
    fn max(&self, kbit: u32) -> usize {
        let lina = kbit as f64 * PORTION.as_millis() as f64 / 8.0 / self.byte;
        lina.min(RAKNETID / self.ms).clamp(8.0, 1024.0) as usize
    }
    fn tog(&mut self, nya: usize, byte: usize, tid: Duration) {
        // Några få rutor säger mer om det fasta priset än om rutorna.
        if nya >= 8 {
            self.byte = (self.byte + byte as f64 / nya as f64) / 2.0 + 1.0;
            self.ms = (self.ms + tid.as_secs_f64() * 1e3 / nya as f64) / 2.0 + 0.001;
        }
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
                ror: None, slakt: 0, klient: None, flode: Flode::ny(nu), senast: None, ny: false, andrad: nu,
                bild: Bildlage::default(), last: nu, kodad: nu, ram: None, rut_ute: VecDeque::new(), klar: false, film: 0, ny_film: false, slut_vid: None, laser: None, ledig: Vec::new(), glom: true, minne: (0, 0), nr: 0, i_kodaren: VecDeque::new(), vill_nyckel: true,
                omrita: None, ogranskad: true, granskad: nu, ostadad: false, stadad: nu, facit_vid: None, vill_facit: false, pts: 0, rakna: Rakna::default(),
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
                (std::mem::take(&mut i.sek), Lage { matt, kbit: i.flode.kbit, lina: i.flode.lina(), bild: [i.bild.val() as u8, i.bild.farger() as u8], ..i.lage })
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
            (i.klar, i.laser, i.ram, i.film) = (false, None, None, 0);
            i.ror.take()
        });
        if let Some(r) = gammal {
            r.p.set_state(gst::State::Null)?;
        }
        let slakt = self.med(|i| i.slakt);
        let ror = self.bygg(m.nod, matt, slakt)?;
        ror.p.set_state(gst::State::Playing)?;
        self.med(|i| {
            i.vill_nyckel = true;
            if let Some(k) = &i.klient {
                let _ = k.ut.send(TillKlient::Strom { bredd: matt.0, hojd: matt.1 }.koda());
            }
            i.ror = Some(ror);
            i.satt_kbit();
        });
        Ok(())
    }

    fn bygg(&self, nod: u32, (b, h): (u16, u16), slakt: u32) -> Result<Ror, Fel> {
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
                            i.ny_film = true;
                            i.slut_vid = (i.film > 0).then(|| i.andrad + Duration::from_millis(FILM_SLUT + 30));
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
        // Nytt minne till varje bild kostar millisekunder i 4K.
        let (mut px, farger) = self.med(|i| (std::mem::take(&mut i.ledig), i.bild.farger().tabell()));
        px.resize(br * ho, 0);
        // Hela rader av rutor till varje tråd.
        let del = ho.div_ceil(LASTRADAR).next_multiple_of(RUTA);
        let foton = std::thread::scope(|t| {
            let mut tradar = Vec::new();
            for (ut, in_) in px.chunks_mut(del * br).zip(data.chunks(del * steg)) {
                tradar.push(t.spawn(move || {
                    for (ut, rad) in ut.chunks_mut(br).zip(in_.chunks(steg)) {
                        let rad = rad[..br * 4].chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255]));
                        ut.iter_mut().zip(rad).for_each(|(u, p)| *u = p);
                    }
                    let Some(t) = farger else { return Vec::new() };
                    let foton = ut.chunks(br * RUTA).flat_map(|b| foton_i_band(b, br)).collect();
                    ut.iter_mut().for_each(|p| *p = farg::byt(t, *p));
                    foton
                }));
            }
            tradar.into_iter().flat_map(|t| t.join().expect("lästråden")).collect()
        });
        self.med(|i| {
            if i.slakt != slakt {
                return;
            }
            i.laser = None;
            i.ram = Some((Ram { b: br, h: ho, px }, foton));
        });
        Ok(())
    }

    fn rutor(&self) {
        let (m, cv) = &*self.0;
        let mut minne = Rutminne::ny(LITET);
        let mut takt = Takt { byte: 3000.0, ms: 0.2 };
        loop {
            let mut i = cv.wait_while(m.lock().unwrap(), |i| i.ram.is_none() && !i.vill_facit).unwrap();
            if let Some((ram, foton)) = i.ram.take() {
                drop(i);
                cv.notify_all(); // nästa bild kan läsas medan den här räknas
                if let Err(e) = self.visa(&mut minne, &mut takt, &ram, foton) {
                    eprintln!("rutor: {e}");
                    self.glom_rutor();
                }
                self.med(|i| i.ledig = ram.px);
                continue;
            }
            // `klar` och inget på väg: minnet är det klienten ska visa.
            i.vill_facit = false;
            drop(i);
            let facit = minne.facit().koda();
            let i = m.lock().unwrap();
            if let Some(k) = i.klient.as_ref().filter(|_| i.klar && i.film == 0 && !i.glom) {
                let _ = k.ut.send(facit);
            }
        }
    }

    /// Skickar en skärmbild, i portioner om den är stor.
    fn visa(&self, minne: &mut Rutminne, takt: &mut Takt, ram: &Ram, foton: Vec<bool>) -> Result<(), Fel> {
        let (m, cv) = &*self.0;
        let borjan = Instant::now();
        let (mut forsta, mut tvinga) = (true, false);
        loop {
            let (har, kbit, film_efter) = self.med(|i| {
                let stort = i.klient.as_ref().is_some_and(|k| k.stort);
                let har = std::mem::take(&mut i.glom).then_some((i.minne, if stort { STORT } else { LITET }));
                (har, i.flode.lina(), i.bild.film_efter())
            });
            if let Some(har) = har {
                // En ny duk är tom även om minnet finns kvar.
                tvinga = true;
                if har != (minne.lage(), minne.storlek()) {
                    *minne = Rutminne::ny(har.1);
                }
            }
            minne.film_efter = film_efter;
            minne.foton.clone_from(&foton);
            let start = Instant::now();
            let plan = minne.planera(ram, forsta);
            let film = minne.film();
            if plan.tom() && !tvinga {
                self.med(|i| i.klar = true);
                return Ok(());
            }
            let s = minne.utfor(ram, plan, takt.max(kbit))?;
            let b = s.m.koda();
            let tid = start.elapsed();
            takt.tog(s.nya, b.len(), tid);
            // Minnet har räknat med rutorna. Bara en ny klient slipper dem.
            let mut i = m.lock().unwrap();
            if i.klient.is_none() {
                i.glom = true;
                return Ok(());
            }
            if i.glom {
                continue;
            }
            if film > 0 && i.film == 0 {
                i.ny_film = true; // filmen börjar med bilden vi nu ser
                if i.flode.film_borjar().is_some() {
                    i.satt_kbit();
                }
            }
            i.film = film;
            if forsta {
                i.rakna.skarpa += 1;
                i.ny_bild();
            }
            i.rakna.still += b.len() as u64;
            i.rutor_raknade(&s, b.len(), minne.fyllnad(), forsta, tid);
            (i.ogranskad, i.ostadad) = (true, true);
            i.rutor_ut(b);
            (forsta, tvinga) = (false, false);
            i.klar = s.kvar == 0;
            cv.notify_all();
            if i.klar {
                return Ok(());
            }
            let (mut i, tid) = cv.wait_timeout_while(i, Duration::from_secs(10), |i| !i.plats() && !i.glom && i.klient.is_some()).unwrap();
            if tid.timed_out() {
                i.rut_ute.clear();
            }
            if (i.ny || i.laser.is_some() || i.ram.is_some()) && borjan.elapsed() > FOR_GAMMAL {
                return Ok(());
            }
        }
    }

    fn pumpa(&self) {
        let (m, cv) = &*self.0;
        let mut i = m.lock().unwrap();
        loop {
            let nu = Instant::now();
            let aktiv = i.klient.as_ref().is_some_and(|k| !k.paus) && i.ror.is_some() && i.senast.is_some();
            let mut vanta = Duration::from_secs(5);
            if aktiv {
                vanta = self.granska(&mut i, nu).min(self.stada(&mut i, nu));
            }
            if aktiv {
                // En i taget på grafikkortet: läses samma skärmbild samtidigt
                // som den kodas kraschar drivrutinen ibland (Mesa 26.2).
                let kodar = i.i_kodaren.back().map(|k| k.1 + LASTID).filter(|t| nu < *t);
                if let Some(t) = kodar {
                    vanta = vanta.min(t - nu);
                }
                let mellan = i.bild.mellan();
                let kvar = |sist: Instant| (sist + mellan).saturating_duration_since(nu);
                let (kod_kvar, las_kvar) = (kvar(i.kodad), kvar(i.last));
                if i.ny && !las_kvar.is_zero() {
                    vanta = vanta.min(las_kvar);
                }
                if i.film > 0 && i.ny_film && !kod_kvar.is_zero() {
                    vanta = vanta.min(kod_kvar);
                }
                if i.film > 0 && (i.ny_film && kod_kvar.is_zero() || i.vill_nyckel) && i.laser.is_none() && i.flode.plats() {
                    self.koda(&mut i, nu);
                    continue;
                }
                if let Some(t) = i.slut_vid {
                    if nu >= t {
                        (i.slut_vid, i.ny) = (None, true);
                    } else {
                        vanta = vanta.min(t - nu);
                    }
                }
                if let Some(t) = i.laser {
                    if nu - t >= LASTID {
                        eprintln!("skärmbilden kom aldrig från grafikkortet, läser om");
                        (i.laser, i.ny) = (None, true);
                    } else {
                        vanta = vanta.min(LASTID - (nu - t));
                    }
                }
                if i.ny && las_kvar.is_zero() && i.laser.is_none() && kodar.is_none() && i.ram.is_none() && i.plats() {
                    i.ny = false;
                    self.las_skarm(&mut i);
                    continue;
                }
            }
            i = cv.wait_timeout(i, vanta).unwrap().0;
        }
    }

    /// Ser till att det klienten visar är hela sanningen. Returnerar hur länge
    /// det dröjer till nästa steg.
    fn granska(&self, i: &mut Inre, nu: Instant) -> Duration {
        let vila = i.klar && i.film == 0 && !i.ny && i.laser.is_none() && i.ram.is_none() && i.rut_ute.is_empty();
        if let Some(t) = i.facit_vid {
            if nu < t {
                return t - nu;
            }
            if vila {
                (i.facit_vid, i.vill_facit) = (None, true);
                self.0 .1.notify_all();
            } else if i.film > 0 {
                i.facit_vid = None; // det blir en ny granskning när filmen är slut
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

    /// Låter GNOME rita bort rester efter fönster. Returnerar som `granska`.
    fn stada(&self, i: &mut Inre, nu: Instant) -> Duration {
        if !i.ostadad || i.film > 0 {
            return Duration::from_secs(5);
        }
        let vila = i.klar && !i.ny && i.laser.is_none() && i.ram.is_none();
        let lugn = if vila { i.andrad + STADA } else { nu + STADA_OFTA };
        let nar = lugn.max(i.stadad + STADA_GLEST).min(i.stadad + STADA_OFTA);
        if nu < nar {
            return nar - nu;
        }
        i.stadad = nu;
        i.ostadad = !vila;
        if let Some(f) = &i.omrita {
            f();
        }
        STADA_GLEST
    }

    /// Hämtar skärmen från grafikkortet till `rutor`.
    fn las_skarm(&self, i: &mut Inre) {
        i.last = Instant::now();
        let (r, s) = (i.ror.as_ref().unwrap(), i.senast.as_ref().unwrap());
        i.laser = r.still_in.push_sample(s).is_ok().then(Instant::now);
    }

    fn koda(&self, i: &mut Inre, nu: Instant) {
        i.ny_film = false;
        i.kodad = nu;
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
            i.bild = Bildlage::default();
            i.beratta_farger();
            i.glom = true;
            i.minne = minne;
            i.sek = Sekund::default();
            i.lage = Lage { start: statistik::nu(), ..Lage::default() };
            i.ogranskad = true;
            i.klar = false;
            i.ny = i.senast.is_some();
            i.rut_ute.clear();
            i.flode = Flode::ny(Instant::now());
            i.vill_nyckel = true;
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
    pub fn kvitto(&self, nr: u32, eget: u16) {
        self.med(|i| {
            let ny = i.flode.kvitto(nr, Duration::from_millis(eget.into()), Instant::now());
            if let Some(t) = i.flode.senaste.take() {
                i.sek.tid(Tid::Video, t);
            }
            if ny.is_some() {
                i.satt_kbit();
            }
            i.linan_mattes();
        });
    }
    pub fn satt_omritare(&self, f: Box<dyn Fn() + Send>) {
        self.med(|i| i.omrita = Some(f));
    }
    pub fn rut_kvitto(&self, eget: u16) {
        self.med(|i| {
            if let Some((_, nar, ute)) = i.rut_ute.pop_front() {
                i.flode.rutor_framme(ute, nar.elapsed().saturating_sub(Duration::from_millis(eget.into())), Instant::now());
                i.sek.tid(Tid::Rutor, nar.elapsed());
                i.linan_mattes();
            }
        });
    }
    pub fn bildlage(&self, v: Val) {
        self.med(|i| {
            if i.bild.valj(v) {
                i.nya_farger();
            }
            i.satt_kbit();
        });
    }
    pub fn glom_rutor(&self) {
        self.med(|i| {
            i.glom = true;
            i.minne = (0, 0);
            i.klar = false;
            i.ny = i.senast.is_some();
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
                i.flode.borja_om(Instant::now());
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
    fn portionen_foljer_linan_och_processorn() {
        let mut t = Takt { byte: 3000.0, ms: 0.2 };
        assert_eq!(t.max(5_000), 25);
        assert_eq!(t.max(400_000), 300); // räknetiden sätter taket
        (0..20).for_each(|_| t.tog(100, 20_000, Duration::from_millis(5)));
        assert!((350..400).contains(&t.max(5_000)), "{}", t.max(5_000));
        assert_eq!(t.max(1), 8); // alltid framåt
    }
}
