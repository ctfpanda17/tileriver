//! Meld validation. Melds are validated as unordered multisets: the engine finds
//! the best legal interpretation itself, so players never have to "declare"
//! what a Star stands for.

use crate::tile::{Color, Face, MAX_VALUE, TileId, face, is_valid_id};
use serde::{Deserialize, Serialize};

pub const MIN_MELD: usize = 3;
pub const MAX_SET: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MeldKind {
    /// Same colour, consecutive numbers.
    Run,
    /// Same number, all different colours.
    Set,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeldInfo {
    pub kind: MeldKind,
    /// Sum of the numbers the tiles represent (Stars count as what they stand for).
    pub points: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeldError {
    TooShort,
    InvalidTile,
    Duplicate,
    NoInterpretation,
}

impl MeldError {
    pub fn describe_zh(self) -> &'static str {
        match self {
            MeldError::TooShort => "牌組至少要 3 張",
            MeldError::InvalidTile => "含有不存在的牌",
            MeldError::Duplicate => "同一張牌出現兩次",
            MeldError::NoInterpretation => "不是合法的順子或同數組",
        }
    }
}

/// Validate a meld and return its best interpretation (highest points).
pub fn analyze(tiles: &[TileId]) -> Result<MeldInfo, MeldError> {
    if tiles.len() < MIN_MELD {
        return Err(MeldError::TooShort);
    }
    if tiles.iter().any(|&t| !is_valid_id(t)) {
        return Err(MeldError::InvalidTile);
    }
    let mut sorted = tiles.to_vec();
    sorted.sort_unstable();
    if sorted.windows(2).any(|w| w[0] == w[1]) {
        return Err(MeldError::Duplicate);
    }

    let naturals: Vec<(Color, u8)> = tiles
        .iter()
        .filter_map(|&t| match face(t) {
            Face::Num { color, value } => Some((color, value)),
            Face::Star => None,
        })
        .collect();
    if naturals.is_empty() {
        // A meld of only wild tiles has no meaning.
        return Err(MeldError::NoInterpretation);
    }

    let best = [run_points(&naturals, tiles.len()).map(|p| (MeldKind::Run, p)),
        set_points(&naturals, tiles.len()).map(|p| (MeldKind::Set, p))]
    .into_iter()
    .flatten()
    .max_by_key(|&(_, p)| p);

    best.map(|(kind, points)| MeldInfo { kind, points })
        .ok_or(MeldError::NoInterpretation)
}

/// A legal meld in display order: runs from low to high with each Star in the
/// gap it fills, sets by colour with Stars last. `None` if the meld is not legal.
pub fn arrange(tiles: &[TileId]) -> Option<Vec<TileId>> {
    let info = analyze(tiles).ok()?;
    let mut stars = tiles.iter().copied().filter(|&t| face(t) == Face::Star);
    let mut nums: Vec<(Color, u8, TileId)> = tiles
        .iter()
        .filter_map(|&t| match face(t) {
            Face::Num { color, value } => Some((color, value, t)),
            Face::Star => None,
        })
        .collect();
    match info.kind {
        MeldKind::Set => {
            nums.sort_by_key(|&(c, _, _)| c);
            Some(nums.into_iter().map(|(_, _, t)| t).chain(stars).collect())
        }
        MeldKind::Run => {
            // Points of start..start+len-1 pin down where the run starts.
            let len = tiles.len() as u32;
            let start = ((info.points - len * (len - 1) / 2) / len) as u8;
            (start..start + len as u8)
                .map(|v| nums.iter().find(|n| n.1 == v).map(|n| n.2).or_else(|| stars.next()))
                .collect()
        }
    }
}

fn set_points(naturals: &[(Color, u8)], len: usize) -> Option<u32> {
    if len > MAX_SET {
        return None;
    }
    let value = naturals[0].1;
    if naturals.iter().any(|&(_, v)| v != value) {
        return None;
    }
    let mut colors: Vec<Color> = naturals.iter().map(|&(c, _)| c).collect();
    colors.sort_unstable();
    colors.dedup();
    if colors.len() != naturals.len() {
        return None;
    }
    Some(value as u32 * len as u32)
}

fn run_points(naturals: &[(Color, u8)], len: usize) -> Option<u32> {
    if len > MAX_VALUE as usize || !uniform(naturals.iter().map(|&(c, _)| c)) {
        return None;
    }
    let mut values: Vec<u8> = naturals.iter().map(|&(_, v)| v).collect();
    values.sort_unstable();
    if values.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let len = len as u8;
    let mut best: Option<u32> = None;
    for start in 1..=(MAX_VALUE + 1 - len) {
        let end = start + len - 1;
        if values.iter().all(|&v| v >= start && v <= end) {
            let pts: u32 = (start..=end).map(|v| v as u32).sum();
            best = best.max(Some(pts));
        }
    }
    best
}

fn uniform(mut colors: impl Iterator<Item = Color>) -> bool {
    match colors.next() {
        None => true,
        Some(first) => colors.all(|c| c == first),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::{Color::*, STAR_IDS, num_id};

    fn n(c: Color, v: u8) -> TileId {
        num_id(c, v, 0)
    }
    fn n2(c: Color, v: u8) -> TileId {
        num_id(c, v, 1)
    }
    const S: TileId = STAR_IDS[0];
    const S2: TileId = STAR_IDS[1];

    #[test]
    fn simple_run() {
        let m = analyze(&[n(Red, 3), n(Red, 4), n(Red, 5)]).unwrap();
        assert_eq!(m, MeldInfo { kind: MeldKind::Run, points: 12 });
        // order does not matter
        assert!(analyze(&[n(Red, 5), n(Red, 3), n(Red, 4)]).is_ok());
    }

    #[test]
    fn run_rejects_mixed_colour_and_gap() {
        assert!(analyze(&[n(Red, 3), n(Blue, 4), n(Red, 5)]).is_err());
        assert!(analyze(&[n(Red, 3), n(Red, 4), n(Red, 6)]).is_err());
        assert!(analyze(&[n(Red, 12), n(Red, 13), n(Red, 1)]).is_err(), "13 does not wrap to 1");
    }

    #[test]
    fn star_fills_gap_and_scores_best() {
        let m = analyze(&[n(Red, 3), S, n(Red, 5)]).unwrap();
        assert_eq!(m.points, 12);
        // Star at the end: 11 12 [13] beats [10] 11 12
        let m = analyze(&[n(Blue, 11), n(Blue, 12), S]).unwrap();
        assert_eq!(m.points, 36);
    }

    #[test]
    fn simple_set() {
        let m = analyze(&[n(Red, 7), n(Blue, 7), n(Orange, 7)]).unwrap();
        assert_eq!(m, MeldInfo { kind: MeldKind::Set, points: 21 });
        let four = [n(Red, 9), n(Blue, 9), n(Orange, 9), n(Black, 9)];
        assert_eq!(analyze(&four).unwrap().points, 36);
    }

    #[test]
    fn set_rejects_duplicate_colour_and_too_many() {
        assert!(analyze(&[n(Red, 7), n2(Red, 7), n(Orange, 7)]).is_err());
        let five = [n(Red, 9), n(Blue, 9), n(Orange, 9), n(Black, 9), S];
        assert!(analyze(&five).is_err());
    }

    #[test]
    fn set_with_star() {
        let m = analyze(&[n(Red, 8), n(Blue, 8), S]).unwrap();
        // Red8 and Blue8 differ in colour, so only the set reading is legal.
        assert_eq!(m, MeldInfo { kind: MeldKind::Set, points: 24 });
    }

    #[test]
    fn two_stars() {
        // R5 + two Stars: run 5 6 7 (18) beats set 5 5 5 (15).
        let m = analyze(&[S, n(Red, 5), S2]).unwrap();
        assert_eq!(m, MeldInfo { kind: MeldKind::Run, points: 18 });
        assert_eq!(analyze(&[S, S2]), Err(MeldError::TooShort));
    }

    #[test]
    fn arrange_orders_legal_melds() {
        // Run: out of order, Star fills the gap at 4.
        assert_eq!(arrange(&[n(Red, 5), S, n(Red, 3), n(Red, 6)]), Some(vec![n(Red, 3), S, n(Red, 5), n(Red, 6)]));
        // Star at the top end when that scores more: 11 12 [13].
        assert_eq!(arrange(&[S, n(Blue, 12), n(Blue, 11)]), Some(vec![n(Blue, 11), n(Blue, 12), S]));
        // Set: fixed colour order (red, blue, black, orange), Star last.
        assert_eq!(
            arrange(&[n(Orange, 8), S, n(Red, 8), n(Black, 8)]),
            Some(vec![n(Red, 8), n(Black, 8), n(Orange, 8), S])
        );
        // Illegal melds are left alone.
        assert_eq!(arrange(&[n(Red, 1), n(Blue, 2), n(Red, 3)]), None);
    }

    #[test]
    fn length_and_duplicates() {
        assert_eq!(analyze(&[n(Red, 3), n(Red, 4)]), Err(MeldError::TooShort));
        let d = n(Red, 3);
        assert_eq!(analyze(&[d, d, n(Red, 4)]), Err(MeldError::Duplicate));
        let full: Vec<_> = (1..=13).map(|v| n(Orange, v)).collect();
        assert_eq!(analyze(&full).unwrap().points, 91);
    }
}
