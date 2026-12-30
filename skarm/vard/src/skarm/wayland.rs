//! Linux med Wayland. Inget program får se skärmen av sig självt där: det går
//! genom skrivbordets portal, som frågar användaren första gången. Svaret sparas
//! som en nyckel som portalen själv kan återkalla.

use super::{Fangst, Pekarform, Slut};
use crate::{konfig, sprak::t, Fel};
use ashpd::desktop::remote_desktop::{
    DeviceType, KeyState, NotifyPointerAxisOptions, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use futures_util::StreamExt;
use karna::session::Dator;
use karna::tecken;
use pipewire as pw;
use pw::spa::{self, param::ParamType, pod::Pod};
use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{channel, error::TrySendError, Receiver, Sender};

const LOV: &str = "portal";

pub fn har_lov() -> bool {
    konfig::las_fil(LOV).is_some()
}

enum Vill {
    Tangent(i32, bool),
    Keysym(i32, bool),
    Vila,
    /// Bildpunkter i strömmen.
    Mus(f64, f64),
    Knapp(i32, bool),
    Rulla(f64, f64),
    /// Allt före är utfört.
    Klar(mpsc::Sender<()>),
}

/// Med `stopp` utförs det bara så länge ingen tryckt Avbryt.
type Post = (Option<Arc<AtomicBool>>, Vill);
/// Så mycket får vänta på portalen. Mer bromsar klienten.
const KO: usize = 64;
/// Dit styrningen skickas. Byts när skärmen fångas på nytt.
static STYR: Mutex<Option<Sender<Post>>> = Mutex::new(None);

fn mata(stopp: Option<&Arc<AtomicBool>>, v: Vill) {
    let Some(s) = STYR.lock().unwrap().clone() else { return };
    let (borjan, mut p) = (Instant::now(), (stopp.cloned(), v));
    loop {
        // Svarar inte portalen får inte den som avbryter heller vänta på den.
        if stopp.map_or(borjan.elapsed() > Duration::from_secs(1), |s| s.load(Relaxed)) {
            return;
        }
        match s.try_send(p) {
            Err(TrySendError::Full(q)) => p = q,
            _ => return,
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

// --- Portalen ---------------------------------------------------------------

struct Oppnad {
    fd: OwnedFd,
    nod: u32,
    /// Strömmens mått i skrivbordets egna punkter, om portalen säger det.
    logisk: Option<(i32, i32)>,
}

/// Varför delningen tog slut, sett från portalen.
#[derive(Clone, Copy, PartialEq)]
enum Stangd {
    Nej,
    /// Portalen har stängt. Orsaken kontrolleras.
    Kollar,
    AvAgaren,
    /// Till exempel för att skärmen låstes.
    Annars,
}

/// GNOME stänger delningen när skärmen låses. Det är inte ett Avbryt.
async fn last() -> bool {
    let Ok(c) = ashpd::zbus::Connection::session().await else { return false };
    for (n, v) in [
        ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
        ("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver"),
    ] {
        let r = tokio::time::timeout(
            Duration::from_secs(1),
            c.call_method(Some(n), v, Some(n), "GetActive", &()),
        )
        .await;
        if let Ok(Ok(true)) = r.map(|r| r.and_then(|m| m.body().deserialize::<bool>())) {
            return true;
        }
    }
    false
}

/// Portalens förbindelse delas av hela programmet och dör med miljön den skapades
/// i. Därför en enda, som lever lika länge som programmet.
static TRADAR: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("portal")
        .enable_all()
        .build()
        .expect("trådar")
});

async fn portal(
    klar: mpsc::Sender<Result<Oppnad, Fel>>,
    vill: Receiver<Post>,
    matt: Arc<Mutex<(f64, f64)>>,
    stangd: Arc<Mutex<Stangd>>,
) {
    let start = async {
        let rd = RemoteDesktop::new().await?;
        let s = rd.create_session(Default::default()).await?;
        Ok::<_, Fel>((rd, s))
    };
    let start = tokio::time::timeout(Duration::from_secs(15), start).await;
    let (rd, s) = match start.unwrap_or_else(|_| Err("portalen svarar inte".into())) {
        Ok(v) => v,
        Err(e) => {
            let _ = klar.send(Err(e));
            return;
        }
    };
    let oppna = async {
        let sc = Screencast::new().await?;
        let lov = konfig::las_fil(LOV).and_then(|b| String::from_utf8(b).ok());
        let d = SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(lov.as_deref());
        rd.select_devices(&s, d).await?.response()?;
        let pekare = if sc.available_cursor_modes().await?.contains(CursorMode::METADATA) {
            CursorMode::METADATA
        } else {
            CursorMode::HIDDEN
        };
        sc.select_sources(
            &s,
            SelectSourcesOptions::default()
                .set_cursor_mode(pekare)
                .set_sources(SourceType::MONITOR)
                .set_multiple(false),
        )
        .await?
        .response()?;
        // Ett nej, eller en ruta som stängdes, är också ett svar.
        let r = rd.start(&s, None, Default::default()).await?.response().map_err(|e| match e {
            ashpd::Error::Response(_) => Fel::from(Slut::Nekad),
            e => e.into(),
        })?;
        // Nyckeln gäller en gång. Varje start ger en ny.
        if !r.devices().contains(DeviceType::KEYBOARD | DeviceType::POINTER) {
            // Spara inte svaret: då kommer frågan igen nästa gång.
            konfig::ta_bort_fil(LOV);
            eprintln!("{}", t("Skärmen kan visas men inte styras. Slå på ”Tillåt fjärrinteraktion” nästa gång skrivbordet frågar.",
                "The screen can be shown but not controlled. Turn on “Allow Remote Interaction” the next time the desktop asks."));
        } else if let Some(t) = r.restore_token() {
            konfig::skriv_fil(LOV, t.as_bytes())?;
        }
        let st = r.streams().first().ok_or("ingen skärm valdes")?;
        let o = Oppnad {
            fd: sc.open_pipe_wire_remote(&s, Default::default()).await?,
            nod: st.pipe_wire_node_id(),
            logisk: st.size(),
        };
        Ok::<_, Fel>((o, s.receive_closed().await?))
    };
    // Den som väntar ger upp efter en stund. Då ska frågan bort från skärmen.
    let svar = tokio::time::timeout(SVARSTID, oppna).await.unwrap_or_else(|_| Err(Slut::Nekad.into()));
    match svar {
        Err(e) => {
            let _ = klar.send(Err(e));
        }
        Ok((o, stangs)) => {
            let (nod, logisk) = (o.nod, o.logisk);
            if klar.send(Ok(o)).is_ok() {
                let mut stangs = std::pin::pin!(stangs);
                tokio::select! {
                    _ = styr(&rd, &s, nod, logisk, &matt, vill) => {}
                    _ = stangs.next() => {
                        *stangd.lock().unwrap() = Stangd::Kollar;
                        // Låset hinner efter.
                        tokio::time::sleep(Duration::from_millis(700)).await;
                        let v = if last().await { Stangd::Annars } else { Stangd::AvAgaren };
                        *stangd.lock().unwrap() = v;
                    }
                }
            }
        }
    }
    let _ = s.close().await; // skrivbordets egen markering om delning släcks
}

async fn styr(
    rd: &RemoteDesktop,
    s: &Session<RemoteDesktop>,
    nod: u32,
    logisk: Option<(i32, i32)>,
    matt: &Mutex<(f64, f64)>,
    mut vill: Receiver<Post>,
) {
    let lage = |ner| if ner { KeyState::Pressed } else { KeyState::Released };
    while let Some((stopp, v)) = vill.recv().await {
        // Efter Avbryt töms kön utan att något når datorn, utom det som släpper.
        if stopp.is_some_and(|s| s.load(Relaxed)) {
            continue;
        }
        let r = match v {
            Vill::Tangent(k, ner) => rd.notify_keyboard_keycode(s, k, lage(ner), Default::default()).await,
            Vill::Vila => {
                tokio::time::sleep(ANDRUM).await;
                Ok(())
            }
            Vill::Keysym(k, ner) => rd.notify_keyboard_keysym(s, k, lage(ner), Default::default()).await,
            Vill::Mus(x, y) => {
                let (b, h) = *matt.lock().unwrap();
                let (sx, sy) = logisk.map_or((1.0, 1.0), |l| (l.0 as f64 / b, l.1 as f64 / h));
                rd.notify_pointer_motion_absolute(s, nod, x * sx, y * sy, Default::default()).await
            }
            Vill::Knapp(k, ner) => rd.notify_pointer_button(s, k, lage(ner), Default::default()).await,
            Vill::Klar(k) => {
                let _ = k.send(());
                Ok(())
            }
            Vill::Rulla(x, y) => rd.notify_pointer_axis(s, x, y, NotifyPointerAxisOptions::default()).await,
        };
        if let Err(e) = r {
            eprintln!("portalen: {e}");
        }
    }
}

// --- Bilden -----------------------------------------------------------------

#[derive(Default)]
struct Bild {
    b: usize,
    h: usize,
    /// R G B x, tätt packat.
    px: Vec<u8>,
    nr: u64,
    pekare: Option<Pekarform>,
    slut: Option<String>,
}

pub struct Fanga {
    bild: Arc<Mutex<Bild>>,
    matt: (usize, usize),
    ut: Vec<u8>,
    sedd: u64,
    stopp: pw::channel::Sender<()>,
    trad: Option<std::thread::JoinHandle<()>>,
    stangd: Arc<Mutex<Stangd>>,
}
impl Fanga {
    /// Strömmen och portalen säger till var för sig: vänta in dem.
    fn varfor(&self, e: String) -> Fel {
        let borjan = Instant::now();
        loop {
            match *self.stangd.lock().unwrap() {
                Stangd::AvAgaren => return Slut::Stoppad.into(),
                Stangd::Annars => return e.into(),
                Stangd::Nej if borjan.elapsed() > Duration::from_millis(500) => return e.into(),
                Stangd::Kollar if borjan.elapsed() > Duration::from_secs(5) => return e.into(),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Fangst for Fanga {
    fn ny() -> Result<Self, Fel> {
        let (klar, oppnad) = mpsc::channel();
        let (till, vill) = channel(KO);
        let stangd = Arc::new(Mutex::new(Stangd::Nej));
        let st = stangd.clone();
        let punkter = Arc::new(Mutex::new((1.0, 1.0)));
        let p = punkter.clone();
        TRADAR.spawn(portal(klar, vill, p, st));
        // Användaren kan behöva svara på frågan om att dela skärmen.
        let o = oppnad.recv().map_err(|_| "portalen svarar inte")??;
        let bild = Arc::new(Mutex::new(Bild::default()));
        let (stopp, stoppad) = pw::channel::channel();
        let b = bild.clone();
        let trad = std::thread::Builder::new().name("pipewire".into()).spawn(move || {
            let r = strom(o, stoppad, b.clone());
            b.lock().unwrap().slut =
                Some(r.err().map_or("skärmdelningen avslutades".into(), |e| e.to_string()));
        })?;
        let mut f = Fanga { bild, matt: (0, 0), ut: vec![], sedd: 0, stopp, trad: Some(trad), stangd };
        for _ in 0..500 {
            std::thread::sleep(Duration::from_millis(10));
            let i = f.bild.lock().unwrap();
            if let Some(e) = &i.slut {
                return Err(e.clone().into());
            }
            if i.nr > 0 {
                let matt = (i.b, i.h);
                drop(i);
                f.matt = matt;
                *punkter.lock().unwrap() = (matt.0 as f64, matt.1 as f64);
                *STYR.lock().unwrap() = Some(till);
                return Ok(f);
            }
        }
        Err("skärmen gav ingen bild".into())
    }
    fn matt(&self) -> (usize, usize) {
        self.matt
    }
    fn andrad(&mut self) -> Result<bool, Fel> {
        let i = self.bild.lock().unwrap();
        if i.slut.is_some() || *self.stangd.lock().unwrap() != Stangd::Nej {
            let e = i.slut.clone().unwrap_or("delningen stängdes".into());
            drop(i);
            return Err(self.varfor(e));
        }
        if (i.b, i.h) != self.matt {
            return Err("skärmen bytte storlek".into());
        }
        Ok(std::mem::replace(&mut self.sedd, i.nr) != i.nr)
    }
    fn hamta(&mut self) -> Result<(&[u8], usize), Fel> {
        let i = self.bild.lock().unwrap();
        if (i.b, i.h) != self.matt {
            return Err("skärmen bytte storlek".into());
        }
        self.ut.clone_from(&i.px);
        Ok((&self.ut, self.matt.0 * 4))
    }
    fn pekare(&mut self) -> Option<Pekarform> {
        self.bild.lock().unwrap().pekare.take()
    }
}
impl Drop for Fanga {
    fn drop(&mut self) {
        *STYR.lock().unwrap() = None; // portalens slinga slutar, och delningen med den
        let _ = self.stopp.send(());
        if let Some(t) = self.trad.take() {
            let _ = t.join();
        }
    }
}

fn pod(o: spa::pod::Object) -> Result<Vec<u8>, Fel> {
    Ok(spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(vec![]),
        &spa::pod::Value::Object(o),
    )
    .map_err(|e| format!("{e:?}"))?
    .0
    .into_inner())
}

/// Så länge får frågan om att dela skärmen stå obesvarad.
const SVARSTID: Duration = Duration::from_secs(120);
const ANDRUM: Duration = Duration::from_millis(20);
/// Pekare upp till så här många punkter. Mutter kräver 384.
const PEKARE: i32 = 1024;
fn pekarplats(sida: i32) -> i32 {
    (size_of::<spa::sys::spa_meta_cursor>() + size_of::<spa::sys::spa_meta_bitmap>()) as i32 + sida * sida * 4
}

fn strom(o: Oppnad, stoppad: pw::channel::Receiver<()>, bild: Arc<Mutex<Bild>>) -> Result<(), Fel> {
    use spa::param::format::{FormatProperties as F, MediaSubtype, MediaType};
    use spa::param::video::{VideoFormat, VideoInfoRaw};
    use spa::utils::{Fraction, Rectangle, SpaTypes};
    pw::init();
    let slinga = pw::main_loop::MainLoopRc::new(None)?;
    let sammanhang = pw::context::ContextRc::new(&slinga, None)?;
    let karna = sammanhang.connect_fd_rc(o.fd, None)?;
    let s = pw::stream::StreamBox::new(
        &karna,
        "tunnelo-vard",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let _stopp = stoppad.attach(slinga.loop_(), {
        let s = slinga.clone();
        move |_| s.quit()
    });
    let (s1, s2) = (slinga.clone(), slinga.clone());
    let (b1, b2) = (bild.clone(), bild);
    let _lyssna = s
        .add_local_listener_with_user_data(VideoInfoRaw::default())
        .state_changed(move |_, _, _, ny| {
            use pw::stream::StreamState::*;
            if matches!(ny, Error(_) | Unconnected) {
                b1.lock().unwrap().slut = Some(format!("skärmströmmen: {ny:?}"));
                s1.quit();
            }
        })
        .param_changed(move |s, info, id, p| {
            let Some(p) = p else { return };
            if id != ParamType::Format.as_raw() || info.parse(p).is_err() {
                return;
            }
            let buffertar = spa::pod::object!(
                SpaTypes::ObjectParamBuffers,
                ParamType::Buffers,
                spa::pod::Property::new(
                    spa::sys::SPA_PARAM_BUFFERS_dataType,
                    spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                        spa::utils::ChoiceFlags::empty(),
                        spa::utils::ChoiceEnum::Flags {
                            default: 1 << spa::sys::SPA_DATA_MemFd | 1 << spa::sys::SPA_DATA_MemPtr,
                            flags: vec![]
                        },
                    )))
                )
            );
            let pekare = spa::pod::object!(
                SpaTypes::ObjectParamMeta,
                ParamType::Meta,
                spa::pod::Property::new(
                    spa::sys::SPA_PARAM_META_type,
                    spa::pod::Value::Id(spa::utils::Id(spa::sys::SPA_META_Cursor))
                ),
                spa::pod::Property::new(
                    spa::sys::SPA_PARAM_META_size,
                    spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                        spa::utils::ChoiceFlags::empty(),
                        spa::utils::ChoiceEnum::Range {
                            default: pekarplats(64),
                            min: pekarplats(1),
                            max: pekarplats(PEKARE)
                        },
                    )))
                )
            );
            let (Ok(a), Ok(b)) = (pod(buffertar), pod(pekare)) else { return };
            if let Err(e) = s.update_params(&mut [Pod::from_bytes(&a).unwrap(), Pod::from_bytes(&b).unwrap()])
            {
                eprintln!("skärmströmmen: {e}");
                s2.quit();
            }
        })
        .process(move |s, info| {
            // Bara den senaste bilden är intressant, men pekaren kan ligga i en äldre.
            // Säkert: varje buffert lämnas tillbaka en gång och används inte efteråt.
            unsafe {
                let mut sist = std::ptr::null_mut::<pw::sys::pw_buffer>();
                loop {
                    let b = s.dequeue_raw_buffer();
                    if b.is_null() {
                        break;
                    }
                    if let Some(p) = las_pekare((*b).buffer) {
                        b2.lock().unwrap().pekare = Some(p);
                    }
                    if !har_bild((*b).buffer) {
                        s.queue_raw_buffer(b);
                        continue;
                    }
                    if !sist.is_null() {
                        s.queue_raw_buffer(sist);
                    }
                    sist = b;
                }
                if !sist.is_null() {
                    las_bild((*sist).buffer, info, &mut b2.lock().unwrap());
                    s.queue_raw_buffer(sist);
                }
            }
        })
        .register()?;
    let format = pod(spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(F::MediaType, Id, MediaType::Video),
        spa::pod::property!(F::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            F::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::BGRA,
            VideoFormat::RGBA
        ),
        spa::pod::property!(
            F::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle { width: 1920, height: 1080 },
            Rectangle { width: 1, height: 1 },
            Rectangle { width: 8192, height: 8192 }
        ),
        spa::pod::property!(
            F::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 60, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: 120, denom: 1 }
        ),
    ))?;
    s.connect(
        spa::utils::Direction::Input,
        Some(o.nod),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut [Pod::from_bytes(&format).unwrap()],
    )?;
    slinga.run();
    Ok(())
}

