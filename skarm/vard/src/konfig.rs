//! Det som sparas på datorn: dess nyckel, lösenordsfilen och godkända enheter.
//! Lösenordet i klartext sparas aldrig.

use crate::Fel;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ed25519_dalek::SigningKey;
use sakerhet::Losenfil;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const SERVER: &str = "wss://tunnelo.nattviken.com";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Godkand {
    /// Base64 av enhetens offentliga nyckel.
    pub nyckel: String,
    pub namn: String,
    pub fingeravtryck: String,
    pub nar: u64,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Konfig {
    nyckel: String,
    #[serde(default)]
    losen: Option<String>,
    #[serde(default)]
    pub enheter: Vec<Godkand>,
    /// Enheter som bett om att få komma in medan ingen kunde svara.
    #[serde(default)]
    pub vantar: Vec<Godkand>,
    /// Någon vid datorn tryckte Avbryt. Lösenordet gäller inte förrän de släppt på igen.
    #[serde(default)]
    pub pausad: bool,
    #[serde(default)]
    pub server: Option<String>,
    #[serde(skip)]
    fil: PathBuf,
}

fn katalog() -> Result<PathBuf, Fel> {
    if let Some(k) = std::env::var_os("TUNNELO_VARD_KATALOG") {
        return Ok(k.into());
    }
    #[cfg(windows)]
    return Ok(PathBuf::from(std::env::var_os("ProgramData").ok_or("ProgramData saknas")?).join("Tunnelo"));
    #[cfg(not(windows))]
    Ok(std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))
        .ok_or("HOME saknas")?
        .join("tunnelo-vard"))
}

fn skriv(fil: &Path, data: &[u8]) -> std::io::Result<()> {
    let ny = fil.with_extension("ny");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&ny)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(ny, fil)
}

/// Småsaker som inte hör till inställningarna, med samma skydd.
#[cfg(target_os = "linux")]
pub fn las_fil(namn: &str) -> Option<Vec<u8>> {
    std::fs::read(katalog().ok()?.join(namn)).ok()
}
#[cfg(target_os = "linux")]
pub fn skriv_fil(namn: &str, data: &[u8]) -> Result<(), Fel> {
    Ok(skriv(&katalog()?.join(namn), data)?)
}
#[cfg(target_os = "linux")]
pub fn ta_bort_fil(namn: &str) {
    if let Ok(k) = katalog() {
        let _ = std::fs::remove_file(k.join(namn));
    }
}

