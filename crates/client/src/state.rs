//! Client-side model: what the server told us (`Session`) and the local,
//! not-yet-committed arrangement of the current turn (`Work`).

use bevy::prelude::*;
use std::net::SocketAddr;
use std::time::Instant;
use tileriver_core::{Table, TileId};
use tileriver_proto::{
    GRID_COLS, GRID_ROWS, GameView, GridPos, PlayerId, PlayerInfo, RoundSummary, ServerMsg, auto_layout, layout_fits,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Link {
    #[default]
    Offline,
    Connecting,
    Online,
}

/// A rectangular grid of cells holding tiles: the shared table and the rack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slots {
    pub cols: usize,
    pub rows: usize,
    cells: Vec<Option<TileId>>,
}

impl Slots {
    pub fn new(cols: usize, rows: usize) -> Slots {
        Slots { cols, rows, cells: vec![None; cols * rows] }
    }

    pub fn table() -> Slots {
        Slots::new(GRID_COLS as usize, GRID_ROWS as usize)
    }

    pub fn get(&self, c: usize, r: usize) -> Option<TileId> {
        self.cells[r * self.cols + c]
    }

    fn set(&mut self, c: usize, r: usize, t: Option<TileId>) {
        self.cells[r * self.cols + c] = t;
    }

    pub fn tiles(&self) -> impl Iterator<Item = (usize, usize, TileId)> + '_ {
        self.cells.iter().enumerate().filter_map(|(i, t)| t.map(|t| (i % self.cols, i / self.cols, t)))
    }

    pub fn find(&self, t: TileId) -> Option<(usize, usize)> {
        self.tiles().find(|&(_, _, x)| x == t).map(|(c, r, _)| (c, r))
    }

    pub fn contains(&self, t: TileId) -> bool {
        self.cells.contains(&Some(t))
    }

    pub fn remove(&mut self, t: TileId) -> bool {
        match self.cells.iter_mut().find(|c| **c == Some(t)) {
            Some(c) => {
                *c = None;
                true
            }
            None => false,
        }
    }

    /// Put `t` at (c, r). If the cell is taken, slide the neighbouring block one
    /// cell right (or, failing that, left) to make room. Returns false if the
    /// row is full; nothing changes in that case.
    pub fn insert_at(&mut self, c: usize, r: usize, t: TileId) -> bool {
        if c >= self.cols || r >= self.rows {
            return false;
        }
        if self.get(c, r).is_none() {
            self.set(c, r, Some(t));
            return true;
        }
        if let Some(gap) = (c + 1..self.cols).find(|&k| self.get(k, r).is_none()) {
            for k in (c..gap).rev() {
                let moved = self.get(k, r);
                self.set(k + 1, r, moved);
            }
            self.set(c, r, Some(t));
            return true;
        }
        if let Some(gap) = (0..c).rev().find(|&k| self.get(k, r).is_none()) {
            // Slide the tiles before `c` left so `t` still lands in front of the tile at `c`.
            for k in gap..c - 1 {
                let moved = self.get(k + 1, r);
                self.set(k, r, moved);
            }
            self.set(c - 1, r, Some(t));
            return true;
        }
        false
    }

    /// First empty cell in reading order.
    pub fn push(&mut self, t: TileId) -> bool {
        match self.cells.iter_mut().find(|c| c.is_none()) {
            Some(c) => {
                *c = Some(t);
                true
            }
            None => false,
        }
    }

    /// Add a column on the right (rack only).
    pub fn grow(&mut self) {
        let mut cells = Vec::with_capacity((self.cols + 1) * self.rows);
        for row in self.cells.chunks(self.cols) {
            cells.extend_from_slice(row);
            cells.push(None);
        }
        self.cols += 1;
        self.cells = cells;
    }

    pub fn from_table(table: &Table, pos: &[GridPos]) -> Slots {
        let mut s = Slots::table();
        let pos = if layout_fits(table, pos) { pos.to_vec() } else { auto_layout(table) };
        for (m, &(c, r)) in table.iter().zip(&pos) {
            for (i, &t) in m.iter().enumerate() {
                let c = c as usize + i;
                if !(c < s.cols && s.get(c, r as usize).is_none() && s.insert_at(c, r as usize, t)) {
                    s.push(t);
                }
            }
        }
        s.tidy();
        s
    }

    /// Put every legal meld in its natural order (runs low to high, sets by
    /// colour). Melds keep their cells; illegal ones are left as the player
    /// placed them. Returns true if anything moved.
    pub fn tidy(&mut self) -> bool {
        let (table, pos) = self.melds();
        let mut changed = false;
        for (m, (c, r)) in table.iter().zip(pos) {
            if let Some(order) = tileriver_core::arrange(m)
                && order != *m
            {
                for (i, t) in order.into_iter().enumerate() {
                    self.set(c as usize + i, r as usize, Some(t));
                }
                changed = true;
            }
        }
        changed
    }

    /// Melds are maximal horizontal runs of adjacent tiles.
    pub fn melds(&self) -> (Table, Vec<GridPos>) {
        let mut table = Vec::new();
        let mut pos = Vec::new();
        for r in 0..self.rows {
            let mut c = 0;
            while c < self.cols {
                if self.get(c, r).is_some() {
                    let start = c;
                    let mut m = Vec::new();
                    while c < self.cols
                        && let Some(t) = self.get(c, r)
                    {
                        m.push(t);
                        c += 1;
                    }
                    table.push(m);
                    pos.push((start as u8, r as u8));
                } else {
                    c += 1;
                }
            }
        }
        (table, pos)
    }
}

