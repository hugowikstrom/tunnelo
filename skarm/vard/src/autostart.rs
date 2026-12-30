//! Starta med datorn, så att den går att nå efter en omstart.
use crate::Fel;

#[cfg(target_os = "linux")]
fn fil() -> Result<std::path::PathBuf, Fel> {
    let k = std::env::var_os("XDG_CONFIG_HOME")
        .map(Into::into)
        .or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config")));
    Ok(k.ok_or("HOME saknas")?.join("autostart/tunnelo-vard.desktop"))
}
#[cfg(target_os = "linux")]
pub fn pa() -> bool {
    fil().is_ok_and(|f| f.exists())
}
#[cfg(target_os = "linux")]
pub fn satt(pa: bool) -> Result<(), Fel> {
    let f = fil()?;
    if !pa {
        return Ok(std::fs::remove_file(f)?);
    }
    let program = std::env::current_exe()?;
    let program = program
        .to_str()
        .filter(|p| !p.contains(['"', '\\', '`', '$', '%', '\n']))
        .ok_or("programmets sökväg går inte att använda")?;
    std::fs::create_dir_all(f.parent().ok_or("ingen katalog")?)?;
    Ok(std::fs::write(f, format!("[Desktop Entry]\nType=Application\nName=Tunnelo Värd\nExec=\"{program}\" --minimerad\nIcon=tunnelo-vard\nX-GNOME-Autostart-enabled=true\n"))?)
}
#[cfg(not(target_os = "linux"))]
pub fn pa() -> bool {
    false
}
#[cfg(not(target_os = "linux"))]
pub fn satt(_: bool) -> Result<(), Fel> {
    Err("finns inte här än".into())
}
