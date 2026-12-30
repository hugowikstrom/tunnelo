//! Förbindelsen till relät. Allt går utåt på 443, så ingen router behöver öppnas.

use crate::skarm::Skarm;
use crate::sprak::t;
use crate::tillstand::{Nat, Tillstand, Varfor};
use crate::Fel;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ed25519_dalek::Signer;
use futures_util::{SinkExt, StreamExt};
use protokoll::{TillKlient, MAX_FRAN_KLIENT};
use sakerhet::enhet::{ratt, ren_text, ta_forst, Besked, Enhet};
use sakerhet::{Satt, Vard1};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;
const STEG: Duration = Duration::from_secs(15);
/// Relät pulsar var tjugonde sekund.
const TYST: Duration = Duration::from_secs(60);
/// En flik i bakgrunden får bara köra en gång i minuten.
const TYST_KLIENT: Duration = Duration::from_secs(150);

/// Samtidiga anslutningar, även de som inte kommit in.
const MEST: usize = 8;
/// Så mycket får ligga i kö från klienten, och så många meddelanden i sekunden.
const KO: usize = 4 * 1024 * 1024;
const TAKT: u32 = 5000;

async fn ring(url: &str) -> Result<Ws, Fel> {
    let max = sakerhet::MAX_PAKET;
    let k =
        WebSocketConfig::default().max_message_size(Some(max)).max_frame_size(Some(max)).write_buffer_size(0);
    // Utan `true` väntar kärnan med små paket.
    Ok(timeout(STEG, connect_async_with_config(url, Some(k), true)).await??.0)
}

/// Håller styrkanalen uppe för alltid.
pub async fn kor(ti: Tillstand, skarm: Skarm) {
    let t = ti.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            t.vakta();
        }
    });
    let mut paus = 1;
    loop {
        let borjan = Instant::now();
        let e = match styrkanal(&ti, &skarm).await {
            Ok(varfor) => varfor,
            Err(e) => e.to_string(),
        };
        ti.med(|i| i.nat = Nat::Fel(e));
        // Slumpen hindrar att alla datorer ringer samtidigt när relät startat om.
        paus = if borjan.elapsed() > Duration::from_secs(60) { 1 } else { (paus * 2).min(60) };
        tokio::time::sleep(Duration::from_millis(paus * 1000 + rand::random::<u64>() % 1000)).await;
        ti.med(|i| i.nat = Nat::Ansluter);
    }
}

async fn text(w: &mut Ws, inom: Duration) -> Result<Value, Fel> {
    loop {
        match timeout(inom, w.next())
            .await
            .map_err(|_| t("Servern svarar inte", "The server is not responding"))?
        {
            Some(Ok(Message::Text(s))) => return Ok(serde_json::from_str(&s)?),
            Some(Ok(Message::Close(c))) => {
                return Err(c.map_or("stängd".into(), |c| c.reason.to_string()).into())
            }
            // Svaret på pulsen går iväg med nästa skrivning.
            Some(Ok(_)) => w.flush().await?,
            Some(Err(e)) => return Err(e.into()),
            None => return Err(t("Förbindelsen bröts", "The connection was lost").into()),
        }
    }
}

async fn styrkanal(ti: &Tillstand, skarm: &Skarm) -> Result<String, Fel> {
    let (server, nyckel) = ti.titta(|i| (i.konfig.server(), i.konfig.nyckel()));
    let nyckel = nyckel?;
    let mut w = ring(&format!("{server}/rela/vard")).await?;
    let u = text(&mut w, STEG).await?;
    let slump = u["utmaning"].as_str().ok_or("oväntat svar")?;
    let sig = nyckel.sign(format!("tunnelo-rela-1|{slump}").as_bytes());
    let m = json!({"nyckel": B64.encode(nyckel.verifying_key().as_bytes()), "signatur": B64.encode(sig.to_bytes())});
    w.send(Message::text(m.to_string())).await?;
    let id = text(&mut w, STEG).await?["id"].as_str().ok_or("oväntat svar")?.to_owned();
    ti.med(|i| (i.id, i.nat) = (Some(ren_text(&id, 20)), Nat::Uppe));
    let platser = Arc::new(tokio::sync::Semaphore::new(MEST));
    // Relät får veta när någon släppts in, så att främlingar inte kan ta platsen.
    let (klar, mut klara) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut hord = Instant::now();
    loop {
        let m = tokio::select! {
            m = text(&mut w, TYST) => m?,
            Some(token) = klara.recv() => {
                if hord.elapsed() > TYST {
                    return Err(t("Servern svarar inte", "The server is not responding").into());
                }
                timeout(STEG, w.send(Message::text(json!({"klar": token}).to_string()))).await??;
                continue;
            }
        };
        hord = Instant::now();
        let (Some(token), epost) = (m["anslut"].as_str(), ren_text(m["epost"].as_str().unwrap_or("?"), 100))
        else {
            continue;
        };
        let (ti, skarm, id, url) =
            (ti.clone(), skarm.clone(), id.clone(), format!("{server}/rela/data/{token}"));
        let (klar, token) = (klar.clone(), token.to_owned());
        let Ok(plats) = platser.clone().try_acquire_owned() else { continue };
        tokio::spawn(async move {
            let _plats = plats;
            if let Err(e) = anslutning(&ti, skarm, &id, &url, &epost, move || {
                let _ = klar.send(token);
            })
            .await
            {
                ti.logga(format!("{epost}: {e}"));
            }
        });
    }
}

