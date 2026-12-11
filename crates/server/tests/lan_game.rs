//! End-to-end: real TCP connections against a server on a random port.

use std::time::Duration;
use tileriver_core::game::HAND_SIZE;
use tileriver_proto::{ClientMsg, GameView, PROTOCOL_VERSION, ServerMsg, read_frame, write_frame};
use tileriver_server::{Server, ServerConfig};
use tokio::net::TcpStream;
use tokio::time::timeout;

struct Client {
    stream: TcpStream,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr, name: &str) -> Client {
        let stream = TcpStream::connect(addr).await.unwrap();
        let mut c = Client { stream };
        c.send(ClientMsg::Hello { name: name.into(), version: PROTOCOL_VERSION }).await;
        c
    }
    async fn send(&mut self, m: ClientMsg) {
        write_frame(&mut self.stream, &m).await.unwrap();
    }
    async fn recv(&mut self) -> ServerMsg {
        timeout(Duration::from_secs(5), read_frame(&mut self.stream)).await.expect("timed out").unwrap().unwrap()
    }
    /// Skip messages until one matches.
    async fn wait<T>(&mut self, mut f: impl FnMut(ServerMsg) -> Option<T>) -> T {
        loop {
            if let Some(t) = f(self.recv().await) {
                return t;
            }
        }
    }
    async fn state(&mut self) -> GameView {
        self.wait(|m| if let ServerMsg::State(v) = m { Some(v) } else { None }).await
    }
}

async fn start_server() -> std::net::SocketAddr {
    let server = Server::bind(ServerConfig { room: "test".into(), port: 0, discovery: false }).await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(server.run());
    ([127, 0, 0, 1], port).into()
}

#[tokio::test]
async fn two_players_take_turns() {
    let addr = start_server().await;
    let mut alice = Client::connect(addr, "Alice").await;
    let alice_id = alice.wait(|m| if let ServerMsg::Welcome { you, .. } = m { Some(you) } else { None }).await;
    let mut bob = Client::connect(addr, "Bob").await;
    bob.wait(|m| matches!(m, ServerMsg::Welcome { .. }).then_some(())).await;

    // Only the host (first player) may start.
    bob.send(ClientMsg::StartGame).await;
    bob.wait(|m| matches!(m, ServerMsg::Rejected { .. }).then_some(())).await;
    alice.send(ClientMsg::StartGame).await;

    let a = alice.state().await;
    let b = bob.state().await;
    assert_eq!(a.hand.len(), HAND_SIZE);
    assert_eq!(a.seats.len(), 2);
    assert_eq!(a.seats[0].player, alice_id);
    assert_eq!(a.current, b.current);
    assert!(a.hand.iter().all(|t| !b.hand.contains(t)), "hands are private and disjoint");

    // Whoever drew the highest tile starts; call them "first", the other "second".
    let first_seat = a.current;
    let (first, second, first_hand) =
        if first_seat == 0 { (&mut alice, &mut bob, a.hand.clone()) } else { (&mut bob, &mut alice, b.hand.clone()) };

    // The other player cannot act out of turn.
    second.send(ClientMsg::Draw).await;
    second.wait(|m| matches!(m, ServerMsg::Rejected { .. }).then_some(())).await;

    // An invalid play is rejected and does not change the turn.
    first.send(ClientMsg::Play { table: vec![vec![first_hand[0]]], pos: vec![(0, 0)] }).await;
    first.wait(|m| matches!(m, ServerMsg::Rejected { .. }).then_some(())).await;

    // Previews are relayed to the other player.
    first.send(ClientMsg::Preview { table: vec![vec![first_hand[0]]], pos: vec![(5, 2)] }).await;
    let pos = second.wait(|m| if let ServerMsg::Preview { pos, .. } = m { Some(pos) } else { None }).await;
    assert_eq!(pos, vec![(5, 2)], "grid positions are relayed");

    first.send(ClientMsg::Draw).await;
    let f2 = first.state().await;
    assert_eq!(f2.hand.len(), HAND_SIZE + 1);
    assert_eq!(f2.current, 1 - first_seat);
    let s2 = second.state().await;
    assert_eq!(s2.current, 1 - first_seat);
    assert_eq!(s2.seats[first_seat].hand_count, HAND_SIZE + 1);
}

#[tokio::test]
async fn reconnect_by_name_mid_round() {
    let addr = start_server().await;
    let mut alice = Client::connect(addr, "Alice").await;
    let mut bob = Client::connect(addr, "Bob").await;
    alice.wait(|m| matches!(m, ServerMsg::Lobby { ref players, .. } if players.len() == 2).then_some(())).await;
    alice.send(ClientMsg::StartGame).await;
    let hand = bob.state().await.hand;
    drop(bob);

    // A stranger cannot join mid-round...
    let mut eve = Client::connect(addr, "Eve").await;
    eve.wait(|m| matches!(m, ServerMsg::Kicked { .. }).then_some(())).await;

    // ...but Bob can come back to his seat with the same hand.
    let mut bob = Client::connect(addr, "Bob").await;
    let v = bob.state().await;
    assert_eq!(v.my_seat, 1);
    assert_eq!(v.hand, hand);
}
