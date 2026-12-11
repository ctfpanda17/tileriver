//! Tile set: 4 colours x 1..=13 x 2 copies, plus 2 Star (wild) tiles.
//!
//! Every physical tile has a stable id (`0..TILE_COUNT`), and its face is a pure
//! function of the id, so the network only ever needs to send ids.

use serde::{Deserialize, Serialize};

pub type TileId = u8;

pub const COLOR_COUNT: u8 = 4;
pub const MAX_VALUE: u8 = 13;
pub const COPIES: u8 = 2;
pub const NUMBER_TILES: u8 = COLOR_COUNT * MAX_VALUE * COPIES; // 104
pub const STAR_IDS: [TileId; 2] = [NUMBER_TILES, NUMBER_TILES + 1];
pub const TILE_COUNT: u8 = NUMBER_TILES + 2; // 106

/// Hand penalty for a Star tile.
pub const STAR_PENALTY: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Color {
    Red,
    Blue,
    Black,
    Orange,
}

impl Color {
    pub const ALL: [Color; 4] = [Color::Red, Color::Blue, Color::Black, Color::Orange];

    pub fn name_zh(self) -> &'static str {
        match self {
            Color::Red => "紅",
            Color::Blue => "藍",
            Color::Black => "黑",
            Color::Orange => "橙",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Face {
    Num { color: Color, value: u8 },
    /// Stands in for any number tile.
    Star,
}

impl Face {
    pub fn of(id: TileId) -> Option<Face> {
        if id < NUMBER_TILES {
            let per_color = MAX_VALUE * COPIES;
            let color = Color::ALL[(id / per_color) as usize];
            let value = (id % per_color) / COPIES + 1;
            Some(Face::Num { color, value })
        } else if STAR_IDS.contains(&id) {
            Some(Face::Star)
        } else {
            None
        }
    }

    /// Penalty when the tile is left in a hand at the end of a round.
    pub fn penalty(self) -> u32 {
        match self {
            Face::Num { value, .. } => value as u32,
            Face::Star => STAR_PENALTY,
        }
    }

    pub fn label_zh(self) -> String {
        match self {
            Face::Num { color, value } => format!("{}{}", color.name_zh(), value),
            Face::Star => "星".into(),
        }
    }
}

/// Face of a tile id. Panics on an id outside the set; validate first with [`is_valid_id`].
pub fn face(id: TileId) -> Face {
    Face::of(id).expect("invalid tile id")
}

pub fn is_valid_id(id: TileId) -> bool {
    id < TILE_COUNT
}

pub fn all_ids() -> impl Iterator<Item = TileId> {
    0..TILE_COUNT
}

/// Find the id of a number tile (first or second copy). Handy for tests and tools.
pub fn num_id(color: Color, value: u8, copy: u8) -> TileId {
    assert!((1..=MAX_VALUE).contains(&value) && copy < COPIES);
    let c = Color::ALL.iter().position(|&c| c == color).unwrap() as u8;
    c * MAX_VALUE * COPIES + (value - 1) * COPIES + copy
}

/// Sort key for "by colour" ordering of a hand.
pub fn sort_key_color(id: TileId) -> (u8, u8, u8) {
    match face(id) {
        Face::Num { color, value } => (0, color as u8, value),
        Face::Star => (1, 0, id),
    }
}

/// Sort key for "by number" ordering of a hand.
pub fn sort_key_value(id: TileId) -> (u8, u8, u8) {
    match face(id) {
        Face::Num { color, value } => (0, value, color as u8),
        Face::Star => (1, 0, id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_face_roundtrip() {
        let mut seen = std::collections::HashMap::new();
        for id in 0..NUMBER_TILES {
            let f = face(id);
            *seen.entry(f).or_insert(0) += 1;
            if let Face::Num { color, value } = f {
                assert!(num_id(color, value, 0) == id || num_id(color, value, 1) == id);
            }
        }
        assert_eq!(seen.len(), 52);
        assert!(seen.values().all(|&n| n == 2));
        assert_eq!(face(STAR_IDS[0]), Face::Star);
        assert_eq!(face(STAR_IDS[1]), Face::Star);
        assert!(Face::of(TILE_COUNT).is_none());
    }
}
