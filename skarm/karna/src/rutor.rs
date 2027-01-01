//! Rutminnet: den skarpa stillbilden utan att skicka samma sak två gånger.
//!
//! Skärmen delas i rutor. Klienten har ett förråd med numrerade platser, och
//! det är agenten som bestämmer vad som ligger var. För varje ruta väljs det
//! billigaste som går:
//!
//! 1. den finns i förrådet: bara numret
//! 2. den har flyttats, till exempel i ett draget fönster: kopiera
//! 3. den liknar något i förra bilden: kopiera och byt punkterna som skiljer
//! 4. annars alla punkter, fotografier på ett eget vis
//!
//! Punkterna går genom en zstd-ström som aldrig börjar om, så allt som skickats
//! nyss fungerar som ordbok. Formatet står i `protokoll::rutor`.
//!
//! Är förrådet fullt slängs det som bara skymtat förbi först, till exempel lägena
//! under en rullning. Annars hade en minuts film trängt ut allt värt att minnas.
//!
//! Båda sidor gör samma sak med samma meddelanden i samma ordning, så de kan
//! inte glida isär. Meddelandena är numrerade. Kommer en klient tillbaka efter
//! ett avbrott och har läst allt fortsätter minnet, annars börjar båda om.

use protokoll::rutor::{
    vikt, Bitar, Ram, Storlek, Yta, FILM, FOLJER, FORM, FOTO, FOTOSTYCKE, HELA, MASK, RUTA, TOM, YTSTEG,
};
use protokoll::TillKlient;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::time::{Duration, Instant};
use zstd::stream::raw::{CParameter, Encoder, InBuffer, Operation, OutBuffer};

/// Det som räknas är tiden tills bilden är framme. Uppmätt på ett fönsterdrag i
/// skarp drift, 290 kB per bild: den hårda packningen tar 14 ms, den lätta 3–5.
/// På en hel arbetsdag blir den lätta 27 MB och den hårda 18. Den hårda lönar sig
/// alltså under ungefär 10 Mbit/s. Helt utan packning går det fortare först
/// över ungefär 350 Mbit/s.
const LATT: i32 = 1;
/// Med sökning i hela ordboken.
const HARD: i32 = 9;
/// Rutor som synts kortare än så, och aldrig kommit tillbaka, slängs först.
const SKYMT: u64 = 700;
/// Så många trådar packar foton.
const TRADAR: usize = 6;
/// Film är ändringar i rad (`Rutminne::film_efter`) med ett foto i, med högst så
/// många millisekunder emellan. Bredvid film räcker vad som helst.
const FILM_TAKT: u64 = 700;
/// Så många ändringar i rad med text gör den skarp, fast den rör sig.
const FILM_SKRIFT: u8 = 3;
/// Så många ändringar i rad krävs medan något flyttas på skärmen.
const FILM_FLYTT: u8 = 4;
/// Så länge ska den stå still för att bli skarp igen.
pub const FILM_SLUT: u64 = 200;
/// Statistikens gränser: hur många nya rutor sedan låg det som behövdes igen?
pub const BEHOV: [u64; 6] = [4096, 16384, 32768, 65536, 131_072, u64::MAX];

struct Plats {
    plats: u16,
    /// Senaste meddelandet då rutan var med på skärmen.
    serie: u32,
    vikt: u32,
    /// Millisekunder: när den kom, och när den senast lämnade skärmen.
    fodd: u64,
    sedd: u64,
    /// Har kommit tillbaka efter att ha lämnat skärmen.
    ater: bool,
    /// `Rutminne::klocka` när den lämnade skärmen.
    klocka: u64,
}

/// Hur det rör sig på en plats på skärmen.
#[derive(Clone, Copy, Default)]
struct Rorelse {
    andringar: u8,
    senast: u64,
    film: bool,
    summa: u64,
    /// Så många ändringar i rad som sett ut som text.
    skrift: u8,
    /// Där något rört sig sedan rutan blev film.
    yta: Yta,
}

pub struct Rutminne {
    /// Bestäms när minnet skapas: strömmen börjar aldrig om.
    pub hart: bool,
    id: u32,
    serie: u32,
    zstd: Option<Encoder<'static>>,
    platser: HashMap<u64, Plats>,
    lediga: Vec<u16>,
    /// Klientens senaste stillbild, så långt den är känd.
    forra: Ram,
    forra_karta: Vec<u16>,
    /// Avtrycket av varje ruta i `forra`, eller 0 när det inte är känt. Se `snabb`.
    forra_avtryck: Vec<u64>,
    /// Filmrutornas ytor som klienten har dem.
    forra_film: Vec<Yta>,
    /// Plats → ruta.
    nycklar: Vec<u64>,
    /// Förflyttningarna i den senaste bilden, vanligast först.
    flytt: Vec<(i32, i32)>,
    storlek: Storlek,
    /// Byte som gått genom zstd.
    packat: u64,
    /// Vad rutorna i förrådet tar i webbläsaren.
    byte: usize,
    /// Portioner som varje skärmruta fått vänta på att bli aktuell.
    vantat: Vec<u16>,
    rorelse: Vec<Rorelse>,
    pub film_efter: u8,
    /// Rutor som var foton innan färgerna minskades. Efteråt ser de ut som text.
    /// Tom när alla färger är med.
    pub foton: Vec<bool>,
    start: Instant,
    /// Räknar nya rutor. Med `utslangda` (ruta → klocka) går det att säga hur
    /// stort förrådet hade behövt vara. Bara för statistiken.
    klocka: u64,
    utslangda: HashMap<u64, u64>,
    #[cfg(test)]
    pub tid: Option<u64>,
}

pub struct Svar {
    pub m: TillKlient,
    /// Så lång tid tog komprimeringen.
    pub packtid: Duration,
    /// Rutor som ännu inte fått plats.
    pub kvar: usize,
    pub nya: usize,
    /// Bara för testerna.
    #[allow(dead_code)]
    pub kopior: usize,
    /// Skärmrutor: orörda, kända, flyttade, liknande, helt nya.
    pub rutor: [u32; 5],
    /// Nya rutor som funnits i förrådet tidigare.
    pub glomda: u32,
    /// Fotorutor och deras byte, och se `BEHOV`.
    pub foto: [u64; 2],
    pub behov: [u32; 6],
}

struct Saknad {
    nyckel: u64,
    bit: Box<Bitar>,
    /// Platserna på skärmen där rutan ska in.
    var: Vec<usize>,
    kalla: Kalla,
    /// Så mycket plats den tar i webbläsaren.
    vikt: usize,
}

enum Kalla {
    Kopia((u16, u16)),
    /// Kopiera från `fran`, sedan maskens punkter från det andra stället, och
    /// skicka de som ändå skiljer.
    Form {
        fran: (u16, u16),
        mask: Box<[u8; MASK]>,
        andra: Option<((u16, u16), Box<[u8; MASK]>)>,
    },
    Punkter,
    Foto,
}

pub struct Plan {
    karta: Vec<u16>,
    saknas: Vec<Saknad>,
    film: Vec<Yta>,
    lika: bool,
    /// Avtrycken av bildens rutor, om avläsningen räknade dem.
    avtryck: Option<Vec<u64>>,
    /// Bildpunkter som måste skickas, utöver fotona.
    #[cfg(test)]
    punkter: usize,
}

impl Plan {
    /// Finns inget att skicka? Mutter lämnar ibland samma bild igen.
    pub fn tom(&self) -> bool {
        self.lika
    }
}

impl Rutminne {
    /// Ett tomt minne som packar hårt, för smala linor.
    pub fn med_packning(st: Storlek, hart: bool) -> Self {
        Rutminne { hart, ..Self::ny(st) }
    }
    pub fn ny(storlek: Storlek) -> Self {
        // Slumpat, så att en klient aldrig förväxlar två minnen. 0 är "inget".
        let id = RandomState::new().hash_one(0) as u32 | 1;
        Rutminne {
            hart: false,
            id,
            serie: 0,
            zstd: None,
            platser: HashMap::new(),
            lediga: (0..storlek.platser as u16).rev().collect(),
            forra: Ram::default(),
            forra_karta: Vec::new(),
            forra_avtryck: Vec::new(),
            forra_film: Vec::new(),
            nycklar: vec![0; storlek.platser],
            flytt: Vec::new(),
            storlek,
            packat: 0,
            byte: 0,
            vantat: Vec::new(),
            rorelse: Vec::new(),
            film_efter: 4,
            foton: Vec::new(),
            start: Instant::now(),
            klocka: 0,
            utslangda: HashMap::new(),
            #[cfg(test)]
            tid: None,
        }
    }
    pub fn lage(&self) -> (u32, u32) {
        (self.id, self.serie)
    }

    pub fn storlek(&self) -> Storlek {
        self.storlek
    }
    fn nu(&self) -> u64 {
        #[cfg(test)]
        if let Some(t) = self.tid {
            return t;
        }
        self.start.elapsed().as_millis() as u64
    }
    /// Använda platser, alla platser, byte i ordboken, dess tak, och byte i
    /// förrådet och dess tak.
    pub fn fyllnad(&self) -> [u64; 6] {
        let tak = 1 << self.storlek.fonster;
        [
            self.platser.len() as u64,
            self.storlek.platser as u64,
            self.packat.min(tak),
            tak,
            self.byte as u64,
            self.storlek.byte as u64,
        ]
    }

    /// Hela bilden som klienten har den, enligt oss.
    pub fn facit(&self) -> TillKlient {
        TillKlient::Facit { id: self.id, serie: self.serie, summa: protokoll::rutor::summa(&self.forra.px) }
    }

