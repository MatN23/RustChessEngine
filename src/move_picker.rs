//! Choosing a move for a reduced-strength [`DifficultyProfile`].
//!
//! The engine's own search scores every root move ([`SearchEngine::score_root_moves`]); this module
//! then picks among those scored moves with a calibrated, *bounded* error model instead of always
//! taking the best one:
//!
//! 1. **Mate.** A forced mate inside the search horizon is played with probability
//!    `mate_find_prob`; weak levels overlook it sometimes.
//! 2. **Blunder check (always on, every reduced level).** Only moves that pass
//!    [`passes_blunder_check`] can be chosen: their search score must lie within `window_cp` of the
//!    best move, and `window_cp` is capped at [`MAX_BLUNDER_LOSS_CP`] whatever the profile says. A
//!    move the search shows to hang a queen or walk into mate is never a candidate, so play looks
//!    like limited understanding rather than random legal moves. The root search always runs at
//!    least [`BLUNDER_CHECK_DEPTH`] plies so that such moves are actually visible. At most
//!    `candidate_count` of the passing moves take part.
//! 3. **Mistakes.** With probability `blunder_prob` the pick is a *mistake*: a candidate that loses
//!    between 100 centipawns and `blunder_cap_cp` compared with the best move.
//! 4. **Otherwise** a softmax over the candidates with temperature `temperature_cp`: a move that
//!    is `d` centipawns worse than the best has weight `exp(-d / T)`.
//!
//! Every move returned is one of the legal moves the search scored, so a profile can never produce
//! an illegal move. All randomness comes from the caller's seeded generator, so a game can be
//! replayed. Full-strength profiles bypass all of this and run the ordinary search.

use crate::board::{BoardState, Color};
use crate::difficulty::{DifficultyProfile, BLUNDER_CHECK_DEPTH, MAX_BLUNDER_LOSS_CP, MIN_NODE_BUDGET};
use crate::movegen::{Move, MoveGenerator};
use crate::opening_book;
use crate::search::{RootMoveScore, SearchEngine, MATE_SCORE};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

/// Scores are compared on a clamped scale so mate scores do not dominate loss arithmetic.
const SOFT_CLAMP: i32 = 3000;
/// Scores at or above this count as a forced mate for the side to move.
const MATE_THRESHOLD: i32 = MATE_SCORE - 1000;
/// A "mistake" must cost at least this much relative to the best move.
const MIN_MISTAKE_LOSS_CP: i32 = 100;

/// Seeded generator used for all selection randomness.
pub fn rng_from_seed(seed: u64) -> StdRng {
    StdRng::seed_from_u64(seed)
}

/// Why a particular move was returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// Full strength: the ordinary search chose the move.
    Engine,
    /// Only one legal move.
    Forced,
    /// An opening-book move.
    Book,
    /// A mate was found and played.
    Mate,
    /// A deliberate bounded mistake.
    Mistake,
    /// Drawn from the softmax over candidates (includes the best move).
    Sampled,
}

/// A chosen move together with how it ranked among the scored moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub mv: Move,
    pub kind: PickKind,
    /// Position of the move in the best-first ordering (0 = best).
    pub rank: usize,
    /// Centipawns lost relative to the best move (on the clamped scale).
    pub loss_cp: i32,
}

fn soft(score: i32) -> i32 {
    score.clamp(-SOFT_CLAMP, SOFT_CLAMP)
}

/// The blunder check: may a move scoring `score` be chosen when the best move scores `best_score`?
///
/// True when the move loses no more than `window_cp` centipawns against the best move, with
/// `window_cp` itself capped at [`MAX_BLUNDER_LOSS_CP`]. Mate scores are clamped before comparing,
/// so a move that allows a forced mate fails the check whenever a non-losing alternative exists.
pub fn passes_blunder_check(best_score: i32, score: i32, window_cp: i32) -> bool {
    let window = window_cp.clamp(0, MAX_BLUNDER_LOSS_CP);
    soft(best_score) - soft(score) <= window
}

fn probability(p: f64) -> f64 {
    if p.is_nan() {
        0.0
    } else {
        p.clamp(0.0, 1.0)
    }
}