unsafe fn har_bild(b: *const spa::sys::spa_buffer) -> bool {
    let b = &*b;
    if b.n_datas == 0 {
        return false;
    }
    let d = &*b.datas;
    !d.data.is_null()
        && (*d.chunk).size > 0
        && (*d.chunk).flags & spa::sys::SPA_CHUNK_FLAG_CORRUPTED as i32 == 0
}

unsafe fn las_bild(b: *const spa::sys::spa_buffer, info: &spa::param::video::VideoInfoRaw, ut: &mut Bild) {
    use spa::param::video::VideoFormat;
    let (d, c) = (&*(*b).datas, &*(*(*b).datas).chunk);
    let (bredd, hojd, steg) =
        (info.size().width as usize, info.size().height as usize, c.stride.max(0) as usize);
    let start = c.offset as usize;
    // Måtten kommer från en annan process: räkna efter innan minnet läses.
    if bredd == 0
        || hojd == 0
        || steg < bredd * 4
        || start + steg * (hojd - 1) + bredd * 4 > d.maxsize as usize
    {
        return;
    }
    let bgr = matches!(info.format(), VideoFormat::BGRx | VideoFormat::BGRA);
    let px = std::slice::from_raw_parts(d.data.cast::<u8>().add(start), steg * (hojd - 1) + bredd * 4);
    (ut.b, ut.h) = (bredd, hojd);
    ut.px.resize(bredd * hojd * 4, 255);
    for (u, p) in ut.px.chunks_exact_mut(bredd * 4).zip(px.chunks(steg)) {
        for (u, p) in u.chunks_exact_mut(4).zip(p.chunks_exact(4)) {
            u.copy_from_slice(&if bgr { [p[2], p[1], p[0], 255] } else { [p[0], p[1], p[2], 255] });
        }
    }
    ut.nr += 1;
}