    /// Skärmrutor som just nu är film.
    pub fn film(&self) -> usize {
        self.rorelse.iter().filter(|r| r.film).count()
    }

    /// Räknar ut vad som behövs för att visa `ram`, utan att ändra vad någon sida
    /// minns. `sok` letar efter flyttat innehåll och film, och ska vara sant en
    /// gång per bild.
    pub fn planera(&mut self, ram: &Ram, sok: bool) -> Plan {
        self.planera_med(ram, sok, None)
    }

    /// Som `planera`, med rutornas avtryck från `snabb::las_band`. En ruta vars
    /// avtryck är detsamma som förra gången är oförändrad, och då behöver varken
    /// den nya eller den förra bilden läsas för att få veta det. På en skärm där
    /// lite händer är det nästan alla.
    pub fn planera_med(&mut self, ram: &Ram, sok: bool, avtryck: Option<&[u64]>) -> Plan {
        let avtryck = avtryck.filter(|a| a.len() == ram.antal());
        if (self.forra.b, self.forra.h) != (ram.b, ram.h) {
            self.forra = Ram::svart(ram.b, ram.h);
            self.forra_karta = vec![TOM; ram.antal()];
            self.forra_avtryck = vec![0; ram.antal()];
            self.vantat = vec![0; ram.antal()];
            self.rorelse = vec![Rorelse::default(); ram.antal()];
        }
        let kol = ram.kolumner();
        let xy = |i: usize| (i % kol * RUTA, i / kol * RUTA);
        let mut karta = vec![TOM; ram.antal()];
        let mut saknas: Vec<Saknad> = Vec::new();
        let mut sedda: HashMap<u64, usize> = HashMap::new();
        let mut bit: Bitar = [0; RUTA * RUTA];
        let nu = self.nu();
        let (forra, forra_karta, forra_avtryck) = (&self.forra, &self.forra_karta, &self.forra_avtryck);
        let mut andrade = delat(ram.antal(), DELA_RUTOR, |i| {
            let (x, y) = xy(i);
            let n = RUTA.min(ram.b - x);
            // Det mesta har inte ändrats: jämför med förra bilden på plats. Med
            // avtryck från båda räcker de, annars bildpunkterna.
            let oandrad = || match avtryck {
                Some(a) if forra_avtryck[i] != 0 => a[i] == forra_avtryck[i],
                _ => (y..(y + RUTA).min(ram.h))
                    .all(|r| ram.px[r * ram.b + x..][..n] == forra.px[r * ram.b + x..][..n]),
            };
            if forra_karta[i] < FILM && oandrad() {
                return None;
            }
            let mut bit: Box<Bitar> = Box::new([0; RUTA * RUTA]);
            ram.ruta(x, y, &mut bit);
            Some((summera(&bit), bit))
        });
        // Där filmen var kan det nu rulla text, som aldrig står still. Enstaka
        // textrutor inne i en film får vara: de skulle bara göra den långsam.
        for i in 0..ram.antal() {
            if !self.rorelse[i].film {
                continue;
            }
            let (x, y) = xy(i);
            ram.ruta(x, y, &mut bit);
            let summa = summera(&bit);
            if summa != self.rorelse[i].summa {
                let yta =
                    if self.forra_karta[i] == TOM { HELA } else { andrad_yta(&bit, &self.forra, (x, y)) };
                let r = &mut self.rorelse[i];
                (r.summa, r.senast) = (summa, nu);
                r.skrift = if skrift(&bit) && !self.foton.get(i).is_some_and(|f| *f) {
                    (r.skrift + 1).min(FILM_SKRIFT)
                } else {
                    0
                };
                r.yta = forena(r.yta, yta);
            }
        }
        let ror_sig = |r: &&Rorelse| r.film && nu - r.senast < FILM_SLUT;
        let text = self.rorelse.iter().filter(ror_sig).filter(|r| r.skrift == FILM_SKRIFT).count();
        let mest_text = text * 2 > self.rorelse.iter().filter(ror_sig).count();
        let blir_text: Vec<bool> = (0..ram.antal())
            .map(|i| {
                let r = &self.rorelse[i];
                r.film && r.skrift == FILM_SKRIFT && (mest_text || filmgrannar(&self.rorelse, i, kol) < 2)
            })
            .collect();
        for (i, k) in karta.iter_mut().enumerate() {
            let (x, y) = xy(i);
            if self.rorelse[i].film {
                let r = &mut self.rorelse[i];
                if nu - r.senast < FILM_SLUT && !blir_text[i] {
                    *k = FILM;
                    continue;
                }
                *r = Rorelse::default();
            }
            let fk = self.forra_karta[i];
            if andrade[i].is_none() {
                if let Some(p) = self.platser.get(&self.nycklar[fk as usize]).filter(|p| p.plats == fk) {
                    *k = p.plats;
                    continue;
                }
            }
            let (nyckel, bit) = andrade[i].take().unwrap_or_else(|| {
                let mut bit: Box<Bitar> = Box::new([0; RUTA * RUTA]);
                ram.ruta(x, y, &mut bit);
                (summera(&bit), bit)
            });
            if let Some(p) = self.platser.get(&nyckel) {
                *k = p.plats;
            } else if let Some(&j) = sedda.get(&nyckel) {
                saknas[j].var.push(i);
            } else {
                sedda.insert(nyckel, saknas.len());
                saknas.push(Saknad { nyckel, bit, var: vec![i], kalla: Kalla::Punkter, vikt: 0 });
            }
        }
        // Det som väntat längst går först, annars kan en film överst hindra att
        // resten någonsin blir av.
        saknas.sort_by_key(|s| std::cmp::Reverse(self.vantat[s.var[0]]));
        let mut fynd = vec![None; saknas.len()];
        if sok && !saknas.is_empty() {
            // En rörelse fortsätter oftast likadant. Annars letar vi överallt
            // där något ändrats. Enstaka rutor är nästan aldrig en flytt.
            for (s, f) in saknas.iter().zip(&mut fynd) {
                let (x, y) = xy(s.var[0]);
                *f = self.flytt.iter().filter_map(|d| self.fran((x, y), *d)).find(|&(x, y)| {
                    self.forra.ruta(x as usize, y as usize, &mut bit);
                    bit == *s.bit
                });
            }
            let fa = |f: &[Option<(u16, u16)>]| f.iter().flatten().count() * 3 < saknas.len();
            if saknas.len() > 3 && fa(&fynd) {
                let alla = || saknas.iter().flat_map(|s| &s.var).map(|&i| xy(i));
                let (x0, y0) = (alla().map(|p| p.0).min().unwrap(), alla().map(|p| p.1).min().unwrap());
                let (x1, y1) =
                    (alla().map(|p| p.0).max().unwrap() + RUTA, alla().map(|p| p.1).max().unwrap() + RUTA);
                let yta = (x0, y0, x1.min(ram.b), y1.min(ram.h));
                // Ett fönster flyttas i ett stycke: några rutor räcker för att se vart.
                let steg = rorelser(&self.forra, yta, &saknas, xy);
                fynd = delat(saknas.len(), DELA_LIKA, |i| {
                    let mal = xy(saknas[i].var[0]);
                    steg.iter()
                        .filter_map(|d| self.fran(mal, *d))
                        .find(|p| ligger(&self.forra, *p, &saknas[i].bit))
                });
                if fa(&fynd) {
                    fynd = hitta(&self.forra, yta, &saknas);
                }
            }
            self.flytt = flyttar(&saknas, &fynd, xy);
            // Film som ett flyttat fönster lagt sig över är inte film längre.
            if !self.flytt.is_empty() && karta.contains(&FILM) {
                let mut sedda: HashMap<u64, usize> =
                    saknas.iter().enumerate().map(|(j, s)| (s.nyckel, j)).collect();
                for i in (0..ram.antal()).filter(|&i| karta[i] == FILM).collect::<Vec<_>>() {
                    let Some(p) = self.flytt.iter().filter_map(|d| self.fran(xy(i), *d)).find(|&(x, y)| {
                        ram.b - xy(i).0 >= RUTA
                            && ram.h - xy(i).1 >= RUTA
                            && lika_yta(&self.forra, (x as usize, y as usize), ram, xy(i))
                    }) else {
                        continue;
                    };
                    self.rorelse[i] = Rorelse::default();
                    let mut bit: Box<Bitar> = Box::new([0; RUTA * RUTA]);
                    ram.ruta(xy(i).0, xy(i).1, &mut bit);
                    let nyckel = summera(&bit);
                    if let Some(p) = self.platser.get(&nyckel) {
                        karta[i] = p.plats;
                    } else if let Some(&j) = sedda.get(&nyckel) {
                        karta[i] = TOM;
                        saknas[j].var.push(i);
                    } else {
                        karta[i] = TOM;
                        sedda.insert(nyckel, saknas.len());
                        saknas.push(Saknad { nyckel, bit, var: vec![i], kalla: Kalla::Punkter, vikt: 0 });
                        fynd.push(Some(p));
                    }
                }
            }
        }
        let kallor = delat(saknas.len(), DELA_LIKA, |i| {
            (
                vikt(&saknas[i].bit),
                match fynd[i] {
                    Some(p) => Kalla::Kopia(p),
                    None => self.likast(&saknas[i].bit, xy(saknas[i].var[0])),
                },
            )
        });
        for (s, k) in saknas.iter_mut().zip(kallor) {
            (s.vikt, s.kalla) = k;
        }
        if sok {
            self.hitta_film(&mut saknas, &mut karta, kol, nu);
        }
        let film: Vec<Yta> =
            karta.iter().zip(&self.rorelse).filter(|(k, _)| **k == FILM).map(|(_, r)| r.yta).collect();
        // Det som återstår av en delad bild är okänt både förut och nu.
        let lika = saknas.is_empty() && karta == self.forra_karta && film == self.forra_film;
        #[cfg(test)]
        let punkter = saknas
            .iter()
            .map(|s| match &s.kalla {
                Kalla::Kopia(_) | Kalla::Foto => 0,
                Kalla::Form { mask, andra, .. } => {
                    andra.as_ref().map_or(mask, |a| &a.1).iter().map(|b| b.count_ones() as usize).sum()
                }
                Kalla::Punkter => RUTA * RUTA,
            })
            .sum();
        Plan {
            karta,
            saknas,
            film,
            lika,
            avtryck: avtryck.map(<[u64]>::to_vec),
            #[cfg(test)]
            punkter,
        }
    }

