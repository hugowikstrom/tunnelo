//! Hela relät över riktiga anslutningar.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ed25519_dalek::{Signer, SigningKey};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use tunnelo_rela::{las_biljett, utmaning, vagar, Installning, Rela};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const NYCKEL: &[u8] = &[7; 32];

async fn starta() -> (String, std::path::PathBuf) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let fil = std::env::temp_dir().join(format!("rela-prov-{}-{}", std::process::id(), a.port()));
    let r = Rela::ny(Installning {
        nyckel: NYCKEL.into(),
        register: fil.clone(),
        ursprung: Some("https://t.se".into()),
    })
    .unwrap();
    tokio::spawn(async move {
        axum::serve(l, vagar(r).into_make_service_with_connect_info::<SocketAddr>()).await
    });
    (a.to_string(), fil)
}

fn biljett(id: &str, nr: &str, om: i64) -> String {
    biljett_for(id, nr, om, "a@b")
}
fn biljett_for(id: &str, nr: &str, om: i64, epost: &str) -> String {
    let nu = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let d = B64.encode(json!({"id": id, "epost": epost, "ut": nu + om, "nr": nr}).to_string());
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(NYCKEL).unwrap();
    m.update(d.as_bytes());
    format!("{d}.{}", B64.encode(m.finalize().into_bytes()))
}

async fn text(w: &mut Ws) -> Value {
    loop {
        match w.next().await.unwrap().unwrap() {
            Message::Text(t) => return serde_json::from_str(&t).unwrap(),
            Message::Close(c) => return json!({"stangd": c.map(|c| c.reason.to_string())}),
            _ => {}
        }
    }
}

