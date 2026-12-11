//! Round state machine: dealing, turns, drawing, and end-of-round scoring.

use crate::rules::{RuleError, Table, normalize, validate_play};
use crate::tile::{Face, TileId, all_ids, face};
use serde::{Deserialize, Serialize};

pub const HAND_SIZE: usize = 14;
/// Tiles drawn when a turn times out with the table left unfinished.
pub const PENALTY_DRAW: usize = 3;
pub const MIN_PLAYERS: usize = 2;
pub const MAX_PLAYERS: usize = 4;

/// Small deterministic RNG (SplitMix64) so the core has no dependencies and
/// rounds are reproducible from a seed.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next_u64() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Seat {
    pub hand: Vec<TileId>,
    pub opened: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndReason {
    /// The winner played their last tile.
    HandEmptied,
    /// The pool was empty and the player to move could not (or chose not to) play.
    PoolExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundResult {
    /// Usually one seat; several when the pool ran out and they tie for lowest.
    pub winners: Vec<usize>,
    pub reason: EndReason,
    /// Score change per seat.
    pub deltas: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnEvent {
    Played { tiles: usize, opened_now: bool },
    Drew { count: usize },
    /// Timed out with an unfinished table: moves undone, penalty tiles drawn.
    Penalized { count: usize },
}

#[derive(Clone, Debug)]
pub struct Game {
    pub seats: Vec<Seat>,
    pub pool: Vec<TileId>,
    pub table: Table,
    pub current: usize,
    /// Increments every time the turn passes; lets clients detect a new turn.
    pub turn_no: u32,
    /// Draws that decided who starts: one entry per draw round, (seat, tile).
    /// More than one round only when the highest numbers tied.
    pub start_draws: Vec<Vec<(usize, TileId)>>,
    pub result: Option<RoundResult>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameError {
    NotYourTurn,
    RoundOver,
    Rule(RuleError),
}

impl GameError {
    pub fn describe_zh(&self) -> String {
        match self {
            GameError::NotYourTurn => "還沒輪到你".into(),
            GameError::RoundOver => "這局已經結束".into(),
            GameError::Rule(e) => e.describe_zh(),
        }
    }
}

fn number(t: TileId) -> Option<u8> {
    match face(t) {
        Face::Num { value, .. } => Some(value),
        Face::Star => None,
    }
}

/// Each contender draws a number tile (a Star drawn is put back and redrawn);
/// the highest number wins, tied players draw again. Tiles are never removed
/// from the pool, which is the same as returning them.
fn draw_for_first(pool: &mut [TileId], rng: &mut Rng, players: usize) -> (usize, Vec<Vec<(usize, TileId)>>) {
    let mut contenders: Vec<usize> = (0..players).collect();
    let mut rounds = Vec::new();
    loop {
        rng.shuffle(pool);
        let mut numbers = pool.iter().copied().filter(|&t| number(t).is_some());
        let draws: Vec<(usize, TileId)> = contenders.iter().map(|&s| (s, numbers.next().unwrap())).collect();
        let best = draws.iter().filter_map(|&(_, t)| number(t)).max().unwrap();
        contenders = draws.iter().filter(|&&(_, t)| number(t) == Some(best)).map(|&(s, _)| s).collect();
        rounds.push(draws);
        if contenders.len() == 1 {
            return (contenders[0], rounds);
        }
    }
}

impl Game {
    /// Official start: everyone draws a tile, the highest number goes first
    /// (ties redraw), the tiles go back, then everyone takes 14.
    pub fn new(players: usize, seed: u64) -> Game {
        assert!((MIN_PLAYERS..=MAX_PLAYERS).contains(&players));
        let mut rng = Rng::new(seed);
        let mut pool: Vec<TileId> = all_ids().collect();
        let (first, start_draws) = draw_for_first(&mut pool, &mut rng, players);
        rng.shuffle(&mut pool);
        let seats = (0..players)
            .map(|_| Seat { hand: pool.split_off(pool.len() - HAND_SIZE), opened: false })
            .collect();
        Game { seats, pool, table: Vec::new(), current: first, turn_no: 0, start_draws, result: None }
    }

    fn check_turn(&self, seat: usize) -> Result<(), GameError> {
        if self.result.is_some() {
            Err(GameError::RoundOver)
        } else if seat != self.current {
            Err(GameError::NotYourTurn)
        } else {
            Ok(())
        }
    }

    /// Commit a new table arrangement for the current player.
    pub fn play(&mut self, seat: usize, after: &[Vec<TileId>]) -> Result<TurnEvent, GameError> {
        self.check_turn(seat)?;
        let s = &self.seats[seat];
        let was_opened = s.opened;
        let out = validate_play(&self.table, after, &s.hand, s.opened).map_err(GameError::Rule)?;

        let s = &mut self.seats[seat];
        s.hand.retain(|t| !out.played.contains(t));
        s.opened = true;
        self.table = normalize(after);

        if s.hand.is_empty() {
            self.finish(vec![seat], EndReason::HandEmptied);
        } else {
            self.advance();
        }
        Ok(TurnEvent::Played { tiles: out.played.len(), opened_now: !was_opened })
    }

    /// End the turn without playing: draw 1 tile (nothing if the pool is empty).
    pub fn pass(&mut self, seat: usize) -> Result<TurnEvent, GameError> {
        let count = self.draw_and_end(seat, 1)?;
        Ok(TurnEvent::Drew { count })
    }

    /// The turn ran out while the player had a half-finished table. The table
    /// was never committed, so undoing it is free; they draw `PENALTY_DRAW` tiles.
    pub fn penalize(&mut self, seat: usize) -> Result<TurnEvent, GameError> {
        let count = self.draw_and_end(seat, PENALTY_DRAW)?;
        Ok(TurnEvent::Penalized { count })
    }

    fn draw_and_end(&mut self, seat: usize, want: usize) -> Result<usize, GameError> {
        self.check_turn(seat)?;
        let count = want.min(self.pool.len());
        let drawn = self.pool.split_off(self.pool.len() - count);
        self.seats[seat].hand.extend(drawn);

        // Official rule: with the pool empty, the first player who does not play ends the game.
        if count == 0 {
            let winners = self.lowest_hands();
            self.finish(winners, EndReason::PoolExhausted);
        } else {
            self.advance();
        }
        Ok(count)
    }

    fn advance(&mut self) {
        self.current = (self.current + 1) % self.seats.len();
        self.turn_no += 1;
    }

    pub fn hand_penalty(&self, seat: usize) -> u32 {
        self.seats[seat].hand.iter().map(|&t| face(t).penalty()).sum()
    }

    /// Every seat sharing the lowest remaining tile value.
    fn lowest_hands(&self) -> Vec<usize> {
        let low = (0..self.seats.len()).map(|i| self.hand_penalty(i)).min().unwrap_or(0);
        (0..self.seats.len()).filter(|&i| self.hand_penalty(i) == low).collect()
    }

    /// Each loser pays their remaining tile value minus the winners' (zero when
    /// someone went out). Winners split the total; a remainder is dropped.
    fn finish(&mut self, winners: Vec<usize>, reason: EndReason) {
        let base = self.hand_penalty(winners[0]) as i32;
        let mut deltas: Vec<i32> = (0..self.seats.len())
            .map(|i| if winners.contains(&i) { 0 } else { -(self.hand_penalty(i) as i32 - base) })
            .collect();
        let share = -deltas.iter().sum::<i32>() / winners.len() as i32;
        for &w in &winners {
            deltas[w] = share;
        }
        self.turn_no += 1;
        self.result = Some(RoundResult { winners, reason, deltas });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::{Color::*, TILE_COUNT, num_id};

    #[test]
    fn deal_is_complete_and_disjoint() {
        let g = Game::new(4, 42);
        let mut all: Vec<TileId> = g.pool.clone();
        for s in &g.seats {
            assert_eq!(s.hand.len(), HAND_SIZE);
            all.extend(&s.hand);
        }
        all.sort_unstable();
        assert_eq!(all, (0..TILE_COUNT).collect::<Vec<_>>());
    }

    #[test]
    fn same_seed_same_deal() {
        assert_eq!(Game::new(3, 7).seats[2].hand, Game::new(3, 7).seats[2].hand);
    }

    #[test]
    fn highest_draw_starts() {
        for seed in 0..200 {
            let g = Game::new(4, seed);
            let last = g.start_draws.last().unwrap();
            let best = last.iter().map(|&(_, t)| number(t).unwrap()).max().unwrap();
            let winners: Vec<usize> = last.iter().filter(|&&(_, t)| number(t) == Some(best)).map(|&(s, _)| s).collect();
            assert_eq!(winners, vec![g.current], "seed {seed}");
            // Every round but the last was a tie at the top.
            for round in &g.start_draws[..g.start_draws.len() - 1] {
                let top = round.iter().map(|&(_, t)| number(t).unwrap()).max().unwrap();
                assert!(round.iter().filter(|&&(_, t)| number(t) == Some(top)).count() > 1);
            }
        }
    }

    #[test]
    fn turn_order_and_single_draw() {
        let mut g = Game::new(2, 1);
        g.current = 0;
        assert_eq!(g.pass(1), Err(GameError::NotYourTurn));
        assert_eq!(g.pass(0), Ok(TurnEvent::Drew { count: 1 }));
        assert_eq!(g.pass(1), Ok(TurnEvent::Drew { count: 1 }));
        // Passing again still draws just one tile.
        assert_eq!(g.pass(0), Ok(TurnEvent::Drew { count: 1 }));
        assert_eq!(g.seats[0].hand.len(), HAND_SIZE + 2);
        assert_eq!(g.turn_no, 3);
    }

    fn rigged(hand0: Vec<TileId>) -> Game {
        let mut g = Game::new(2, 3);
        g.current = 0;
        // Put the requested tiles into seat 0, swapping out whatever was there.
        let mut everything: Vec<TileId> = g.pool.drain(..).chain(g.seats.iter_mut().flat_map(|s| s.hand.drain(..))).collect();
        everything.retain(|t| !hand0.contains(t));
        g.seats[0].hand = hand0;
        g.seats[1].hand = everything.split_off(everything.len() - HAND_SIZE);
        g.pool = everything;
        g
    }

    #[test]
    fn going_out_collects_losers_penalties() {
        let hand = vec![num_id(Red, 10, 0), num_id(Red, 11, 0), num_id(Red, 12, 0)];
        let mut g = rigged(hand.clone());
        let penalty1 = g.hand_penalty(1) as i32;
        g.play(0, &[hand]).unwrap();
        let r = g.result.clone().unwrap();
        assert_eq!(r.winners, vec![0]);
        // No bonus for going out in the opening turn: the winner just collects.
        assert_eq!(r.deltas, vec![penalty1, -penalty1]);
        assert_eq!(g.pass(1), Err(GameError::RoundOver));
    }

    #[test]
    fn timeout_penalty_draws_three() {
        let mut g = Game::new(2, 5);
        g.current = 0;
        assert_eq!(g.penalize(1), Err(GameError::NotYourTurn));
        assert_eq!(g.penalize(0), Ok(TurnEvent::Penalized { count: PENALTY_DRAW }));
        assert_eq!(g.seats[0].hand.len(), HAND_SIZE + PENALTY_DRAW);
        assert_eq!(g.current, 1);
    }

    #[test]
    fn pool_exhaustion_scores_difference_to_winner() {
        // Seat 0 holds R1 (1 point), seat 1 holds R13 + B13 (26 points), pool empty.
        let mut g = rigged(vec![num_id(Red, 1, 0)]);
        g.seats[1].hand = vec![num_id(Red, 13, 0), num_id(Blue, 13, 0)];
        g.pool.clear();
        g.pass(0).unwrap();
        let r = g.result.clone().unwrap();
        assert_eq!(r.reason, EndReason::PoolExhausted);
        assert_eq!(r.winners, vec![0]);
        assert_eq!(r.deltas, vec![25, -25]);
    }

    #[test]
    fn pool_exhaustion_tie_shares_the_win() {
        // Seats 0 and 1 both hold 5 points, seat 2 holds 13 + 13 = 26: it pays 21,
        // split between the two winners (10 each, the odd point is dropped).
        let mut g = Game::new(3, 4);
        g.current = 0;
        g.seats[0].hand = vec![num_id(Red, 5, 0)];
        g.seats[1].hand = vec![num_id(Blue, 2, 0), num_id(Blue, 3, 0)];
        g.seats[2].hand = vec![num_id(Red, 13, 0), num_id(Blue, 13, 0)];
        g.pool.clear();
        g.pass(0).unwrap();
        let r = g.result.clone().unwrap();
        assert_eq!(r.winners, vec![0, 1]);
        assert_eq!(r.deltas, vec![10, 10, -21]);
    }

    #[test]
    fn empty_pool_ends_on_first_pass() {
        let mut g = Game::new(3, 11);
        g.current = 0;
        g.pool.clear();
        assert_eq!(g.pass(0), Ok(TurnEvent::Drew { count: 0 }));
        assert_eq!(g.result.as_ref().map(|r| r.reason), Some(EndReason::PoolExhausted));
        assert_eq!(g.pass(1), Err(GameError::RoundOver));
    }

    #[test]
    fn pool_exhaustion_ends_round() {
        let mut g = Game::new(2, 9);
        let mut guard = 0;
        while g.result.is_none() {
            g.pass(g.current).unwrap();
            guard += 1;
            assert!(guard < 500);
        }
        let r = g.result.unwrap();
        assert_eq!(r.reason, EndReason::PoolExhausted);
        assert!(g.pool.is_empty());
    }
}
