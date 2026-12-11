//! Networking runs on its own thread with a tokio runtime; Bevy talks to it
//! through channels.

use crate::state::{Session, Work};
use bevy::prelude::*;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tileriver_proto::{
    Beacon, ClientMsg, DISCOVERY_PORT, PROTOCOL_VERSION, ServerMsg, read_frame, write_frame,
};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

pub enum NetCmd {
    Connect { addr: String, name: String },
    Send(ClientMsg),
    Disconnect,
}

pub enum NetEvent {
    Connected(SocketAddr),
    Msg(ServerMsg),
    Disconnected(String),
    Found(SocketAddr, Beacon),
}

#[derive(Resource)]
pub struct Net {
    cmd: mpsc::UnboundedSender<NetCmd>,
    events: Mutex<std::sync::mpsc::Receiver<NetEvent>>,
}

impl Net {
    pub fn send(&self, msg: ClientMsg) {
        let _ = self.cmd.send(NetCmd::Send(msg));
    }
    pub fn connect(&self, addr: String, name: String) {
        let _ = self.cmd.send(NetCmd::Connect { addr, name });
    }
    pub fn disconnect(&self) {
        let _ = self.cmd.send(NetCmd::Disconnect);
    }
}

/// Rooms seen on the LAN recently, keyed by server instance.
#[derive(Resource, Default)]
pub struct Discovered(HashMap<u64, (SocketAddr, Beacon, Instant)>);

impl Discovered {
    fn saw(&mut self, addr: SocketAddr, b: Beacon) {
        // A host hears its own room on every interface; loopback always works for it.
        let keep_addr = match self.0.get(&b.instance) {
            Some((old, _, seen)) if old.ip().is_loopback() && seen.elapsed() < Duration::from_secs(4) => *old,
            _ => addr,
        };
        self.0.insert(b.instance, (keep_addr, b, Instant::now()));
    }

    pub fn fresh(&self) -> Vec<(SocketAddr, Beacon)> {
        let mut v: Vec<_> = self
            .0
            .values()
            .filter(|(_, _, seen)| seen.elapsed() < Duration::from_secs(4))
            .map(|(a, b, _)| (*a, b.clone()))
            .collect();
        v.sort_by(|x, y| x.1.room.cmp(&y.1.room).then(x.0.cmp(&y.0)));
        v
    }
}

pub struct NetPlugin;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("tileriver-net".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                rt.block_on(net_main(cmd_rx, ev_tx));
            })
            .expect("spawn net thread");
        app.insert_resource(Net { cmd: cmd_tx, events: Mutex::new(ev_rx) })
            .init_resource::<Discovered>()
            .add_systems(PreUpdate, pump_events);
    }
}

async fn net_main(mut cmds: mpsc::UnboundedReceiver<NetCmd>, events: std::sync::mpsc::Sender<NetEvent>) {
    tokio::spawn(listen_beacons(events.clone()));
    let mut conn: Option<(mpsc::UnboundedSender<ClientMsg>, tokio::task::JoinHandle<()>)> = None;
    while let Some(cmd) = cmds.recv().await {
        match cmd {
            NetCmd::Connect { addr, name } => {
                if let Some((_, task)) = conn.take() {
                    task.abort();
                }
                let (tx, rx) = mpsc::unbounded_channel();
                let _ = tx.send(ClientMsg::Hello { name, version: PROTOCOL_VERSION });
                let task = tokio::spawn(run_connection(addr, rx, events.clone()));
                conn = Some((tx, task));
            }
            NetCmd::Send(msg) => {
                if let Some((tx, _)) = &conn {
                    let _ = tx.send(msg);
                }
            }
            NetCmd::Disconnect => {
                if let Some((_, task)) = conn.take() {
                    task.abort();
                }
            }
        }
    }
}

async fn run_connection(
    addr: String,
    mut outgoing: mpsc::UnboundedReceiver<ClientMsg>,
    events: std::sync::mpsc::Sender<NetEvent>,
) {
    let stream = match tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(addr.as_str())).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let _ = events.send(NetEvent::Disconnected(format!("無法連線到 {addr}：{e}")));
            return;
        }
        Err(_) => {
            let _ = events.send(NetEvent::Disconnected(format!("連線到 {addr} 逾時")));
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    let peer = stream.peer_addr().unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
    let _ = events.send(NetEvent::Connected(peer));
    let (mut rd, mut wr) = stream.into_split();
    let writer = tokio::spawn(async move {
        while let Some(msg) = outgoing.recv().await {
            if write_frame(&mut wr, &msg).await.is_err() {
                break;
            }
        }
    });
    let reason = loop {
        match read_frame::<_, ServerMsg>(&mut rd).await {
            Ok(Some(msg)) => {
                if events.send(NetEvent::Msg(msg)).is_err() {
                    break String::new();
                }
            }
            Ok(None) => break "伺服器關閉了連線".to_string(),
            Err(e) => break format!("連線中斷：{e}"),
        }
    };
    writer.abort();
    let _ = events.send(NetEvent::Disconnected(reason));
}

fn beacon_socket() -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    // Several clients on one machine (e.g. the host plus a test window) must all hear beacons.
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddr::from(([0, 0, 0, 0], DISCOVERY_PORT)).into())?;
    UdpSocket::from_std(s.into())
}

async fn listen_beacons(events: std::sync::mpsc::Sender<NetEvent>) {
    let sock = loop {
        match beacon_socket() {
            Ok(s) => break s,
            Err(e) => {
                eprintln!("[discovery] cannot listen on {DISCOVERY_PORT}: {e}; retrying");
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    };
    let mut buf = [0u8; 2048];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else { continue };
        if let Some(b) = Beacon::parse(&buf[..n]) {
            let addr = SocketAddr::new(from.ip(), b.port);
            if events.send(NetEvent::Found(addr, b)).is_err() {
                return;
            }
        }
    }
}

fn pump_events(net: Res<Net>, mut session: ResMut<Session>, mut work: ResMut<Work>, mut found: ResMut<Discovered>) {
    let rx = net.events.lock().unwrap();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            NetEvent::Found(addr, b) => found.saw(addr, b),
            NetEvent::Connected(peer) => session.on_connected(peer),
            NetEvent::Disconnected(reason) => {
                session.on_disconnected(reason);
                *work = Work::default();
            }
            NetEvent::Msg(msg) => session.apply(msg, &mut work),
        }
    }
}
