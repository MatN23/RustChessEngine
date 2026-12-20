//! Adaptive mode: play like the opponent, but better.
//!
//! The engine watches the opponent's moves and keeps a small [`OpponentModel`]:
//!
//! * **Strength.** Every opponent move is re-scored with a shallow root search
//!   ([`SearchEngine::score_root_moves`]); the centipawn loss against the best move is averaged
//!   (recent moves count more, a prior keeps the first few moves sane) and mapped to a *level*
//!   on the same scale as the difficulty levels (`UCI_Elo` units) by [`loss_to_level`].
//! * **Style.** For four move types (captures, checks, pawn moves, sacrifices) the model compares
//!   how often the opponent chose that type with how often it was available. The result is a
//!   weight in [-1, 1] per type.
//!
//! The engine then plays at `opponent level + margin`. Below full strength that is an ordinary
//! reduced-strength level (same blunder check as every other level); at or above
//! [`FULL_STRENGTH_LEVEL`] it is the unmodified full-strength search. Among moves the search rates
//! as equal (within [`STYLE_WINDOW_CP`]) a bounded bonus prefers the opponent's style; it can never
//! lift a move that is clearly worse.
//!
//! Observations come from either source, never counted twice:
//! `position ... moves` history, and (for front ends that send only a FEN) the difference between
//! the position the engine left after its own move and the position it is asked about now.

use crate::board::{BoardState, Color, Piece};
use crate::brilliance;
use crate::difficulty::{DifficultyProfile, MAX_ELO, MIN_ELO};
use crate::movegen::{Move, MoveGenerator};
use crate::search::{RootMoveScore, SearchEngine};
use std::collections::HashSet;

/// Depth / node budget / window of the shallow search that judges the opponent's moves. The
/// loss-to-level table below was fitted with exactly these values; change one, refit the other.
pub const ANALYSIS_DEPTH: u8 = 7;
pub const ANALYSIS_NODES: u64 = 80_000;
pub const ANALYSIS_WINDOW: i32 = 300;
/// A single move never counts for more than this many centipawns of loss.
pub const LOSS_CAP_CP: i32 = 300;
/// Scores are clamped to this before the loss is computed (decided positions carry no signal).
const SOFT_CP: i32 = 1000;
/// Opponent moves before this ply (opening theory) do not enter the strength estimate.
const SKIP_PLIES: u32 = 8;
/// At most this many not-yet-seen opponent moves are analysed from a position history at once.
const MAX_BOOTSTRAP: usize = 16;
/// Per-move decay of older observations.
const DECAY: f64 = 0.96;
/// Prior: the level assumed before any move is seen, worth `PRIOR_WEIGHT` moves.
pub const PRIOR_LEVEL: f64 = 1600.0;
const PRIOR_WEIGHT: f64 = 3.0;
/// Target levels at or above this play the unmodified full-strength search.
pub const FULL_STRENGTH_LEVEL: f64 = 2450.0;
/// Style bonus only applies to moves within this many centipawns of the best one.
pub const STYLE_WINDOW_CP: i32 = 40;

pub const DEFAULT_MARGIN: i32 = 300;
pub const DEFAULT_STYLE_BIAS: i32 = 25;

/// Mean capped centipawn loss -> level on the `UCI_Elo` scale of the difficulty levels.
///
/// Measured with `adaptive_bench calibrate` at the analysis settings above (each level against a
/// control 300 stronger, 6-8 games). Mean capped loss in cp: 400 -> 111, 800 -> 74, 1000 -> 46,
/// 1200 -> 41, 1400 -> 22, 1600 -> 18, 1800 -> 13, 2000 -> 20, 2200 -> 11, full strength -> 10.
/// Above 1400 the levels are not separable, and loss measured inside a real adaptive game came out
/// higher than in calibration (a stronger opponent under pressure errs more). Since the aim is to
/// win, the upper end is deliberately conservative: losses up to 22 cp count as a strong opponent.
/// Levels strictly increase as loss decreases; the lookup interpolates and clamps at both ends.
const LOSS_TABLE: [(f64, f64); 9] = [
    (10.0, 2500.0),
    (14.0, 2300.0),
    (22.0, 2000.0),
    (30.0, 1500.0),
    (41.0, 1200.0),
    (46.0, 1000.0),
    (74.0, 800.0),
    (111.0, 400.0),
    (160.0, 200.0),
];