#[derive(Resource, Default)]
pub struct Session {
    pub link: Link,
    pub peer: Option<SocketAddr>,
    pub me: Option<PlayerId>,
    pub room: String,
    pub players: Vec<PlayerInfo>,
    pub host: PlayerId,
    pub in_game: bool,
    pub view: Option<GameView>,
    pub view_at: Option<Instant>,
    /// Live arrangement of whoever is playing, keyed by turn number.
    pub preview: Option<(u32, Table, Vec<GridPos>)>,
    pub log: Vec<String>,
    pub round: Option<RoundSummary>,
    pub show_round: bool,
    pub show_menu: bool,
    /// Last error, shown briefly as a banner.
    pub notice: Option<(String, Instant)>,
    /// Disconnect reason for the lobby screen.
    pub lobby_status: Option<String>,
}

impl Session {
    pub fn is_host(&self) -> bool {
        self.me.is_some() && self.me == Some(self.host)
    }

    pub fn name_of(&self, id: PlayerId) -> &str {
        self.players.iter().find(|p| p.id == id).map(|p| p.name.as_str()).unwrap_or("?")
    }

    pub fn my_turn(&self) -> bool {
        self.view.as_ref().is_some_and(|v| v.current == v.my_seat && self.in_game)
    }

    pub fn turn_ms_left(&self) -> u64 {
        match (&self.view, self.view_at) {
            (Some(v), Some(at)) if self.in_game => v.turn_ms_left.saturating_sub(at.elapsed().as_millis() as u64),
            _ => 0,
        }
    }

    fn push_log(&mut self, s: String) {
        self.log.push(s);
        if self.log.len() > 200 {
            self.log.drain(..100);
        }
    }

    pub fn notify(&mut self, s: impl Into<String>) {
        let s = s.into();
        self.push_log(format!("[錯誤] {s}"));
        self.notice = Some((s, Instant::now()));
    }

    pub fn on_connected(&mut self, peer: SocketAddr) {
        self.link = Link::Online;
        self.peer = Some(peer);
        self.lobby_status = None;
    }

    pub fn on_disconnected(&mut self, reason: String) {
        let keep_status = self.lobby_status.take();
        *self = Session { lobby_status: Some(keep_status.unwrap_or(reason)), ..Default::default() };
    }

