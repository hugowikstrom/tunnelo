//! Flödeskontroll. Bara räkning, inga trådar och ingen GStreamer, så att
//! reglerna går att prova.
//!
//! Strömmen går över TCP. Skickas mer än linan hinner med hamnar överskottet i
//! köer längs vägen, och då växer fördröjningen tills skrivbordet är
//! oanvändbart. Därför kvitterar klienten varje ritad bild, och agenten kodar
//! ingen ny förrän det finns plats. Bilder som hoppas över kostar ingenting:
//! nästa bild innehåller ändå allt som hänt.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const LAGST: u32 = 800;
pub const HOGST: u32 = 25_000;
const START: u32 = 5_000;
const LINA_HOGST: u32 = 400_000;
const LINA_MINNS: usize = 5;
/// Så mycket extra väntan som tyder på att köer byggs upp.
const KO: Duration = Duration::from_millis(45);

pub struct Flode {
    ute: VecDeque<(u32, Instant)>,
    /// Kortaste kvittotiden på sistone: linans egen fördröjning utan köer.
    bas: Option<Duration>,
    bas_sedan: Instant,
    pub rtt: Duration,
    /// Det senaste kvittots tid, outjämnad. Hämtas av statistiken.
    pub senaste: Option<Duration>,
    pub kbit: u32,
    /// De senaste mätningarna av linan, i kbit/s. `kbit` är bara vad videon
    /// behövt hittills.
    lina: VecDeque<u32>,
    andrad: Instant,
    /// Var fönstret fullt sedan sist? Utan det säger en låg fördröjning inget
    /// om att linan tål mer.
    pressad: bool,
    /// Bilder och byte ur kodaren sedan senaste bedömningen.
    bilder: u32,
    byte: usize,
}

impl Flode {
    pub fn ny(nu: Instant) -> Self {
        Flode {
            ute: VecDeque::new(),
            bas: None,
            bas_sedan: nu,
            rtt: Duration::ZERO,
            senaste: None,
            kbit: START,
            lina: VecDeque::new(),
            andrad: nu,
            pressad: false,
            bilder: 0,
            byte: 0,
        }
    }

    /// Vad linan tål, i kbit/s: den näst högsta av de senaste mätningarna. Det
    /// mesta som stör ger för låga tal, och en enstaka för hög får inte styra.
    pub fn lina(&self) -> u32 {
        let mut m: Vec<u32> = self.lina.iter().copied().collect();
        m.sort_unstable_by(|a, b| b.cmp(a));
        m.get(1).or(m.first()).copied().unwrap_or(self.kbit)
    }

    /// Som `lina`, men inget förrän den är mätt.
    pub fn matt_lina(&self) -> Option<u32> {
        (!self.lina.is_empty()).then(|| self.lina())
    }

    /// På en snabb lina beror en kö på att webbläsaren är upptagen. Sämre film
    /// hjälper inte mot det. Är linan inte mätt än gissas ingenting.
    fn golv(&self) -> u32 {
        if self.lina.is_empty() {
            LAGST
        } else {
            (self.lina() / 5).clamp(LAGST, HOGST)
        }
    }

    /// Filmen börjar: gå direkt till det linan bär, i stället för att visa
    /// suddig bild medan takten letar sig uppåt.
    pub fn film_borjar(&mut self) -> Option<u32> {
        let ny = self.kbit.max(self.golv());
        (std::mem::replace(&mut self.kbit, ny) != ny).then_some(ny)
    }

    /// En skarp portion är framme. `byte` är allt som var på väg när den
    /// skickades, med den själv. Små säger inget: de drunknar i svarstiden.
    pub fn rutor_framme(&mut self, byte: usize, tid: Duration, nu: Instant) {
        if byte < 16_000 {
            self.svarstid(tid, nu);
            return;
        }
        // Basen kan vara gammal. Mer än tre fjärdedelar får den inte dra av.
        let tid = tid.saturating_sub(self.bas.unwrap_or_default()).max(tid / 4).max(Duration::from_millis(1));
        if self.lina.len() == LINA_MINNS {
            self.lina.pop_front();
        }
        self.lina.push_back(
            (byte as f64 * 0.008 / tid.as_secs_f64()).clamp(LAGST as f64, LINA_HOGST as f64) as u32
        );
    }

    fn svarstid(&mut self, rtt: Duration, nu: Instant) {
        self.rtt = if self.rtt.is_zero() { rtt } else { (self.rtt * 7 + rtt) / 8 };
        // Basen glöms efter 10 s, annars låser ett ovanligt bra ögonblick
        // bithastigheten i botten när vägen blivit längre.
        if self.bas.is_none_or(|b| rtt < b) || nu - self.bas_sedan > Duration::from_secs(10) {
            self.bas = Some(rtt);
            self.bas_sedan = nu;
        }
    }

