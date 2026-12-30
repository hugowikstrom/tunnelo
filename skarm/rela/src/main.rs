//! Startar relät. Inställningarna läses ur miljön, se lib.rs.

use std::net::SocketAddr;
use tunnelo_rela::{vagar, Installning, Rela};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let las = |n: &str| std::env::var(n).map_err(|_| format!("{n} saknas"));
    let inst = Installning {
        nyckel: std::fs::read(las("TUNNELO_RELA_NYCKEL")?)?.trim_ascii().to_vec(),
        register: las("TUNNELO_RELA_REGISTER")?.into(),
        ursprung: std::env::var("TUNNELO_RELA_URSPRUNG").ok(),
    };
    let port = std::env::var("PORT").unwrap_or("8255".into());
    let l = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    eprintln!("tunnelo-rela på {}", l.local_addr()?);
    let app = vagar(Rela::ny(inst)?).into_make_service_with_connect_info::<SocketAddr>();
    // Utan detta väntar kärnan med små paket, och musen släpar.
    axum::serve(
        axum::serve::ListenerExt::tap_io(l, |s| {
            let _ = s.set_nodelay(true);
        }),
        app,
    )
    .await?;
    Ok(())
}