    /// Foton som byts gång på gång är film. De går som video, för där syns inte
    /// förlusten och skillnaden i storlek är hundrafalt. Rutorna blir skarpa
    /// igen när filmen står still.
    fn hitta_film(&mut self, saknas: &mut Vec<Saknad>, karta: &mut [u16], kol: usize, nu: u64) {
        let flyttas =
            saknas.iter().filter(|s| matches!(s.kalla, Kalla::Kopia(_))).count() * 3 >= saknas.len().max(9);
        let mut nya = false;
        // Kanterna på ett fönster som dras över ett foto byts också gång på gång,
        // men de är smala. Film är ett helt fält av foton.
        let falt: Option<Vec<bool>> = flyttas.then(|| {
            let mut f = vec![false; karta.len()];
            saknas
                .iter()
                .filter(|s| matches!(s.kalla, Kalla::Foto))
                .flat_map(|s| &s.var)
                .for_each(|&i| f[i] = true);
            f
        });
        let film_efter = if falt.is_some() { self.film_efter.max(FILM_FLYTT) } else { self.film_efter };
        saknas.retain_mut(|s| {
            if matches!(s.kalla, Kalla::Kopia(_)) {
                return true;
            }
            // Kanten av något som flyttas över ett foto är bara delvis ny.
            let foto = matches!(s.kalla, Kalla::Foto);
            s.var.retain(|&i| {
                let r = self.rorelse[i];
                let foto = foto || self.foton.get(i).is_some_and(|f| *f);
                let andringar = if nu - r.senast <= FILM_TAKT { r.andringar.saturating_add(1) } else { 1 };
                let granne = || match filmgrannar(&self.rorelse, i, kol) {
                    0 => false,
                    1 => !skrift(&s.bit), // text intill en film ska vara skarp
                    _ => true,
                };
                let film = andringar >= film_efter
                    && match &falt {
                        Some(f) => f[i] && grannar(f.len(), i, kol).filter(|&g| f[g]).count() >= 5,
                        None => foto || granne(),
                    };
                let yta = if !film || self.forra_karta[i] == TOM {
                    HELA
                } else {
                    andrad_yta(&s.bit, &self.forra, (i % kol * RUTA, i / kol * RUTA))
                };
                self.rorelse[i] = Rorelse { andringar, senast: nu, film, summa: s.nyckel, skrift: 0, yta };
                if film {
                    karta[i] = FILM;
                    nya = true;
                }
                !film
            });
            !s.var.is_empty()
        });
        if nya {
            self.flytt.clear();
        }
    }

    #[cfg(test)]
    fn nasta(&mut self, ram: &Ram, max: usize, sok: bool) -> io::Result<Svar> {
        let p = self.planera(ram, sok);
        self.utfor(ram, p, max)
    }

    /// Meddelandet som visar bilden, med högst `max` nya rutor.
    pub fn utfor(&mut self, ram: &Ram, plan: Plan, max: usize) -> io::Result<Svar> {
        let Plan { mut karta, film, saknas, avtryck, .. } = plan;
        // Det som läggs i `forra` nedan är bildens egna rutor.
        let avtryck = |i: usize| avtryck.as_ref().map_or(0, |a| a[i]);
        self.serie += 1;
        let nu = self.nu();
        for (_, f) in karta.iter().zip(&self.forra_karta).filter(|(k, f)| k != f && **f < FILM) {
            if let Some(p) = self.platser.get_mut(&self.nycklar[*f as usize]).filter(|p| p.plats == *f) {
                (p.sedd, p.klocka) = (nu, self.klocka);
            }
        }
        let mut behov = [0; 6];
        let mut igen = |sedan: u64| behov[BEHOV.iter().position(|b| sedan < *b).unwrap_or(5)] += 1;
        for k in karta.iter().filter(|k| **k < FILM) {
            if let Some(p) = self.platser.get_mut(&self.nycklar[*k as usize]) {
                if p.serie + 1 < self.serie {
                    p.ater = true;
                    igen(self.klocka - p.klocka);
                }
                p.serie = self.serie;
            }
        }
        let mut rutor = [0u32; 5];
        let mut glomda = 0;
        for (k, f) in karta.iter().zip(&self.forra_karta).filter(|(k, _)| **k < FILM) {
            rutor[(k != f) as usize] += 1;
        }
        let kol = ram.kolumner();
        let (mut nya, mut andra, mut masker, mut punkter) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut antal, mut kopior, mut kvar) = (0, 0, 0);
        // Rutor i rad packas rad för rad, så att text löper vidare.
        let mut band: Vec<(&Bitar, Option<&[u8; MASK]>)> = Vec::new();
        let mut forra_plats = usize::MAX;
        let mut foton: Vec<&Bitar> = Vec::new();
        for s in &saknas {
            let i = s.var[0];
            let mut foljer = 0;
            let kalla = if let Kalla::Kopia(p) = s.kalla {
                kopior += 1;
                p
            } else if antal < max {
                antal += 1;
                if matches!(s.kalla, Kalla::Foto) {
                    foton.push(&s.bit);
                } else if !band.is_empty() && i % kol != 0 && i == forra_plats + 1 {
                    foljer = FOLJER;
                } else {
                    tom_band(&mut band, &mut punkter);
                }
                if !matches!(s.kalla, Kalla::Foto) {
                    forra_plats = i;
                }
                match &s.kalla {
                    Kalla::Form { fran: (x, y), mask, andra: None } => {
                        masker.extend_from_slice(&mask[..]);
                        band.push((&s.bit, Some(mask)));
                        (x | FORM, *y)
                    }
                    Kalla::Form { fran: (x, y), mask, andra: Some((fran, mask2)) } => {
                        masker.extend_from_slice(&mask[..]);
                        masker.extend_from_slice(&mask2[..]);
                        andra.extend([fran.0, fran.1]);
                        band.push((&s.bit, Some(mask2)));
                        (x | FORM, y | FORM)
                    }
                    Kalla::Foto => (TOM, FOTO),
                    _ => {
                        band.push((&s.bit, None));
                        (TOM, 0)
                    }
                }
            } else {
                kvar += 1;
                s.var.iter().for_each(|&i| self.vantat[i] = self.vantat[i].saturating_add(1));
                continue;
            };
            rutor[match s.kalla {
                Kalla::Kopia(_) => 2,
                Kalla::Form { .. } => 3,
                Kalla::Punkter | Kalla::Foto => 4,
            }] += 1;
            rutor[1] += s.var.len() as u32 - 1;
            if let Some(k) = self.utslangda.remove(&s.nyckel) {
                glomda += 1;
                igen(self.klocka - k);
            }
            let v = s.vikt;
            let plats = self.ta_plats(v);
            self.klocka += 1;
            self.byte += v;
            self.platser.insert(
                s.nyckel,
                Plats {
                    plats,
                    serie: self.serie,
                    vikt: v as u32,
                    fodd: nu,
                    sedd: nu,
                    ater: false,
                    klocka: self.klocka,
                },
            );
            self.nycklar[plats as usize] = s.nyckel;
            nya.extend([plats, kalla.0, kalla.1 | foljer]);
            s.var.iter().for_each(|&i| (karta[i], self.vantat[i]) = (plats, 0));
        }
        tom_band(&mut band, &mut punkter);
        for s in &saknas {
            for &i in s.var.iter().filter(|&&i| karta[i] < FILM) {
                self.forra.lagg(i % kol * RUTA, i / kol * RUTA, &s.bit);
                self.forra_avtryck[i] = avtryck(i);
            }
        }
        // Kända rutor som bytt plats på skärmen.
        let mut bit: Bitar = [0; RUTA * RUTA];
        for (i, k) in karta.iter().enumerate().filter(|(_, k)| **k != TOM) {
            if self.forra_karta[i] != *k {
                self.forra_karta[i] = *k;
                if *k == FILM {
                    continue; // det skarpa som låg där ligger kvar hos båda
                }
                let (x, y) = (i % kol * RUTA, i / kol * RUTA);
                ram.ruta(x, y, &mut bit);
                self.forra.lagg(x, y, &bit);
                self.forra_avtryck[i] = avtryck(i);
            }
        }