    /// Efter en paus: inget är på väg, men linan är densamma.
    pub fn borja_om(&mut self, nu: Instant) {
        *self = Flode { lina: std::mem::take(&mut self.lina), ..Flode::ny(nu) };
    }

    /// Bilder som får vara på väg: tillräckligt för 60 b/s över linans
    /// fördröjning, men aldrig så många att en kö kan gömma sig.
    pub fn fonster(&self) -> usize {
        let ms = self.bas.unwrap_or(Duration::from_millis(30)).as_millis() as usize;
        (ms / 16 + 3).clamp(3, 12)
    }

    pub fn plats(&mut self) -> bool {
        let p = self.ute.len() < self.fonster();
        if !p {
            self.pressad = true;
        }
        p
    }

    pub fn skickad(&mut self, nr: u32, nu: Instant) {
        self.ute.push_back((nr, nu));
    }

    pub fn kodad(&mut self, byte: usize) {
        self.bilder += 1;
        self.byte += byte;
    }

    /// Når kodaren upp mot taket? Den räknar med 60 bilder i sekunden.
    fn slar_i_taket(&self) -> bool {
        self.byte * 8 * 60 / self.bilder as usize > self.kbit as usize * 600
    }

    /// Returnerar ny bithastighet om den ändrats. Varje ändring får kodaren att
    /// börja om med en hel nyckelbild, ofta över 100 kB. Därför höjs den bara
    /// när den behövs, och i stora steg.
    ///
    /// `eget` är tiden webbläsaren lade på att avkoda och rita. En långsam
    /// webbläsare är ingen kö, och sämre film hjälper den inte.
    pub fn kvitto(&mut self, nr: u32, eget: Duration, nu: Instant) -> Option<u32> {
        let mut tid = None;
        // Ett kvitto gäller även alla tidigare bilder.
        while let Some(&(n, t)) = self.ute.front() {
            if n.wrapping_sub(nr) as i32 > 0 {
                break;
            }
            self.ute.pop_front();
            if n == nr {
                tid = Some(nu - t);
            }
        }
        let rtt = tid?;
        self.senaste = Some(rtt);
        self.svarstid(rtt.saturating_sub(eget), nu);
        let ko = self.rtt.saturating_sub(self.bas.unwrap());
        let forr = self.kbit;
        if ko > KO && nu - self.andrad > Duration::from_millis(400) {
            // Kön säger bara något om linan om videon var i närheten av att
            // fylla den. Annars var det webbläsaren som var upptagen.
            let takt = self.byte as f64 * 0.008 / (nu - self.andrad).as_secs_f64();
            self.kbit = (self.kbit * 6 / 10).max(self.golv());
            if takt * 2.0 > self.lina() as f64 {
                self.lina.iter_mut().for_each(|l| *l = (*l * 6 / 10).max(LAGST));
            }
            (self.bilder, self.byte) = (0, 0);
            self.andrad = nu;
        } else if ko < KO / 2 && self.bilder >= 20 && nu - self.andrad > Duration::from_millis(1500) {
            // Det som kom fram utan kö bär linan minst. Ett hack i webbläsaren
            // kan ha gett låga mätningar, och under film kommer inga nya.
            let takt = (self.byte as f64 * 0.008 / (nu - self.andrad).as_secs_f64()) as u32;
            if takt > self.lina() && !self.lina.is_empty() {
                self.lina.iter_mut().for_each(|l| *l = (*l).max(takt));
            }
            if self.slar_i_taket() {
                // Fullt fönster utan kö är en upptagen webbläsare. Då höjs det
                // bara så långt som linan redan visat att den bär.
                let mer = if self.pressad { self.golv() } else { self.kbit * 8 / 5 };
                self.kbit = mer.clamp(self.kbit, HOGST.max(self.kbit));
            }
            (self.bilder, self.byte) = (0, 0);
            self.pressad = false;
            self.andrad = nu;
        }
        (self.kbit != forr).then_some(self.kbit)
    }
}