unsafe fn las_pekare(b: *const spa::sys::spa_buffer) -> Option<Pekarform> {
    use spa::sys::*;
    let m = std::slice::from_raw_parts((*b).metas, (*b).n_metas as usize)
        .iter()
        .find(|m| m.type_ == SPA_META_Cursor)?;
    let n = m.size as usize;
    if m.data.is_null() || n < size_of::<spa_meta_cursor>() {
        return None;
    }
    let minne = std::slice::from_raw_parts(m.data.cast::<u8>(), n);
    let c = minne.as_ptr().cast::<spa_meta_cursor>().read_unaligned();
    // Noll betyder att formen är densamma som sist.
    if c.id == 0 || c.bitmap_offset == 0 {
        return None;
    }
    let bm = minne.get(c.bitmap_offset as usize..)?;
    if bm.len() < size_of::<spa_meta_bitmap>() {
        return None;
    }
    let i = bm.as_ptr().cast::<spa_meta_bitmap>().read_unaligned();
    let (b, h, steg) = (i.size.width as usize, i.size.height as usize, i.stride.max(0) as usize);
    let bgr = match i.format {
        SPA_VIDEO_FORMAT_RGBA => false,
        SPA_VIDEO_FORMAT_BGRA => true,
        _ => return None,
    };
    if b == 0 || h == 0 || b > 1024 || h > 1024 || steg < b * 4 {
        return None;
    }
    let px = bm.get(i.offset as usize..)?.get(..steg * (h - 1) + b * 4)?;
    let px = px
        .chunks(steg)
        .flat_map(|r| r[..b * 4].chunks_exact(4))
        .flat_map(|p| {
            let [r, g, bl, a] = if bgr { [p[2], p[1], p[0], p[3]] } else { [p[0], p[1], p[2], p[3]] };
            let hel = |v: u8| if a == 0 { 0 } else { (v as u32 * 255 / a as u32).min(255) as u8 };
            [hel(r), hel(g), hel(bl), a]
        })
        .collect();
    Some(Pekarform {
        b,
        h,
        x: c.hotspot.x.clamp(0, b as i32) as u16,
        y: c.hotspot.y.clamp(0, h as i32) as u16,
        px,
    })
}

