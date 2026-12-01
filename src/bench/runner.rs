//! Playing benchmark games and matches.
//!
//! A *candidate* (our engine at some difficulty, in process or as a UCI binary) plays a *reference*
//! (Stockfish through UCI) from a set of standard openings, in colour pairs. An optional *judge*
//! (a full-strength Stockfish at fixed depth) scores every candidate move to give centipawn loss and
//! blunder / mistake rates. A reference that crashes, times out or plays an illegal move aborts the
//! run with an error: harness failures are never counted as results. A candidate that plays an
//! illegal move loses that game, and the termination reason says so.

use crate::bench::openings::{self, START_FEN};
use crate::bench::stats::Record;
use crate::bench::uci_client::{GoLimits, UciProcess};
use crate::board::{BoardState, Color};
use crate::difficulty::DifficultyProfile;
use crate::move_picker::{choose_move_detailed, rng_from_seed};
use crate::movegen::MoveGenerator;
use crate::search::SearchEngine;
use rand::rngs::StdRng;
use serde::Serialize;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Mate scores are clamped to this many centipawns when judging moves.
pub const MATE_CP: i32 = 1000;
/// A move losing at least this many centipawns against the judge's best move is a blunder.
pub const BLUNDER_CP: i32 = 300;
/// A move losing at least this many (but less than `BLUNDER_CP`) is a mistake.
pub const MISTAKE_CP: i32 = 100;

/// What a player returns for one move.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveReport {
    pub mv: String,
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
    pub score_cp: Option<i32>,
    pub elapsed_ms: f64,
}

/// Anything that can play moves in a benchmark game.
pub trait Player {
    fn label(&self) -> String;
    fn new_game(&mut self, seed: u64) -> Result<(), String>;
    fn choose(
        &mut self,
        start_fen: &str,
        moves: &[String],
        board: &BoardState,
        limits: &GoLimits,
    ) -> Result<MoveReport, String>;
}

/// Scores positions for centipawn-loss measurement.
pub trait Judge {
    /// Evaluation in centipawns from the side to move's point of view (mate clamped to `MATE_CP`).
    fn eval(&mut self, start_fen: &str, moves: &[String]) -> Result<i32, String>;
    fn new_game(&mut self) -> Result<(), String>;
}

/// Our engine, called directly (same code as the UCI path, without the process).
pub struct InProcessPlayer {
    engine: SearchEngine,
    profile: DifficultyProfile,
    rng: StdRng,
}

impl InProcessPlayer {
    pub fn new(profile: DifficultyProfile, hash_mb: usize) -> Self {
        let engine = SearchEngine::new(1);
        engine.set_hash_size(hash_mb);
        InProcessPlayer { engine, profile, rng: rng_from_seed(1) }
    }
}

impl Player for InProcessPlayer {
    fn label(&self) -> String {
        format!("RustChessEngine {} (target {})", self.profile.label, self.profile.target_elo)
    }

    fn new_game(&mut self, seed: u64) -> Result<(), String> {
        self.engine.new_game();
        self.rng = rng_from_seed(seed);
        Ok(())
    }