    pub fn apply(&mut self, msg: ServerMsg, work: &mut Work) {
        match msg {
            ServerMsg::Welcome { you, room } => {
                self.me = Some(you);
                self.room = room;
            }
            ServerMsg::Lobby { players, host, in_game } => {
                if in_game && !self.in_game {
                    self.round = None;
                    self.show_round = false;
                }
                self.players = players;
                self.host = host;
                self.in_game = in_game;
            }
            ServerMsg::State(v) => {
                work.sync(&v);
                self.view = Some(v);
                self.view_at = Some(Instant::now());
            }
            ServerMsg::Preview { turn_no, table, pos } => self.preview = Some((turn_no, table, pos)),
            ServerMsg::Rejected { reason } => self.notify(reason),
            ServerMsg::Info { text } => self.push_log(text),
            ServerMsg::RoundOver(summary) => {
                self.round = Some(summary);
                self.show_round = true;
            }
            ServerMsg::Kicked { reason } => {
                self.lobby_status = Some(reason);
            }
        }
    }

    /// The table to draw: my working copy on my turn, otherwise the current
    /// player's live preview if there is one.
    pub fn shown_table(&self, work: &Work) -> Slots {
        let Some(v) = &self.view else { return work.table.clone() };
        if self.my_turn() {
            return work.table.clone();
        }
        match &self.preview {
            Some((turn, t, p)) if *turn == v.turn_no && self.in_game => Slots::from_table(t, p),
            _ => Slots::from_table(&v.table, &v.table_pos),
        }
    }
}

pub const RACK_ROWS: usize = 2;
pub const RACK_MIN_COLS: usize = 13;

#[derive(Resource)]
pub struct Work {
    pub turn_no: u32,
    pub table: Slots,
    /// My hand, as placed on the rack (excluding tiles moved onto the table).
    pub rack: Slots,
    /// The local table differs from what was last sent as a preview.
    pub preview_dirty: bool,
    synced: bool,
}