        let t = Instant::now();
        let foto = packa_foton(&foton);
        let huvud = [(nya.len() / 3) as u16, karta.len() as u16];
        let mut ra: Vec<u8> =
            huvud.iter().chain(&nya).chain(&karta).chain(&andra).flat_map(|v| v.to_le_bytes()).collect();
        ra.extend(film.iter().flatten());
        self.forra_film = film;
        ra.extend(masker);
        ra.extend(punkter);
        let fotobyte = foto.len() as u64;
        let m = TillKlient::Rutor {
            id: self.id,
            serie: self.serie,
            bredd: ram.b as u16,
            hojd: ram.h as u16,
            langd: ra.len() as u32,
            foto,
            data: self.packa(&ra)?,
        };
        Ok(Svar {
            m,
            packtid: t.elapsed(),
            kvar,
            nya: antal,
            kopior,
            rutor,
            glomda,
            foto: [foton.len() as u64, fotobyte],
            behov,
        })
    }

    /// Stället i förra bilden som hamnar på x,y efter flytten, om det finns.
    fn fran(&self, (x, y): (usize, usize), (dx, dy): (i32, i32)) -> Option<(u16, u16)> {
        let (x, y) = (x as i32 - dx, y as i32 - dy);
        (x >= 0 && y >= 0 && (x as usize) < self.forra.b && (y as usize) < self.forra.h)
            .then_some((x as u16, y as u16))
    }

    /// Letar upp det som liknar rutan mest i förra bilden, på samma plats och
    /// dit senaste flytten pekar. I kanten av något som rör sig behövs båda.
    fn likast(&self, bit: &Bitar, plats: (usize, usize)) -> Kalla {
        let mut b: Bitar = [0; RUTA * RUTA];
        let mut bast: Option<(usize, (u16, u16), Box<[u8; MASK]>)> = None;
        let stallen: Vec<_> =
            [(0, 0)].iter().chain(&self.flytt).filter_map(|d| self.fran(plats, *d)).collect();
        for &(x, y) in &stallen {
            self.forra.ruta(x as usize, y as usize, &mut b);
            let mask = Box::new(skiljer(bit, &b));
            let n = mask.iter().map(|b| b.count_ones() as usize).sum();
            if bast.as_ref().is_none_or(|b| n < b.0) {
                bast = Some((n, (x, y), mask));
            }
        }
        let Some((n, fran, mask)) = bast else { return ren(bit) };
        let mut andra: Option<(usize, (u16, u16), Box<[u8; MASK]>)> = None;
        for &(x, y) in stallen.iter().filter(|s| **s != fran) {
            self.forra.ruta(x as usize, y as usize, &mut b);
            let mut m = Box::new(skiljer(bit, &b));
            m.iter_mut().zip(mask.iter()).for_each(|(a, b)| *a &= b);
            let n = m.iter().map(|b| b.count_ones() as usize).sum();
            if andra.as_ref().is_none_or(|a| n < a.0) {
                andra = Some((n, (x, y), m));
            }
        }
        // En mask till ska löna sig.
        let andra = andra.filter(|a| a.0 + 64 < n);
        // En punkt i ett foto kostar bara hälften när hela rutan är med.
        let n = andra.as_ref().map_or(n, |a| a.0);
        if n > RUTA * RUTA * 7 / 8 || n > RUTA * RUTA / 2 && foto(bit) {
            return ren(bit);
        }
        Kalla::Form { fran, mask, andra: andra.map(|a| (a.1, a.2)) }
    }

    fn packa(&mut self, ra: &[u8]) -> io::Result<Vec<u8>> {
        if self.zstd.is_none() {
            let mut z = Encoder::new(if self.hart { HARD } else { LATT })?;
            z.set_parameter(CParameter::WindowLog(self.storlek.fonster))?;
            z.set_parameter(CParameter::EnableLongDistanceMatching(self.hart))?;
            self.zstd = Some(z);
        }
        self.packat += ra.len() as u64;
        let z = self.zstd.as_mut().unwrap();
        let mut ut = Vec::with_capacity(ra.len() / 4 + 1024);
        let mut del = vec![0; 128 * 1024];
        let mut i = InBuffer::around(ra);
        loop {
            let klart = i.pos() == ra.len();
            let mut o = OutBuffer::around(&mut del[..]);
            // Efter sista biten: tvinga ut allt, men behåll ordboken.
            let kvar = if klart { z.flush(&mut o)? } else { z.run(&mut i, &mut o)? };
            ut.extend_from_slice(o.as_slice());
            if klart && kvar == 0 {
                return Ok(ut);
            }
        }
    }

    /// En ledig plats, och utrymme för `vikt` byte till.
    fn ta_plats(&mut self, vikt: usize) -> u16 {
        if self.lediga.is_empty() || self.byte + vikt > self.storlek.byte {
            if self.utslangda.len() > 400_000 {
                self.utslangda.clear();
            }
            // Släng en åttondel, det minst värda först. Rutor i den här bilden
            // rörs aldrig, och en bild ryms alltid.
            let mut a: Vec<(bool, u32, u64)> = self
                .platser
                .iter()
                .filter(|(_, p)| p.serie != self.serie)
                .map(|(k, p)| (p.ater || p.sedd - p.fodd >= SKYMT, p.serie, *k))
                .collect();
            a.sort_unstable();
            let (platser, byte) = (self.storlek.platser / 8 * 7, self.storlek.byte / 8 * 7);
            for (_, _, k) in a {
                if self.platser.len() <= platser && self.byte <= byte {
                    break;
                }
                let p = self.platser.remove(&k).unwrap();
                self.byte -= p.vikt as usize;
                self.lediga.push(p.plats);
                self.utslangda.insert(k, p.klocka);
            }
        }
        self.lediga.pop().expect("en bild har fler rutor än förrådet")
    }
}

/// `f(0..n)` i ordning. Är det minst `dela` stycken hjälps flera trådar åt.
fn delat<T: Send>(n: usize, dela: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if n < dela {
        return (0..n).map(f).collect();
    }
    let (f, del) = (&f, n.div_ceil(TRADAR));
    std::thread::scope(|t| {
        let tradar: Vec<_> = (0..n)
            .step_by(del)
            .map(|a| t.spawn(move || (a..(a + del).min(n)).map(f).collect::<Vec<_>>()))
            .collect();
        tradar.into_iter().flat_map(|t| t.join().expect("räknetråden")).collect()
    })
}
/// Under det här kostar trådarna mer än de sparar.
const DELA_RUTOR: usize = 300;
const DELA_LIKA: usize = 64;

fn summera(bit: &Bitar) -> u64 {
    protokoll::rutor::summa(bit)
}

/// En ruta som inte liknar något på skärmen.
fn ren(bit: &Bitar) -> Kalla {
    if foto(bit) {
        Kalla::Foto
    } else {
        Kalla::Punkter
    }
}

/// Fotografi eller film: grannar är nästan aldrig exakt lika. Då är det billigare
/// att gissa punkterna än att leta efter dem i ordboken.
fn foto(bit: &Bitar) -> bool {
    bit.chunks_exact(RUTA).map(lika).sum::<usize>() < FOTO_LIKA
}
const FOTO_LIKA: usize = RUTA * RUTA * FOTOGRANS / 100;
fn lika(rad: &[u32]) -> usize {
    rad.windows(2).filter(|p| p[0] == p[1]).count()
}
/// Vilka rutor i ett band av högst `RUTA` rader som är foton. Rutor som sticker
/// utanför är det inte.
pub fn foton_i_band(px: &[u32], b: usize) -> Vec<bool> {
    let mut n = vec![0; b.div_ceil(RUTA)];
    for rad in px.chunks_exact(b) {
        n.iter_mut().zip(rad.chunks(RUTA)).for_each(|(n, r)| *n += lika(r) + RUTA - r.len());
    }
    let saknas = (RUTA - (px.len() / b).min(RUTA)) * (RUTA - 1);
    n.into_iter().map(|n| n + saknas < FOTO_LIKA).collect()
}
const FOTOGRANS: usize = 25;

/// Hur många av de fyra närmaste rutorna som är film.
fn filmgrannar(r: &[Rorelse], i: usize, kol: usize) -> usize {
    let film = |i: usize| r.get(i).is_some_and(|r| r.film) as usize;
    film(i.wrapping_sub(kol))
        + film(i + kol)
        + if i % kol > 0 { film(i - 1) } else { 0 }
        + if (i + 1) % kol > 0 { film(i + 1) } else { 0 }
}

/// De upp till åtta rutorna runt om.
fn grannar(n: usize, i: usize, kol: usize) -> impl Iterator<Item = usize> {
    let (x, y) = ((i % kol) as i32, (i / kol) as i32);
    (-1..=1)
        .flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
        .filter(move |&(gx, gy)| (gx, gy) != (x, y) && gx >= 0 && gx < kol as i32 && gy >= 0)
        .map(move |(gx, gy)| gy as usize * kol + gx as usize)
        .filter(move |g| *g < n)
}

/// Minsta ytan i rutan på `plats` som rymmer allt som skiljer sig från `forra`.
fn andrad_yta(bit: &Bitar, forra: &Ram, plats: (usize, usize)) -> Yta {
    let mut f: Bitar = [0; RUTA * RUTA];
    forra.ruta(plats.0, plats.1, &mut f);
    let mut ut: Yta = [HELA[2], HELA[3], 0, 0];
    for i in (0..RUTA * RUTA).step_by(YTSTEG).filter(|&i| bit[i..i + YTSTEG] != f[i..i + YTSTEG]) {
        let (x, y) = ((i % RUTA / YTSTEG) as u8, (i / RUTA / YTSTEG) as u8);
        ut = [ut[0].min(x), ut[1].min(y), ut[2].max(x + 1), ut[3].max(y + 1)];
    }
    if ut[2] == 0 {
        [0; 4]
    } else {
        ut
    }
}

fn forena(a: Yta, b: Yta) -> Yta {
    match (a, b) {
        ([0, 0, 0, 0], y) | (y, [0, 0, 0, 0]) => y,
        _ => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
    }
}