/// Level (on the `UCI_Elo` scale of the difficulty levels) for a mean capped loss in centipawns.
pub fn loss_to_level(loss: f64) -> f64 {
    let t = &LOSS_TABLE;
    if loss <= t[0].0 {
        return t[0].1;
    }
    for w in t.windows(2) {
        let ((l0, e0), (l1, e1)) = (w[0], w[1]);
        if loss <= l1 {
            return e0 + (e1 - e0) * (loss - l0) / (l1 - l0);
        }
    }
    t[t.len() - 1].1
}

/// Inverse of [`loss_to_level`] (used for the prior and by tests).
pub fn level_to_loss(level: f64) -> f64 {
    let t = &LOSS_TABLE;
    if level >= t[0].1 {
        return t[0].0;
    }
    for w in t.windows(2) {
        let ((l0, e0), (l1, e1)) = (w[0], w[1]);
        if level >= e1 {
            return l0 + (l1 - l0) * (e0 - level) / (e0 - e1);
        }
    }
    t[t.len() - 1].0
}

// ---- style ---------------------------------------------------------------------------------

pub const NFEAT: usize = 4;
pub const FEATURE_NAMES: [&str; NFEAT] = ["capture", "check", "pawn", "sacrifice"];

/// Which style features a move has.
pub fn move_features(board: &BoardState, mv: &Move) -> [bool; NFEAT] {
    let mut child = board.clone();
    child.make_move(mv);
    let gives_check = child.is_in_check(child.side_to_move);
    [
        mv.is_capture(),
        gives_check,
        matches!(board.piece_at(mv.from), Some((Piece::Pawn, _))),
        brilliance::sacrifice_cp(board, mv) >= brilliance::MIN_SACRIFICE_CP,
    ]
}

/// What the opponent chose versus what was on offer, per feature.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleCounts {
    pub n: f64,
    pub chosen: [f64; NFEAT],
    pub available: [f64; NFEAT],
}

impl StyleCounts {
    pub fn add(&mut self, board: &BoardState, mv: &Move) {
        let legal = MoveGenerator::generate_legal_moves(board);
        if legal.len() < 2 {
            return;
        }
        let mut avail = [0.0; NFEAT];
        for m in legal.iter() {
            for (a, f) in avail.iter_mut().zip(move_features(board, m)) {
                *a += f as u8 as f64;
            }
        }
        let chosen = move_features(board, mv);
        self.n += 1.0;
        for i in 0..NFEAT {
            self.chosen[i] += chosen[i] as u8 as f64;
            self.available[i] += avail[i] / legal.len() as f64;
        }
    }

    /// Preference per feature in [-1, 1]: log ratio of chosen to available rate, shrunk when few
    /// moves have been seen. 0 = no preference.
    pub fn weights(&self) -> [f64; NFEAT] {
        let mut w = [0.0; NFEAT];
        if self.n < 1.0 {
            return w;
        }
        let shrink = self.n / (self.n + 8.0);
        for i in 0..NFEAT {
            let eps = 0.03;
            let r = (self.chosen[i] / self.n + eps) / (self.available[i] / self.n + eps);
            w[i] = (r.ln() / 3f64.ln()).clamp(-1.0, 1.0) * shrink;
        }
        w
    }
}

/// Bonus in centipawns for a move with `features`, given style `weights` and the bias.
pub fn style_bonus(weights: &[f64; NFEAT], features: [bool; NFEAT], bias_cp: i32) -> i32 {
    let s: f64 = weights.iter().zip(features).map(|(w, f)| if f { *w } else { 0.0 }).sum();
    (s.clamp(-1.0, 1.0) * bias_cp as f64).round() as i32
}

/// Adds the style bonus to every exact root move within [`STYLE_WINDOW_CP`] of the best move.
/// Moves outside the window are untouched, so a clearly worse move can never be lifted.
pub fn apply_style(board: &BoardState, moves: &mut Vec<RootMoveScore>, weights: &[f64; NFEAT], bias_cp: i32) {
    let bias = bias_cp.clamp(0, STYLE_WINDOW_CP);
    if bias == 0 || moves.len() < 2 {
        return;
    }
    let best = moves.iter().map(|m| m.score).max().unwrap_or(0);
    for m in moves.iter_mut() {
        if m.exact && best - m.score <= STYLE_WINDOW_CP {
            m.score += style_bonus(weights, move_features(board, &m.mv), bias);
        }
    }
}

