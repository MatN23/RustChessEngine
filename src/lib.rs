//! chess_engine: pure-Rust chess engine library (no Python, no PyO3).
//! The UCI, Lichess, match and analysis binaries each pull in the modules they need.

pub mod bitboard;
pub mod brilliance;
pub mod board;
pub mod eval;
pub mod movegen;
pub mod opening_book;
pub mod search;
pub mod uci;
pub mod zobrist;