#[cfg(test)]
mod prov {
    use super::*;
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn fullt_fonster_stoppar_och_kvitto_slapper() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        let n = f.fonster() as u32;
        for i in 0..n {
            assert!(f.plats());
            f.skickad(i, t);
        }
        assert!(!f.plats());
        f.kvitto(n - 1, ms(0), t + ms(20)); // gäller alla före också
        assert!(f.plats() && f.ute.is_empty());
    }

    #[test]
    fn film_far_det_linan_bar_och_ett_hack_glomms() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        assert_eq!(f.film_borjar(), None); // inget är mätt än
        (0..5).for_each(|_| f.rutor_framme(500_000, ms(40), t)); // 100 Mbit/s
        assert_eq!(f.film_borjar(), Some(20_000));
        assert_eq!(f.film_borjar(), None);
        // Webbläsaren stod still i sekunder: alla mätningar blev usla.
        let mut f = Flode::ny(t);
        (0..5).for_each(|_| f.rutor_framme(500_000, ms(5000), t));
        assert!(f.lina() < 1500);
        for i in 0..1500u32 {
            let nu = t + ms(i as u64 * 16);
            f.skickad(i, nu);
            f.kodad(f.kbit as usize * 1000 / 8 / 60);
            f.kvitto(i, ms(0), nu + ms(10));
        }
        assert!(f.lina() > 15_000, "{}", f.lina());
        assert_eq!(f.kbit, HOGST);
    }

    #[test]
    fn stilla_skarm_byter_aldrig_bithastighet() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        for i in 0..2000 {
            f.skickad(i, t + ms(i as u64 * 16));
            f.kodad(300);
            assert_eq!(f.kvitto(i, ms(0), t + ms(i as u64 * 16 + 10)), None);
        }
    }

    #[test]
    fn kobildning_sanker_och_lugn_lina_hojer() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        let (mut nu, mut nr) = (t, 0);
        let mut kor = |f: &mut Flode, antal, rtt| {
            for _ in 0..antal {
                f.skickad(nr, nu);
                f.kodad(f.kbit as usize * 1000 / 8 / 60);
                nu += ms(rtt);
                f.kvitto(nr, ms(0), nu);
                nr += 1;
            }
        };
        kor(&mut f, 200, 20);
        let hog = f.kbit;
        assert!(hog > START);
        kor(&mut f, 30, 200);
        assert!(f.kbit < hog, "{} ska vara under {hog}", f.kbit);
        assert!(f.kbit >= LAGST);
        kor(&mut f, 3000, 20);
        assert_eq!(f.kbit, HOGST);
    }

    #[test]
    fn langre_vag_ar_inte_en_ko_for_alltid() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        let mut nu = t;
        for nr in 0..400u32 {
            f.skickad(nr, nu);
            f.kodad(f.kbit as usize * 1000 / 8 / 60);
            nu += ms(if nr < 20 { 10 } else { 120 });
            f.kvitto(nr, ms(0), nu);
        }
        assert!(f.kbit > LAGST, "fastnade i botten");
    }

    #[test]
    fn linan_mats_pa_stora_portioner() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        assert_eq!(f.lina(), START);
        f.skickad(0, t);
        f.kvitto(0, ms(0), t + ms(20));
        f.rutor_framme(500, ms(21), t); // för liten för att säga något
        assert_eq!(f.lina(), START);
        f.rutor_framme(100_000, ms(40), t); // 100 kB på 20 ms = 40 Mbit/s
        assert_eq!(f.lina(), 40_000);
        for _ in 0..20 {
            f.rutor_framme(100_000, ms(820), t); // 1 Mbit/s
        }
        assert!(f.lina() < 1_300, "{}", f.lina());
    }

    #[test]
    fn okant_kvitto_ar_ofarligt() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        assert_eq!(f.kvitto(99, ms(0), t), None);
    }

    #[test]
    fn en_upptagen_webblasare_gor_inte_linan_smal() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        f.rutor_framme(100_000, ms(10), t);
        let lina = f.lina();
        // Små videobilder vars kvitton dröjer.
        let mut nu = t;
        for nr in 0..200u32 {
            f.skickad(nr, nu);
            f.kodad(500);
            nu += ms(if nr % 20 < 10 { 10 } else { 200 });
            f.kvitto(nr, ms(0), nu);
        }
        assert_eq!(f.lina(), lina);
    }

    #[test]
    fn langsam_avkodning_sanker_varken_film_eller_lina() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        let mut nu = t;
        for nr in 0..400u32 {
            f.skickad(nr, nu);
            f.kodad(f.kbit as usize * 1000 / 8 / 60);
            let eget = if nr % 40 < 20 { 2 } else { 400 };
            nu += ms(30 + eget);
            f.kvitto(nr, ms(eget), nu);
        }
        assert!(f.kbit >= START, "{}", f.kbit);
    }

    #[test]
    fn enstaka_matningar_styr_inte_linan() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        f.skickad(0, t);
        f.kvitto(0, ms(0), t + ms(20));
        for tid in [40, 40, 21, 40, 400, 820, 40, 40, 400, 21, 400, 40, 40] {
            f.rutor_framme(100_000, ms(tid), t); // 40 Mbit/s däremellan
            assert_eq!(f.lina(), 40_000);
        }
        for _ in 0..4 {
            f.rutor_framme(100_000, ms(820), t); // men blir den smal så märks det
        }
        assert_eq!(f.lina(), 1_000);
    }
}
