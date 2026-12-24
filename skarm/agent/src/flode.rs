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
    /// Uppmätt hastighet på linan. `kbit` är bara vad videon behövt hittills.
    lina: Option<u32>,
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
            lina: None,
            andrad: nu,
            pressad: false,
            bilder: 0,
            byte: 0,
        }
    }

    /// Vad linan tål, i kbit/s.
    pub fn lina(&self) -> u32 {
        self.lina.unwrap_or(self.kbit)
    }

    /// På en snabb lina beror en kö på att webbläsaren är upptagen. Sämre film
    /// hjälper inte mot det.
    fn golv(&self) -> u32 {
        (self.lina() / 8).clamp(LAGST, START)
    }

    /// En skarp portion är framme. `byte` är allt som var på väg när den
    /// skickades, med den själv. Små säger inget: de drunknar i svarstiden.
    pub fn rutor_framme(&mut self, byte: usize, tid: Duration, nu: Instant) {
        if byte < 16_000 {
            self.svarstid(tid, nu);
            return;
        }
        let tid = tid.saturating_sub(self.bas.unwrap_or_default()).max(Duration::from_millis(1));
        let nytt = (byte as f64 * 0.008 / tid.as_secs_f64()).clamp(LAGST as f64, LINA_HOGST as f64) as u32;
        // Tidtagningen rymmer även webbläsarens arbete, så den gissar hellre
        // för lågt än för högt. Därför väger en högre siffra tyngre.
        self.lina = Some(match self.lina {
            Some(l) if nytt < l => ((l as u64 * 3 + nytt as u64) / 4) as u32,
            Some(l) => ((l as u64 + nytt as u64) / 2) as u32,
            None => nytt,
        });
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
        *self = Flode { lina: self.lina, ..Flode::ny(nu) };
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
    pub fn kvitto(&mut self, nr: u32, nu: Instant) -> Option<u32> {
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
        self.svarstid(rtt, nu);
        let ko = self.rtt.saturating_sub(self.bas.unwrap());
        let forr = self.kbit;
        if ko > KO && nu - self.andrad > Duration::from_millis(400) {
            // Kön säger bara något om linan om videon var i närheten av att
            // fylla den. Annars var det webbläsaren som var upptagen.
            let takt = self.byte as f64 * 0.008 / (nu - self.andrad).as_secs_f64();
            self.kbit = (self.kbit * 6 / 10).max(self.golv());
            self.lina = self.lina.map(|l| if takt * 2.0 > l as f64 { (l * 6 / 10).max(LAGST) } else { l });
            (self.bilder, self.byte) = (0, 0);
            self.andrad = nu;
        } else if ko < KO / 2 && self.bilder >= 20 && nu - self.andrad > Duration::from_millis(1500) {
            if !self.pressad && self.slar_i_taket() {
                self.kbit = (self.kbit * 8 / 5).min(HOGST);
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
        f.kvitto(n - 1, t + ms(20)); // gäller alla före också
        assert!(f.plats() && f.ute.is_empty());
    }

    #[test]
    fn stilla_skarm_byter_aldrig_bithastighet() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        for i in 0..2000 {
            f.skickad(i, t + ms(i as u64 * 16));
            f.kodad(300);
            assert_eq!(f.kvitto(i, t + ms(i as u64 * 16 + 10)), None);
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
                f.kvitto(nr, nu);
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
            f.kvitto(nr, nu);
        }
        assert!(f.kbit > LAGST, "fastnade i botten");
    }

    #[test]
    fn linan_mats_pa_stora_portioner() {
        let t = Instant::now();
        let mut f = Flode::ny(t);
        assert_eq!(f.lina(), START);
        f.skickad(0, t);
        f.kvitto(0, t + ms(20));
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
        assert_eq!(f.kvitto(99, t), None);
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
            f.kvitto(nr, nu);
        }
        assert_eq!(f.lina(), lina);
    }
}
