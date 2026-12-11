//! Authoritative TileRiver server: one room per process. Every move is checked
//! with `tileriver-core` before it reaches other players.

mod discovery;
mod room;

use std::net::SocketAddr;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tileriver_proto::{ClientMsg, DEFAULT_GAME_PORT, ServerMsg, read_frame, write_frame};

pub use room::RoomStatus;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub room: String,
    /// 0 picks a free port (useful in tests).
    pub port: u16,
    pub discovery: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig { room: "磚河房間".into(), port: DEFAULT_GAME_PORT, discovery: true }
    }
}

pub struct Server {
    listener: TcpListener,
    cfg: ServerConfig,
}

impl Server {
    pub async fn bind(cfg: ServerConfig) -> std::io::Result<Server> {
        let listener = TcpListener::bind(("0.0.0.0", cfg.port)).await?;
        Ok(Server { listener, cfg })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn run(self) -> std::io::Result<()> {
        let port = self.local_addr()?.port();
        let (status_tx, status_rx) = watch::channel(RoomStatus::default());
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        tokio::spawn(room::run(self.cfg.room.clone(), events_rx, status_tx));
        if self.cfg.discovery {
            tokio::spawn(discovery::broadcast(self.cfg.room.clone(), port, status_rx));
        }
        let mut next_conn: room::ConnId = 0;
        loop {
            let (stream, peer) = self.listener.accept().await?;
            next_conn += 1;
            let _ = stream.set_nodelay(true);
            tokio::spawn(handle_conn(next_conn, peer, stream, events_tx.clone()));
        }
    }
}

async fn handle_conn(
    conn: room::ConnId,
    peer: SocketAddr,
    stream: TcpStream,
    events: mpsc::UnboundedSender<room::Event>,
) {
    let (mut rd, mut wr) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
    if events.send(room::Event::Join { conn, tx }).is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let kicked = matches!(msg, ServerMsg::Kicked { .. });
            if write_frame(&mut wr, &msg).await.is_err() || kicked {
                break;
            }
        }
    });
    loop {
        match read_frame::<_, ClientMsg>(&mut rd).await {
            Ok(Some(msg)) => {
                if events.send(room::Event::Msg { conn, msg }).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("[server] {peer}: {e}");
                break;
            }
        }
    }
    let _ = events.send(room::Event::Leave { conn });
    writer.abort();
}

/// Run a server on a background thread with its own runtime (used by the
/// client's "host a room" button). Returns once the port is bound.
pub fn spawn_background(cfg: ServerConfig) -> std::io::Result<SocketAddr> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("tileriver-server".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        rt.block_on(async move {
            match Server::bind(cfg).await {
                Ok(server) => {
                    let _ = ready_tx.send(server.local_addr());
                    if let Err(e) = server.run().await {
                        eprintln!("[server] stopped: {e}");
                    }
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
        });
    })?;
    ready_rx.recv().map_err(std::io::Error::other)?
}