/// Picks a move from already-scored root moves according to `profile`.
///
/// Returns `None` only when `scores` is empty. `scores` may be in any order. Only moves with
/// `exact == true` can be selected, except for the best move itself.
pub fn pick_move<R: Rng + ?Sized>(
    scores: &[RootMoveScore],
    profile: &DifficultyProfile,
    rng: &mut R,
) -> Option<Pick> {
    let mut sorted: Vec<RootMoveScore> = scores.to_vec();
    sorted.sort_by(|a, b| b.score.cmp(&a.score));
    let best = *sorted.first()?;
    let best_soft = soft(best.score);
    let loss = |s: &RootMoveScore| best_soft - soft(s.score);
    let best_pick = |kind: PickKind| Pick { mv: best.mv, kind, rank: 0, loss_cp: 0 };

    if sorted.len() == 1 {
        return Some(best_pick(PickKind::Forced));
    }
    if profile.full_strength {
        return Some(best_pick(PickKind::Engine));
    }

    if best.score >= MATE_THRESHOLD && rng.gen_bool(probability(profile.mate_find_prob)) {
        return Some(best_pick(PickKind::Mate));
    }

    let window = profile.window_cp.clamp(0, MAX_BLUNDER_LOSS_CP);
    let mistake_cap = profile.blunder_cap_cp.clamp(0, window);
    let pool: Vec<(usize, RootMoveScore)> = sorted
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, s)| s.exact && passes_blunder_check(best.score, s.score, window))
        .take(profile.candidate_count.max(1))
        .collect();
    if pool.len() < 2 {
        return Some(best_pick(PickKind::Sampled));
    }

    if rng.gen_bool(probability(profile.blunder_prob)) {
        let mistakes: Vec<&(usize, RootMoveScore)> = pool
            .iter()
            .filter(|(_, s)| {
                let l = loss(s);
                l >= MIN_MISTAKE_LOSS_CP && l <= mistake_cap
            })
            .collect();
        if !mistakes.is_empty() {
            let (rank, s) = *mistakes[rng.gen_range(0..mistakes.len())];
            return Some(Pick { mv: s.mv, kind: PickKind::Mistake, rank, loss_cp: loss(&s) });
        }
    }

    if !(profile.temperature_cp >= 0.5) {
        let (rank, s) = pool[0];
        return Some(Pick { mv: s.mv, kind: PickKind::Sampled, rank, loss_cp: loss(&s) });
    }

    let weights: Vec<f64> = pool
        .iter()
        .map(|(_, s)| (-(loss(s) as f64) / profile.temperature_cp).exp())
        .collect();
    let total: f64 = weights.iter().sum();
    let mut ticket = rng.gen::<f64>() * total;
    for ((rank, s), w) in pool.iter().zip(&weights) {
        if ticket < *w {
            return Some(Pick { mv: s.mv, kind: PickKind::Sampled, rank: *rank, loss_cp: loss(s) });
        }
        ticket -= w;
    }
    let (rank, s) = *pool.last().expect("pool has at least two entries");
    Some(Pick { mv: s.mv, kind: PickKind::Sampled, rank, loss_cp: loss(&s) })
}

/// A move chosen for a profile, with the search effort that produced it.
#[derive(Clone, Copy, Debug)]
pub struct Chosen {
    pub mv: Move,
    pub pick: Pick,
    /// Search score of the best-scoring root move (centipawns, side to move); 0 when no search ran.
    pub best_score: i32,
    /// Completed root-scoring depth (0 for book, forced and full-strength moves).
    pub depth: u8,
    pub nodes: u64,
}

/// Plies played since the start of the game, derived from the move counter.
fn plies_played(board: &BoardState) -> u32 {
    (board.fullmove_number as u32).saturating_sub(1) * 2 + (board.side_to_move == Color::Black) as u32
}

/// Chooses a move for `profile`, reporting how it was chosen.
///
/// * Full-strength profile: calls `engine.search(board, 64, time_ms)` exactly as the UCI front
///   end does and returns its best move.
/// * Otherwise: optional book move, then root-move scoring and [`pick_move`].
///
/// Returns `None` if the position has no legal move.
pub fn choose_move_detailed<R: Rng + ?Sized>(
    engine: &SearchEngine,
    board: &BoardState,
    profile: &DifficultyProfile,
    time_ms: Option<u64>,
    rng: &mut R,
) -> Option<Chosen> {
    choose_move_adjusted(engine, board, profile, time_ms, rng, None)
}

