//! Standard opening lines used as match starting positions.
//!
//! Each line is a short sequence of UCI moves from the initial position (4 to 6 plies, so White is
//! always to move afterwards). Games are played in colour pairs: the candidate plays both sides of
//! every opening, which cancels most of the bias of any single starting position. The order is a
//! seeded shuffle, so a run is reproducible from its seed.

use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::SeedableRng;

pub const START_FEN: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

/// Opening lines as UCI move strings.
pub const OPENINGS: &[&str] = &[
    "e2e4 e7e5 g1f3 b8c6 f1b5 a7a6",   // Ruy Lopez
    "e2e4 e7e5 g1f3 b8c6 f1c4 f8c5",   // Giuoco Piano
    "e2e4 e7e5 g1f3 b8c6 d2d4 e5d4",   // Scotch
    "e2e4 e7e5 g1f3 g8f6 f3e5 d7d6",   // Petrov
    "e2e4 e7e5 b1c3 b8c6 f2f4 e5f4",   // Vienna
    "e2e4 e7e5 g1f3 g8f6 b1c3 b8c6",   // Four Knights
    "e2e4 e7e5 f2f4 e5f4 g1f3 g7g5",   // King's Gambit
    "e2e4 e7e5 d2d4 e5d4 d1d4 b8c6",   // Centre Game
    "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4",   // Sicilian, Open
    "e2e4 c7c5 g1f3 b8c6 d2d4 c5d4",   // Sicilian, Open (Nc6)
    "e2e4 c7c5 g1f3 e7e6 d2d4 c5d4",   // Sicilian, Paulsen
    "e2e4 c7c5 b1c3 b8c6 g2g3 g7g6",   // Closed Sicilian
    "e2e4 c7c5 c2c3 g8f6 e4e5 f6d5",   // Alapin
    "e2e4 c7c6 d2d4 d7d5 b1c3 d5e4",   // Caro-Kann
    "e2e4 e7e6 d2d4 d7d5 b1c3 g8f6",   // French
    "e2e4 d7d5 e4d5 d8d5 b1c3 d5a5",   // Scandinavian
    "e2e4 g7g6 d2d4 f8g7 b1c3 d7d6",   // Modern
    "e2e4 d7d6 d2d4 g8f6 b1c3 g7g6",   // Pirc
    "e2e4 b8c6 d2d4 d7d5 b1c3 d5e4",   // Nimzowitsch Defence
    "d2d4 d7d5 c2c4 e7e6 b1c3 g8f6",   // Queen's Gambit Declined
    "d2d4 d7d5 c2c4 c7c6 g1f3 g8f6",   // Slav
    "d2d4 d7d5 c2c4 d5c4 g1f3 g8f6",   // Queen's Gambit Accepted
    "d2d4 g8f6 c2c4 e7e6 b1c3 f8b4",   // Nimzo-Indian
    "d2d4 g8f6 c2c4 g7g6 b1c3 f8g7",   // King's Indian
    "d2d4 g8f6 c2c4 e7e6 g1f3 b7b6",   // Queen's Indian
    "d2d4 g8f6 g1f3 e7e6 c1g5 h7h6",   // Torre
    "d2d4 d7d5 g1f3 g8f6 c1f4 e7e6",   // London
    "d2d4 g8f6 c2c4 e7e6 g2g3 d7d5",   // Catalan
    "d2d4 f7f5 g1f3 g8f6 g2g3 e7e6",   // Dutch
    "d2d4 e7e6 e2e4 d7d5 b1c3 f8b4",   // French (via 1.d4)
    "c2c4 e7e5 b1c3 g8f6 g1f3 b8c6",   // English
    "c2c4 g8f6 b1c3 e7e6 g1f3 d7d5",   // English / Queen's Gambit hybrid
    "c2c4 c7c5 g1f3 g8f6 b1c3 b8c6",   // Symmetrical English
    "g1f3 d7d5 g2g3 g8f6 f1g2 e7e6",   // Reti
    "g1f3 g8f6 c2c4 g7g6 b1c3 f8g7",   // Reti / King's Indian setup
    "b2b3 e7e5 c1b2 b8c6 e2e3 d7d5",   // Nimzo-Larsen
    "f2f4 d7d5 g1f3 g8f6 e2e3 g7g6",   // Bird
];

/// One starting line: the UCI moves to play from the initial position.
pub type Opening = Vec<String>;

fn parse(line: &str) -> Opening {
    line.split_whitespace().map(str::to_string).collect()
}

/// The openings for `pairs` colour pairs: a seeded shuffle of the whole set, repeated (each time
/// reshuffled) when more pairs are needed than there are lines.
pub fn select(seed: u64, pairs: usize) -> Vec<Opening> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut chosen = Vec::with_capacity(pairs);
    while chosen.len() < pairs {
        let mut order: Vec<usize> = (0..OPENINGS.len()).collect();
        order.shuffle(&mut rng);
        for i in order {
            if chosen.len() == pairs {
                break;
            }
            chosen.push(parse(OPENINGS[i]));
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::BoardState;
    use std::collections::HashSet;

    #[test]
    fn every_line_is_legal_from_the_start_position_and_leaves_white_to_move() {
        for line in OPENINGS {
            let mut board = BoardState::from_fen(START_FEN).unwrap();
            let moves = parse(line);
            assert!((4..=6).contains(&moves.len()), "{line}");
            for mv in &moves {
                board.make_move_uci(mv).unwrap_or_else(|e| panic!("{line}: {mv} is illegal ({e})"));
            }
            assert_eq!(moves.len() % 2, 0, "{line}: odd number of plies");
        }
    }

    #[test]
    fn lines_are_distinct_and_lead_to_distinct_positions() {
        let mut fens = HashSet::new();
        for line in OPENINGS {
            let mut board = BoardState::from_fen(START_FEN).unwrap();
            for mv in parse(line) {
                board.make_move_uci(&mv).unwrap();
            }
            assert!(fens.insert(board.to_fen()), "duplicate position for {line}");
        }
        assert_eq!(fens.len(), OPENINGS.len());
    }

    #[test]
    fn selection_is_reproducible_and_seed_dependent() {
        assert_eq!(select(7, 20), select(7, 20));
        assert_ne!(select(7, 20), select(8, 20));
    }

    #[test]
    fn a_whole_pass_uses_every_line_once_and_longer_runs_cycle() {
        let n = OPENINGS.len();
        let pass = select(3, n);
        let unique: HashSet<&Opening> = pass.iter().collect();
        assert_eq!(unique.len(), n);
        let long = select(3, 2 * n + 5);
        assert_eq!(long.len(), 2 * n + 5);
        assert_eq!(select(3, 0).len(), 0);
        // The first n entries of a longer run equal the single pass (same seed, same shuffle).
        assert_eq!(&long[..n], &pass[..]);
    }
}