    fn choose(&mut self, _start: &str, _moves: &[String], board: &BoardState, limits: &GoLimits) -> Result<MoveReport, String> {
        let started = Instant::now();
        let chosen = choose_move_detailed(&self.engine, board, &self.profile, limits.movetime_ms, &mut self.rng)
            .ok_or("engine found no move in a position with legal moves")?;
        let searched = chosen.depth > 0;
        Ok(MoveReport {
            mv: chosen.mv.to_uci(),
            depth: searched.then_some(chosen.depth as u32),
            nodes: (chosen.nodes > 0).then_some(chosen.nodes),
            score_cp: searched.then_some(chosen.best_score),
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

/// Any UCI engine as a player (Stockfish, or our own `chess_uci` binary).
pub struct UciPlayer {
    proc: UciProcess,
    label: String,
    /// Send `Seed` at the start of each game (our own engine only).
    seeded: bool,
}

impl UciPlayer {
    pub fn new(proc: UciProcess, label: String, seeded: bool) -> Self {
        UciPlayer { proc, label, seeded }
    }
}

impl Player for UciPlayer {
    fn label(&self) -> String {
        self.label.clone()
    }

    fn new_game(&mut self, seed: u64) -> Result<(), String> {
        if self.seeded {
            self.proc.set_option("Seed", &seed.max(1).min(i64::MAX as u64).to_string())?;
        }
        self.proc.new_game()
    }

    fn choose(&mut self, start_fen: &str, moves: &[String], _board: &BoardState, limits: &GoLimits) -> Result<MoveReport, String> {
        let r = self.proc.go(start_fen, moves, limits)?;
        Ok(MoveReport {
            mv: r.best_move,
            depth: r.info.depth,
            nodes: r.info.nodes,
            score_cp: r.info.score.map(|s| s.to_cp(10_000)),
            elapsed_ms: r.elapsed.as_secs_f64() * 1000.0,
        })
    }
}

/// A full-strength Stockfish searching to a fixed depth.
pub struct StockfishJudge {
    proc: UciProcess,
    depth: u32,
}

impl StockfishJudge {
    pub fn new(path: &str, hash_mb: usize, depth: u32) -> Result<Self, String> {
        let mut proc = UciProcess::spawn(path, &[], Duration::from_secs(10))?;
        proc.set_option("Threads", "1")?;
        proc.set_option("Hash", &hash_mb.to_string())?;
        if proc.option("UCI_LimitStrength").is_some() {
            proc.set_option("UCI_LimitStrength", "false")?;
        }
        Ok(StockfishJudge { proc, depth })
    }
}

impl Judge for StockfishJudge {
    fn eval(&mut self, start_fen: &str, moves: &[String]) -> Result<i32, String> {
        let limits = GoLimits { depth: Some(self.depth), ..Default::default() };
        let r = self.proc.go(start_fen, moves, &limits)?;
        r.info.score.map(|s| s.to_cp(MATE_CP)).ok_or_else(|| "judge returned no score".to_string())
    }

    fn new_game(&mut self) -> Result<(), String> {
        self.proc.new_game()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Outcome {
    CandidateWin,
    Draw,
    CandidateLoss,
}

/// Statistics of one candidate move.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MoveStat {
    pub ply: u32,
    pub mv: String,
    pub elapsed_ms: f64,
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
    /// Centipawns lost against the judge's best move (None when no judge ran).
    pub cpl: Option<i32>,
}

/// A finished game.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GameRecord {
    pub index: u32,
    pub opening: String,
    pub candidate_white: bool,
    pub outcome: Outcome,
    pub termination: String,
    pub plies: u32,
    pub moves: Vec<String>,
    pub candidate_moves: Vec<MoveStat>,
}

pub struct GameParams<'a> {
    pub index: u32,
    pub opening: &'a [String],
    pub candidate_white: bool,
    pub seed: u64,
    pub candidate_limits: GoLimits,
    pub reference_limits: GoLimits,
    pub max_plies: u32,
}

/// Plays one game. `Err` means the harness failed (reference crashed, timed out or cheated).
pub fn play_game(
    p: &GameParams,
    candidate: &mut dyn Player,
    reference: &mut dyn Player,
    mut judge: Option<&mut dyn Judge>,
) -> Result<GameRecord, String> {
    candidate.new_game(p.seed)?;
    reference.new_game(p.seed)?;
    if let Some(j) = judge.as_mut() {
        j.new_game()?;
    }

    let mut board = BoardState::from_fen(START_FEN)?;
    let mut moves: Vec<String> = Vec::new();
    for m in p.opening {
        board.make_move_uci(m).map_err(|e| format!("opening move {m} rejected: {e}"))?;
        moves.push(m.clone());
    }

    let mut candidate_moves = Vec::new();
    let (outcome, termination) = loop {
        let legal = MoveGenerator::generate_legal_moves(&board);
        let candidate_to_move = (board.side_to_move == Color::White) == p.candidate_white;
        if legal.is_empty() {
            if board.is_in_check(board.side_to_move) {
                let o = if candidate_to_move { Outcome::CandidateLoss } else { Outcome::CandidateWin };
                break (o, "checkmate");
            }
            break (Outcome::Draw, "stalemate");
        }
        if board.is_repetition() {
            break (Outcome::Draw, "repetition");
        }
        if board.halfmove_clock >= 100 {
            break (Outcome::Draw, "fifty_move_rule");
        }
        if board.is_insufficient_material() {
            break (Outcome::Draw, "insufficient_material");
        }
        if moves.len() as u32 >= p.max_plies {
            break (Outcome::Draw, "max_plies");
        }

        let (player, limits): (&mut dyn Player, &GoLimits) = if candidate_to_move {
            (&mut *candidate, &p.candidate_limits)
        } else {
            (&mut *reference, &p.reference_limits)
        };
        let report = player
            .choose(START_FEN, &moves, &board, limits)
            .map_err(|e| format!("{} failed in game {} at ply {}: {e}", player.label(), p.index, moves.len() + 1))?;

        let before_cp = match (candidate_to_move, judge.as_mut()) {
            (true, Some(j)) => Some(j.eval(START_FEN, &moves)?),
            _ => None,
        };

        let mut next = board.clone();
        if next.make_move_uci(&report.mv).is_err() {
            if candidate_to_move {
                break (Outcome::CandidateLoss, "candidate_illegal_move");
            }
            return Err(format!("reference {} played illegal move {} in game {}", player.label(), report.mv, p.index));
        }
        moves.push(report.mv.clone());

        if candidate_to_move {
            let cpl = match (before_cp, judge.as_mut()) {
                (Some(before), Some(j)) => {
                    let after = if MoveGenerator::generate_legal_moves(&next).is_empty() {
                        if next.is_in_check(next.side_to_move) { MATE_CP } else { 0 }
                    } else {
                        -j.eval(START_FEN, &moves)?
                    };
                    Some((before - after).max(0))
                }
                _ => None,
            };
            candidate_moves.push(MoveStat {
                ply: moves.len() as u32,
                mv: report.mv.clone(),
                elapsed_ms: report.elapsed_ms,
                depth: report.depth,
                nodes: report.nodes,
                cpl,
            });
        }
        board = next;
    };

    Ok(GameRecord {
        index: p.index,
        opening: p.opening.join(" "),
        candidate_white: p.candidate_white,
        outcome,
        termination: termination.to_string(),
        plies: moves.len() as u32,
        moves,
        candidate_moves,
    })
}

/// Aggregates over a set of finished games.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Aggregates {
    pub record: Record,
    pub judged_moves: u32,
    pub avg_cpl: Option<f64>,
    pub blunder_rate: Option<f64>,
    pub mistake_rate: Option<f64>,
    pub avg_move_ms: f64,
    pub avg_depth: Option<f64>,
    pub avg_nodes: Option<f64>,
    pub terminations: std::collections::BTreeMap<String, u32>,
}

pub fn aggregate(games: &[GameRecord]) -> Aggregates {
    let mut a = Aggregates::default();
    let (mut cpl_sum, mut blunders, mut mistakes) = (0i64, 0u32, 0u32);
    let (mut ms_sum, mut moves) = (0.0f64, 0u32);
    let (mut depth_sum, mut depth_n, mut nodes_sum, mut nodes_n) = (0u64, 0u32, 0u64, 0u32);
    for g in games {
        match g.outcome {
            Outcome::CandidateWin => a.record.wins += 1,
            Outcome::Draw => a.record.draws += 1,
            Outcome::CandidateLoss => a.record.losses += 1,
        }
        *a.terminations.entry(g.termination.clone()).or_insert(0) += 1;
        for m in &g.candidate_moves {
            ms_sum += m.elapsed_ms;
            moves += 1;
            if let Some(d) = m.depth {
                depth_sum += d as u64;
                depth_n += 1;
            }
            if let Some(n) = m.nodes {
                nodes_sum += n;
                nodes_n += 1;
            }
            if let Some(cpl) = m.cpl {
                a.judged_moves += 1;
                cpl_sum += cpl as i64;
                if cpl >= BLUNDER_CP {
                    blunders += 1;
                } else if cpl >= MISTAKE_CP {
                    mistakes += 1;
                }
            }
        }
    }
    if moves > 0 {
        a.avg_move_ms = ms_sum / moves as f64;
    }
    if depth_n > 0 {
        a.avg_depth = Some(depth_sum as f64 / depth_n as f64);
    }
    if nodes_n > 0 {
        a.avg_nodes = Some(nodes_sum as f64 / nodes_n as f64);
    }
    if a.judged_moves > 0 {
        let j = a.judged_moves as f64;
        a.avg_cpl = Some(cpl_sum as f64 / j);
        a.blunder_rate = Some(blunders as f64 / j);
        a.mistake_rate = Some(mistakes as f64 / j);
    }
    a
}

/// The reference opponent: Stockfish through UCI.
#[derive(Clone, Debug)]
pub struct ReferenceConfig {
    pub path: String,
    pub hash_mb: usize,
    /// `UCI_LimitStrength` + `UCI_Elo`.
    pub elo: Option<u32>,
    /// `Skill Level` (0-20).
    pub skill_level: Option<u32>,
    pub depth: Option<u32>,
    pub nodes: Option<u64>,
}

/// Who plays on our side.
#[derive(Clone, Debug)]
pub enum CandidateKind {
    InProcess(DifficultyProfile),
    /// Our `chess_uci` binary, with the `setoption` pairs to apply.
    Uci { path: String, options: Vec<(String, String)>, label: String },
}

#[derive(Clone, Debug)]
pub struct MatchConfig {
    pub games: u32,
    pub seed: u64,
    pub workers: usize,
    pub movetime_ms: u64,
    pub max_plies: u32,
    pub judge_depth: Option<u32>,
    pub hash_mb: usize,
}

/// Progress after each finished game.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
    pub record: Record,
}

fn game_seed(seed: u64, index: u32) -> u64 {
    let s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(index as u64 + 1);
    (s ^ (s >> 29)).max(1)
}

/// Starts a reference Stockfish with the configured strength options (all verified against the
/// options the installed version advertises).
pub fn start_reference(cfg: &ReferenceConfig) -> Result<UciPlayer, String> {
    let mut proc = UciProcess::spawn(&cfg.path, &[], Duration::from_secs(10))?;
    proc.set_option("Threads", "1")?;
    proc.set_option("Hash", &cfg.hash_mb.to_string())?;
    let mut label = proc.id_name.clone();
    if let Some(elo) = cfg.elo {
        proc.set_option("UCI_LimitStrength", "true")?;
        proc.set_option("UCI_Elo", &elo.to_string())?;
        label.push_str(&format!(" UCI_Elo {elo}"));
    }
    if let Some(skill) = cfg.skill_level {
        proc.set_option("Skill Level", &skill.to_string())?;
        label.push_str(&format!(" Skill {skill}"));
    }
    Ok(UciPlayer::new(proc, label, false))
}

fn start_candidate(kind: &CandidateKind, hash_mb: usize) -> Result<Box<dyn Player>, String> {
    match kind {
        CandidateKind::InProcess(profile) => Ok(Box::new(InProcessPlayer::new(profile.clone(), hash_mb))),
        CandidateKind::Uci { path, options, label } => {
            let mut proc = UciProcess::spawn(path, &[], Duration::from_secs(10))?;
            proc.set_option("Hash", &hash_mb.to_string())?;
            proc.set_option("Threads", "1")?;
            for (name, value) in options {
                proc.set_option(name, value)?;
            }
            let seeded = proc_has_seed(&proc);
            Ok(Box::new(UciPlayer::new(proc, label.clone(), seeded)))
        }
    }
}

fn proc_has_seed(proc: &UciProcess) -> bool {
    proc.option("Seed").is_some()
}

/// Plays `cfg.games` games of `candidate` against `reference`, in colour pairs, on `cfg.workers`
/// threads (each with its own engine processes). Games are returned in index order.
pub fn run_match(
    cfg: &MatchConfig,
    candidate: &CandidateKind,
    reference: &ReferenceConfig,
    judge_path: Option<&str>,
    progress: &(dyn Fn(&Progress) + Sync),
) -> Result<Vec<GameRecord>, String> {
    let pairs = ((cfg.games + 1) / 2) as usize;
    let openings = openings::select(cfg.seed, pairs);
    let next = AtomicU32::new(0);
    let finished: Mutex<Vec<GameRecord>> = Mutex::new(Vec::new());
    let failure: Mutex<Option<String>> = Mutex::new(None);

    let candidate_limits = GoLimits { movetime_ms: Some(cfg.movetime_ms), ..Default::default() };
    let reference_limits = if reference.depth.is_some() || reference.nodes.is_some() {
        GoLimits { movetime_ms: None, depth: reference.depth, nodes: reference.nodes }
    } else {
        GoLimits { movetime_ms: Some(cfg.movetime_ms), ..Default::default() }
    };

    std::thread::scope(|scope| {
        for _ in 0..cfg.workers.max(1) {
            scope.spawn(|| {
                let setup = || -> Result<_, String> {
                    let cand = start_candidate(candidate, cfg.hash_mb)?;
                    let refp = start_reference(reference)?;
                    let judge = match (judge_path, cfg.judge_depth) {
                        (Some(path), Some(depth)) => Some(StockfishJudge::new(path, cfg.hash_mb, depth)?),
                        _ => None,
                    };
                    Ok((cand, refp, judge))
                };
                let (mut cand, mut refp, mut judge) = match setup() {
                    Ok(v) => v,
                    Err(e) => {
                        failure.lock().unwrap().get_or_insert(e);
                        return;
                    }
                };
                loop {
                    if failure.lock().unwrap().is_some() {
                        return;
                    }
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    if index >= cfg.games {
                        return;
                    }
                    let params = GameParams {
                        index,
                        opening: &openings[(index / 2) as usize],
                        candidate_white: index % 2 == 0,
                        seed: game_seed(cfg.seed, index),
                        candidate_limits,
                        reference_limits,
                        max_plies: cfg.max_plies,
                    };
                    let judge_ref: Option<&mut dyn Judge> = judge.as_mut().map(|j| j as &mut dyn Judge);
                    match play_game(&params, cand.as_mut(), &mut refp, judge_ref) {
                        Ok(game) => {
                            let mut done = finished.lock().unwrap();
                            done.push(game);
                            let record = aggregate(&done).record;
                            progress(&Progress { done: done.len() as u32, total: cfg.games, record });
                        }
                        Err(e) => {
                            failure.lock().unwrap().get_or_insert(e);
                            return;
                        }
                    }
                }
            });
        }
    });

    if let Some(e) = failure.into_inner().unwrap() {
        return Err(e);
    }
    let mut games = finished.into_inner().unwrap();
    games.sort_by_key(|g| g.index);
    Ok(games)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays a fixed list of moves, one per call.
    struct Scripted {
        moves: Vec<&'static str>,
        next: usize,
        name: &'static str,
    }

    impl Scripted {
        fn new(name: &'static str, moves: &[&'static str]) -> Self {
            Scripted { moves: moves.to_vec(), next: 0, name }
        }
    }

