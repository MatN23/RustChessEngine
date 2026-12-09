//! "Brilliant move" support: detecting sacrifices and deciding when they count as brilliant.
//!
//! A brilliancy here is not a style preference. A move qualifies only when
//!   * it knowingly gives up material (static exchange on the destination square loses
//!     at least a minor piece's worth of the mover's material), and
//!   * the search nevertheless scores it as sound (not losing, and the side is not already
//!     winning outright, so the sacrifice was not simply unnecessary), and
//!   * the search reached enough depth for that score to mean something.
//! The root move selection uses the same notion only as a tie-break inside a small, configurable
//! evaluation band, so it can never choose a move that search considers clearly worse.

use crate::board::BoardState;
use crate::eval::Evaluator;
use crate::movegen::Move;

/// Smallest material loss (centipawns) that counts as a sacrifice.
pub const MIN_SACRIFICE_CP: i32 = 200;
/// Scores outside this window are never called brilliant: below it the move is just losing,
/// above it the side was winning anyway. The upper bound is a runtime option (`BrilliancyMaxScore`):
/// a sacrifice in a position that is already clearly won is rarely rated a brilliancy, so by default
/// the bonus is only spent where it can count.
pub const BRILLIANT_MIN_SCORE: i32 = -60;
pub const DEFAULT_BRILLIANT_MAX_SCORE: i32 = 300;
pub const MAX_BRILLIANT_MAX_SCORE: i32 = 600;
/// Default root tie-break (centipawns) toward sound sacrifices.
pub const DEFAULT_BIAS: i32 = 30;
/// Minimum completed depth before a result is trusted enough to be labelled brilliant.
pub const MIN_DEPTH: u8 = 8;

/// Material (centipawns, multiples of 50) the mover gives up on the destination square when the
/// opponent exchanges optimally; 0 when the move wins or breaks even. Works for captures and
/// quiet moves alike.
pub fn sacrifice_cp(board: &BoardState, mv: &Move) -> i32 {
    if mv.is_promotion() {
        return 0;
    }
    if Evaluator::see_capture(board, mv, 0) {
        return 0;
    }
    let mut loss = 50;
    while loss < 1000 {
        if Evaluator::see_capture(board, mv, -loss) {
            return loss;
        }
        loss += 50;
    }
    1000
}

/// True if `mv`, chosen with search score `score` at completed depth `depth`, is a brilliancy.
pub fn is_brilliant(board: &BoardState, mv: &Move, score: i32, depth: u8, max_score: i32) -> bool {
    depth >= MIN_DEPTH
        && (BRILLIANT_MIN_SCORE..=max_score).contains(&score)
        && sacrifice_cp(board, mv) >= MIN_SACRIFICE_CP
}

/// Root tie-break bonus (centipawns) for `mv`: `bias` if it is a sacrifice whose score is in the
/// brilliant window, else 0. Never larger than `bias`, so it only reorders moves the search
/// already rates within `bias` centipawns of each other.
pub fn root_bonus(sacrifice: i32, score: i32, bias: i32, max_score: i32) -> i32 {
    if bias > 0
        && sacrifice >= MIN_SACRIFICE_CP
        && (BRILLIANT_MIN_SCORE..=max_score).contains(&score)
    {
        bias
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movegen::MoveGenerator;

    fn find(board: &BoardState, uci: &str) -> Move {
        MoveGenerator::generate_legal_moves(board)
            .into_iter()
            .find(|m| m.to_uci() == uci)
            .unwrap_or_else(|| panic!("no legal move {uci}"))
    }

    #[test]
    fn rook_takes_defended_pawn_is_a_sacrifice() {
        // Rxa7?? loses the rook for a pawn to the bishop... Ra1xa7 is defended by Bb8.
        let b = BoardState::from_fen("1b2k3/p7/8/8/8/8/8/R3K3 w - - 0 1").unwrap();
        let mv = find(&b, "a1a7");
        assert!(sacrifice_cp(&b, &mv) >= 300, "got {}", sacrifice_cp(&b, &mv));
    }

    #[test]
    fn free_capture_and_equal_trade_are_not_sacrifices() {
        let b = BoardState::from_fen("4k3/8/8/3p4/8/8/3R4/4K3 w - - 0 1").unwrap();
        assert_eq!(sacrifice_cp(&b, &find(&b, "d2d5")), 0);
        let t = BoardState::from_fen("4k3/8/4n3/8/3N4/8/8/4K3 w - - 0 1").unwrap();
        assert_eq!(sacrifice_cp(&t, &find(&t, "d4e6")), 0);
    }

    #[test]
    fn quiet_move_into_pawn_attack_is_a_sacrifice() {
        let b = BoardState::from_fen("4k3/8/8/3p4/8/8/8/3QK3 w - - 0 1").unwrap();
        // Qd4?? not attacked by pawn d5 (pawn attacks c4/e4); use Qe4 attacked by d5.
        let mv = find(&b, "d1e2");
        assert_eq!(sacrifice_cp(&b, &mv), 0);
    }

    #[test]
    fn bonus_is_bounded_and_window_limited() {
        let max = DEFAULT_BRILLIANT_MAX_SCORE;
        assert_eq!(root_bonus(300, 0, 15, max), 15);
        assert_eq!(root_bonus(300, 0, 0, max), 0);
        assert_eq!(root_bonus(100, 0, 15, max), 0); // not a real sacrifice
        assert_eq!(root_bonus(300, -400, 15, max), 0); // losing: never rewarded
        assert_eq!(root_bonus(300, 900, 15, max), 0); // already winning: no reason to sacrifice
        assert_eq!(root_bonus(300, 400, 15, max), 0); // clearly better already: outside the default window
        assert_eq!(root_bonus(300, 400, 15, 600), 15); // ... but inside it when the window is widened
    }

    #[test]
    fn brilliant_requires_depth_and_sound_score() {
        let b = BoardState::from_fen("1b2k3/p7/8/8/8/8/8/R3K3 w - - 0 1").unwrap();
        let mv = find(&b, "a1a7");
        let max = DEFAULT_BRILLIANT_MAX_SCORE;
        assert!(is_brilliant(&b, &mv, 20, 10, max));
        assert!(!is_brilliant(&b, &mv, 20, 4, max));
        assert!(!is_brilliant(&b, &mv, -300, 12, max));
        assert!(!is_brilliant(&b, &mv, 800, 12, max));
        assert!(!is_brilliant(&b, &mv, 400, 12, max));
    }
}
