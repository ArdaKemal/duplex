use anyhow::Result;
use duplex_relay::RelayServer;
use std::net::SocketAddr;

fn main() -> Result<()> {
    let bind: SocketAddr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:47840".to_owned())
        .parse()?;
    futures_lite::future::block_on(async move {
        let server = RelayServer::bind(bind).await?;
        eprintln!("Duplex relay listening on {}", server.local_addr());
        server
            .serve(|fut| {
                std::thread::spawn(move || {
                    futures_lite::future::block_on(fut);
                });
            })
            .await
    })
}
