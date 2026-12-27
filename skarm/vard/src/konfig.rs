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
    Ok(std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config"))).ok_or("HOME saknas")?.join("tunnelo-vard"))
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

impl Konfig {
    pub fn las() -> Result<Self, Fel> {
        Self::ur(&katalog()?)
    }
    pub fn ur(kat: &Path) -> Result<Self, Fel> {
        std::fs::create_dir_all(kat)?;
        #[cfg(unix)]
        std::fs::set_permissions(kat, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let fil = kat.join("vard.json");
        match std::fs::read(&fil) {
            // En trasig fil ska synas, inte tyst ge datorn en ny identitet.
            Ok(b) => Ok(Konfig { fil, ..serde_json::from_slice(&b)? }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let nyckel = B64.encode(SigningKey::generate(&mut rand::rngs::OsRng).to_bytes());
                let k = Konfig { nyckel, losen: None, enheter: vec![], vantar: vec![], server: None, fil };
                k.spara()?;
                Ok(k)
            }
            Err(e) => Err(e.into()),
        }
    }
    pub fn spara(&self) -> Result<(), Fel> {
        Ok(skriv(&self.fil, &serde_json::to_vec_pretty(self)?)?)
    }
    pub fn nyckel(&self) -> Result<SigningKey, Fel> {
        let b: [u8; 32] = B64.decode(&self.nyckel)?.try_into().map_err(|_| "trasig nyckel")?;
        Ok(SigningKey::from_bytes(&b))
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
        self.losen = l.map(|l| B64.encode(Losenfil::ny(l).spara()));
        self.spara()
    }
    pub fn har_losen(&self) -> bool {
        self.losen.is_some()
    }
    pub fn ar_godkand(&self, nyckel: &[u8]) -> bool {
        let n = B64.encode(nyckel);
        self.enheter.iter().any(|e| e.nyckel == n)
    }
    pub fn godkann(&mut self, g: Godkand) -> Result<(), Fel> {
        self.vantar.retain(|e| e.nyckel != g.nyckel);
        if !self.enheter.iter().any(|e| e.nyckel == g.nyckel) {
            self.enheter.push(g);
        }
        self.spara()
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
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(k.join("vard.json")).unwrap().permissions()) & 0o777, 0o600);
        std::fs::write(k.join("vard.json"), "{").unwrap();
        assert!(Konfig::ur(&k).is_err());
        std::fs::remove_dir_all(k).unwrap();
    }
}
