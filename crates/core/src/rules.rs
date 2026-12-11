//! Validation of a whole turn: compare the table before and after, against the
//! player's hand.

use crate::meld::{MeldError, analyze};
use crate::tile::{Face, TileId, face, is_valid_id};
use std::collections::HashSet;

/// Minimum points of the first play (the "opening"), using only hand tiles.
pub const OPEN_MIN: u32 = 30;

pub type Table = Vec<Vec<TileId>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleError {
    NothingPlayed,
    UnknownTile(TileId),
    DuplicateTile(TileId),
    TableTileRemoved(TileId),
    NotInHand(TileId),
    BadMeld { index: usize, err: MeldError },
    /// Before opening, existing table melds may not be touched.
    TouchedTableBeforeOpening,
    OpeningTooLow { points: u32 },
    /// A Star taken out of its meld must go into a new meld, not onto an existing one.
    StarNotInNewMeld,
}

impl RuleError {
    pub fn describe_zh(&self) -> String {
        match self {
            RuleError::NothingPlayed => "這回合沒有從手牌出任何牌".into(),
            RuleError::UnknownTile(t) => format!("不存在的牌 #{t}"),
            RuleError::DuplicateTile(t) => format!("牌 #{t} 出現了兩次"),
            RuleError::TableTileRemoved(_) => "桌上的牌不能拿回手牌".into(),
            RuleError::NotInHand(_) => "使用了不在你手上的牌".into(),
            RuleError::BadMeld { index, err } => format!("第 {} 組：{}", index + 1, err.describe_zh()),
            RuleError::TouchedTableBeforeOpening => "開局前不能動桌上原有的牌組".into(),
            RuleError::OpeningTooLow { points } => {
                format!("開局至少要 {OPEN_MIN} 分，目前只有 {points} 分")
            }
            RuleError::StarNotInNewMeld => "從桌上拿回的星牌，必須在這回合用來組成新的牌組".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayOutcome {
    /// Hand tiles that moved onto the table.
    pub played: Vec<TileId>,
    /// Points of the opening play, if this play was the opening.
    pub opening_points: Option<u32>,
}

/// Drop empty melds; the client may leave them around while dragging.
pub fn normalize(table: &[Vec<TileId>]) -> Table {
    table.iter().filter(|m| !m.is_empty()).cloned().collect()
}

fn sorted(m: &[TileId]) -> Vec<TileId> {
    let mut v = m.to_vec();
    v.sort_unstable();
    v
}

/// Validate a proposed end-of-turn table.
pub fn validate_play(
    before: &[Vec<TileId>],
    after: &[Vec<TileId>],
    hand: &[TileId],
    opened: bool,
) -> Result<PlayOutcome, RuleError> {
    let after = normalize(after);

    let mut on_table_after = HashSet::new();
    for &t in after.iter().flatten() {
        if !is_valid_id(t) {
            return Err(RuleError::UnknownTile(t));
        }
        if !on_table_after.insert(t) {
            return Err(RuleError::DuplicateTile(t));
        }
    }
    let on_table_before: HashSet<TileId> = before.iter().flatten().copied().collect();
    if let Some(&t) = on_table_before.iter().find(|t| !on_table_after.contains(t)) {
        return Err(RuleError::TableTileRemoved(t));
    }
    let hand_set: HashSet<TileId> = hand.iter().copied().collect();
    let mut played = Vec::new();
    for &t in after.iter().flatten() {
        if !on_table_before.contains(&t) {
            if !hand_set.contains(&t) {
                return Err(RuleError::NotInHand(t));
            }
            played.push(t);
        }
    }
    if played.is_empty() {
        return Err(RuleError::NothingPlayed);
    }

    let mut infos = Vec::with_capacity(after.len());
    for (index, m) in after.iter().enumerate() {
        infos.push(analyze(m).map_err(|err| RuleError::BadMeld { index, err })?);
    }

    check_retrieved_stars(before, &after)?;

    if opened {
        return Ok(PlayOutcome { played, opening_points: None });
    }

    // Opening: every old meld must survive untouched, every other meld must be
    // made purely of hand tiles, and the new melds must reach OPEN_MIN.
    let mut old: Vec<Vec<TileId>> = before.iter().filter(|m| !m.is_empty()).map(|m| sorted(m)).collect();
    let mut points = 0;
    for (m, info) in after.iter().zip(&infos) {
        let key = sorted(m);
        if let Some(pos) = old.iter().position(|o| *o == key) {
            old.swap_remove(pos);
        } else if m.iter().all(|t| hand_set.contains(t)) {
            points += info.points;
        } else {
            return Err(RuleError::TouchedTableBeforeOpening);
        }
    }
    if !old.is_empty() {
        return Err(RuleError::TouchedTableBeforeOpening);
    }
    if points < OPEN_MIN {
        return Err(RuleError::OpeningTooLow { points });
    }
    Ok(PlayOutcome { played, opening_points: Some(points) })
}

/// Official joker rule: a Star that leaves its original meld has been
/// "retrieved" and must be used this turn to make a new meld. Its new meld may
/// not simply be an existing meld with the Star added (i.e. contain every tile
/// of some meld that was on the table before the turn).
fn check_retrieved_stars(before: &[Vec<TileId>], after: &[Vec<TileId>]) -> Result<(), RuleError> {
    let contains_all = |big: &[TileId], small: &[TileId]| small.iter().all(|t| big.contains(t));
    for old in before.iter().filter(|m| !m.is_empty()) {
        for &star in old.iter().filter(|&&t| face(t) == Face::Star) {
            let Some(now) = after.iter().find(|m| m.contains(&star)) else { continue };
            if contains_all(now, old) {
                // Still with all its original companions: not retrieved.
                continue;
            }
            if before.iter().any(|o| !o.is_empty() && contains_all(now, o)) {
                return Err(RuleError::StarNotInNewMeld);
            }
        }
    }
    Ok(())
}

/// Points of the melds in `after` that consist only of hand tiles. Used by the
/// client to show opening progress while the player arranges tiles.
pub fn opening_preview_points(after: &[Vec<TileId>], hand: &[TileId]) -> u32 {
    let hand_set: HashSet<TileId> = hand.iter().copied().collect();
    after
        .iter()
        .filter(|m| !m.is_empty() && m.iter().all(|t| hand_set.contains(t)))
        .filter_map(|m| analyze(m).ok())
        .map(|i| i.points)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::{Color::*, STAR_IDS, num_id};

    fn n(c: crate::tile::Color, v: u8) -> TileId {
        num_id(c, v, 0)
    }

    #[test]
    fn opening_needs_30_from_hand() {
        let hand = vec![n(Red, 1), n(Red, 2), n(Red, 3), n(Blue, 10), n(Orange, 10), n(Black, 10)];
        // 1+2+3 = 6: too low
        let r = validate_play(&[], &[vec![n(Red, 1), n(Red, 2), n(Red, 3)]], &hand, false);
        assert_eq!(r, Err(RuleError::OpeningTooLow { points: 6 }));
        // 30 + 6 = 36: ok
        let after = vec![vec![n(Red, 1), n(Red, 2), n(Red, 3)], vec![n(Blue, 10), n(Orange, 10), n(Black, 10)]];
        let ok = validate_play(&[], &after, &hand, false).unwrap();
        assert_eq!(ok.opening_points, Some(36));
        assert_eq!(ok.played.len(), 6);
    }

    #[test]
    fn opening_cannot_touch_table() {
        let table = vec![vec![n(Red, 5), n(Red, 6), n(Red, 7)]];
        let hand = vec![n(Red, 8), n(Blue, 10), n(Orange, 10), n(Black, 10)];
        // Extending an existing meld before opening is forbidden.
        let after = vec![
            vec![n(Red, 5), n(Red, 6), n(Red, 7), n(Red, 8)],
            vec![n(Blue, 10), n(Orange, 10), n(Black, 10)],
        ];
        assert_eq!(validate_play(&table, &after, &hand, false), Err(RuleError::TouchedTableBeforeOpening));
        // The same move is fine after opening.
        assert!(validate_play(&table, &after, &hand, true).is_ok());
    }

    #[test]
    fn rearranging_after_opening() {
        // Table: R3 R4 R5 R6 ; hand: R7 B6 G6
        let table = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5), n(Red, 6)]];
        let hand = vec![n(Red, 7), n(Blue, 6), n(Black, 6)];
        // Split R6 off into a set with B6 K6, then the rest is R3 R4 R5; R7 stays in hand.
        let after = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5)], vec![n(Red, 6), n(Blue, 6), n(Black, 6)]];
        let ok = validate_play(&table, &after, &hand, true).unwrap();
        assert_eq!(ok.played, vec![n(Blue, 6), n(Black, 6)]);
    }

    #[test]
    fn table_tiles_cannot_go_back() {
        let table = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5), n(Red, 6)]];
        let hand = vec![n(Blue, 1), n(Blue, 2), n(Blue, 3)];
        let after = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5)], vec![n(Blue, 1), n(Blue, 2), n(Blue, 3)]];
        assert!(matches!(validate_play(&table, &after, &hand, true), Err(RuleError::TableTileRemoved(_))));
    }

    #[test]
    fn freed_star_must_stay_on_table() {
        // Star on the table can be swapped for the real tile, but must be reused this turn.
        let s = STAR_IDS[0];
        let table = vec![vec![n(Red, 3), s, n(Red, 5)]];
        let hand = vec![n(Red, 4), n(Orange, 9), n(Blue, 9)];
        let used = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5)], vec![n(Orange, 9), n(Blue, 9), s]];
        assert!(validate_play(&table, &used, &hand, true).is_ok());
        let dropped = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5)]];
        assert!(matches!(validate_play(&table, &dropped, &hand, true), Err(RuleError::TableTileRemoved(_))));
    }

    #[test]
    fn retrieved_star_cannot_join_existing_meld() {
        // Table: R3 [Star] R5 and B9 K9 O9. Swap the Star for R4 from hand,
        // then tack the Star onto the 9s group: not a new meld, so illegal.
        let s = STAR_IDS[0];
        let table = vec![vec![n(Red, 3), s, n(Red, 5)], vec![n(Blue, 9), n(Black, 9), n(Orange, 9)]];
        let hand = vec![n(Red, 4), n(Blue, 1), n(Blue, 2)];
        let joined = vec![
            vec![n(Red, 3), n(Red, 4), n(Red, 5)],
            vec![n(Blue, 9), n(Black, 9), n(Orange, 9), s],
        ];
        assert_eq!(validate_play(&table, &joined, &hand, true), Err(RuleError::StarNotInNewMeld));
        // Using it in a new run with hand tiles is fine.
        let fresh = vec![
            vec![n(Red, 3), n(Red, 4), n(Red, 5)],
            vec![n(Blue, 9), n(Black, 9), n(Orange, 9)],
            vec![n(Blue, 1), n(Blue, 2), s],
        ];
        assert!(validate_play(&table, &fresh, &hand, true).is_ok());
    }

    #[test]
    fn star_staying_in_its_meld_is_not_retrieved() {
        // Extending a run that holds a Star leaves the Star where it is.
        let s = STAR_IDS[0];
        let table = vec![vec![n(Red, 3), s, n(Red, 5)]];
        let hand = vec![n(Red, 6)];
        let after = vec![vec![n(Red, 3), s, n(Red, 5), n(Red, 6)]];
        assert!(validate_play(&table, &after, &hand, true).is_ok());
    }

    #[test]
    fn must_play_something_and_own_it() {
        let table = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5)]];
        assert_eq!(validate_play(&table, &table, &[], true), Err(RuleError::NothingPlayed));
        let after = vec![vec![n(Red, 3), n(Red, 4), n(Red, 5), n(Red, 6)]];
        assert!(matches!(validate_play(&table, &after, &[], true), Err(RuleError::NotInHand(_))));
    }

    #[test]
    fn bad_meld_reports_index() {
        let hand = vec![n(Red, 1), n(Blue, 2), n(Red, 3)];
        let r = validate_play(&[], &[vec![n(Red, 1), n(Blue, 2), n(Red, 3)]], &hand, true);
        assert!(matches!(r, Err(RuleError::BadMeld { index: 0, .. })));
    }
}