impl Konfig {
    pub fn las() -> Result<Self, Fel> {
        Self::ur(&katalog()?)
    }
    pub fn ur(kat: &Path) -> Result<Self, Fel> {
        std::fs::create_dir_all(kat)?;
        #[cfg(unix)]
        std::fs::set_permissions(kat, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let fil = kat.join("vard.json");
        // Två program som startar samtidigt första gången ska få samma nyckel.
        let las = std::fs::File::create(fil.with_extension("las"))?;
        las.lock()?;
        match std::fs::read(&fil) {
            // En trasig fil ska synas, inte tyst ge datorn en ny identitet.
            Ok(b) => Ok(Konfig { fil, ..serde_json::from_slice(&b)? }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let nyckel = B64.encode(SigningKey::generate(&mut rand::rngs::OsRng).to_bytes());
                let k = Konfig {
                    nyckel,
                    losen: None,
                    enheter: vec![],
                    vantar: vec![],
                    pausad: false,
                    server: None,
                    fil,
                };
                k.spara()?;
                Ok(k)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn spara(&self) -> Result<(), Fel> {
        Ok(skriv(&self.fil, &serde_json::to_vec_pretty(self)?)?)
    }
    /// Det som står i filen gäller. Kommandoraden kan ha ändrat den.
    pub fn las_om(&mut self) -> Result<(), Fel> {
        let ny: Konfig = serde_json::from_slice(&std::fs::read(&self.fil)?)?;
        *self = Konfig { fil: std::mem::take(&mut self.fil), ..ny };
        Ok(())
    }
    /// All ändring går den här vägen: läs, ändra och skriv under ett lås. Annars
    /// kan ett körande program lägga tillbaka ett lösenord som just stängts av.
    pub fn andra(&mut self, f: impl FnOnce(&mut Konfig)) -> Result<(), Fel> {
        let las = std::fs::File::create(self.fil.with_extension("las"))?;
        las.lock()?;
        self.las_om()?;
        // Går det inte att spara ska inte heller det som visas ändras.
        let mut ny = self.clone();
        f(&mut ny);
        ny.spara()?;
        *self = ny;
        Ok(())
    }
    pub fn pausa(&mut self, pausad: bool) -> Result<(), Fel> {
        self.andra(|k| k.pausad = pausad)
    }
    /// Det som avgör vem som kommer in. Byts det under en anslutning ska ägaren veta.
    pub fn atkomst(&self) -> (Option<String>, Vec<String>) {
        (self.losen.clone(), self.enheter.iter().map(|e| e.nyckel.clone()).collect())
    }
    pub fn glom(&mut self, nyckel: &str) -> Result<(), Fel> {
        self.andra(|k| k.enheter.retain(|e| e.nyckel != nyckel))
    }
    pub fn lagg_i_vantan(&mut self, g: Godkand) -> Result<(), Fel> {
        self.andra(|k| {
            k.vantar.retain(|e| e.nyckel != g.nyckel);
            k.vantar.insert(0, g);
            k.vantar.truncate(10);
        })
    }
    pub fn nyckel(&self) -> Result<SigningKey, Fel> {
        let b: [u8; 32] = B64.decode(&self.nyckel)?.try_into().map_err(|_| "trasig nyckel")?;
        Ok(SigningKey::from_bytes(&b))
    }
    /// `https://tunnelo.exempel.se`, som i webbläsaren.
    pub fn satt_server(&mut self, adress: &str) -> Result<(), Fel> {
        let a =
            adress.trim_end_matches('/').replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
        if !a.starts_with("wss://") && !a.starts_with("ws://") {
            return Err("adressen ska börja med https://".into());
        }
        self.andra(|k| k.server = Some(a))
    }
    pub fn server(&self) -> String {
        std::env::var("TUNNELO_SERVER").ok().or_else(|| self.server.clone()).unwrap_or(SERVER.into())
    }
    pub fn losen(&self) -> Option<Losenfil> {
        Losenfil::las(&B64.decode(self.losen.as_ref()?).ok()?).ok()
    }
    /// `None` stänger av obevakad åtkomst. Ett nytt lösenord gör inte att gamla
    /// enheter glöms: de har inget värde utan lösenordet.
    pub fn satt_losen(&mut self, l: Option<&str>) -> Result<(), Fel> {
        let ny = l.map(|l| B64.encode(Losenfil::ny(l).spara()));
        self.andra(|k| {
            k.pausad &= ny.is_none();
            k.losen = ny;
        })
    }
    pub fn har_losen(&self) -> bool {
        self.losen.is_some()
    }
    pub fn ar_godkand(&self, nyckel: &[u8]) -> bool {
        let n = B64.encode(nyckel);
        self.enheter.iter().any(|e| e.nyckel == n)
    }
    pub fn godkann(&mut self, g: Godkand) -> Result<(), Fel> {
        self.andra(|k| {
            k.vantar.retain(|e| e.nyckel != g.nyckel);
            if !k.enheter.iter().any(|e| e.nyckel == g.nyckel) {
                k.enheter.push(g);
            }
        })
    }
}

pub fn godkand(e: &sakerhet::enhet::Enhet) -> Godkand {
    let nar = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Godkand { nyckel: B64.encode(&e.nyckel), namn: e.namn.clone(), fingeravtryck: e.fingeravtryck(), nar }
}

#[cfg(test)]
mod prov {
    use super::*;

    #[test]
    fn samtidig_forsta_start_ger_en_nyckel() {
        let k = std::env::temp_dir().join(format!("vard-start-{}", std::process::id()));
        let t: Vec<_> = (0..8)
            .map(|_| {
                let k = k.clone();
                std::thread::spawn(move || Konfig::ur(&k).unwrap().nyckel().unwrap().to_bytes())
            })
            .collect();
        let n: std::collections::HashSet<_> = t.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(n.len(), 1);
        std::fs::remove_dir_all(k).unwrap();
    }

    #[test]
    fn sparas_skyddat_och_utan_losenordet() {
        let k = std::env::temp_dir().join(format!("vard-prov-{}", std::process::id()));
        let mut a = Konfig::ur(&k).unwrap();
        a.satt_losen(Some("blå cykel under bron")).unwrap();
        let b = Konfig::ur(&k).unwrap();
        assert_eq!(a.nyckel().unwrap().to_bytes(), b.nyckel().unwrap().to_bytes());
        assert!(b.losen().is_some());
        let text = std::fs::read_to_string(k.join("vard.json")).unwrap();
        assert!(!text.contains("cykel"));
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(k.join("vard.json")).unwrap().permissions()
            ) & 0o777,
            0o600
        );
        // Ett körande program (a) får inte återställa det som stängts av (b).
        let g = |n: &str| Godkand { nyckel: n.into(), namn: n.into(), fingeravtryck: n.into(), nar: 0 };
        a.godkann(g("gammal")).unwrap();
        let mut b = Konfig::ur(&k).unwrap();
        b.satt_losen(None).unwrap();
        b.glom("gammal").unwrap();
        a.lagg_i_vantan(g("ny")).unwrap();
        let c = Konfig::ur(&k).unwrap();
        assert!(!a.har_losen() && !c.har_losen() && c.enheter.is_empty() && c.vantar.len() == 1);
        // Ett nytt lösenord är ett nytt ja.
        a.pausa(true).unwrap();
        a.satt_losen(None).unwrap();
        assert!(a.pausad);
        a.satt_losen(Some("röd cykel under bron")).unwrap();
        assert!(!a.pausad);
        // Det som inte gick att spara får inte se ut att gälla.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&k, PermissionsExt::from_mode(0o500)).unwrap();
            if std::fs::write(k.join("prov"), "").is_err() {
                assert!(a.satt_losen(None).is_err() && a.har_losen());
            }
            std::fs::set_permissions(&k, PermissionsExt::from_mode(0o700)).unwrap();
        }
        std::fs::write(k.join("vard.json"), "{").unwrap();
        assert!(Konfig::ur(&k).is_err());
        std::fs::remove_dir_all(k).unwrap();
    }
}