async fn ram(w: &mut Ws, inom: Duration, max: usize) -> Result<Vec<u8>, Fel> {
    loop {
        match timeout(inom, w.next()).await.map_err(|_| t("Ingen svarade i tid", "No answer in time"))? {
            Some(Ok(Message::Binary(b))) if b.len() <= max => return Ok(b.into()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(_)) | None => return Err(t("Avbröts", "Cancelled").into()),
            Some(Err(e)) => return Err(e.into()),
        }
    }
}

/// En som vill ansluta. Relät påstår vem det är; det vi litar på är lösenordet
/// och enhetens nyckel.
async fn anslutning(
    ti: &Tillstand,
    skarm: Skarm,
    id: &str,
    url: &str,
    epost: &str,
    klar: impl FnOnce(),
) -> Result<(), Fel> {
    let mut w = ring(url).await?;
    let max = sakerhet::MAX_HANDSKAKNING;
    let slump: [u8; 32] = rand::random();
    w.send(Message::binary(slump.to_vec())).await?;
    let forst = ram(&mut w, STEG, max).await?;
    let (nyckel, m) = ta_forst(&forst, &slump, id).ok_or("enhetens signatur stämmer inte")?;
    let satt = sakerhet::vilket_satt(m)?;
    let Some((fil, kodnr)) = ti.forsok(satt, nyckel, epost) else {
        w.close(None).await?;
        return Err(t(
            "Nekad: för många försök, pausat eller avstängt",
            "Refused: too many attempts, paused or turned off",
        )
        .into());
    };
    let (v, svar) = Vard1::ny(id, m, &fil)?;
    w.send(Message::binary(svar)).await?;
    // Klienten räknar tungt på lösenordet, en gammal telefon behöver sin tid.
    let m = ram(&mut w, STEG * 2, max)
        .await
        .map_err(|_| t("Fel lösenord eller kod", "Wrong password or code"))?;
    let (mut kanal, svar) = v.svar(&m).map_err(|_| t("Fel lösenord eller kod", "Wrong password or code"))?;
    if !ti.ratt(satt, nyckel, epost, kodnr) {
        return Err(t("Koden var redan använd", "The code was already used").into());
    }
    w.send(Message::binary(svar)).await?;

    let m = kanal.in_.las_upp(&ram(&mut w, STEG, max).await?)?.ok_or("oväntat svar")?;
    kanal.in_.tak(MAX_FRAN_KLIENT);
    let enhet =
        Enhet::ta(&m, &kanal.hash).filter(|e| e.nyckel == nyckel).ok_or("enhetens signatur stämmer inte")?;
    sand(&mut w, &mut kanal, Besked::Vantar).await?;
    let ja = {
        // Ger den andra upp ska frågan försvinna från skärmen.
        let fraga = ti.godkand(&enhet, epost, satt);
        tokio::pin!(fraga);
        loop {
            tokio::select! {
                ja = &mut fraga => break ja,
                m = w.next() => match m {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => w.flush().await?,
                    _ => return Err(t("Avbröts innan någon svarat", "Cancelled before anyone answered").into()),
                },
            }
        }
    };
    let Some((nr, stang)) = ja.then(|| ti.borja(satt, &enhet, epost)).flatten() else {
        sand(&mut w, &mut kanal, Besked::Nekad).await?;
        w.close(None).await?;
        return Err(format!("{}: {}", t("Nekades", "Refused"), enhet.namn).into());
    };
    klar();
    let ratter = ratt::STYRA | ratt::URKLIPP;
    let b = Besked::Valkommen { ratt: ratter, namn: datornamn() };
    ti.logga(format!("{}: {} ({epost})", t("Ansluten", "Connected"), enhet.namn));
    let r = match sand(&mut w, &mut kanal, b).await {
        Ok(()) => visa(skarm, nr, w, kanal, stang, ratter).await,
        e => e,
    };
    ti.slut(nr);
    ti.logga(format!("{}: {}", t("Frånkopplad", "Disconnected"), enhet.namn));
    r
}

