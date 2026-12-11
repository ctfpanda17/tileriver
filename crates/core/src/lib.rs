//! TileRiver (磚河) rules engine. Pure logic, no I/O.

pub mod game;
pub mod meld;
pub mod rules;
pub mod tile;

pub use game::{EndReason, Game, GameError, RoundResult, TurnEvent};
pub use meld::{MeldInfo, MeldKind, analyze, arrange};
pub use rules::{OPEN_MIN, RuleError, Table, validate_play};
pub use tile::{Color, Face, TileId, face};