    impl Player for Scripted {
        fn label(&self) -> String {
            self.name.to_string()
        }
        fn new_game(&mut self, _seed: u64) -> Result<(), String> {
            self.next = 0;
            Ok(())
        }
        fn choose(&mut self, _s: &str, _m: &[String], _b: &BoardState, _l: &GoLimits) -> Result<MoveReport, String> {
            let mv = self.moves.get(self.next).ok_or("script exhausted")?.to_string();
            self.next += 1;
            Ok(MoveReport { mv, depth: Some(5), nodes: Some(1000), score_cp: Some(0), elapsed_ms: 10.0 })
        }
    }

    struct ScriptedJudge(Vec<i32>, usize);

    impl Judge for ScriptedJudge {
        fn eval(&mut self, _s: &str, _m: &[String]) -> Result<i32, String> {
            let v = self.0[self.1];
            self.1 += 1;
            Ok(v)
        }
        fn new_game(&mut self) -> Result<(), String> {
            self.1 = 0;
            Ok(())
        }
    }

    fn params<'a>(opening: &'a [String], candidate_white: bool, max_plies: u32) -> GameParams<'a> {
        GameParams {
            index: 0,
            opening,
            candidate_white,
            seed: 1,
            candidate_limits: GoLimits::default(),
            reference_limits: GoLimits::default(),
            max_plies,
        }
    }

    #[test]
    fn candidate_delivering_fools_mate_wins_by_checkmate() {
        let mut white = Scripted::new("reference", &["f2f3", "g2g4"]);
        let mut black = Scripted::new("candidate", &["e7e5", "d8h4"]);
        let g = play_game(&params(&[], false, 100), &mut black, &mut white, None).unwrap();
        assert_eq!((g.outcome, g.termination.as_str()), (Outcome::CandidateWin, "checkmate"));
        assert_eq!(g.moves, ["f2f3", "e7e5", "g2g4", "d8h4"]);
        assert_eq!(g.candidate_moves.len(), 2);
        assert_eq!(g.candidate_moves[1].ply, 4);
    }

    #[test]
    fn candidate_being_mated_loses() {
        let mut white = Scripted::new("candidate", &["f2f3", "g2g4"]);
        let mut black = Scripted::new("reference", &["e7e5", "d8h4"]);
        let g = play_game(&params(&[], true, 100), &mut white, &mut black, None).unwrap();
        assert_eq!((g.outcome, g.termination.as_str()), (Outcome::CandidateLoss, "checkmate"));
    }

    #[test]
    fn opening_moves_are_played_before_the_players_move() {
        let opening: Vec<String> = ["f2f3", "e7e5"].iter().map(|s| s.to_string()).collect();
        let mut white = Scripted::new("candidate", &["g2g4"]);
        let mut black = Scripted::new("reference", &["d8h4"]);
        let g = play_game(&params(&opening, true, 100), &mut white, &mut black, None).unwrap();
        assert_eq!(g.outcome, Outcome::CandidateLoss);
        assert_eq!(g.moves.len(), 4);
        assert_eq!(g.candidate_moves.len(), 1, "opening moves are not candidate moves");
        assert_eq!(g.opening, "f2f3 e7e5");
    }

    #[test]
    fn an_illegal_candidate_move_loses_the_game() {
        let mut white = Scripted::new("candidate", &["e2e5"]);
        let mut black = Scripted::new("reference", &["e7e5"]);
        let g = play_game(&params(&[], true, 100), &mut white, &mut black, None).unwrap();
        assert_eq!((g.outcome, g.termination.as_str()), (Outcome::CandidateLoss, "candidate_illegal_move"));
    }

    #[test]
    fn an_illegal_reference_move_aborts_the_run() {
        let mut white = Scripted::new("candidate", &["e2e4"]);
        let mut black = Scripted::new("reference", &["e7e3"]);
        let err = play_game(&params(&[], true, 100), &mut white, &mut black, None).unwrap_err();
        assert!(err.contains("illegal move"), "{err}");
    }

    #[test]
    fn a_failing_player_aborts_the_run_with_context() {
        let mut white = Scripted::new("candidate", &[]); // script exhausted on the first move
        let mut black = Scripted::new("reference", &["e7e5"]);
        let err = play_game(&params(&[], true, 100), &mut white, &mut black, None).unwrap_err();
        assert!(err.contains("candidate failed in game 0 at ply 1"), "{err}");
    }

    #[test]
    fn reaching_the_ply_limit_is_a_draw() {
        let mut white = Scripted::new("candidate", &["g1f3", "f3g1", "g1f3", "f3g1"]);
        let mut black = Scripted::new("reference", &["g8f6", "f6g8", "g8f6", "f6g8"]);
        let g = play_game(&params(&[], true, 4), &mut white, &mut black, None).unwrap();
        assert_eq!((g.outcome, g.termination.as_str()), (Outcome::Draw, "max_plies"));
        assert_eq!(g.plies, 4);
    }

    #[test]
    fn threefold_repetition_is_detected() {
        let mut white = Scripted::new("candidate", &["g1f3", "f3g1", "g1f3", "f3g1", "g1f3", "f3g1"]);
        let mut black = Scripted::new("reference", &["g8f6", "f6g8", "g8f6", "f6g8", "g8f6", "f6g8"]);
        let g = play_game(&params(&[], true, 100), &mut white, &mut black, None).unwrap();
        assert_eq!((g.outcome, g.termination.as_str()), (Outcome::Draw, "repetition"));
    }

    #[test]
    fn centipawn_loss_is_measured_against_the_judge() {
        let mut white = Scripted::new("reference", &["f2f3", "g2g4"]);
        let mut black = Scripted::new("candidate", &["e7e5", "d8h4"]);
        // Move 1: before = +200 (black's view), after = -(+300 in white's view) = -300 -> loses 500.
        // Move 2 mates: before = +500, after = +1000 (mate) -> loses nothing.
        let mut judge = ScriptedJudge(vec![200, 300, 500], 0);
        let g = play_game(&params(&[], false, 100), &mut black, &mut white, Some(&mut judge)).unwrap();
        let cpls: Vec<_> = g.candidate_moves.iter().map(|m| m.cpl).collect();
        assert_eq!(cpls, [Some(500), Some(0)]);
    }

    fn game(outcome: Outcome, term: &str, cpls: &[Option<i32>]) -> GameRecord {
        GameRecord {
            index: 0,
            opening: String::new(),
            candidate_white: true,
            outcome,
            termination: term.to_string(),
            plies: 0,
            moves: vec![],
            candidate_moves: cpls
                .iter()
                .map(|&cpl| MoveStat { ply: 1, mv: "e2e4".into(), elapsed_ms: 20.0, depth: Some(4), nodes: Some(1000), cpl })
                .collect(),
        }
    }

    #[test]
    fn aggregates_count_results_and_classify_moves() {
        let games = vec![
            game(Outcome::CandidateWin, "checkmate", &[Some(0), Some(50), Some(100)]),
            game(Outcome::CandidateLoss, "checkmate", &[Some(299), Some(300), Some(900)]),
            game(Outcome::Draw, "repetition", &[Some(10)]),
        ];
        let a = aggregate(&games);
        assert_eq!((a.record.wins, a.record.draws, a.record.losses), (1, 1, 1));
        assert_eq!(a.terminations["checkmate"], 2);
        assert_eq!(a.terminations["repetition"], 1);
        assert_eq!(a.judged_moves, 7);
        assert_eq!(a.avg_cpl, Some((0 + 50 + 100 + 299 + 300 + 900 + 10) as f64 / 7.0));
        // Mistakes (100..299): 100 and 299. Blunders (>= 300): 300 and 900.
        assert_eq!(a.mistake_rate, Some(2.0 / 7.0));
        assert_eq!(a.blunder_rate, Some(2.0 / 7.0));
        assert_eq!((a.avg_move_ms, a.avg_depth, a.avg_nodes), (20.0, Some(4.0), Some(1000.0)));
    }

    #[test]
    fn aggregates_without_a_judge_report_no_loss_figures() {
        let a = aggregate(&[game(Outcome::Draw, "max_plies", &[None, None])]);
        assert_eq!((a.judged_moves, a.avg_cpl, a.blunder_rate, a.mistake_rate), (0, None, None, None));
        assert_eq!(aggregate(&[]), Aggregates::default());
    }

    #[test]
    fn game_seeds_differ_per_game_and_are_never_zero() {
        let seeds: std::collections::HashSet<u64> = (0..200).map(|i| game_seed(5, i)).collect();
        assert_eq!(seeds.len(), 200);
        assert!(seeds.iter().all(|&s| s != 0));
        assert_eq!(game_seed(5, 3), game_seed(5, 3));
        assert_ne!(game_seed(5, 3), game_seed(6, 3));
    }
}
