//! Vad som skickas av skärmen, och när.
//!
//! Plattformen (`Kalla`) säger till när skärmen ändrats, och bara den senaste
//! bilden sparas. En egen tråd (`pumpa`) för den vidare när linan har plats.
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
use crate::rutor::{foton_i_band, Rutminne, Svar, FILM_SLUT};
use crate::snabb;
use crate::statistik::{self, Lage, Logg, Sekund, Tid};
use crate::Fel;
use protokoll::rutor::{Ram, LITET, RUTA, STORT};
use protokoll::{TillKlient, Val};
use std::collections::VecDeque;
use std::sync::{mpsc::Sender, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Så lång tid får en portion rutor ta på linan, och att räkna fram.
const PORTION: Duration = Duration::from_millis(120);
const RAKNETID: f64 = 60.0;
/// Trådar som läser skärmbilden från grafikkortet när färgerna ska räknas om.
const LASTRADAR: usize = 4;
/// Så länge får grafikkortet på sig att lämna ifrån sig en skärmbild.
const LASTID: Duration = Duration::from_millis(250);
/// Så många avläsningar i rad utan svar, fem sekunder, är en hängning.
const HANGER: u32 = 20;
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

/// Skärmen så som plattformen når den. Anropas med låset taget: svara aldrig
/// direkt, utan från en annan tråd.
pub trait Kalla: Send + Sync {
    fn matt(&self) -> (u16, u16);
    /// Hämta den senaste skärmbilden. Svaret kommer i `Strom::ram_klar`.
    fn las(&self) -> bool;
    /// Koda den senaste skärmbilden som H.264. Svaret kommer i `Strom::video_klar`.
    fn koda(&self, nyckel: bool);
    /// I kbit/s.
    fn bithastighet(&self, kbit: u32);
    /// Ingen skärmbild har kommit på flera sekunder fast det finns att hämta.
    fn hanger(&self) {}
}

struct Inre {
    kalla: Option<Arc<dyn Kalla>>,
    /// Räknas upp vid varje byte av källa: sena svar från en gammal känns igen.
    slakt: u32,
    klient: Option<Klient>,
    flode: Flode,
    /// Källan har lämnat minst en bild.
    har_bild: bool,
    ny: bool,
    andrad: Instant,
    /// När det äldsta som inte lästs än hände.
    ny_sedan: Instant,
    bild: Bildlage,
    /// När skärmen senast lästes respektive gick till videokodaren.
    last: Instant,
    kodad: Instant,
    /// Skärmen på väg till `rutor`.
    /// Med rutorna som var foton innan färgerna minskades.
    /// Sist rutornas avtryck, när avläsningen kunde räkna dem. Se `snabb`.
    ram: Option<(Ram, Vec<bool>, Option<Vec<u64>>)>,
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
    /// Avläsningar i rad som aldrig blev klara.
    missade: u32,
    /// En tangent eller ett klick som inte synts än.
    tryckt: Option<Instant>,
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
        self.ny = self.har_bild;
        self.klar = false;
        self.beratta_farger();
    }
    fn beratta_farger(&self) {
        if let Some(k) = &self.klient {
            let _ = k.ut.send(TillKlient::Farger(self.bild.farger() as u8).koda());
        }
    }
    fn satt_kbit(&self) {
        if let Some(k) = &self.kalla {
            k.bithastighet(self.flode.kbit.min(self.bild.tak()));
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
        let (b, h) = self.kalla.as_ref().map_or((0, 0), |k| k.matt());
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
        self.sek.tid(Tid::Packa, s.packtid);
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

#[derive(Clone)]
pub struct Strom(Arc<(Mutex<Inre>, Condvar)>);

impl Strom {
    pub fn ny() -> Self {
        let nu = Instant::now();
        let s = Strom(Arc::new((
            Mutex::new(Inre {
                kalla: None,
                slakt: 0,
                klient: None,
                flode: Flode::ny(nu),
                har_bild: false,
                ny: false,
                andrad: nu,
                ny_sedan: nu,
                bild: Bildlage::default(),
                last: nu,
                kodad: nu,
                ram: None,
                rut_ute: VecDeque::new(),
                klar: false,
                film: 0,
                ny_film: false,
                slut_vid: None,
                laser: None,
                missade: 0,
                tryckt: None,
                ledig: Vec::new(),
                glom: true,
                minne: (0, 0),
                nr: 0,
                i_kodaren: VecDeque::new(),
                vill_nyckel: true,
                omrita: None,
                ogranskad: true,
                granskad: nu,
                ostadad: false,
                stadad: nu,
                facit_vid: None,
                vill_facit: false,
                rakna: Rakna::default(),
                sek: Sekund::default(),
                lage: Lage::default(),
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
                let matt = i.kalla.as_ref().map_or((0, 0), |k| k.matt());
                (
                    std::mem::take(&mut i.sek),
                    Lage {
                        matt,
                        kbit: i.flode.kbit,
                        lina: i.flode.lina(),
                        bild: [i.bild.val() as u8, i.bild.farger() as u8],
                        ..i.lage
                    },
                )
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

    /// Tar bort källan inför ett byte, och ger numret som nästa ska svara med.
    pub fn riv(&self) -> (Option<Arc<dyn Kalla>>, u32) {
        self.med(|i| {
            i.slakt += 1;
            i.har_bild = false;
            i.ny = false;
            i.i_kodaren.clear();
            (i.klar, i.laser, i.ram, i.film) = (false, None, None, 0);
            (i.kalla.take(), i.slakt)
        })
    }
    pub fn kallans_matt(&self) -> Option<(u16, u16)> {
        self.med(|i| i.kalla.as_ref().map(|k| k.matt()))
    }
    pub fn galler(&self, slakt: u32) -> bool {
        self.med(|i| i.slakt == slakt)
    }
    pub fn satt_kalla(&self, k: Arc<dyn Kalla>) {
        self.med(|i| {
            let (bredd, hojd) = k.matt();
            i.vill_nyckel = true;
            if let Some(k) = &i.klient {
                let _ = k.ut.send(TillKlient::Strom { bredd, hojd }.koda());
            }
            i.kalla = Some(k);
            i.satt_kbit();
        });
    }

    /// Källan har en ny skärmbild.
    pub fn ny_bild(&self, slakt: u32) {
        self.med(|i| {
            if i.slakt == slakt {
                i.har_bild = true;
                i.sek.fangade += 1;
                // Efter en sekund är det inte troligt att det är svaret.
                if let Some(t) = i.tryckt.take().map(|t| t.elapsed()).filter(|t| t.as_millis() < 1000) {
                    i.sek.tid(Tid::Program, t);
                }
                i.sek.hoppade += i.ny as u32;
                i.andrad = Instant::now();
                if !std::mem::replace(&mut i.ny, true) {
                    i.ny_sedan = i.andrad;
                }
                i.ny_film = true;
                i.slut_vid = (i.film > 0).then(|| i.andrad + Duration::from_millis(FILM_SLUT + 30));
            }
        });
    }

    /// En kodad bild, som svar på `Kalla::koda` och i samma ordning.
    pub fn video_klar(&self, slakt: u32, nyckel: bool, data: Vec<u8>) {
        self.med(|i| {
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
    }

    /// Skärmbilden, som svar på `Kalla::las`: fyra byte per punkt, R G B och en
    /// som inte används, med `steg` byte per rad.
    pub fn ram_klar(&self, slakt: u32, br: usize, ho: usize, steg: usize, data: &[u8]) {
        // Nytt minne till varje bild kostar millisekunder i 4K.
        let (mut px, farger) = self.med(|i| (std::mem::take(&mut i.ledig), i.bild.farger().tabell()));
        px.resize(br * ho, 0);
        // Hela rader av rutor till varje tråd.
        // Med alla färger är avläsningen en ren kopiering, och då är det minnet
        // som sätter takten: uppmätt går två trådar lika fort som fyra, och de
        // övriga står bara och väntar.
        let tradar = if farger.is_some() { LASTRADAR } else { LASTRADAR.min(2) };
        let del = ho.div_ceil(tradar).next_multiple_of(RUTA);
        let band: Vec<(Vec<bool>, Option<Vec<u64>>)> = std::thread::scope(|t| {
            let mut tradar = Vec::new();
            for (ut, in_) in px.chunks_mut(del * br).zip(data.chunks(del * steg)) {
                tradar.push(t.spawn(move || {
                    // Avtrycken gäller bildpunkterna som de lästes. Med färre
                    // färger är det inte de som visas, och då får rutminnet
                    // jämföra själv.
                    let avtryck = snabb::las_band(ut, in_, br, steg, farger.is_none());
                    let Some(t) = farger else { return (Vec::new(), avtryck) };
                    let foton = ut.chunks(br * RUTA).flat_map(|b| foton_i_band(b, br)).collect();
                    ut.iter_mut().for_each(|p| *p = farg::byt(t, *p));
                    (foton, None)
                }));
            }
            tradar.into_iter().map(|t| t.join().expect("lästråden")).collect()
        });
        let avtryck: Option<Vec<u64>> =
            band.iter().map(|b| b.1.as_deref()).collect::<Option<Vec<_>>>().map(|a| a.concat());
        let foton = band.into_iter().flat_map(|b| b.0).collect();
        self.med(|i| {
            if i.slakt != slakt {
                return;
            }
            i.missade = 0;
            if let Some(t) = i.laser.take() {
                i.sek.tid(Tid::Las, t.elapsed());
            }
            i.ram = Some((Ram { b: br, h: ho, px }, foton, avtryck));
        });
    }

    fn rutor(&self) {
        let (m, cv) = &*self.0;
        let mut minne = Rutminne::ny(LITET);
        let mut takt = Takt { byte: 3000.0, ms: 0.2 };
        loop {
            let mut i = cv.wait_while(m.lock().unwrap(), |i| i.ram.is_none() && !i.vill_facit).unwrap();
            if let Some((ram, foton, avtryck)) = i.ram.take() {
                drop(i);
                cv.notify_all(); // nästa bild kan läsas medan den här räknas
                if let Err(e) = self.visa(&mut minne, &mut takt, &ram, foton, avtryck.as_deref()) {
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
    fn visa(
        &self,
        minne: &mut Rutminne,
        takt: &mut Takt,
        ram: &Ram,
        foton: Vec<bool>,
        avtryck: Option<&[u64]>,
    ) -> Result<(), Fel> {
        let (m, cv) = &*self.0;
        let borjan = Instant::now();
        let (mut forsta, mut tvinga) = (true, false);
        loop {
            let (har, kbit, film_efter, hart) = self.med(|i| {
                let stort = i.klient.as_ref().is_some_and(|k| k.stort);
                let har = std::mem::take(&mut i.glom).then_some((i.minne, if stort { STORT } else { LITET }));
                (har, i.flode.lina(), i.bild.film_efter(), i.bild.packa_hart())
            });
            if let Some(har) = har {
                // En ny duk är tom även om minnet finns kvar.
                tvinga = true;
                if har != (minne.lage(), minne.storlek()) {
                    *minne = Rutminne::med_packning(har.1, hart);
                }
            }
            if hart != minne.hart {
                // Färgerna byttes, så allt skickas ändå på nytt.
                *minne = Rutminne::med_packning(minne.storlek(), hart);
            }
            minne.film_efter = film_efter;
            minne.foton.clone_from(&foton);
            let start = Instant::now();
            let plan = minne.planera_med(ram, forsta, avtryck);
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
            let (mut i, tid) = cv
                .wait_timeout_while(i, Duration::from_secs(10), |i| {
                    !i.plats() && !i.glom && i.klient.is_some()
                })
                .unwrap();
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
            let aktiv = i.klient.as_ref().is_some_and(|k| !k.paus) && i.kalla.is_some() && i.har_bild;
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
                // Rutorna och filmen turas om. Annars står allt utanför filmen still.
                let rutornas =
                    i.ny && las_kvar.is_zero() && i.last <= i.kodad && i.ram.is_none() && i.plats();
                if i.film > 0
                    && !rutornas
                    && (i.ny_film && kod_kvar.is_zero() || i.vill_nyckel)
                    && i.laser.is_none()
                    && i.flode.plats()
                {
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
                        i.missade += 1;
                        if i.missade % HANGER == 0 {
                            i.kalla.as_ref().unwrap().hanger();
                        }
                    } else {
                        vanta = vanta.min(LASTID - (nu - t));
                    }
                }
                if i.ny
                    && las_kvar.is_zero()
                    && i.laser.is_none()
                    && kodar.is_none()
                    && i.ram.is_none()
                    && i.plats()
                {
                    i.ny = false;
                    let t = i.ny_sedan.elapsed();
                    i.sek.tid(Tid::Vanta, t);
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
        let vila =
            i.klar && i.film == 0 && !i.ny && i.laser.is_none() && i.ram.is_none() && i.rut_ute.is_empty();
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
        i.laser = i.kalla.as_ref().unwrap().las().then(Instant::now);
    }

    fn koda(&self, i: &mut Inre, nu: Instant) {
        i.ny_film = false;
        i.kodad = nu;
        let nr = i.nr;
        i.nr = i.nr.wrapping_add(1);
        i.i_kodaren.push_back((nr, nu));
        i.flode.skickad(nr, nu);
        let nyckel = std::mem::take(&mut i.vill_nyckel);
        i.kalla.as_ref().unwrap().koda(nyckel);
    }

    // --- Klienten --------------------------------------------------------

    /// En i taget. Den nya tar över och den gamla får veta varför.
    pub fn anslut(&self, k: Klient, minne: (u32, u32)) {
        self.med(|i| {
            if let Some(g) = i.klient.take() {
                let _ =
                    g.ut.send(TillKlient::Hejda("Skrivbordet öppnades i ett annat fönster.".into()).koda());
            }
            if let Some((bredd, hojd)) = i.kalla.as_ref().map(|k| k.matt()) {
                let _ = k.ut.send(TillKlient::Strom { bredd, hojd }.koda());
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
            i.ny = i.har_bild;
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
    /// En tangent eller ett klick kom från klienten.
    pub fn tryck(&self) {
        self.0 .0.lock().unwrap().tryckt.get_or_insert_with(Instant::now);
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
                i.flode.rutor_framme(
                    ute,
                    nar.elapsed().saturating_sub(Duration::from_millis(eget.into())),
                    Instant::now(),
                );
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
            i.ny = i.har_bild;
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

    /// Ett grafikkort som svarar på de första avläsningarna och sedan tystnar.
    struct Tyst {
        strom: Strom,
        svarar: Mutex<u32>,
        hangt: Sender<()>,
    }
    impl Kalla for Tyst {
        fn matt(&self) -> (u16, u16) {
            (64, 64)
        }
        fn las(&self) -> bool {
            let mut n = self.svarar.lock().unwrap();
            if *n > 0 {
                *n -= 1;
                let s = self.strom.clone();
                std::thread::spawn(move || s.ram_klar(0, 64, 64, 256, &[0; 64 * 256]));
            }
            true
        }
        fn koda(&self, _: bool) {}
        fn bithastighet(&self, _: u32) {}
        fn hanger(&self) {
            let _ = self.hangt.send(());
        }
    }

    #[test]
    fn ett_grafikkort_som_hanger_sig_upptacks() {
        // Statistiken får inte hamna bland de riktiga.
        std::env::set_var(
            "XDG_STATE_HOME",
            std::env::temp_dir().join(format!("tunnelo-prov-{}", std::process::id())),
        );
        let s = Strom::ny();
        let (hangt, svar) = std::sync::mpsc::channel();
        s.satt_kalla(Arc::new(Tyst { strom: s.clone(), svarar: Mutex::new(1), hangt }));
        let (ut, _in) = std::sync::mpsc::channel();
        s.anslut(Klient { id: 1, ut, paus: false, stort: false }, (0, 0));
        s.ny_bild(0);
        // Inte för en enstaka miss, men inom några sekunder.
        assert!(svar.recv_timeout(Duration::from_secs(2)).is_err());
        s.ny_bild(0);
        assert!(svar.recv_timeout(Duration::from_secs(10)).is_ok());
    }
}