/// Hook that may nudge the scores of already-scored root moves before the pick (used by the
/// adaptive mode for its style tie-break). It never runs for full-strength profiles.
pub type ScoreAdjust<'a> = &'a dyn Fn(&BoardState, &mut Vec<RootMoveScore>);

/// [`choose_move_detailed`] with an optional score adjustment applied between root scoring and
/// [`pick_move`]. With `None` it is exactly `choose_move_detailed`.
pub fn choose_move_adjusted<R: Rng + ?Sized>(
    engine: &SearchEngine,
    board: &BoardState,
    profile: &DifficultyProfile,
    time_ms: Option<u64>,
    rng: &mut R,
    adjust: Option<ScoreAdjust>,
) -> Option<Chosen> {
    let legal = MoveGenerator::generate_legal_moves(board);
    if legal.is_empty() {
        return None;
    }

    if profile.full_strength {
        let result = engine.search(board.clone(), 64, time_ms);
        let mv = result.best_move.filter(|m| legal.contains(m)).unwrap_or(legal[0]);
        let pick = Pick { mv, kind: PickKind::Engine, rank: 0, loss_cp: 0 };
        return Some(Chosen { mv, pick, best_score: result.score, depth: 0, nodes: result.nodes });
    }

    if legal.len() == 1 {
        let pick = Pick { mv: legal[0], kind: PickKind::Forced, rank: 0, loss_cp: 0 };
        return Some(Chosen { mv: legal[0], pick, best_score: 0, depth: 0, nodes: 0 });
    }

    if plies_played(board) < profile.book_plies {
        if let Some(uci) = opening_book::probe_book(&board.to_fen()) {
            if let Some(&mv) = legal.iter().find(|m| m.to_uci() == uci) {
                let pick = Pick { mv, kind: PickKind::Book, rank: 0, loss_cp: 0 };
                return Some(Chosen { mv, pick, best_score: 0, depth: 0, nodes: 0 });
            }
        }
    }

    // The blunder check is not optional: whatever the profile holds, the search is at least
    // BLUNDER_CHECK_DEPTH deep, has room to finish that iteration, and the loss ceiling applies.
    let max_depth = profile.max_depth.max(BLUNDER_CHECK_DEPTH);
    let node_budget = if profile.node_budget == 0 { 0 } else { profile.node_budget.max(MIN_NODE_BUDGET) };
    let window = profile.window_cp.clamp(0, MAX_BLUNDER_LOSS_CP);
    let scored = engine.score_root_moves(board, max_depth, node_budget, window);
    let best_score = scored.moves.first().map_or(0, |m| m.score);
    let mut moves = scored.moves;
    if let Some(f) = adjust {
        f(board, &mut moves);
    }
    let pick = pick_move(&moves, profile, rng)?;
    debug_assert!(legal.contains(&pick.mv));
    Some(Chosen { mv: pick.mv, pick, best_score, depth: scored.depth, nodes: scored.nodes })
}

