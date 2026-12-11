//! UDP beacon so clients on the same LAN can find the room without typing an IP.

use crate::room::RoomStatus;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tileriver_proto::{BEACON_MAGIC, Beacon, DISCOVERY_PORT, PROTOCOL_VERSION};
use tokio::net::UdpSocket;
use tokio::sync::watch;

/// Broadcast addresses of every IPv4 interface, plus the limited broadcast and
/// loopback (so a client on the host machine also sees its own room).
fn targets() -> Vec<SocketAddr> {
    let mut out: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST, Ipv4Addr::LOCALHOST];
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                if let Some(b) = v4.broadcast {
                    out.push(b);
                } else if !v4.ip.is_loopback() {
                    let mask = u32::from(v4.netmask);
                    out.push(Ipv4Addr::from(u32::from(v4.ip) | !mask));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out.into_iter().map(|ip| SocketAddr::from((ip, DISCOVERY_PORT))).collect()
}

pub async fn broadcast(room: String, port: u16, status: watch::Receiver<RoomStatus>) {
    let sock = match UdpSocket::bind(("0.0.0.0", 0)).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[discovery] cannot bind: {e}");
            return;
        }
    };
    let _ = sock.set_broadcast(true);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut targets_age = 0u32;
    let mut dests = targets();
    let instance = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64 ^ (port as u64) << 48)
        .unwrap_or(port as u64);
    loop {
        tick.tick().await;
        // Interfaces can change (Wi-Fi reconnect); refresh occasionally.
        targets_age += 1;
        if targets_age >= 15 {
            targets_age = 0;
            dests = targets();
        }
        let s = status.borrow().clone();
        let beacon = Beacon {
            magic: BEACON_MAGIC.into(),
            version: PROTOCOL_VERSION,
            instance,
            room: room.clone(),
            port,
            players: s.players,
            in_game: s.in_game,
        };
        let Ok(bytes) = serde_json::to_vec(&beacon) else { continue };
        for d in &dests {
            let _ = sock.send_to(&bytes, d).await;
        }
    }
}