// ---- opponent model --------------------------------------------------------------------------

fn plies_played(board: &BoardState) -> u32 {
    (board.fullmove_number as u32).saturating_sub(1) * 2 + (board.side_to_move == Color::Black) as u32
}

fn key(before: &BoardState, mv: &Move) -> (u64, u8, u8, u8) {
    (before.hash, mv.from, mv.to, mv.flags)
}

/// First three FEN fields (placement, side, castling): identifies a position without the
/// en-passant field, which front ends and `make_move` do not always agree on.
fn position_id(b: &BoardState) -> String {
    b.to_fen().split_whitespace().take(3).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Default)]
pub struct OpponentModel {
    seen: HashSet<(u64, u8, u8, u8)>,
    /// Capped losses of analysed opponent moves, oldest first.
    losses: Vec<f64>,
    pub style: StyleCounts,
    /// The position after the engine's own last move (for FEN-only front ends).
    after_own: Option<BoardState>,
}

impl OpponentModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Opponent moves that entered the strength estimate.
    pub fn analysed_moves(&self) -> usize {
        self.losses.len()
    }

    /// Capped losses of the analysed opponent moves, oldest first (for calibration tooling).
    pub fn raw_losses(&self) -> &[f64] {
        &self.losses
    }

    pub fn observed_moves(&self) -> usize {
        self.seen.len()
    }

    /// Weighted mean loss with the prior folded in.
    pub fn mean_loss(&self) -> f64 {
        let mut num = PRIOR_WEIGHT * level_to_loss(PRIOR_LEVEL);
        let mut den = PRIOR_WEIGHT;
        let n = self.losses.len();
        for (i, l) in self.losses.iter().enumerate() {
            let w = DECAY.powi((n - 1 - i) as i32);
            num += w * l;
            den += w;
        }
        num / den
    }

    pub fn estimated_level(&self) -> f64 {
        loss_to_level(self.mean_loss())
    }

    pub fn style_weights(&self) -> [f64; NFEAT] {
        self.style.weights()
    }

    /// Records that the engine just played into `after` (call after choosing a move).
    pub fn set_after_own(&mut self, after: BoardState) {
        self.after_own = Some(after);
    }

    /// Analyses one opponent move made from `before`. Returns false if it was already seen or the
    /// analysis could not finish (stopped).
    pub fn observe(&mut self, engine: &SearchEngine, before: &BoardState, mv: Move) -> bool {
        if !self.seen.insert(key(before, &mv)) {
            return false;
        }
        self.style.add(before, &mv);
        if plies_played(before) < SKIP_PLIES {
            return true;
        }
        let legal = MoveGenerator::generate_legal_moves(before);
        if legal.len() < 2 {
            return true;
        }
        let scored = engine.score_root_moves(before, ANALYSIS_DEPTH, ANALYSIS_NODES, ANALYSIS_WINDOW);
        if scored.depth < 3 {
            self.seen.remove(&key(before, &mv));
            self.style.n -= 1.0; // keep style and strength in step when the analysis was cut short
            return false;
        }
        let soft = |s: i32| s.clamp(-SOFT_CP, SOFT_CP);
        let best = scored.moves.first().map_or(0, |m| soft(m.score));
        let loss = match scored.moves.iter().find(|m| m.mv == mv) {
            Some(m) if m.exact => (best - soft(m.score)).clamp(0, LOSS_CAP_CP),
            Some(_) => LOSS_CAP_CP, // failed low against the window: at least that bad
            None => return true,
        };
        self.losses.push(loss as f64);
        true
    }

    /// Picks up opponent moves not seen yet: from `history` (pairs of position-before and move)
    /// and from the difference to the position left after the engine's last move.
    pub fn sync(
        &mut self,
        engine: &SearchEngine,
        current: &BoardState,
        history: &[(BoardState, Move)],
    ) {
        let opponent = current.side_to_move.flip();
        let todo: Vec<&(BoardState, Move)> = history
            .iter()
            .filter(|(b, m)| b.side_to_move == opponent && !self.seen.contains(&key(b, m)))
            .collect();
        let skip = todo.len().saturating_sub(MAX_BOOTSTRAP);
        for (b, m) in todo.into_iter().skip(skip) {
            self.observe(engine, b, *m);
        }

        if let Some(prev) = self.after_own.take() {
            if position_id(&prev) != position_id(current) && prev.side_to_move == opponent {
                let want = position_id(current);
                for m in MoveGenerator::generate_legal_moves(&prev) {
                    let mut child = prev.clone();
                    child.make_move(&m);
                    if position_id(&child) == want {
                        self.observe(engine, &prev, m);
                        break;
                    }
                }
            }
        }
    }
}