/// Convenience wrapper around [`choose_move_detailed`] that returns only the move.
pub fn choose_move<R: Rng + ?Sized>(
    engine: &SearchEngine,
    board: &BoardState,
    profile: &DifficultyProfile,
    time_ms: Option<u64>,
    rng: &mut R,
) -> Option<Move> {
    choose_move_detailed(engine, board, profile, time_ms, rng).map(|c| c.mv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::difficulty::{DifficultyProfile, PRESETS};

    fn mv(i: u8) -> Move {
        Move::new(i, i + 16, 0)
    }

    fn scored(scores: &[i32]) -> Vec<RootMoveScore> {
        scores
            .iter()
            .enumerate()
            .map(|(i, &score)| RootMoveScore { mv: mv(i as u8), score, exact: true })
            .collect()
    }

    /// A deterministic-looking profile with every error source switched off.
    fn plain() -> DifficultyProfile {
        let mut p = DifficultyProfile::for_target_elo(1000);
        p.temperature_cp = 0.0;
        p.blunder_prob = 0.0;
        p.mate_find_prob = 1.0;
        p.window_cp = 500;
        p.blunder_cap_cp = 450;
        p.candidate_count = 10;
        p
    }

    fn frequency(trials: u32, mut f: impl FnMut() -> bool) -> f64 {
        (0..trials).filter(|_| f()).count() as f64 / trials as f64
    }

    #[test]
    fn empty_input_gives_nothing() {
        let mut rng = rng_from_seed(1);
        assert!(pick_move(&[], &plain(), &mut rng).is_none());
    }

    #[test]
    fn zero_temperature_without_mistakes_plays_the_best_move() {
        let mut rng = rng_from_seed(2);
        let s = scored(&[10, 60, 40, -20]);
        for _ in 0..200 {
            let pick = pick_move(&s, &plain(), &mut rng).unwrap();
            assert_eq!(pick.mv, mv(1));
            assert_eq!((pick.rank, pick.loss_cp), (0, 0));
        }
    }

    #[test]
    fn full_strength_always_takes_the_top_score() {
        let mut rng = rng_from_seed(3);
        let s = scored(&[-5, 30, 29]);
        for _ in 0..100 {
            let pick = pick_move(&s, &DifficultyProfile::maximum(), &mut rng).unwrap();
            assert_eq!((pick.mv, pick.kind), (mv(1), PickKind::Engine));
        }
    }

    #[test]
    fn single_legal_move_is_forced() {
        let mut rng = rng_from_seed(4);
        let pick = pick_move(&scored(&[-700]), &plain(), &mut rng).unwrap();
        assert_eq!((pick.mv, pick.kind), (mv(0), PickKind::Forced));
    }

    #[test]
    fn softmax_matches_its_formula() {
        // Two moves 100 cp apart at T = 100: P(best) = 1 / (1 + e^-1) = 0.7311.
        let mut p = plain();
        p.temperature_cp = 100.0;
        let s = scored(&[100, 0]);
        let mut rng = rng_from_seed(5);
        let best = frequency(40_000, || pick_move(&s, &p, &mut rng).unwrap().rank == 0);
        let expected = 1.0 / (1.0 + (-1.0f64).exp());
        assert!((best - expected).abs() < 0.01, "P(best) = {best}, expected {expected}");
    }

    #[test]
    fn lower_temperature_concentrates_on_the_best_move() {
        let s = scored(&[200, 120, 60, 0]);
        let mut rng = rng_from_seed(6);
        let mut previous = 0.0;
        for t in [400.0, 150.0, 50.0, 15.0] {
            let mut p = plain();
            p.temperature_cp = t;
            let best = frequency(10_000, || pick_move(&s, &p, &mut rng).unwrap().rank == 0);
            assert!(best > previous, "T={t}: P(best)={best} should exceed {previous}");
            previous = best;
        }
        assert!(previous > 0.95);
    }

    #[test]
    fn moves_outside_the_window_or_inexact_are_never_picked() {
        let mut p = plain();
        p.temperature_cp = 10_000.0; // nearly uniform over whatever is allowed
        p.window_cp = 150;
        p.blunder_cap_cp = 150;
        p.blunder_prob = 0.5;
        let mut s = scored(&[300, 250, 200, 100, -400, -900]);
        s[2].exact = false; // inexact scores are upper bounds only
        let mut rng = rng_from_seed(7);
        for _ in 0..5_000 {
            let pick = pick_move(&s, &p, &mut rng).unwrap();
            assert!(pick.loss_cp <= 150, "picked a move losing {}", pick.loss_cp);
            assert_ne!(pick.mv, mv(2), "an inexact score must not be selected");
            assert!(pick.rank <= 1 && s[pick.rank].mv == pick.mv);
        }
    }

    #[test]
    fn candidate_count_caps_the_pool() {
        let mut p = plain();
        p.temperature_cp = 10_000.0;
        p.candidate_count = 3;
        let s = scored(&[50, 40, 30, 20, 10, 0]);
        let mut rng = rng_from_seed(8);
        for _ in 0..3_000 {
            assert!(pick_move(&s, &p, &mut rng).unwrap().rank < 3);
        }
    }

    #[test]
    fn mistake_rate_follows_blunder_prob_and_stays_bounded() {
        let mut p = plain();
        p.blunder_prob = 0.2;
        p.blunder_cap_cp = 400;
        p.window_cp = 450;
        // Losses 0, 50, 150, 300, 420, 480. In the window (450): the first five. Mistake-eligible
        // (100..=400): 150 and 300 only.
        let s = scored(&[500, 450, 350, 200, 80, 20]);
        let mut rng = rng_from_seed(9);
        let mut mistakes = 0u32;
        let trials = 50_000;
        for _ in 0..trials {
            let pick = pick_move(&s, &p, &mut rng).unwrap();
            if pick.kind == PickKind::Mistake {
                mistakes += 1;
                assert!((100..=400).contains(&pick.loss_cp), "mistake lost {}", pick.loss_cp);
            }
        }
        let rate = mistakes as f64 / trials as f64;
        assert!((rate - 0.2).abs() < 0.01, "mistake rate {rate}");
    }

    #[test]
    fn mistake_is_skipped_when_no_candidate_qualifies() {
        let mut p = plain();
        p.blunder_prob = 1.0;
        let s = scored(&[100, 90, 80]); // nothing loses 100+ cp
        let mut rng = rng_from_seed(10);
        for _ in 0..200 {
            assert_eq!(pick_move(&s, &p, &mut rng).unwrap().kind, PickKind::Sampled);
        }
    }

    #[test]
    fn mate_is_played_with_the_configured_probability() {
        let s = scored(&[MATE_SCORE - 1, 80, 60]);
        let mut p = plain();
        p.mate_find_prob = 1.0;
        let mut rng = rng_from_seed(11);
        for _ in 0..200 {
            assert_eq!(pick_move(&s, &p, &mut rng).unwrap().kind, PickKind::Mate);
        }
        p.mate_find_prob = 0.4;
        let rate = frequency(30_000, || pick_move(&s, &p, &mut rng).unwrap().kind == PickKind::Mate);
        assert!((rate - 0.4).abs() < 0.015, "mate rate {rate}");
    }

    #[test]
    fn a_move_that_allows_mate_is_never_a_candidate() {
        let mut p = plain();
        p.temperature_cp = 10_000.0;
        p.blunder_prob = 0.5;
        let s = scored(&[20, 0, -(MATE_SCORE - 3)]);
        let mut rng = rng_from_seed(12);
        for _ in 0..3_000 {
            assert_ne!(pick_move(&s, &p, &mut rng).unwrap().mv, mv(2));
        }
    }

    #[test]
    fn same_seed_gives_the_same_sequence() {
        let mut p = plain();
        p.temperature_cp = 120.0;
        p.blunder_prob = 0.15;
        let s = scored(&[200, 140, 90, 20, -50]);
        let run = |seed| {
            let mut rng = rng_from_seed(seed);
            (0..64).map(|_| pick_move(&s, &p, &mut rng).unwrap().mv).collect::<Vec<_>>()
        };
        assert_eq!(run(77), run(77));
        assert_ne!(run(77), run(78));
    }

    #[test]
    fn nan_probabilities_do_not_panic() {
        let mut p = plain();
        p.blunder_prob = f64::NAN;
        p.mate_find_prob = f64::NAN;
        p.temperature_cp = f64::NAN;
        let mut rng = rng_from_seed(13);
        let pick = pick_move(&scored(&[MATE_SCORE - 2, 10, 0]), &p, &mut rng).unwrap();
        assert_eq!(pick.rank, 0);
    }

    #[test]
    fn blunder_check_function_applies_the_window_and_the_hard_ceiling() {
        assert!(passes_blunder_check(100, 100, 300));
        assert!(passes_blunder_check(100, -200, 300), "exactly on the window passes");
        assert!(!passes_blunder_check(100, -201, 300));
        // A queen hang (about 900 cp) fails even when a caller passes an absurdly wide window.
        assert!(!passes_blunder_check(0, -900, 10_000));
        assert!(!passes_blunder_check(0, -(MATE_SCORE - 3), 10_000), "allowing mate always fails");
        assert!(passes_blunder_check(0, -MAX_BLUNDER_LOSS_CP, 10_000));
        // A negative window cannot make the check stricter than "best move only" or panic.
        assert!(passes_blunder_check(50, 50, -5));
        assert!(!passes_blunder_check(50, 49, -5));
        // If every move is mated, nothing is excluded by the check.
        assert!(passes_blunder_check(-(MATE_SCORE - 2), -(MATE_SCORE - 4), 100));
    }

    #[test]
    fn blunder_check_holds_at_every_preset_whatever_the_randomness() {
        // Moves: best, a queen hang, a walk into mate, a bad-but-not-fatal move.
        let s = scored(&[40, -860, -(MATE_SCORE - 3), -150]);
        for i in 0..PRESETS.len() - 1 {
            let mut p = DifficultyProfile::for_preset(i);
            p.temperature_cp = 5_000.0; // as uniform as the profile allows
            p.blunder_prob = 1.0; // every move is a deliberate mistake attempt
            let mut rng = rng_from_seed(i as u64);
            for _ in 0..2_000 {
                let pick = pick_move(&s, &p, &mut rng).unwrap();
                assert!(pick.mv != mv(1) && pick.mv != mv(2), "{} chose a catastrophic move", p.label);
            }
        }
    }

    #[test]
    fn a_hand_built_profile_cannot_switch_the_blunder_check_off() {
        let mut p = plain();
        p.window_cp = 100_000;
        p.blunder_cap_cp = 100_000;
        p.candidate_count = 100;
        p.temperature_cp = 100_000.0;
        p.blunder_prob = 1.0;
        let s = scored(&[0, -100, -900, -1500, -(MATE_SCORE - 5)]);
        let mut rng = rng_from_seed(99);
        for _ in 0..5_000 {
            let pick = pick_move(&s, &p, &mut rng).unwrap();
            assert!(pick.loss_cp <= MAX_BLUNDER_LOSS_CP, "picked a move losing {}", pick.loss_cp);
        }
    }

    // ---- with the real search -----------------------------------------------------------

    const POSITIONS: [&str; 5] = [
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4",
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 10",
        "8/8/4k3/3p4/3P1K2/8/8/8 w - - 0 1",
        "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 b - - 0 9",
    ];

    fn small_engine() -> SearchEngine {
        let engine = SearchEngine::new(1);
        engine.set_hash_size(16);
        engine
    }

    fn capped(mut p: DifficultyProfile) -> DifficultyProfile {
        p.node_budget = p.node_budget.min(20_000);
        p.max_depth = p.max_depth.min(6);
        p
    }

    #[test]
    fn every_level_returns_a_legal_move() {
        let engine = small_engine();
        let mut rng = rng_from_seed(21);
        for (i, preset) in PRESETS.iter().enumerate().take(PRESETS.len() - 1) {
            let profile = capped(DifficultyProfile::for_preset(i));
            for fen in POSITIONS {
                let board = BoardState::from_fen(fen).unwrap();
                let legal = MoveGenerator::generate_legal_moves(&board);
                let chosen = choose_move_detailed(&engine, &board, &profile, None, &mut rng)
                    .unwrap_or_else(|| panic!("{}: no move in {fen}", preset.label));
                assert!(legal.contains(&chosen.mv), "{}: illegal {} in {fen}", preset.label, chosen.mv.to_uci());
            }
        }
    }

    #[test]
    fn unmodified_profiles_also_return_legal_moves() {
        let mut rng = rng_from_seed(22);
        for i in [0usize, 7, 12] {
            let engine = small_engine();
            let profile = DifficultyProfile::for_preset(i);
            let board = BoardState::from_fen(POSITIONS[2]).unwrap();
            let legal = MoveGenerator::generate_legal_moves(&board);
            let chosen = choose_move_detailed(&engine, &board, &profile, None, &mut rng).unwrap();
            assert!(legal.contains(&chosen.mv));
            assert!(chosen.depth <= profile.max_depth);
        }
    }

    #[test]
    fn positions_without_moves_give_none() {
        let engine = small_engine();
        let mut rng = rng_from_seed(23);
        // Fool's mate: white is checkmated. Stalemate: black to move has no move.
        for fen in ["rnb1kbnr/pppp1ppp/8/4p3/6Pq/5P2/PPPPP2P/RNBQKBNR w KQkq - 1 3", "7k/5Q2/6K1/8/8/8/8/8 b - - 0 1"] {
            let board = BoardState::from_fen(fen).unwrap();
            for profile in [DifficultyProfile::for_target_elo(800), DifficultyProfile::maximum()] {
                assert!(choose_move(&engine, &board, &profile, Some(50), &mut rng).is_none(), "{fen}");
            }
        }
    }

    #[test]
    fn mate_in_one_is_found_by_levels_that_always_see_it() {
        let board = BoardState::from_fen("6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1").unwrap();
        for target in [1000u32, 1500, 2000] {
            let engine = small_engine();
            let profile = capped(DifficultyProfile::for_target_elo(target));
            let mut rng = rng_from_seed(31);
            let chosen = choose_move_detailed(&engine, &board, &profile, None, &mut rng).unwrap();
            assert_eq!(chosen.mv.to_uci(), "d1d8", "level {target}");
            assert_eq!(chosen.pick.kind, PickKind::Mate);
        }
    }

    #[test]
    fn same_seed_and_fresh_engine_reproduce_the_move() {
        let board = BoardState::from_fen(POSITIONS[2]).unwrap();
        let profile = capped(DifficultyProfile::for_target_elo(600));
        let play = |seed| {
            let engine = small_engine();
            let mut rng = rng_from_seed(seed);
            (0..3)
                .map(|_| choose_move(&engine, &board, &profile, None, &mut rng).unwrap().to_uci())
                .collect::<Vec<_>>()
        };
        assert_eq!(play(5), play(5));
    }

    #[test]
    fn scoring_does_not_disturb_later_full_strength_search() {
        let engine = small_engine();
        let board = BoardState::from_fen(POSITIONS[1]).unwrap();
        let mut rng = rng_from_seed(41);
        let profile = capped(DifficultyProfile::for_target_elo(1500));
        for _ in 0..3 {
            choose_move(&engine, &board, &profile, None, &mut rng).unwrap();
        }
        // The node limit used for scoring must not leak into a normal search: a depth-8 search of
        // this middlegame needs far more than the 20k-node scoring budget.
        let kiwipete = BoardState::from_fen(POSITIONS[2]).unwrap();
        let result = engine.search(kiwipete.clone(), 8, None);
        assert!(result.nodes > 30_000, "search stopped after {} nodes", result.nodes);
        let legal = MoveGenerator::generate_legal_moves(&kiwipete);
        assert!(legal.contains(&result.best_move.unwrap()));
        engine.new_game();
        let again = engine.search(kiwipete.clone(), 5, None);
        assert!(legal.contains(&again.best_move.unwrap()));
    }
    #[test]
    fn the_blunder_check_depth_finishes_at_every_level() {
        let mut rng = rng_from_seed(51);
        for (i, preset) in PRESETS.iter().enumerate().take(PRESETS.len() - 1) {
            let profile = capped(DifficultyProfile::for_preset(i));
            for fen in POSITIONS {
                let board = BoardState::from_fen(fen).unwrap();
                let engine = small_engine();
                let chosen = choose_move_detailed(&engine, &board, &profile, None, &mut rng).unwrap();
                let no_search_needed = matches!(chosen.pick.kind, PickKind::Book | PickKind::Forced)
                    || chosen.best_score >= MATE_THRESHOLD; // a found mate ends the deepening early
                assert!(
                    no_search_needed || chosen.depth >= BLUNDER_CHECK_DEPTH,
                    "{}: only reached depth {} in {fen}", preset.label, chosen.depth
                );
            }
        }
    }

    #[test]
    fn no_level_hangs_its_queen() {
        // Qg4?? loses the queen to ...hxg4; Qxh5 wins a pawn. Every other queen move is safe.
        let board = BoardState::from_fen("4k3/8/8/7p/8/8/8/3QK3 w - - 0 1").unwrap();
        let engine = small_engine();
        for (i, preset) in PRESETS.iter().enumerate().take(PRESETS.len() - 1) {
            let profile = capped(DifficultyProfile::for_preset(i));
            let scored = engine.score_root_moves(
                &board,
                profile.max_depth.max(BLUNDER_CHECK_DEPTH),
                profile.node_budget,
                profile.window_cp,
            );
            let mut rng = rng_from_seed(1000 + i as u64);
            for _ in 0..400 {
                let pick = pick_move(&scored.moves, &profile, &mut rng).unwrap();
                assert_ne!(pick.mv.to_uci(), "d1g4", "{} hung its queen", preset.label);
            }
        }
    }
}