/// Text och knappar: jämna ytor med hårda kanter. En lugn yta i en film har
/// också många lika grannar, men där är resten bara svagt brus.
fn skrift(bit: &Bitar) -> bool {
    let (mut lika, mut hard) = (0, 0);
    for p in bit.chunks_exact(RUTA).flat_map(|r| r.windows(2)) {
        let (a, b) = (p[0].to_le_bytes(), p[1].to_le_bytes());
        lika += (p[0] == p[1]) as usize;
        hard += (0..3).any(|i| a[i].abs_diff(b[i]) > 40) as usize;
    }
    let alla = RUTA * (RUTA - 1);
    lika * 2 > alla && hard * 5 > alla - lika
}

/// Packar fotona i flera trådar, ett stycke i taget.
fn packa_foton(foton: &[&Bitar]) -> Vec<u8> {
    let stycken: Vec<&[&Bitar]> = foton.chunks(FOTOSTYCKE).collect();
    let packa = |s: &[&[&Bitar]]| s.iter().map(|s| protokoll::foto::packa(s)).collect::<Vec<_>>();
    let klara: Vec<Vec<u8>> = if stycken.len() < 2 {
        packa(&stycken)
    } else {
        std::thread::scope(|t| {
            let tradar: Vec<_> =
                stycken.chunks(stycken.len().div_ceil(TRADAR)).map(|d| t.spawn(|| packa(d))).collect();
            tradar.into_iter().flat_map(|t| t.join().expect("fototråden")).collect()
        })
    };
    klara.iter().flat_map(|s| [&(s.len() as u32).to_le_bytes()[..], s].concat()).collect()
}

fn skiljer(a: &Bitar, b: &Bitar) -> [u8; MASK] {
    let mut m = [0; MASK];
    for (m, (a, b)) in m.iter_mut().zip(a.chunks_exact(8).zip(b.chunks_exact(8))) {
        *m = (0..8).fold(0, |v, i| v | ((a[i] != b[i]) as u8) << i);
    }
    m
}

fn tom_band(band: &mut Vec<(&Bitar, Option<&[u8; MASK]>)>, ut: &mut Vec<u8>) {
    for rad in 0..RUTA {
        for (bit, mask) in band.iter() {
            let punkter = &bit[rad * RUTA..][..RUTA];
            let Some(m) = mask else {
                ut.extend(punkter.iter().flat_map(|p| {
                    let [r, g, b, _] = p.to_le_bytes();
                    [r, g, b]
                }));
                continue;
            };
            for (m, atta) in m[rad * RUTA / 8..].iter().zip(punkter.chunks_exact(8)).filter(|(m, _)| **m != 0)
            {
                for (_, p) in atta.iter().enumerate().filter(|(i, _)| m >> i & 1 == 1) {
                    ut.extend_from_slice(&p.to_le_bytes()[..3]);
                }
            }
        }
    }
    band.clear();
}