async fn sand(w: &mut Ws, k: &mut sakerhet::Kanal, b: Besked) -> Result<(), Fel> {
    for p in k.ut.las_in(&b.koda()) {
        timeout(STEG, w.send(Message::binary(p))).await??;
    }
    Ok(())
}

/// Kopplar kanalen till `karna`, som arbetar i vanliga trådar.
async fn visa(
    skarm: Skarm,
    nr: u64,
    w: Ws,
    kanal: sakerhet::Kanal,
    mut stang: watch::Receiver<Varfor>,
    ratter: u8,
) -> Result<(), Fel> {
    let (mut skriv, mut las) = w.split();
    let sakerhet::Kanal { mut ut, mut in_, .. } = kanal;
    let (till_karna, fran_nat) = std::sync::mpsc::sync_channel::<Vec<u8>>(1024);
    // Avbryt gäller genast, även för det som redan ligger i kö.
    let (stopp, i_ko) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (till_nat, fran_karna) = std::sync::mpsc::channel::<Vec<u8>>();
    // Krypteringen får inte blockera nätet, och kön till nätet hålls kort: `karna`
    // väntar på kvitton och har aldrig mer på väg än linan tål.
    let (krypterat, mut ko) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    std::thread::spawn(move || {
        for m in fran_karna {
            for p in ut.las_in(&m) {
                if krypterat.blocking_send(p).is_err() {
                    return;
                }
            }
        }
    });
    let (s, k) = (stopp.clone(), i_ko.clone());
    let sista = till_nat.clone();
    let karna = tokio::task::spawn_blocking(move || {
        let s2 = s.clone();
        skarm.betjana(nr, ratter, s, till_nat, move || {
            let m = fran_nat.recv().ok()?;
            k.fetch_sub(m.len(), Relaxed);
            (!s2.load(Relaxed)).then_some(m)
        })
    });
    let skicka = async {
        while let Some(m) = ko.recv().await {
            // Den som inte läser ska inte få kön att växa.
            timeout(Duration::from_secs(30), skriv.send(Message::binary(m))).await??;
        }
        skriv.close().await?;
        Ok::<_, Fel>(())
    };
    let ta_emot = async {
        let (mut sekund, mut antal) = (Instant::now(), 0);
        loop {
            match timeout(TYST_KLIENT, las.next()).await? {
                Some(Ok(Message::Binary(b))) => {
                    let Some(m) = in_.las_upp(&b)? else { continue };
                    if sekund.elapsed() > Duration::from_secs(1) {
                        (sekund, antal) = (Instant::now(), 0);
                    }
                    antal += 1;
                    let ko = i_ko.fetch_add(m.len(), Relaxed) + m.len();
                    if ko > KO || antal > TAKT || till_karna.try_send(m).is_err() {
                        return Err::<(), Fel>("klienten skickar för mycket".into());
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            }
        }
    };
    let r = tokio::select! {
        r = skicka => r,
        r = ta_emot => r,
        _ = stang.wait_for(|s| s.is_some()) => Ok(()),
    };
    // Kärnan slutar och släpper alla tangenter.
    stopp.store(true, Relaxed);
    drop(till_karna);
    let varfor = *stang.borrow();
    if let Some(v) = varfor {
        // Klienten ska veta att den inte ska försöka igen. Datorn släpps först.
        let k = karna.await;
        let _ = sista.send(TillKlient::Hejda(v.into()).koda());
        drop(sista);
        let _ = timeout(Duration::from_secs(2), async {
            while let Some(m) = ko.recv().await {
                skriv.send(Message::binary(m)).await?;
            }
            skriv.close().await
        })
        .await;
        k??;
    } else {
        drop((sista, ko));
        karna.await??;
    }
    r
}

fn datornamn() -> String {
    #[cfg(windows)]
    let n = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let n = std::fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|n| n.trim().to_owned());
    n.unwrap_or("Tunnelo".into())
}

/// Vad fönstret visar om sättet.
pub fn sattets_namn(s: Satt) -> &'static str {
    match s {
        Satt::Kod => t("engångskoden", "the one-time code"),
        Satt::Losen => t("lösenordet", "the password"),
    }
}

#[cfg(test)]
mod prov {
    /// Proven i övrigt går okrypterat till en lokal server. Det här fångar att
    /// TLS alls går att sätta upp: ett fel ska komma från nätet, inte en krasch.
    #[tokio::test]
    async fn wss_gar_att_satta_upp() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://localhost:{}", l.local_addr().unwrap().port());
        let (r, halsning) = tokio::join!(super::ring(&url), async {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0; 3];
            tokio::io::AsyncReadExt::read_exact(&mut s, &mut b).await.unwrap();
            b
        });
        assert!(r.is_err());
        assert_eq!(halsning[..2], [0x16, 3], "TLS ClientHello");
    }
}