impl Default for Work {
    fn default() -> Self {
        Work {
            turn_no: 0,
            table: Slots::table(),
            rack: Slots::new(RACK_MIN_COLS, RACK_ROWS),
            preview_dirty: false,
            synced: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    /// Colour, then number: runs line up.
    Run,
    /// Number, then colour: sets line up.
    Set,
}

impl Work {
    /// Fold a fresh server view into the working state, keeping the player's
    /// own rack arrangement where possible.
    pub fn sync(&mut self, v: &GameView) {
        if v.turn_no != self.turn_no || !self.synced {
            self.turn_no = v.turn_no;
            self.table = Slots::from_table(&v.table, &v.table_pos);
            self.preview_dirty = false;
            self.synced = true;
        }
        self.refill_rack(v);
    }

    fn refill_rack(&mut self, v: &GameView) {
        let stale: Vec<TileId> =
            self.rack.tiles().map(|(_, _, t)| t).filter(|t| !v.hand.contains(t) || self.table.contains(*t)).collect();
        for t in stale {
            self.rack.remove(t);
        }
        for &t in &v.hand {
            if !self.rack.contains(t) && !self.table.contains(t) {
                while !self.rack.push(t) {
                    self.rack.grow();
                }
            }
        }
    }

    /// Undo this turn's moves: table back to the server's, my tiles back to the rack.
    pub fn reset(&mut self, v: &GameView) {
        self.table = Slots::from_table(&v.table, &v.table_pos);
        self.refill_rack(v);
        self.preview_dirty = true;
    }

    pub fn committed(&self) -> (Table, Vec<GridPos>) {
        self.table.melds()
    }

    /// Hand tiles placed on the table this turn.
    pub fn placed(&self, v: &GameView) -> Vec<TileId> {
        self.table.tiles().map(|(_, _, t)| t).filter(|t| v.hand.contains(t)).collect()
    }

    /// Re-pack the rack, leaving a gap between groups when there is room.
    pub fn sort_rack(&mut self, by: SortBy) {
        use tileriver_core::tile::{sort_key_color, sort_key_value};
        let mut tiles: Vec<TileId> = self.rack.tiles().map(|(_, _, t)| t).collect();
        let group = |t: TileId| match by {
            SortBy::Run => sort_key_color(t).0 * 10 + sort_key_color(t).1,
            SortBy::Set => sort_key_value(t).0 * 100 + sort_key_value(t).1,
        };
        match by {
            SortBy::Run => tiles.sort_by_key(|&t| sort_key_color(t)),
            SortBy::Set => tiles.sort_by_key(|&t| sort_key_value(t)),
        }
        let mut cols = self.rack.cols.max(RACK_MIN_COLS);
        while cols * RACK_ROWS < tiles.len() {
            cols += 1;
        }
        let mut spare = cols * RACK_ROWS - tiles.len();
        let mut rack = Slots::new(cols, RACK_ROWS);
        let mut i = 0;
        for (n, &t) in tiles.iter().enumerate() {
            if n > 0 && group(t) != group(tiles[n - 1]) && spare > 0 && i % cols != 0 {
                i += 1;
                spare -= 1;
            }
            rack.set(i % cols, i / cols, Some(t));
            i += 1;
        }
        self.rack = rack;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_shifts_block() {
        let mut s = Slots::new(5, 1);
        assert!(s.insert_at(1, 0, 10));
        assert!(s.insert_at(2, 0, 11));
        // Dropping on tile 10 pushes 10, 11 right.
        assert!(s.insert_at(1, 0, 12));
        assert_eq!((0..5).map(|c| s.get(c, 0)).collect::<Vec<_>>(), vec![None, Some(12), Some(10), Some(11), None]);
        assert!(s.insert_at(4, 0, 13));
        // Row is now 1 gap at col 0 only: inserting at col 2 shifts left.
        assert!(s.insert_at(2, 0, 14));
        assert_eq!(s.get(0, 0), Some(12));
        assert_eq!(s.get(1, 0), Some(14));
        assert!(!s.insert_at(2, 0, 15), "full row");
    }

    #[test]
    fn melds_roundtrip_through_grid() {
        let table: Table = vec![vec![1, 2, 3], vec![4, 5, 6, 7], vec![8, 9, 10]];
        let pos = vec![(0, 0), (4, 0), (2, 3)];
        let s = Slots::from_table(&table, &pos);
        assert_eq!(s.melds(), (table, pos));
    }

    #[test]
    fn legal_melds_are_tidied_in_place() {
        use tileriver_core::Color::*;
        use tileriver_core::tile::num_id;
        let n = |c, v| num_id(c, v, 0);
        let mut s = Slots::table();
        // A legal run placed as 1 3 2 at columns 5..8, and an illegal pair next to it.
        s.insert_at(5, 2, n(Red, 1));
        s.insert_at(6, 2, n(Red, 3));
        s.insert_at(7, 2, n(Red, 2));
        s.insert_at(10, 2, n(Blue, 9));
        s.insert_at(11, 2, n(Red, 4));
        assert!(s.tidy());
        assert_eq!((5..8).map(|c| s.get(c, 2)).collect::<Vec<_>>(), vec![Some(n(Red, 1)), Some(n(Red, 2)), Some(n(Red, 3))]);
        assert_eq!(s.get(10, 2), Some(n(Blue, 9)), "illegal melds stay as placed");
        assert!(!s.tidy(), "already tidy");
    }

    #[test]
    fn rack_grows_and_sorts() {
        let mut w = Work::default();
        for t in 0..30 {
            while !w.rack.push(t) {
                w.rack.grow();
            }
        }
        assert_eq!(w.rack.cols, 15);
        w.sort_rack(SortBy::Set);
        assert_eq!(w.rack.tiles().count(), 30);
    }
}
