//! Wire protocol between TileRiver clients and the authoritative server.
//!
//! Transport: TCP, each frame is a big-endian `u32` length followed by a JSON
//! document. LAN discovery: the server broadcasts a JSON [`Beacon`] over UDP.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tileriver_core::{EndReason, Table, TileId};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u32 = 6;
pub const DEFAULT_GAME_PORT: u16 = 47801;
pub const DISCOVERY_PORT: u16 = 47800;
pub const BEACON_MAGIC: &str = "tileriver";
pub const MAX_FRAME: usize = 256 * 1024;
pub const TURN_SECONDS: u64 = 60;

pub type PlayerId = u32;

/// The shared table is a grid; every client sees melds at the same cells.
pub const GRID_COLS: u8 = 24;
pub const GRID_ROWS: u8 = 10;
/// (column, row) of a meld's first tile.
pub type GridPos = (u8, u8);

/// Positions are usable if every meld is inside the grid and melds on the same
/// row are separated by at least one empty cell (touching melds would merge).
pub fn layout_fits(table: &Table, pos: &[GridPos]) -> bool {
    if table.len() != pos.len() || table.iter().any(Vec::is_empty) {
        return false;
    }
    let mut spans: Vec<(u8, u16, u16)> = Vec::with_capacity(table.len());
    for (m, &(c, r)) in table.iter().zip(pos) {
        let end = c as u16 + m.len() as u16;
        if r >= GRID_ROWS || end > GRID_COLS as u16 {
            return false;
        }
        spans.push((r, c as u16, end));
    }
    spans.sort_unstable();
    spans.windows(2).all(|w| w[0].0 != w[1].0 || w[1].1 > w[0].2)
}

/// Row-major placement with one empty cell between melds. If the grid runs
/// out, the remaining melds go to the last row (clients still render them).
pub fn auto_layout(table: &Table) -> Vec<GridPos> {
    let (mut c, mut r) = (0u16, 0u8);
    table
        .iter()
        .map(|m| {
            let len = m.len() as u16;
            if c > 0 && c + len > GRID_COLS as u16 {
                c = 0;
                r = (r + 1).min(GRID_ROWS - 1);
            }
            let p = (c.min(GRID_COLS as u16 - 1) as u8, r);
            c += len + 1;
            p
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello { name: String, version: u32 },
    /// Host only: start a round (also used for "play again").
    StartGame,
    /// Live, unvalidated view of the current player's arrangement, relayed to others.
    Preview {
        table: Table,
        #[serde(default)]
        pos: Vec<GridPos>,
    },
    /// Commit the arrangement and end the turn.
    Play {
        table: Table,
        #[serde(default)]
        pos: Vec<GridPos>,
    },
    /// End the turn by drawing.
    Draw,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub id: PlayerId,
    pub name: String,
    pub connected: bool,
    pub score: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeatView {
    pub player: PlayerId,
    pub hand_count: usize,
    pub opened: bool,
}

/// One player's view of a round in progress.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GameView {
    pub table: Table,
    /// Grid position of each meld in `table`.
    pub table_pos: Vec<GridPos>,
    pub hand: Vec<TileId>,
    pub seats: Vec<SeatView>,
    pub my_seat: usize,
    pub current: usize,
    pub turn_no: u32,
    pub turn_ms_left: u64,
    pub pool_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoundSummary {
    /// Several players only when they tie for the lowest hand after the pool ran out.
    pub winners: Vec<PlayerId>,
    pub reason: EndReason,
    /// (player, score change, tiles left in hand)
    pub lines: Vec<(PlayerId, i32, Vec<TileId>)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome { you: PlayerId, room: String },
    Lobby { players: Vec<PlayerInfo>, host: PlayerId, in_game: bool },
    State(GameView),
    Preview { turn_no: u32, table: Table, pos: Vec<GridPos> },
    Rejected { reason: String },
    Info { text: String },
    RoundOver(RoundSummary),
    Kicked { reason: String },
}

/// UDP discovery beacon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beacon {
    pub magic: String,
    pub version: u32,
    /// Random per server process; one machine is heard on several interfaces.
    #[serde(default)]
    pub instance: u64,
    pub room: String,
    pub port: u16,
    pub players: usize,
    pub in_game: bool,
}

impl Beacon {
    pub fn parse(bytes: &[u8]) -> Option<Beacon> {
        let b: Beacon = serde_json::from_slice(bytes).ok()?;
        (b.magic == BEACON_MAGIC && b.version == PROTOCOL_VERSION).then_some(b)
    }
}

pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    w.write_all(&(body.len() as u32).to_be_bytes()).await?;
    w.write_all(&body).await?;
    w.flush().await
}

/// Read one frame. Returns `Ok(None)` on a clean EOF.
pub async fn read_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> std::io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, &ClientMsg::Play { table: vec![vec![1, 2, 3]], pos: vec![(0, 0)] }).await.unwrap();
        drop(a);
        let got: ClientMsg = read_frame(&mut b).await.unwrap().unwrap();
        assert!(matches!(got, ClientMsg::Play { table, .. } if table == vec![vec![1, 2, 3]]));
        assert!(read_frame::<_, ClientMsg>(&mut b).await.unwrap().is_none());
    }

    #[test]
    fn layout_rules() {
        let t: Table = vec![vec![1, 2, 3], vec![4, 5, 6]];
        assert!(layout_fits(&t, &[(0, 0), (4, 0)]));
        assert!(!layout_fits(&t, &[(0, 0), (3, 0)]), "touching melds would merge");
        assert!(layout_fits(&t, &[(0, 0), (0, 1)]));
        assert!(!layout_fits(&t, &[(22, 0), (0, 1)]), "off the right edge");
        assert!(!layout_fits(&t, &[(0, 0)]));
        let auto = auto_layout(&t);
        assert!(layout_fits(&t, &auto));
        let many: Table = (0..20).map(|i| vec![i * 3, i * 3 + 1, i * 3 + 2]).collect();
        assert!(layout_fits(&many, &auto_layout(&many)));
    }

    #[test]
    fn beacon_parse() {
        let b = Beacon {
            magic: BEACON_MAGIC.into(),
            version: PROTOCOL_VERSION,
            instance: 7,
            room: "客廳".into(),
            port: DEFAULT_GAME_PORT,
            players: 2,
            in_game: false,
        };
        let bytes = serde_json::to_vec(&b).unwrap();
        assert_eq!(Beacon::parse(&bytes), Some(b));
        assert_eq!(Beacon::parse(b"{\"magic\":\"other\"}"), None);
    }
}
