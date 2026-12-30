//! Tunnelo Värd: installeras på datorn som ska gå att nå, även bakom NAT.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod autostart;
mod konfig;
mod natet;
mod skarm;
mod sparr;
mod sprak;
mod tillstand;
mod ui;
mod urklipp;

use konfig::Konfig;
use sakerhet::losen;
use sprak::t;
use tillstand::Tillstand;

pub type Fel = Box<dyn std::error::Error + Send + Sync>;

fn hjalp() {
    println!(
        "{}",
        t(
            "tunnelo-vard                    fönster med id och engångskod
tunnelo-vard --minimerad        samma fönster, minimerat från början
tunnelo-vard --bakgrund         utan fönster, för servrar
tunnelo-vard --server ADRESS    byt till en annan Tunnelo-server
tunnelo-vard --losen            skapa ett starkt lösenord och slå på obevakad åtkomst
tunnelo-vard --losen-av         slå av obevakad åtkomst
tunnelo-vard --enheter          visa godkända och väntande enheter
tunnelo-vard --godkann KOD      godkänn en väntande enhet
tunnelo-vard --glom KOD         ta bort en godkänd enhet
tunnelo-vard --pausa            koppla ner alla, och släpp inte in någon med lösenordet
tunnelo-vard --fortsatt         låt lösenordet gälla igen

Ändringarna gäller direkt, även för den som redan är ansluten.",
            "tunnelo-vard                    window with ID and one-time code
tunnelo-vard --minimerad        the same window, minimized at start
tunnelo-vard --bakgrund         no window, for servers
tunnelo-vard --server ADDRESS   switch to another Tunnelo server
tunnelo-vard --losen            create a strong password and turn on unattended access
tunnelo-vard --losen-av         turn off unattended access
tunnelo-vard --enheter          list approved and waiting devices
tunnelo-vard --godkann CODE     approve a waiting device
tunnelo-vard --glom CODE        remove an approved device
tunnelo-vard --pausa            disconnect everyone, and let nobody in with the password
tunnelo-vard --fortsatt         let the password work again

Changes apply right away, also to those already connected."
        )
    );
}

fn main() -> Result<(), Fel> {
    let arg: Vec<String> = std::env::args().skip(1).collect();
    let mut k = Konfig::las()?;
    let sok = |l: &[konfig::Godkand], a: &str| {
        l.iter().find(|e| e.fingeravtryck.replace(' ', "").eq_ignore_ascii_case(&a.replace(' ', ""))).cloned()
    };
    let okand = t("Ingen enhet har den koden. Se --enheter.", "No device has that code. See --enheter.");
    match arg.iter().map(|s| s.as_str()).collect::<Vec<_>>()[..] {
        [] => kor(k, Some(false)),
        ["--minimerad"] => kor(k, Some(true)),
        ["--bakgrund"] => kor(k, None),
        ["--losen"] => {
            let l = losen::nytt_losen();
            k.satt_losen(Some(&l))?;
            println!("{l}");
            Ok(())
        }
        ["--server", a] => k.satt_server(a),
        ["--losen-av"] => k.satt_losen(None),
        ["--pausa"] => k.pausa(true),
        ["--fortsatt"] => k.pausa(false),
        ["--enheter"] => {
            ui::enhetslista(&k);
            Ok(())
        }
        ["--godkann", a] => k.godkann(sok(&k.vantar, a).ok_or(okand)?),
        ["--glom", a] => {
            let e = sok(&k.enheter, a).ok_or(okand)?;
            k.glom(&e.nyckel)
        }
        _ => {
            hjalp();
            Ok(())
        }
    }
}

/// `fonster`: ska det börja minimerat? `None` är utan fönster.
fn kor(k: Konfig, fonster: Option<bool>) -> Result<(), Fel> {
    let ti = Tillstand::ny(k, fonster.is_some());
    // Flera bibliotek drar in var sin kryptering, och då måste en väljas.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let skarm = skarm::Skarm::ny();
    if ti.titta(|i| i.konfig.har_losen()) {
        skarm.be_om_lov();
    }
    let t2 = ti.clone();
    skarm.vid_slut(move |s| match s {
        skarm::Slut::Stoppad => t2.avbryt(),
        skarm::Slut::Nekad => t2.delas_inte(),
    });
    let nat = natet::kor(ti.clone(), skarm.clone());
    if let Some(minimerat) = fonster {
        rt.spawn(nat);
        ui::kor(ti, skarm, minimerat)
    } else {
        rt.block_on(nat);
        Ok(())
    }
}