// ---- strength plan ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdaptiveConfig {
    /// Levels above the estimated opponent level to play at.
    pub margin: i32,
    /// Style tie-break strength in centipawns (0 = off).
    pub style_bias: i32,
}

impl Default for AdaptiveConfig {
    fn default() -> Self {
        AdaptiveConfig { margin: DEFAULT_MARGIN, style_bias: DEFAULT_STYLE_BIAS }
    }
}

/// What to play at.
#[derive(Clone, Debug)]
pub enum Plan {
    /// The unmodified full-strength search.
    Full,
    /// A reduced-strength profile.
    Limited(DifficultyProfile),
}

/// Target level for the model: opponent estimate plus margin, never below the lowest level.
pub fn target_level(model: &OpponentModel, cfg: &AdaptiveConfig) -> f64 {
    (model.estimated_level() + cfg.margin as f64).max(MIN_ELO as f64)
}

pub fn plan(model: &OpponentModel, cfg: &AdaptiveConfig) -> Plan {
    let target = target_level(model, cfg);
    if target >= FULL_STRENGTH_LEVEL || target >= MAX_ELO as f64 {
        return Plan::Full;
    }
    Plan::Limited(DifficultyProfile::from_knob("Adaptive", target.round() as u32, target))
}

/// Chooses a move for a limited plan with the style tie-break applied.
pub fn choose_limited<R: rand::Rng + ?Sized>(
    engine: &SearchEngine,
    board: &BoardState,
    profile: &DifficultyProfile,
    model: &OpponentModel,
    cfg: &AdaptiveConfig,
    rng: &mut R,
) -> Option<crate::move_picker::Chosen> {
    let weights = model.style_weights();
    let bias = cfg.style_bias;
    let adjust = move |b: &BoardState, moves: &mut Vec<RootMoveScore>| apply_style(b, moves, &weights, bias);
    crate::move_picker::choose_move_adjusted(engine, board, profile, None, rng, Some(&adjust))
}