// --- Styrningen ---------------------------------------------------------------

pub struct Styr {
    stopp: Arc<AtomicBool>,
    tangenter: BTreeSet<i32>,
    knappar: BTreeSet<i32>,
}

impl Styr {
    pub fn ny(stopp: Arc<AtomicBool>) -> Self {
        Styr { stopp, tangenter: BTreeSet::new(), knappar: BTreeSet::new() }
    }
    fn mata(&self, v: Vill) {
        mata(Some(&self.stopp), v);
    }
}

impl Dator for Styr {
    fn tangent(&mut self, kod: u16, ner: bool) {
        let k = kod as i32;
        if ner {
            self.tangenter.insert(k);
        } else {
            self.tangenter.remove(&k);
        }
        self.mata(Vill::Tangent(k, ner));
    }
    fn text(&mut self, t: &str) {
        let doda = sys_locale::get_locale()
            .is_some_and(|l| ["sv", "nb", "nn", "no", "da", "fi"].contains(&&l[..l.len().min(2)]));
        for syms in t.chars().map(|c| tecken::keysymer(c, doda)) {
            // Ett sammansatt tecken kan gå om det som skrevs strax före.
            let ihop = tecken::sammansatt(&syms);
            if ihop {
                self.mata(Vill::Vila);
            }
            for k in syms {
                self.mata(Vill::Keysym(k as i32, true));
                self.mata(Vill::Keysym(k as i32, false));
            }
            if ihop {
                self.mata(Vill::Vila);
            }
        }
    }
    fn mus(&mut self, x: u16, y: u16) {
        self.mata(Vill::Mus(x as f64, y as f64));
    }
    fn knapp(&mut self, knapp: u8, ner: bool) {
        // Webbläsarens numrering → evdevs BTN_*.
        let Some(&k) = [0x110, 0x112, 0x111, 0x113, 0x114].get(knapp as usize) else { return };
        if ner {
            self.knappar.insert(k);
        } else {
            self.knappar.remove(&k);
        }
        self.mata(Vill::Knapp(k, ner));
    }
    fn rulla(&mut self, dx: f32, dy: f32) {
        self.mata(Vill::Rulla(dx.clamp(-500., 500.) as f64, dy.clamp(-500., 500.) as f64));
    }
    fn slapp_allt(&mut self) {
        std::mem::take(&mut self.tangenter).into_iter().for_each(|k| mata(None, Vill::Tangent(k, false)));
        std::mem::take(&mut self.knappar).into_iter().for_each(|k| mata(None, Vill::Knapp(k, false)));
    }
    fn urklipp(&mut self, _: String) {}
}
impl Drop for Styr {
    fn drop(&mut self) {
        self.slapp_allt();
        // Den som avbryter ska veta att det är över när det ser ut så.
        let (klar, over) = mpsc::channel();
        mata(None, Vill::Klar(klar));
        let _ = over.recv_timeout(Duration::from_secs(1));
    }
}
