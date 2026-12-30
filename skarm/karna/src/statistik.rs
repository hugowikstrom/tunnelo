//! Mätvärden för statistiksidan: en rad JSON per sekund då något hände.
//!
//! Bara tal om trafiken, aldrig något om vad som visades. Raderna läggs i en
//! fil per dygn under `~/.local/state/tunnelo-skarm` och läses av Tunnelo.

use protokoll::matt;
use std::fmt::Write as _;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Dygn som sparas.
const SPARAS: u64 = 14;
const FACK: usize = 61;

/// Var i kedjan tiden mättes. Ordningen är den i `NAMN`. De fyra första kommer
/// från webbläsaren, som `protokoll::FranKlient::Matt`.
#[derive(Clone, Copy)]
pub enum Tid {
    Kod = 4,
    Rakna,
    /// Från att videobilden lämnas till kodaren tills kvittot är tillbaka.
    Video,
    /// Från att rutorna skickas tills kvittot är tillbaka.
    Rutor,
    /// Från att en tangent eller ett klick kom hit tills skärmen ändrades.
    Program,
    /// Från att skärmen ändrades tills den började läsas.
    Vanta,
    /// Från grafikkortet till minnet.
    Las,
    /// Den del av `Rakna` som är komprimering.
    Packa,
}
const NAMN: [&str; 12] =
    ["nat", "avkoda", "mala", "svar", "kod", "rakna", "video", "rutor", "program", "vanta", "las", "packa"];

/// Tider i fack som växer med en fjärdedels oktav från 0,25 ms. Då går sekunder
/// att slå ihop till timmar och ändå ge rätt median, på tio procent när.
#[derive(Clone, Copy)]
struct Hist([u32; FACK]);

fn fack(ms: f64) -> usize {
    ((ms.max(0.25) / 0.25).log2() * 4.0).round().min((FACK - 1) as f64) as usize
}

/// Sådant som räknas under en sekund.
#[derive(Clone, Copy)]
pub struct Sekund {
    /// Skärmbilder från GNOME, och de som ersattes innan de hann skickas.
    pub fangade: u32,
    pub hoppade: u32,
    /// Nya skärmbilder som gick iväg, och vad de väger okomprimerade.
    pub nya: u32,
    pub ra: u64,
    pub video: u32,
    pub video_byte: u64,
    pub nycklar: u32,
    pub rutmedd: u32,
    pub rut_byte: u64,
    /// Rutmeddelandena före zstd.
    pub rut_upp: u64,
    /// Skärmrutor: orörda, kända sedan tidigare, flyttade, liknande, helt nya.
    pub rutor: [u32; 5],
    /// Rutor som förrådet hunnit glömma när de behövdes igen.
    pub glomda: u32,
    /// Fotorutor och deras byte (ingår i `rut_byte`), och filmrutor.
    pub foto: [u64; 2],
    pub film: u32,
    /// Hur många nya rutor sedan det som behövdes igen låg, se `rutor::BEHOV`.
    pub behov: [u32; 6],
    /// Kontrollsummor som inte stämde: rutminnet, duken och videon. Och skalan som
    /// bilden visas i hos klienten, i promille.
    pub fel: [u32; 3],
    pub visas: u16,
    tider: [Hist; 12],
}

impl Default for Sekund {
    fn default() -> Self {
        Sekund {
            fangade: 0,
            hoppade: 0,
            nya: 0,
            ra: 0,
            video: 0,
            video_byte: 0,
            nycklar: 0,
            rutmedd: 0,
            rut_byte: 0,
            rut_upp: 0,
            rutor: [0; 5],
            glomda: 0,
            foto: [0; 2],
            film: 0,
            behov: [0; 6],
            fel: [0; 3],
            visas: 0,
            tider: [Hist([0; FACK]); 12],
        }
    }
}

/// Det som gäller just nu, till skillnad från det som räknas.
#[derive(Default, Clone, Copy)]
pub struct Lage {
    pub start: u64,
    pub matt: (u16, u16),
    pub kbit: u32,
    pub lina: u32,
    /// Rutminnet: använda platser, alla platser, byte i ordboken, dess tak,
    /// byte i förrådet och dess tak.
    pub minne: [u64; 6],
    /// Valt bildläge och färgerna som visas, som i protokollet.
    pub bild: [u8; 2],
}