/// De två vanligaste förflyttningarna bland rutorna som hittades.
fn flyttar(
    saknas: &[Saknad],
    fynd: &[Option<(u16, u16)>],
    xy: impl Fn(usize) -> (usize, usize),
) -> Vec<(i32, i32)> {
    let mut n: HashMap<(i32, i32), usize> = HashMap::new();
    for (s, f) in saknas.iter().zip(fynd) {
        if let Some((fx, fy)) = f {
            let (x, y) = xy(s.var[0]);
            *n.entry((x as i32 - *fx as i32, y as i32 - *fy as i32)).or_default() += 1;
        }
    }
    let mut v: Vec<_> = n.into_iter().filter(|(d, _)| *d != (0, 0)).map(|(d, n)| (n, d)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.into_iter().take(2).map(|(_, d)| d).collect()
}

const A: u64 = 0x9E37_79B9_7F4A_7C15;
const B: u64 = 0xC2B2_AE3D_27D4_EB4F;

/// Var i området av `forra` finns rutorna, på valfri bildpunkt? Ett rullande
/// fingeravtryck räknas ut för varje läge, och en träff jämförs punkt för punkt.
fn hitta(
    forra: &Ram,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    saknas: &[Saknad],
) -> Vec<Option<(u16, u16)>> {
    let mut ut = vec![None; saknas.len()];
    if x1 - x0 < RUTA || y1 - y0 < RUTA {
        return ut;
    }
    let mut sokta: HashMap<u64, usize> = HashMap::new();
    let mut filter = vec![0u64; 1024];
    for (i, Saknad { bit, .. }) in saknas.iter().enumerate() {
        let f = bit.chunks_exact(RUTA).fold(0u64, |v, rad| {
            v.wrapping_mul(B)
                .wrapping_add(rad.iter().fold(0u64, |h, &p| h.wrapping_mul(A).wrapping_add(p as u64 + 1)))
        });
        sokta.insert(f, i);
        filter[(f >> 48 & 0x3ff) as usize] |= 1 << (f >> 58);
    }
    // Banden överlappar, så att varje läge ligger helt i något av dem.
    let lagen = y1 - y0 - RUTA + 1;
    let del = lagen.div_ceil(TRADAR);
    let band = delat(lagen.div_ceil(del), 2, |i| {
        let a = y0 + i * del;
        hitta_i_band(forra, (x0, a, x1, (a + del + RUTA - 1).min(y1)), saknas, &sokta, &filter)
    });
    for (i, p) in band.into_iter().flatten() {
        ut[i].get_or_insert(p);
    }
    ut
}

fn hitta_i_band(
    forra: &Ram,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    saknas: &[Saknad],
    sokta: &HashMap<u64, usize>,
    filter: &[u64],
) -> Vec<(usize, (u16, u16))> {
    let mut ut = Vec::new();
    let mut hittad = vec![false; saknas.len()];
    let (an, bn) = (A.wrapping_pow(RUTA as u32), B.wrapping_pow(RUTA as u32));
    let n = x1 - x0 - RUTA + 1;
    let mut rader = vec![0u64; n * RUTA];
    let mut v = vec![0u64; n];
    for y in 0..y1 - y0 {
        let rad = &forra.px[(y0 + y) * forra.b + x0..(y0 + y) * forra.b + x1];
        let ring = &mut rader[y % RUTA * n..][..n];
        let mut h = rad[..RUTA].iter().fold(0u64, |h, &p| h.wrapping_mul(A).wrapping_add(p as u64 + 1));
        for x in 0..n {
            if x > 0 {
                h = h
                    .wrapping_mul(A)
                    .wrapping_add(rad[x + RUTA - 1] as u64 + 1)
                    .wrapping_sub((rad[x - 1] as u64 + 1).wrapping_mul(an));
            }
            v[x] = v[x].wrapping_mul(B).wrapping_add(h).wrapping_sub(ring[x].wrapping_mul(bn));
            ring[x] = h;
        }
        if y + 1 < RUTA {
            continue;
        }
        let topp = y + 1 - RUTA;
        for (x, f) in v.iter().enumerate() {
            if filter[(f >> 48 & 0x3ff) as usize] & 1 << (f >> 58) == 0 {
                continue;
            }
            let Some(&i) = sokta.get(f).filter(|i| !hittad[**i]) else { continue };
            let p = ((x0 + x) as u16, (y0 + topp) as u16);
            if ligger(forra, p, &saknas[i].bit) {
                hittad[i] = true;
                ut.push((i, p));
            }
        }
    }
    ut
}

/// Ligger hela rutan på x,y i `r`?
fn ligger(r: &Ram, (x, y): (u16, u16), bit: &Bitar) -> bool {
    let (x, y) = (x as usize, y as usize);
    x + RUTA <= r.b
        && y + RUTA <= r.h
        && bit.chunks_exact(RUTA).enumerate().all(|(i, rad)| r.px[(y + i) * r.b + x..][..RUTA] == *rad)
}
fn lika_yta(a: &Ram, (ax, ay): (usize, usize), b: &Ram, (bx, by): (usize, usize)) -> bool {
    ax + RUTA <= a.b
        && ay + RUTA <= a.h
        && (0..RUTA).all(|r| a.px[(ay + r) * a.b + ax..][..RUTA] == b.px[(by + r) * b.b + bx..][..RUTA])
}

/// Så många rutor får säga vart något flyttat.
const ANKARE: usize = 24;

/// De vanligaste flyttarna, gissade ur enstaka rader i några få rutor. Mycket
/// billigare än `hitta`, som sedan bara behövs när det här inte räckte.
fn rorelser(
    forra: &Ram,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    saknas: &[Saknad],
    xy: impl Fn(usize) -> (usize, usize),
) -> Vec<(i32, i32)> {
    if x1 - x0 < RUTA || y1 <= y0 {
        return vec![];
    }
    // Utspridda över det ändrade, och bara rader som går att känna igen.
    let finger = |p: &[u32]| p.iter().fold(0u64, |h, &p| h.wrapping_mul(A).wrapping_add(p as u64 + 1));
    let steg = saknas.len().div_ceil(ANKARE).max(1);
    let mut sokta: HashMap<u64, Option<(usize, usize)>> = HashMap::new();
    let mut filter = vec![0u64; 1024];
    for s in saknas.iter().step_by(steg) {
        let (x, y) = xy(s.var[0]);
        for (r, rad) in s.bit.chunks_exact(RUTA).enumerate().filter(|(_, rad)| lika(rad) < RUTA - 6) {
            let f = finger(rad);
            // Finns den på flera ställen säger den inget om vart.
            sokta.entry(f).and_modify(|v| *v = None).or_insert(Some((x, y + r)));
            filter[(f >> 48 & 0x3ff) as usize] |= 1 << (f >> 58);
        }
    }
    let an = A.wrapping_pow(RUTA as u32);
    // Rutorna provas med alla sina rader, så här räcker det med var åttonde.
    let rader: Vec<usize> = (y0..y1).step_by(8).collect();
    let del = rader.len().div_ceil(TRADAR);
    let traffar = delat(rader.len().div_ceil(del), 2, |t| {
        let mut ut = Vec::new();
        for &y in rader[t * del..].iter().take(del) {
            let rad = &forra.px[y * forra.b + x0..y * forra.b + x1];
            let mut h = finger(&rad[..RUTA]);
            for x in 0..=rad.len() - RUTA {
                if x > 0 {
                    h = h
                        .wrapping_mul(A)
                        .wrapping_add(rad[x + RUTA - 1] as u64 + 1)
                        .wrapping_sub((rad[x - 1] as u64 + 1).wrapping_mul(an));
                }
                if filter[(h >> 48 & 0x3ff) as usize] & 1 << (h >> 58) != 0 {
                    if let Some(Some((mx, my))) = sokta.get(&h).filter(|_| ut.len() < 4096) {
                        ut.push((*mx as i32 - (x0 + x) as i32, *my as i32 - y as i32));
                    }
                }
            }
        }
        ut
    });
    let mut roster: HashMap<(i32, i32), usize> = HashMap::new();
    traffar.into_iter().flatten().for_each(|d| *roster.entry(d).or_default() += 1);
    let mut v: Vec<_> = roster.into_iter().filter(|(d, _)| *d != (0, 0)).map(|(d, n)| (n, d)).collect();
    v.sort_unstable_by(|a, b| b.cmp(a));
    v.into_iter().take(3).map(|v| v.1).collect()
}

#[cfg(test)]
mod prov {
    use super::*;
    use protokoll::rutor::{Mottagare, LITET, STORT};

    /// Genom hela protokollet, som till webbläsaren.
    fn skicka(k: &mut Mottagare, m: &TillKlient) -> Result<Vec<u16>, String> {
        let TillKlient::Rutor { id, serie, bredd, hojd, langd, foto, data, .. } =
            TillKlient::avkoda(&m.koda()).unwrap()
        else {
            panic!()
        };
        k.ta(id, serie, bredd as usize, hojd as usize, langd as usize, &foto, &data)
    }

    fn brus(b: usize, h: usize, fro: u32) -> Ram {
        let mut s = fro | 1;
        let px = (0..b * h)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s | 0xff00_0000
            })
            .collect();
        Ram { b, h, px }
    }
    fn klistra(mal: &mut Ram, kalla: &Ram, x: usize, y: usize) {
        for r in 0..kalla.h {
            let i = (y + r) * mal.b + x;
            mal.px[i..i + kalla.b].copy_from_slice(&kalla.px[r * kalla.b..(r + 1) * kalla.b]);
        }
    }
    fn visa(m: &mut Rutminne, k: &mut Mottagare, r: &Ram, max: usize) -> (usize, usize) {
        let (mut nya, mut kopior, mut sok) = (0, 0, true);
        m.tid = Some(m.tid.unwrap_or(0) + 2000); // annars ser det ut som film
        loop {
            let s = m.nasta(r, max, sok).unwrap();
            skicka(k, &s.m).unwrap();
            (nya, kopior, sok) = (nya + s.nya, kopior + s.kopior, false);
            assert_eq!(m.planera(r, false).tom(), s.kvar == 0, "bara en färdig bild är tom");
            if s.kvar == 0 {
                break;
            }
        }
        assert!(k.bild.px == r.px, "klienten visar inte samma bild");
        (nya, kopior)
    }

    /// Avtrycken får inte ändra något av det som skickas. Två minnen får samma
    /// bilder, det ena med avtryck och det andra utan, och ska svara lika varje
    /// gång: även när en bild bara hinner skickas till en del innan nästa kommer.
    #[test]
    fn avtryck_ger_samma_svar_som_att_jamfora_bildpunkter() {
        if crate::snabb::avtryck(&[0xff00_0000], 1).is_none() {
            return; // den här processorn räknar inga avtryck
        }
        for (b, h) in [(1000, 700), (333, 210), (640, 384)] {
            let (mut m1, mut k1) = (Rutminne::ny(LITET), Mottagare::default());
            let (mut m2, mut k2) = (Rutminne::ny(LITET), Mottagare::default());
            let mut r = brus(b, h, 1);
            let (mut portioner, mut avbrutna) = (0, 0);
            for steg in 0..60usize {
                match steg % 6 {
                    0 => klistra(
                        &mut r,
                        &brus(200, 100, steg as u32 + 7),
                        steg * 37 % (b - 200),
                        steg * 53 % (h - 100),
                    ),
                    1 => r.px[steg * 7919 % (b * h)] ^= 1,
                    2 => {}
                    // Ett fönster som rullar sju rader.
                    3 => r.px.copy_within(20 * b..(h - 7) * b, 27 * b),
                    // Bildens kanter, där rutorna sticker ut.
                    4 => {
                        (r.px[b * (steg % h) + b - 1], r.px[b * (h - 1) + steg % b]) =
                            (0xff12_3456, 0xff65_4321)
                    }
                    _ => r.px[..b * 64].reverse(),
                }
                let avtryck = crate::snabb::avtryck(&r.px, b).unwrap();
                let max = [usize::MAX, 2, 6, 3][steg % 4];
                (m1.tid, m2.tid) = (Some(steg as u64 * 2000), Some(steg as u64 * 2000));
                let mut sok = true;
                loop {
                    let (p1, p2) = (m1.planera(&r, sok), m2.planera_med(&r, sok, Some(&avtryck)));
                    assert!(p1.karta == p2.karta && p1.tom() == p2.tom(), "{b} × {h}, steg {steg}");
                    assert_eq!(p1.saknas.len(), p2.saknas.len());
                    let (s1, s2) = (m1.utfor(&r, p1, max).unwrap(), m2.utfor(&r, p2, max).unwrap());
                    assert_eq!((s1.nya, s1.kopior, s1.kvar), (s2.nya, s2.kopior, s2.kvar), "steg {steg}");
                    assert_eq!(s1.m.koda().len(), s2.m.koda().len());
                    skicka(&mut k1, &s1.m).unwrap();
                    skicka(&mut k2, &s2.m).unwrap();
                    assert!(k1.bild.px == k2.bild.px, "steg {steg}");
                    portioner += 1;
                    sok = false;
                    // Ibland kommer nästa bild innan den här är färdig.
                    if s1.kvar > 0 && steg % 4 == 1 {
                        avbrutna += 1;
                        break;
                    }
                    if s1.kvar == 0 {
                        assert!(k2.bild.px == r.px, "steg {steg}: klienten visar inte samma bild");
                        assert!(m2.planera_med(&r, false, Some(&avtryck)).tom());
                        break;
                    }
                }
            }
            assert!(portioner > 80 && avbrutna > 3, "{portioner} portioner, {avbrutna} avbrutna");
            assert!(m2.forra_avtryck.iter().filter(|a| **a != 0).count() > m2.forra_avtryck.len() / 2);
        }
    }

    #[test]
    fn exakt_bild_och_inget_i_onodan() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let bakgrund = brus(1000, 700, 1);
        let fonster = brus(400, 300, 2);
        let mut ett = bakgrund.clone();
        klistra(&mut ett, &fonster, 100, 100);
        assert_eq!(visa(&mut m, &mut k, &ett, 20).0, 16 * 11);
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (0, 0), "samma bild igen är gratis");
        // Dra fönstret till ett udda läge: insidan kopieras.
        let mut tva = bakgrund.clone();
        klistra(&mut tva, &fonster, 333, 217);
        let (nya, kopior) = visa(&mut m, &mut k, &tva, 20);
        // 5 × 4 rutor ligger helt inne i fönstret.
        assert!(kopior == 20 && nya < 60, "{nya} nya, {kopior} kopior");
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (0, 0), "tillbaka igen är gratis");
        // En ändrad punkt är en ruta.
        ett.px[5000] ^= 1;
        assert_eq!(visa(&mut m, &mut k, &ett, 20), (1, 0));
    }

    #[test]
    fn storleksbyte_avbrott_och_fullt_forrad() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        for i in 0..12 {
            let r = brus(1920 - i * 50, 1080 + i * 30, 100 + i as u32);
            // Avbruten halvvägs: nästa bild ska ändå bli rätt.
            skicka(&mut k, &m.nasta(&r, 100, true).unwrap().m).unwrap();
            visa(&mut m, &mut k, &brus(1920 - i * 50, 1080 + i * 30, 200 + i as u32), 4096);
        }
        assert!(m.platser.len() <= LITET.platser);
        // Största möjliga skärm fyller förrådet precis.
        visa(&mut m, &mut k, &brus(4096, 4096, 7), 4096);
        // Klienten byts ut: agenten börjar om.
        visa(&mut Rutminne::ny(LITET), &mut k, &brus(640, 480, 9), 4096);
    }

    #[test]
    fn det_stora_minnet_minns_langre() {
        for (st, ater) in [(LITET, false), (STORT, true)] {
            let (mut m, mut k) = (Rutminne::ny(st), Mottagare::ny(st));
            let sida = |i: u32| brus(1920, 1080, 50 + 2 * i);
            // 510 rutor per sida: tolv sidor ryms bara i det stora.
            (0..12).for_each(|i| {
                visa(&mut m, &mut k, &sida(i), 4096);
            });
            let s = m.nasta(&sida(0), 4096, true).unwrap();
            skicka(&mut k, &s.m).unwrap();
            assert!(k.bild.px == sida(0).px);
            assert_eq!(s.nya == 0, ater, "{st:?}");
            // Statistiken ska säga samma sak.
            assert_eq!((s.glomda == 510, s.rutor[1] == 510), (!ater, ater), "{:?} {}", s.rutor, s.glomda);
            assert_eq!(s.rutor.iter().sum::<u32>(), 510);
        }
    }

    #[test]
    fn liknande_innehall_kostar_lite() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let a = brus(1280, 720, 3);
        visa(&mut m, &mut k, &a, 4096);
        let storlek = |m: &mut Rutminne, k: &mut Mottagare, r: &Ram| {
            let s = m.nasta(r, 4096, true).unwrap();
            skicka(k, &s.m).unwrap();
            assert!(k.bild.px == r.px);
            s.m.koda().len()
        };
        // Ett streck tvärs över tio rutor: bara strecket skickas.
        let mut b = a.clone();
        b.px[1280 * 100 + 5..1280 * 100 + 600].fill(0xff00_00ff);
        let n = storlek(&mut m, &mut k, &b);
        assert!(n < 700, "{n} byte");
        // Rullning med ny rad: kanterna fylls ur flytten.
        let mut c = brus(1280, 720, 4);
        c.px[..1280 * 700].copy_from_slice(&b.px[1280 * 20..]);
        let n = storlek(&mut m, &mut k, &c);
        assert!(n < 1280 * 20 * 3 * 12 / 10, "{n} byte");
    }

    #[test]
    fn rullning_och_drag_bild_for_bild() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let (bakgrund, sida, fonster) = (brus(900, 700, 1), brus(500, 3000, 2), brus(310, 270, 3));
        let mut mest = 0;
        for i in 0..60 {
            let mut r = bakgrund.clone();
            let mut utsnitt = Ram::svart(500, 400);
            utsnitt.px.copy_from_slice(&sida.px[500 * i * 11..500 * (i * 11 + 400)]);
            klistra(&mut r, &utsnitt, 37, 53);
            klistra(&mut r, &fonster, 40 + i * 7, 300 + i * 2);
            let p = m.planera(&r, true);
            if i > 1 {
                mest = mest.max(p.punkter);
            }
            let s = m.utfor(&r, p, 4096).unwrap();
            skicka(&mut k, &s.m).unwrap();
            assert!(k.bild.px == r.px, "bild {i}");
        }
        // 11 nya rader à 500 punkter, och remsorna som fönstret blottar.
        assert!(mest < 40_000, "{mest} punkter");
    }

    #[test]
    fn tappade_meddelanden_upptacks_och_minnet_kan_fortsatta() {
        let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::default());
        let (a, b) = (brus(640, 480, 1), brus(640, 480, 2));
        visa(&mut m, &mut k, &a, 4096);
        // Avbrott där allt hunnit fram: samma läge, så minnet gäller.
        assert_eq!((k.id, k.serie), m.lage());
        assert_eq!(visa(&mut m, &mut k, &a, 4096), (0, 0));
        // Ett meddelande försvinner.
        m.nasta(&b, 4096, true).unwrap();
        assert_ne!((k.id, k.serie), m.lage());
        assert!(skicka(&mut k, &m.nasta(&a, 4096, true).unwrap().m).is_err());
        visa(&mut Rutminne::ny(LITET), &mut k, &b, 4096);
        // Skräp får aldrig ge panik.
        let mut s = Rutminne::ny(LITET).nasta(&a, 4096, true).unwrap().m;
        if let TillKlient::Rutor { data, .. } = &mut s {
            data.iter_mut().skip(40).step_by(97).for_each(|b| *b ^= 0x5a);
        }
        let _ = skicka(&mut k, &s);
    }

    #[test]
    fn film_gar_som_video_bara_dar_den_ar() {
        let (mut m, mut k) = (Rutminne::ny(STORT), Mottagare::ny(STORT));
        let sida = brus(1280, 768, 1);
        let mut steg = |t: u64, r: &Ram| {
            m.tid = Some(t);
            let s = m.nasta(r, 4096, true).unwrap();
            (skicka(&mut k, &s.m).unwrap(), m.film(), k.bild.px == r.px, s.nya)
        };
        steg(0, &sida);
        let mut r = sida.clone();
        for n in 0..10 {
            klistra(&mut r, &brus(256, 128, 100 + 2 * n), 128, 64);
            let (karta, film, lika, nya) = steg(1000 + n as u64 * 40, &r);
            // De tre första bilderna är skarpa, sedan är det film i 4 × 2 rutor.
            assert_eq!((film, lika, nya), if n < 3 { (0, true, 8) } else { (8, false, 0) }, "bild {n}");
            assert_eq!(karta.iter().filter(|k| **k == FILM).count(), film);
        }
        // Text bredvid är skarp hela tiden, och kostar bara sig själv.
        r.px[1280 * 700 + 900] ^= 1;
        assert_eq!(steg(1400, &r).3, 1);
        // Pausad film blir exakt.
        assert_eq!(steg(1361 + FILM_SLUT, &r).1, 0);
        assert!(steg(1362 + FILM_SLUT, &r).2);
        // Att bläddra mellan sidor är inte film.
        for n in 0..6 {
            assert_eq!(steg(10_000 + n * 1500, &brus(1280, 768, 200 + 2 * n as u32)).1, 0);
        }
    }

    /// En rad "text": svarta staplar på vitt, olika för varje frö.
    fn text(b: usize, h: usize, fro: u32) -> Ram {
        let mut r = brus(b, h, fro);
        let val: Vec<u32> = (0..b * h).map(|i| r.px[i / b / 8 * 8 * b + i % b / 3 * 3]).collect();
        r.px.iter_mut()
            .zip(val)
            .for_each(|(p, v)| *p = if v & 0xff < 70 { 0xff00_0000 } else { 0xffff_ffff });
        r
    }

    #[test]
    fn text_blir_aldrig_kvar_som_video() {
        let mut m = Rutminne::ny(STORT);
        let mut r = brus(1280, 768, 1);
        let mut steg = |t: u64, r: &Ram| {
            m.tid = Some(t);
            m.nasta(r, 4096, true).unwrap();
            m.film()
        };
        // Text som rullar intill en film är skarp hela tiden.
        for n in 0..12 {
            klistra(&mut r, &brus(256, 128, 100 + 2 * n), 128, 64);
            klistra(&mut r, &text(128, 128, 300 + 2 * n), 384, 64);
            assert_eq!(steg(1000 + n as u64 * 40, &r), if n < 3 { 0 } else { 8 }, "bild {n}");
        }
        // Filmen byts mot text som rullar utan uppehåll.
        for n in 0..4 {
            klistra(&mut r, &text(256, 128, 500 + 2 * n), 128, 64);
            assert_eq!(steg(1500 + n as u64 * 40, &r), if n < 2 { 8 } else { 0 }, "text {n}");
        }
        // Bara det som rör sig i en filmruta blir video.
        let (mut m, mut k) = (Rutminne::ny(STORT), Mottagare::ny(STORT));
        let sida = brus(1280, 768, 1);
        for n in 0..8 {
            let mut r = sida.clone();
            klistra(&mut r, &brus(150, 100, 700 + 2 * n), 140, 64);
            m.tid = Some(n as u64 * 40);
            let s = m.nasta(&r, 4096, true).unwrap();
            let karta = skicka(&mut k, &s.m).unwrap();
            if n < 4 {
                continue;
            }
            // Punkterna utanför ytan är exakt rätt hos klienten.
            assert!(m.film() > 0 && k.film.len() == m.film());
            let mut ytor = k.film.iter();
            for (i, _) in karta.iter().enumerate().filter(|(_, k)| **k == FILM) {
                let y = ytor.next().unwrap().map(|v| v as usize * YTSTEG);
                let (x0, y0) = (i % 20 * RUTA, i / 20 * RUTA);
                assert!(x0 != 128 || y[0] == 8, "{y:?}");
                for p in 0..RUTA * RUTA {
                    let (x, yy) = (p % RUTA, p / RUTA);
                    if !(y[0]..y[2]).contains(&x) || !(y[1]..y[3]).contains(&yy) {
                        assert_eq!(k.bild.px[(y0 + yy) * 1280 + x0 + x], r.px[(y0 + yy) * 1280 + x0 + x]);
                    }
                }
            }
        }
        // Lugna ytor i en film är inte text.
        let mut yta = brus(64, 64, 9);
        yta.px.iter_mut().for_each(|p| *p = 0xff10_1010 + (*p & 0xff < 60) as u32);
        let mut bit = [0; RUTA * RUTA];
        yta.ruta(0, 0, &mut bit);
        assert!(!skrift(&bit));
    }

    #[test]
    fn ett_fonster_som_dras_over_ett_foto_ar_inte_film() {
        let (bakgrund, sida) = (brus(1280, 900, 1), brus(640, 420, 3));
        for med_film in [false, true] {
            let (mut m, mut k) = (Rutminne::ny(LITET), Mottagare::ny(LITET));
            m.film_efter = 2;
            for i in 0..40u32 {
                let mut r = bakgrund.clone();
                if med_film && i < 30 {
                    klistra(&mut r, &brus(384, 320, 100 + i), 64, 64);
                }
                // Först står fönstret still bredvid filmen, sedan dras det in över den.
                let d = i.saturating_sub(10) as usize;
                klistra(&mut r, &sida, 600 - (d * 17) % 330, 300 + d * 5 % 160);
                m.tid = Some(i as u64 * 40);
                skicka(&mut k, &m.nasta(&r, usize::MAX, true).unwrap().m).unwrap();
                // Inget mitt i fönstret får någonsin gå som film.
                let (fx, fy) = (600 - (d * 17) % 330, 300 + d * 5 % 160);
                let kol = r.kolumner();
                let inne = (0..r.antal())
                    .filter(|t| {
                        let (x, y) = (t % kol * RUTA, t / kol * RUTA);
                        x >= fx
                            && y >= fy
                            && x + RUTA <= fx + 640
                            && y + RUTA <= fy + 420
                            && m.rorelse[*t].film
                    })
                    .count();
                assert_eq!(inne, 0, "bild {i}, film {med_film}");
                if !med_film {
                    assert_eq!(m.film(), 0, "bild {i}");
                    assert!(k.bild.px == r.px, "bild {i}");
                } else if i == 9 {
                    assert!(m.film() > 15, "{}", m.film());
                }
            }
        }
    }
    #[test]
    fn film_kanns_igen_aven_med_fa_farger() {
        use crate::farg::{byt, Farger};
        let t = Farger::Farre.tabell().unwrap();
        for (med, ska) in [(false, false), (true, true)] {
            let mut m = Rutminne::ny(LITET);
            for i in 0..12 {
                // Mjukt, som film: få hopp när färgerna är få.
                let px = (0..256 * 192usize)
                    .map(|p| {
                        let v = 60 + (p % 256 + p / 256 + i * 9) as u32 / 4 + (p * 7919 + i * 31) as u32 % 3;
                        0xff00_0000 | v << 16 | (v + 20) << 8 | (v + 60)
                    })
                    .collect::<Vec<u32>>();
                if med {
                    m.foton = px.chunks(256 * RUTA).flat_map(|b| foton_i_band(b, 256)).collect();
                    assert!(m.foton.iter().all(|f| *f));
                }
                m.tid = Some(i as u64 * 40);
                let r = Ram { b: 256, h: 192, px: px.iter().map(|p| byt(t, *p)).collect() };
                m.nasta(&r, usize::MAX, true).unwrap();
            }
            assert_eq!(m.film() == 12, ska);
        }
    }

    /// `cargo test --release -- --ignored --nocapture tid`
    #[test]
    #[ignore]
    fn tid() {
        // Ett textfönster som rullar på en stor skärm med foto som bakgrund.
        for (b, h, med) in [(1920, 1200, false), (1920, 1200, true), (3840, 2400, false), (3840, 2400, true)]
        {
            let (bakgrund, sida) = (brus(b, h, 1), brus(900, 3000, 3));
            let mut m = Rutminne::ny(STORT);
            let (mut plan, mut ut, n) = (0.0, 0.0, 40);
            for i in 0..=n {
                let mut r = bakgrund.clone();
                let mut fonster = Ram::svart(900, 560);
                fonster.px.copy_from_slice(&sida.px[900 * i * 7..900 * (i * 7 + 560)]);
                klistra(&mut r, &fonster, 501, 303);
                m.tid = Some(i as u64 * 16);
                // Avtrycken räknas i verkligheten medan bilden läses, inte här.
                let avtryck = med.then(|| crate::snabb::avtryck(&r.px, b)).flatten();
                let t = Instant::now();
                let p = m.planera_med(&r, true, avtryck.as_deref());
                let t2 = Instant::now();
                m.utfor(&r, p, usize::MAX).unwrap();
                if i > 0 {
                    plan += (t2 - t).as_secs_f64() * 1e3;
                    ut += t2.elapsed().as_secs_f64() * 1e3;
                } else {
                    println!("{b} × {h} allt nytt: {:?}", t.elapsed());
                }
            }
            let hur = if med { "med avtryck" } else { "utan avtryck" };
            println!(
                "{b} × {h} rullning {hur}: planera {:.1} ms, utföra {:.1} ms",
                plan / n as f64,
                ut / n as f64
            );
        }
    }

    /// Ett fönster som dras olika långt varje gång över `BILD=skärm.png`.
    /// `cargo test --release -- --ignored --nocapture dragtid`
    #[test]
    #[ignore]
    fn dragtid() {
        let mut d = png::Decoder::new(io::BufReader::new(
            std::fs::File::open(std::env::var("BILD").unwrap()).unwrap(),
        ));
        d.set_transformations(png::Transformations::EXPAND);
        let mut r = d.read_info().unwrap();
        let mut b = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut b).unwrap();
        let px = b
            .chunks_exact(i.color_type.samples())
            .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255]))
            .collect();
        let liten = Ram { b: i.width as usize, h: i.height as usize, px };
        let mut bak = Ram::svart(2880, 1712);
        (0..1712).for_each(|y| {
            (0..2880).for_each(|x| bak.px[y * 2880 + x] = liten.px[y % liten.h * liten.b + x % liten.b])
        });
        let mut fonster = Ram::svart(1800, 1200);
        (0..1200).for_each(|y| {
            (0..1800).for_each(|x| {
                fonster.px[y * 1800 + x] = liten.px[(y + 37) % liten.h * liten.b + (x + 91) % liten.b]
            })
        });
        let mut m = Rutminne::ny(STORT);
        let (mut plan, mut ut, mut pack, mut byte, n) = (0.0, 0.0, 0.0, 0, 60);
        for i in 0..=n {
            let mut r = bak.clone();
            let v = i as f64 / 9.0;
            klistra(
                &mut r,
                &fonster,
                (540.0 + 340.0 * v.sin()) as usize,
                (240.0 - 230.0 * (v * 1.4).cos()) as usize,
            );
            m.tid = Some(i as u64 * 40);
            let t = Instant::now();
            let p = m.planera(&r, true);
            let t2 = Instant::now();
            let s = m.utfor(&r, p, usize::MAX).unwrap();
            if i > 0 {
                plan += (t2 - t).as_secs_f64() * 1e3;
                ut += t2.elapsed().as_secs_f64() * 1e3;
                pack += s.packtid.as_secs_f64() * 1e3;
                byte += s.m.koda().len();
            }
        }
        let n = n as f64;
        println!(
            "drag: planera {:.1} ms, utföra {:.1} ms varav packa {:.1} ms, {:.0} kB, film {}",
            plan / n,
            ut / n,
            pack / n,
            byte as f64 / n / 1e3,
            m.film()
        );
    }

    /// Spelar upp en katalog med skärmbilder: `BILDER=… FILM=… cargo test --release -- --ignored --nocapture uppspelning`
    /// FILM är bilder som visas i ett hörn av skärmen, 24 i sekunden, mitt i arbetet.
    #[test]
    #[ignore]
    fn uppspelning() {
        let las = |f: &std::path::Path| {
            let mut d = png::Decoder::new(io::BufReader::new(std::fs::File::open(f).unwrap()));
            d.set_transformations(png::Transformations::EXPAND);
            let mut r = d.read_info().unwrap();
            let mut b = vec![0; r.output_buffer_size().unwrap()];
            let i = r.next_frame(&mut b).unwrap();
            let px = b
                .chunks_exact(i.color_type.samples())
                .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 255]))
                .collect();
            Ram { b: i.width as usize, h: i.height as usize, px }
        };
        let filer = |v: &str| -> Vec<_> {
            let Ok(k) = std::env::var(v) else { return vec![] };
            let mut f: Vec<_> = std::fs::read_dir(k).unwrap().map(|e| e.unwrap().path()).collect();
            f.sort();
            f
        };
        let tal = |v: &str, a: usize| std::env::var(v).ok().and_then(|v| v.parse().ok()).unwrap_or(a);
        let st = Storlek {
            platser: tal("PLATSER", STORT.platser),
            byte: tal("MB", STORT.byte >> 20) << 20,
            fonster: tal("FONSTER", STORT.fonster as usize) as u32,
        };
        let (mut m, mut k) = (Rutminne::ny(st), Mottagare::ny(st));
        let film: Vec<Ram> = filer("FILM").iter().map(|f| las(f)).collect();
        let (mut nu, mut ut, mut foto, mut rutor, mut behov, mut glomda) =
            (0, 0, [0; 2], [0u32; 5], [0u32; 6], 0);
        let (mut pack, mut upp, mut mest, mut filmbyte) = (0.0, 0.0, 0.0f64, 0);
        let bilder = filer("BILDER");
        use crate::farg::{byt, Farger};
        let farger = [Farger::Alla, Farger::Tusental, Farger::Farre, Farger::Gra][tal("FARG", 0)];
        for (n, f) in bilder.iter().enumerate() {
            let mut r = las(f);
            let varv = if film.is_empty() || n % 20 != 10 { 1 } else { film.len() };
            for v in 0..varv {
                if varv > 1 {
                    klistra(&mut r, &film[v], 200, 100);
                }
                let r = &Ram {
                    px: farger
                        .tabell()
                        .map_or_else(|| r.px.clone(), |t| r.px.iter().map(|p| byt(t, *p)).collect()),
                    ..r
                };
                nu += if varv > 1 { 41 } else { 2000 };
                m.tid = Some(nu);
                let t = Instant::now();
                let s = m.nasta(r, usize::MAX, true).unwrap();
                let tid = t.elapsed().as_secs_f64() * 1e3;
                let l = s.m.koda().len();
                (pack, mest) = (pack + tid, mest.max(tid));
                if varv > 1 {
                    filmbyte += l
                } else {
                    ut += l
                }
                let t = Instant::now();
                skicka(&mut k, &s.m).unwrap();
                upp += t.elapsed().as_secs_f64() * 1e3;
                assert!(k.bild.px == r.px, "{f:?}");
                (0..2).for_each(|i| foto[i] += s.foto[i]);
                (0..5).for_each(|i| rutor[i] += s.rutor[i]);
                (0..6).for_each(|i| behov[i] += s.behov[i]);
                glomda += s.glomda;
            }
        }
        let n = bilder.len() as f64;
        println!("{st:?}: {} kB + film {} kB, foto {foto:?}, rutor {rutor:?}, glömda {glomda}, behov {behov:?}, packa {:.1} ms (mest {mest:.0}), upp {:.1} ms, fyllnad {:?}",
            ut / 1000, filmbyte / 1000, pack / n, upp / n, m.fyllnad().map(|v| v / 1000));
    }
}