async fn http(a: &str, metod: &str, vag: &str, rubrik: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(a).await.unwrap();
    s.write_all(
        format!(
            "{metod} {vag} HTTP/1.1\r\nhost: x\r\nconnection: close\r\ncontent-length: 0\r\n{rubrik}\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut ut = String::new();
    s.read_to_string(&mut ut).await.unwrap();
    ut
}

async fn vard(a: &str, k: &SigningKey, signera: &SigningKey) -> (Ws, Value) {
    let (mut w, _) = connect_async(format!("ws://{a}/rela/vard")).await.unwrap();
    let u = text(&mut w).await["utmaning"].as_str().unwrap().to_owned();
    let m = json!({"nyckel": B64.encode(k.verifying_key().as_bytes()), "signatur": B64.encode(signera.sign(&utmaning(&u)).to_bytes())});
    w.send(Message::text(m.to_string())).await.unwrap();
    let s = text(&mut w).await;
    (w, s)
}

#[tokio::test]
async fn hela_vagen_och_det_som_ska_nekas() {
    let (a, fil) = starta().await;
    let (k, k2) = (SigningKey::from_bytes(&[1; 32]), SigningKey::from_bytes(&[2; 32]));
    // Någon annan kan inte ta datorns id.
    assert_eq!(vard(&a, &k, &k2).await.1, json!({"stangd": "signaturen stämmer inte"}));
    let (mut v, s) = vard(&a, &k, &k).await;
    let id = s["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 9);
    assert_ne!(vard(&a, &k2, &k2).await.1["id"], id.as_str());

    let klient = |b: String| {
        let a = a.clone();
        async move { connect_async(format!("ws://{a}/rela/klient?biljett={b}")).await }
    };
    let b = biljett(&id, "1", 60);
    let (mut c, _) = klient(b.clone()).await.unwrap();
    let m = text(&mut v).await;
    assert_eq!(m["epost"], "a@b");
    let till = format!("ws://{a}/rela/data/{}", m["anslut"].as_str().unwrap());
    let (mut d, _) = connect_async(&till).await.unwrap();
    assert!(connect_async(&till).await.is_err(), "token gäller en gång");
    for n in [1usize, 17, 1024, 60_017] {
        let stor = vec![n as u8; n];
        if n < 2_000_000 {
            c.send(Message::binary(stor.clone())).await.unwrap();
            assert!(d.next().await.unwrap().unwrap().into_data() == stor);
        }
        d.send(Message::binary(stor.clone())).await.unwrap();
        assert!(c.next().await.unwrap().unwrap().into_data() == stor);
    }
    drop(d); // datorn försvinner: klienten får veta det
    assert!(!matches!(c.next().await, Some(Ok(Message::Binary(_)))));

    assert!(klient(b).await.is_err(), "använd biljett");
    assert!(klient(biljett(&id, "2", -1)).await.is_err(), "utgången");
    assert!(klient(biljett(&id, "3", 9999)).await.is_err(), "för långt fram");
    let falsk = biljett(&id, "4", 60);
    assert!(
        klient(format!("{}x.{}", &falsk[..5], falsk.split_once('.').unwrap().1)).await.is_err(),
        "ändrad"
    );
    assert!(las_biljett(&biljett(&id, "5", 60), &[8; 32], 0).is_none(), "annan nyckel");
    let mut q = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(format!(
        "ws://{a}/rela/klient?biljett={}",
        biljett(&id, "6", 60)
    ))
    .unwrap();
    q.headers_mut().insert("origin", "https://ond.se".parse().unwrap());
    assert!(connect_async(q).await.is_err(), "fel ursprung");

    // En dator som inte är igång.
    let (mut c, _) = klient(biljett("111111111", "7", 60)).await.unwrap();
    assert_eq!(text(&mut c).await, json!({"stangd": "offline"}));

    // Samma nyckel får samma id, även efter omstart, och den gamla kanalen stängs.
    let (_v2, s) = vard(&a, &k, &k).await;
    assert_eq!(s["id"], id.as_str());
    assert_eq!(text(&mut v).await, json!({"stangd": "ersatt av en ny anslutning"}));
    let sparat: Value = serde_json::from_slice(&std::fs::read(&fil).unwrap()).unwrap();
    assert_eq!(sparat[B64.encode(k.verifying_key().as_bytes())]["id"], id.as_str());

    // Främlingar får tre av datorns platser. Den som släppts in någon gång
    // kommer ändå fram, och tas ett konto bort stängs dess anslutningar.
    let (mut v2, _) = vard(&a, &k, &k).await;
    async fn anslut(a: &str, v: &mut Ws, b: String) -> (Ws, Ws, String) {
        let (c, _) = connect_async(format!("ws://{a}/rela/klient?biljett={b}")).await.unwrap();
        let t = text(v).await["anslut"].as_str().unwrap().to_owned();
        let (d, _) = connect_async(format!("ws://{a}/rela/data/{t}")).await.unwrap();
        (c, d, t)
    }
    let lage = |epost: &'static str, h: String| {
        let (a, id) = (a.clone(), id.clone());
        async move { http(&a, "GET", &format!("/intern/lage?id={id},111111111&epost={epost}"), &h).await }
    };
    let ratt = format!("x-tunnelo-rela: {}\r\n", tunnelo_rela::internt(NYCKEL));
    assert!(lage("a@b", ratt.clone()).await.ends_with("{}"), "aldrig insläppt: inget svar om datorn");
    let (mut c1, _d1, t1) = anslut(&a, &mut v2, biljett(&id, "p1", 60)).await;
    v2.send(Message::text(json!({"klar": t1}).to_string())).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(lage("a@b", ratt.clone()).await.ends_with(&json!({id.as_str(): true}).to_string()));
    assert!(lage("c@d", ratt.clone()).await.ends_with("{}"));
    assert!(lage("a@b", String::new()).await.starts_with("HTTP/1.1 403"));
    let mut framlingar = vec![];
    for n in 0..3 {
        framlingar.push(
            anslut(&a, &mut v2, biljett_for(&id, &format!("f{n}"), 60, &format!("f{}@x", n / 2))).await,
        );
    }
    let (mut c3, _) = klient(biljett_for(&id, "f9", 60, "c@d")).await.unwrap();
    assert_eq!(text(&mut c3).await, json!({"stangd": "upptagen"}));
    let (mut c4, mut d4, _) = anslut(&a, &mut v2, biljett(&id, "p2", 60)).await;
    let (mut c5, _) = klient(biljett(&id, "p3", 60)).await.unwrap();
    assert_eq!(text(&mut c5).await, json!({"stangd": "upptagen"}), "två per konto och dator");
    c4.send(Message::binary(vec![9])).await.unwrap();
    assert_eq!(d4.next().await.unwrap().unwrap().into_data()[..], [9]);
    // Ett paket över taket stänger, i stället för att fylla minnet.
    let _ = d4.send(Message::binary(vec![0; 70_000])).await;
    assert!(!matches!(c4.next().await, Some(Ok(Message::Binary(_)))));
    let sen = biljett(&id, "p4", 60);
    assert!(http(&a, "POST", "/intern/stang?epost=a@b", "origin: https://ond.se\r\n")
        .await
        .starts_with("HTTP/1.1 403"));
    assert!(http(&a, "POST", "/intern/stang?epost=a@b", &ratt).await.starts_with("HTTP/1.1 204"));
    assert!(!matches!(
        tokio::time::timeout(std::time::Duration::from_secs(3), c1.next()).await.unwrap(),
        Some(Ok(Message::Binary(_)))
    ));
    let (mut c6, _) = klient(sen).await.unwrap();
    assert_eq!(text(&mut c6).await, json!({"stangd": "nekad"}), "biljett från före borttagningen");
    let (f1, f2, _) = &mut framlingar[0];
    f2.send(Message::binary(vec![7])).await.unwrap();
    assert_eq!(f1.next().await.unwrap().unwrap().into_data()[..], [7], "andra konton störs inte");

    // Massgissning mot en dator tar stopp.
    let mut stopp = false;
    for n in 0..14 {
        stopp |= klient(biljett(&id, &format!("m{n}"), 60)).await.is_err();
    }
    assert!(stopp);
    std::fs::remove_file(fil).unwrap();
}

#[tokio::test]
async fn ett_konto_kan_inte_stanga_relat_for_andra() {
    let (a, fil) = starta().await;
    // Påhittade id:n ger inga poster i tabellen, bara kontots egen spärr.
    let mut nekade = 0;
    for n in 0..60 {
        nekade += connect_async(format!(
            "ws://{a}/rela/klient?biljett={}",
            biljett(&(100_000_000 + n).to_string(), &n.to_string(), 60)
        ))
        .await
        .is_err() as u32;
    }
    assert_eq!(nekade, 30);
    let k = SigningKey::from_bytes(&[3; 32]);
    assert!(vard(&a, &k, &k).await.1["id"].is_string());
    let _ = std::fs::remove_file(fil);
}

#[tokio::test]
async fn ett_konto_far_sex_kopplingar_totalt() {
    let (a, fil) = starta().await;
    let (mut vardar, mut inne, mut nekade) = (vec![], vec![], 0);
    for n in 20..25 {
        let k = SigningKey::from_bytes(&[n; 32]);
        vardar.push(vard(&a, &k, &k).await);
    }
    for (n, (v, s)) in vardar.iter_mut().enumerate() {
        for m in 0..2 {
            let (mut c, _) = connect_async(format!(
                "ws://{a}/rela/klient?biljett={}",
                biljett(s["id"].as_str().unwrap(), &format!("{n}-{m}"), 60)
            ))
            .await
            .unwrap();
            tokio::select! {
                _ = text(v) => inne.push(c),
                s = text(&mut c) => { assert_eq!(s["stangd"], "upptagen"); nekade += 1; }
            }
        }
    }
    assert_eq!((inne.len(), nekade), (6, 4));
    let _ = std::fs::remove_file(fil);
}

#[tokio::test]
async fn en_adress_kan_inte_fylla_relat() {
    let (a, fil) = starta().await;
    let mut ok = vec![];
    for n in 10..18 {
        let k = SigningKey::from_bytes(&[n; 32]);
        ok.push(vard(&a, &k, &k).await);
    }
    assert_eq!(ok.iter().filter(|(_, s)| s["id"].is_string()).count(), 5);
    let _ = std::fs::remove_file(fil);
}