impl Sekund {
    pub fn tid(&mut self, t: Tid, d: Duration) {
        self.tider[t as usize].0[fack(d.as_secs_f64() * 1e3)] += 1;
    }
    /// Mätvärden från webbläsaren, i tiondels millisekunder.
    pub fn klient(&mut self, prov: &[(u8, u16)]) {
        for &(t, v) in prov {
            match t {
                matt::FEL_MINNE => self.fel[0] += v as u32,
                matt::FEL_DUK => self.fel[1] += v as u32,
                matt::FEL_VIDEO => self.fel[2] += v as u32,
                matt::VISAS => self.visas = v,
                _ => {}
            }
        }
        for &(t, v) in prov.iter().filter(|p| p.0 < Tid::Kod as u8) {
            self.tider[t as usize].0[fack(v as f64 / 10.0)] += 1;
        }
    }
    pub fn tyst(&self) -> bool {
        self.fangade == 0 && self.video == 0 && self.rutmedd == 0
    }

    fn rad(&self, nu: u64, l: &Lage) -> String {
        let mut s = format!(
            "{{\"t\":{nu},\"start\":{},\"matt\":[{},{}],\"kbit\":{},\"lina\":{},\"minne\":{:?},\"bild\":{:?},\"fangade\":{},\"hoppade\":{},\"nya\":{},\
             \"ra\":{},\"video\":{},\"video_byte\":{},\"nycklar\":{},\"rutmedd\":{},\"rut_byte\":{},\"rut_upp\":{},\"rutor\":{:?},\"glomda\":{},\"foto\":{:?},\"film\":{},\"behov\":{:?},\"fel\":{:?},\"visas\":{},\"tider\":{{",
            l.start, l.matt.0, l.matt.1, l.kbit, l.lina, l.minne, l.bild, self.fangade, self.hoppade, self.nya, self.ra, self.video,
            self.video_byte, self.nycklar, self.rutmedd, self.rut_byte, self.rut_upp, self.rutor, self.glomda, self.foto, self.film, self.behov, self.fel, self.visas
        );
        let mut komma = "";
        for (n, h) in NAMN.iter().zip(&self.tider).filter(|(_, h)| h.0.iter().any(|v| *v > 0)) {
            let _ = write!(s, "{komma}\"{n}\":{{");
            let mut k2 = "";
            for (i, v) in h.0.iter().enumerate().filter(|(_, v)| **v > 0) {
                let _ = write!(s, "{k2}\"{i}\":{v}");
                k2 = ",";
            }
            s.push('}');
            komma = ",";
        }
        s.push_str("}}\n");
        s
    }
}

fn katalog() -> Option<PathBuf> {
    let bas = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(bas.join("tunnelo-skarm"))
}

pub fn nu() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub struct Logg {
    kat: PathBuf,
    dygn: u64,
}

impl Logg {
    pub fn ny() -> Option<Self> {
        Some(Logg { kat: katalog()?, dygn: 0 })
    }

    pub fn skriv(&mut self, s: &Sekund, l: &Lage) -> std::io::Result<()> {
        let nu = nu();
        // Dygn i UTC: namnet är bara till för att hitta och städa.
        if self.dygn != nu / 86400 {
            self.dygn = nu / 86400;
            std::fs::create_dir_all(&self.kat)?;
            for f in std::fs::read_dir(&self.kat)?.flatten() {
                let namn = f.file_name();
                let d = namn
                    .to_str()
                    .and_then(|n| n.strip_prefix("dygn-")?.strip_suffix(".jsonl")?.parse::<u64>().ok());
                if d.is_some_and(|d| d + SPARAS < self.dygn) {
                    std::fs::remove_file(f.path())?;
                }
            }
        }
        let bana = self.kat.join(format!("dygn-{}.jsonl", self.dygn));
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(bana)?
            .write_all(s.rad(nu, l).as_bytes())
    }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn facken_ar_jamna_och_inget_faller_utanfor() {
        assert_eq!((fack(0.0), fack(0.25), fack(0.5), fack(1.0)), (0, 0, 4, 8));
        assert_eq!((fack(f64::INFINITY), fack(1e9)), (FACK - 1, FACK - 1));
        for ms in [1.0, 7.3, 48.0, 900.0] {
            let ater = 0.25 * 2f64.powf(fack(ms) as f64 / 4.0);
            assert!((ater / ms - 1.0).abs() < 0.1, "{ms} blev {ater}");
        }
    }

    #[test]
    fn raden_ar_en_rad() {
        let mut s = Sekund::default();
        assert!(s.tyst());
        s.tid(Tid::Rutor, Duration::from_millis(1));
        s.klient(&[(0, 10), (3, 5), (4, 9), (255, 1)]); // agentens egna och okända räknas inte
        s.rutor = [1, 2, 3, 4, 5];
        let r = s.rad(17, &Lage::default());
        assert!(r.starts_with("{\"t\":17,") && r.ends_with("}\n") && r.lines().count() == 1);
        assert!(r.contains("\"rutor\":[1, 2, 3, 4, 5]"));
        assert!(r.contains("\"tider\":{\"nat\":{\"8\":1},\"svar\":{\"4\":1},\"rutor\":{\"8\":1}}"), "{r}");
    }
}