/// One-line description for `info string`.
pub fn describe(model: &OpponentModel, cfg: &AdaptiveConfig) -> String {
    let w = model.style_weights();
    format!(
        "adaptive opponent_level {:.0} target {:.0} analysed {} style {}",
        model.estimated_level(),
        target_level(model, cfg),
        model.analysed_moves(),
        FEATURE_NAMES
            .iter()
            .zip(w)
            .map(|(n, w)| format!("{n}={w:+.2}"))
            .collect::<Vec<_>>()
            .join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_map_is_monotone_and_inverts() {
        let mut prev = f64::MAX;
        for loss in (0..200).step_by(5) {
            let l = loss_to_level(loss as f64);
            assert!(l <= prev + 1e-9, "not decreasing at {loss}");
            prev = l;
        }
        for level in [400.0, 900.0, 1500.0, 2000.0] {
            assert!((loss_to_level(level_to_loss(level)) - level).abs() < 1.0);
        }
    }

    #[test]
    fn empty_model_is_the_prior() {
        let m = OpponentModel::new();
        assert!((m.estimated_level() - PRIOR_LEVEL).abs() < 1.0);
        assert_eq!(m.style_weights(), [0.0; NFEAT]);
    }

    #[test]
    fn many_bad_moves_lower_the_estimate_and_good_moves_raise_it() {
        let mut bad = OpponentModel::new();
        let mut good = OpponentModel::new();
        for _ in 0..30 {
            bad.losses.push(150.0);
            good.losses.push(10.0);
        }
        assert!(bad.estimated_level() < 600.0, "{}", bad.estimated_level());
        assert!(good.estimated_level() > 2200.0, "{}", good.estimated_level());
    }

    #[test]
    fn recent_moves_count_more() {
        let mut m = OpponentModel::new();
        for _ in 0..30 {
            m.losses.push(150.0);
        }
        let before = m.estimated_level();
        for _ in 0..15 {
            m.losses.push(15.0);
        }
        assert!(m.estimated_level() > before + 400.0);
    }

    #[test]
    fn plan_is_full_strength_only_when_target_is_high() {
        let cfg = AdaptiveConfig::default();
        let mut m = OpponentModel::new();
        assert!(matches!(plan(&m, &cfg), Plan::Limited(_)));
        for _ in 0..40 {
            m.losses.push(10.0);
        }
        assert!(matches!(plan(&m, &cfg), Plan::Full));
        let huge = AdaptiveConfig { margin: 5000, style_bias: 0 };
        assert!(matches!(plan(&OpponentModel::new(), &huge), Plan::Full));
    }

    #[test]
    fn limited_plan_validates() {
        let cfg = AdaptiveConfig::default();
        let mut m = OpponentModel::new();
        for _ in 0..40 {
            m.losses.push(120.0);
        }
        match plan(&m, &cfg) {
            Plan::Limited(p) => p.validate().unwrap(),
            Plan::Full => panic!("weak opponent must not get full strength"),
        }
    }

    #[test]
    fn style_weights_follow_planted_preferences() {
        // Opponent that always captures when it can.
        let board = BoardState::from_fen("r1bqkb1r/pppp1ppp/2n2n2/4p3/2B1P3/5N2/PPPP1PPP/RNBQK2R w KQkq - 4 4").unwrap();
        let mut counts = StyleCounts::default();
        let legal = MoveGenerator::generate_legal_moves(&board);
        let quiet: Vec<_> = legal.iter().filter(|m| !m.is_capture()).collect();
        for _ in 0..30 {
            counts.add(&board, quiet[0]);
        }
        let w = counts.weights();
        assert!(w[0] < 0.0, "never capturing should give a negative capture weight, got {}", w[0]);
    }

    #[test]
    fn style_bonus_is_bounded_and_only_inside_the_window() {
        let board = BoardState::default();
        let legal = MoveGenerator::generate_legal_moves(&board);
        let w = [1.0; NFEAT];
        let mut moves: Vec<RootMoveScore> = legal
            .iter()
            .enumerate()
            .map(|(i, &mv)| RootMoveScore { mv, score: if i == 0 { 0 } else { -200 }, exact: true })
            .collect();
        let before = moves.clone();
        apply_style(&board, &mut moves, &w, 1000);
        for (a, b) in moves.iter().zip(&before) {
            assert!((a.score - b.score).abs() <= STYLE_WINDOW_CP);
            if b.score == -200 {
                assert_eq!(a.score, b.score, "a clearly worse move must not be lifted");
            }
        }
    }

    #[test]
    fn observe_counts_each_move_once_and_sync_uses_the_fen_difference() {
        let engine = SearchEngine::new(1);
        engine.set_hash_size(16);
        let mut model = OpponentModel::new();
        // White (the engine) has just played into `after`; Black then replies ...e5.
        let after = BoardState::from_fen("rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1").unwrap();
        model.set_after_own(after.clone());
        let now = BoardState::from_fen("rnbqkbnr/pppp1ppp/8/4p3/4P3/8/PPPP1PPP/RNBQKBNR w KQkq e6 0 2").unwrap();
        model.sync(&engine, &now, &[]);
        assert_eq!(model.observed_moves(), 1);
        model.sync(&engine, &now, &[]);
        assert_eq!(model.observed_moves(), 1, "no double counting");
    }

    #[test]
    fn analysis_finds_a_blunder() {
        let engine = SearchEngine::new(1);
        engine.set_hash_size(16);
        let mut model = OpponentModel::new();
        // Black to move, plays ...Qxd2?? hanging the queen; late enough to be analysed.
        let before = BoardState::from_fen("r1b1kbnr/ppp2ppp/2n5/3qp3/3P4/2N2N2/PPP2PPP/R1BQKB1R b KQkq - 0 6").unwrap();
        let moves = MoveGenerator::generate_legal_moves(&before);
        let bad = moves.iter().find(|m| m.to_uci() == "d5f3").copied().unwrap();
        assert!(model.observe(&engine, &before, bad));
        assert!(model.mean_loss() > level_to_loss(PRIOR_LEVEL), "loss {}", model.mean_loss());
    }
}
