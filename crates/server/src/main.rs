//! Headless dedicated server: `tileriver-server [--room NAME] [--port N] [--no-discovery]`

use tileriver_server::{Server, ServerConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut cfg = ServerConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--room" => cfg.room = args.next().ok_or_else(|| anyhow::anyhow!("--room needs a value"))?,
            "--port" => cfg.port = args.next().ok_or_else(|| anyhow::anyhow!("--port needs a value"))?.parse()?,
            "--no-discovery" => cfg.discovery = false,
            "-h" | "--help" => {
                println!("tileriver-server [--room NAME] [--port N] [--no-discovery]");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }
    let server = Server::bind(cfg.clone()).await?;
    println!("磚河伺服器「{}」listening on {}", cfg.room, server.local_addr()?);
    server.run().await?;
    Ok(())
}
