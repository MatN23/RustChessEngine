use crate::adaptive::{self, AdaptiveConfig, OpponentModel, Plan};
use crate::board::BoardState;
use crate::difficulty::{catalog, CalibrationTable, DifficultyProfile, MAX_ELO, MIN_ELO};
use crate::move_picker::choose_move_detailed;
use crate::ponder::Pondering;
use crate::search::{SearchEngine, MATE_SCORE};
use rand::rngs::StdRng;
use rand::SeedableRng;
use crate::movegen::{Move, MoveGenerator};
use std::io::{self, BufRead};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Shared between the UCI loop and the search thread: tells a search that has already
/// finished (`go infinite` / `go ponder`) when it may finally print `bestmove`.
struct Release {
    released: Mutex<bool>,
    cv: Condvar,
}

impl Release {
    fn new() -> Self {
        Release { released: Mutex::new(false), cv: Condvar::new() }
    }
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.cv.notify_all();
    }
    fn wait(&self) {
        let mut g = self.released.lock().unwrap();
        while !*g {
            g = self.cv.wait(g).unwrap();
        }
    }
}

struct GoState {
    handle: JoinHandle<()>,
    release: Arc<Release>,
    /// Time budget to enforce once `ponderhit` arrives (only set for `go ponder`).
    ponder_budget_ms: Option<u64>,
    pondering: bool,
}

pub struct UCIEngine {
    board: BoardState,
    search_engine: Arc<SearchEngine>,
    debug: bool,
    current: Option<GoState>,
    /// `UCI_LimitStrength`: play at `uci_elo` instead of full strength. Off by default.
    limit_strength: bool,
    /// `UCI_Elo`: target Elo of the reduced-strength opponent. `MAX_ELO` means full strength.
    uci_elo: u32,
    /// `Seed`: 0 picks a fresh random seed; any other value makes move selection reproducible.
    seed: u64,
    /// Saved calibration results (`CalibrationFile`); empty unless a file was loaded.
    calibration: CalibrationTable,
    /// Path of the loaded calibration file, if any (reported by `difficulties`).
    calibration_path: Option<String>,
    /// Randomness for reduced-strength move selection only. Full-strength search never uses it.
    rng: Arc<Mutex<StdRng>>,
    /// `Ponder`: after a normal full-strength search has answered, keep thinking about the
    /// position that is on the board (opponent to move) with no time limit. Off by default.
    own_ponder: bool,
    /// The running background ponder, if any. It holds an engine clone only while it exists,
    /// so `Arc::get_mut` on `search_engine` keeps working once `finish_search` has cleared it.
    ponder_slot: Arc<Mutex<Option<Pondering>>>,
    /// `Adaptive`: play like the opponent but better (see `adaptive.rs`). Off by default; when on
    /// it replaces `UCI_LimitStrength` for ordinary searches.
    adaptive: bool,
    adaptive_cfg: AdaptiveConfig,
    /// What the engine has learned about the opponent in this game.
    opponent: Arc<Mutex<OpponentModel>>,
    /// Positions and moves of the last `position ... moves` command (only kept in adaptive mode).
    history: Vec<(BoardState, Move)>,
}

/// Fixed positions for the `bench` command (node-count signature of the search).
const BENCH_FENS: [&str; 12] = [
    "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 10",
    "r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 w - - 0 9",
    "rnbq1rk1/pp2ppbp/3p1np1/2pP4/2P5/2N2N2/PP2PPPP/R1BQKB1R w KQ - 0 7",
    "r2q1rk1/1b1nbppp/p2ppn2/1p4B1/3NP3/2N2P2/PPPQ2PP/2KR1B1R w - - 0 12",
    "2rr2k1/pp3ppp/1q2pn2/3p4/3P4/P1N1PQ2/1P3PPP/2RR2K1 w - - 0 20",
    "r4rk1/ppp2ppp/2n1bn2/3qp3/8/2PP1NP1/PP3PBP/R1BQ1RK1 w - - 0 11",
    "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
    "8/8/4k3/3p4/3P1K2/8/8/8 w - - 0 1",
    "6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1",
    "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
    "5rk1/pp3pp1/2p1b2p/q2p4/3P4/P1N1P1P1/1PQ2PBP/6K1 w - - 0 25",
    "r1b2rk1/2q1bppp/p2p1n2/np2p3/3NP3/1BN1BP2/PPPQ2PP/2KR3R w - - 0 14",
];

impl UCIEngine {
    pub fn new() -> Self {
        let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        UCIEngine {
            board: BoardState::default(),
            search_engine: Arc::new(SearchEngine::new(cores.min(4))),
            debug: false,
            current: None,
            limit_strength: false,
            uci_elo: MAX_ELO,
            seed: 0,
            calibration: CalibrationTable::default(),
            calibration_path: None,
            rng: Arc::new(Mutex::new(StdRng::from_entropy())),
            own_ponder: false,
            ponder_slot: Arc::new(Mutex::new(None)),
            adaptive: false,
            adaptive_cfg: AdaptiveConfig::default(),
            opponent: Arc::new(Mutex::new(OpponentModel::new())),
            history: Vec::new(),
        }
    }

    /// The reduced-strength profile in force, or `None` for full strength (the default).
    fn active_profile(&self) -> Option<DifficultyProfile> {
        if !self.limit_strength {
            return None;
        }
        let profile = self.calibration.apply(DifficultyProfile::for_target_elo(self.uci_elo));
        if profile.full_strength {
            None
        } else {
            Some(profile)
        }
    }

    /// Restarts the selection RNG: from `Seed` when one is set, otherwise from fresh entropy.
    fn reseed(&mut self) {
        let rng = if self.seed == 0 { StdRng::from_entropy() } else { StdRng::seed_from_u64(self.seed) };
        *self.rng.lock().unwrap() = rng;
    }

    /// `go` for a reduced-strength profile: scores the root moves, applies the blunder check and
    /// picks a move. `go depth` and `go nodes` can only lower the profile's limits.
    fn go_limited(&mut self, mut profile: DifficultyProfile, depth: u8, node_limit: u64) {
        profile.max_depth = profile.max_depth.min(depth.max(1));
        if node_limit > 0 {
            profile.node_budget = profile.node_budget.min(node_limit);
        }
        let engine = Arc::clone(&self.search_engine);
        let board = self.board.clone();
        let rng = Arc::clone(&self.rng);
        let handle = thread::spawn(move || {
            let chosen = {
                let mut rng = rng.lock().unwrap();
                choose_move_detailed(&engine, &board, &profile, None, &mut *rng)
            };
            match chosen {
                Some(c) => {
                    if c.depth > 0 {
                        let pv = c.mv.to_uci();
                        if c.best_score.abs() > MATE_SCORE - 100 {
                            let mate_in = (MATE_SCORE - c.best_score.abs() + 1) / 2;
                            let mate_in = if c.best_score > 0 { mate_in } else { -mate_in };
                            println!("info depth {} score mate {} nodes {} pv {}", c.depth, mate_in, c.nodes, pv);
                        } else {
                            println!("info depth {} score cp {} nodes {} pv {}", c.depth, c.best_score, c.nodes, pv);
                        }
                    }
                    println!(
                        "info string difficulty {} target {} pick {:?} rank {} loss {}",
                        profile.label.replace(' ', "_"), profile.target_elo, c.pick.kind, c.pick.rank, c.pick.loss_cp
                    );
                    println!("bestmove {}", c.mv.to_uci());
                }
                None => println!("bestmove 0000"),
            }
        });
        self.current = Some(GoState {
            handle,
            release: Arc::new(Release::new()),
            ponder_budget_ms: None,
            pondering: false,
        });
    }

    /// `go` in adaptive mode: learn from the opponent's last moves, pick a strength for this move
    /// and play it. A full-strength plan runs the ordinary search with the normal time budget.
    fn go_adaptive(&mut self, depth: u8, node_limit: u64, time_ms: Option<u64>) {
        let engine = Arc::clone(&self.search_engine);
        let board = self.board.clone();
        let rng = Arc::clone(&self.rng);
        let model = Arc::clone(&self.opponent);
        let cfg = self.adaptive_cfg;
        let history = std::mem::take(&mut self.history);
        let handle = thread::spawn(move || {
            let (plan, note) = {
                let mut m = model.lock().unwrap();
                m.sync(&engine, &board, &history);
                (adaptive::plan(&m, &cfg), adaptive::describe(&m, &cfg))
            };
            println!("info string {}", note);
            let (mv, after) = match plan {
                Plan::Full => {
                    engine.set_node_limit(node_limit);
                    let result = engine.search(board.clone(), depth, time_ms);
                    (result.best_move, None)
                }
                Plan::Limited(mut profile) => {
                    profile.max_depth = profile.max_depth.min(depth.max(1));
                    if node_limit > 0 {
                        profile.node_budget = profile.node_budget.min(node_limit);
                    }
                    let chosen = {
                        let m = model.lock().unwrap();
                        let mut rng = rng.lock().unwrap();
                        adaptive::choose_limited(&engine, &board, &profile, &m, &cfg, &mut *rng)
                    };
                    if let Some(c) = &chosen {
                        if c.depth > 0 {
                            println!("info depth {} score cp {} nodes {} pv {}", c.depth, c.best_score, c.nodes, c.mv.to_uci());
                        }
                    }
                    (chosen.map(|c| c.mv), Some(profile))
                }
            };
            let _ = after;
            match mv {
                Some(best) => {
                    let mut next = board.clone();
                    next.make_move(&best);
                    model.lock().unwrap().set_after_own(next);
                    println!("bestmove {}", best.to_uci());
                }
                None => println!("bestmove 0000"),
            }
        });
        self.current = Some(GoState {
            handle,
            release: Arc::new(Release::new()),
            ponder_budget_ms: None,
            pondering: false,
        });
    }

    /// Stop any running search and wait for its `bestmove` to be printed.
    fn finish_search(&mut self) {
        if let Some(g) = self.current.take() {
            // `search()` clears the stop flag when it starts, so a single `stop()` can be lost
            // if it lands just before a freshly spawned search thread gets there. Keep
            // signalling until the thread is really gone.
            while !g.handle.is_finished() {
                self.search_engine.stop();
                g.release.release();
                thread::sleep(Duration::from_millis(1));
            }
            let _ = g.handle.join();
        }
        // The search thread has finished, so it can no longer start a ponder: stop the one it
        // may have started. Its result is never printed.
        if let Some(mut p) = self.ponder_slot.lock().unwrap().take() {
            p.stop();
        }
    }

    /// Fixed-depth, single-thread benchmark: prints a deterministic node signature.
    /// Usage: bench [depth]  (default 11)
    fn bench_cmd(&mut self, args: &[&str]) {
        self.finish_search();
        let depth: u8 = args.first().and_then(|v| v.parse().ok()).unwrap_or(11);
        let prev_threads = self.search_engine.threads();
        if let Some(e) = Arc::get_mut(&mut self.search_engine) {
            e.set_threads(1);
        }
        let start = std::time::Instant::now();
        let mut total = 0u64;
        for fen in BENCH_FENS.iter() {
            let board = match BoardState::from_fen(fen) {
                Ok(b) => b,
                Err(_) => continue,
            };
            self.search_engine.new_game();
            let r = self.search_engine.search(board, depth, None);
            total += r.nodes;
            println!("bench {} nodes {}", fen, r.nodes);
        }
        let ms = start.elapsed().as_millis().max(1);
        println!("Nodes searched: {}", total);
        println!("Nodes/second: {}", (total as u128 * 1000 / ms) as u64);
        if let Some(e) = Arc::get_mut(&mut self.search_engine) {
            e.set_threads(prev_threads);
        }
    }

    /// Print per-root-move node counts for the current position.
    /// Usage: perft <depth>
    fn perft_cmd(&self, args: &[&str]) {
        let depth = match args.first().and_then(|value| value.parse::<u32>().ok()) {
            Some(depth) if depth <= 12 => depth,
            _ => {
                println!("info string Usage: perft <depth 0..=12>");
                return;
            }
        };

        if depth == 0 {
            println!("Nodes searched: 1");
            return;
        }

        let mut total = 0u64;
        for mv in MoveGenerator::generate_legal_moves(&self.board) {
            let mut child = self.board.clone();
            child.make_move(&mv);
            let nodes = Self::perft_nodes(&child, depth - 1);
            println!("{}: {}", mv.to_uci(), nodes);
            total = total.saturating_add(nodes);
        }
        println!("Nodes searched: {}", total);
    }

    fn perft_nodes(board: &BoardState, depth: u32) -> u64 {
        if depth == 0 {
            return 1;
        }

        let moves = MoveGenerator::generate_legal_moves(board);
        if depth == 1 {
            return moves.len() as u64;
        }

        moves.into_iter().fold(0u64, |total, mv| {
            let mut child = board.clone();
            child.make_move(&mv);
            total.saturating_add(Self::perft_nodes(&child, depth - 1))
        })
    }

    pub fn run(&mut self) {
        let stdin = io::stdin();
        let reader = stdin.lock();

        for line in reader.lines() {
            if let Ok(command) = line {
                let command = command.trim();
                if !command.is_empty() {
                    if !self.handle_command(command) {
                        break;
                    }
                }
            }
        }
        // stdin closed or `quit`: never leave a search thread running.
        self.finish_search();
    }

    fn handle_command(&mut self, command: &str) -> bool {
        let parts: Vec<&str> = command.split_whitespace().collect();
        if parts.is_empty() {
            return true;
        }

        match parts[0] {
            "uci" => self.uci(),
            "isready" => self.isready(),
            "ucinewgame" => {
                self.finish_search();
                self.ucinewgame()
            }
            "position" => {
                self.finish_search();
                self.position(&parts[1..])
            }
            "go" => self.go(&parts[1..]),
            "stop" => self.stop(),
            "ponderhit" => self.ponderhit(),
            "bench" => self.bench_cmd(&parts[1..]),
            "difficulties" => self.difficulties_cmd(),
            "quit" => {
                self.finish_search();
                return false;
            }
            "debug" => {
                if parts.len() > 1 {
                    self.debug = parts[1] == "on";
                }
            }
            "setoption" => {
                self.finish_search();
                self.setoption(&parts[1..])
            }
            "d" => self.display(),
            "perft" => self.perft_cmd(&parts[1..]),
            "evalterms" => crate::eval::Evaluator::debug_terms(&self.board),
            "eval" => println!("info string static eval {} (side to move, cp)", crate::eval::Evaluator::evaluate(&self.board)),
            "evalrow" => println!("{}", crate::eval::Evaluator::row(&self.board)),
            _ => {
                if self.debug {
                    println!("info string Unknown command: {}", command);
                }
            }
        }

        true
    }

    /// `difficulties`: one line, `difficulties <json>`, listing every level with its calibration
    /// status. Front ends use it so the level table lives in one place only.
    fn difficulties_cmd(&self) {
        let mut value = serde_json::to_value(catalog(&self.calibration)).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = value.as_object_mut() {
            obj.insert("calibration_file".to_string(), serde_json::json!(self.calibration_path));
        }
        println!("difficulties {}", value);
    }

    fn uci(&self) {
        println!("id name RustChessEngine v6.0");
        println!("id author Enhanced Rust Team");
        println!("option name Hash type spin default 512 min 16 max 32768");
        println!("option name Threads type spin default {} min 1 max 256", self.search_engine.threads());
        println!("option name ClearHash type button");
        println!("option name MultiPV type spin default 1 min 1 max 5");
        println!("option name Contempt type spin default 20 min -100 max 100");
        println!("option name Ponder type check default false");
        println!("option name BrilliancyBias type spin default 30 min 0 max 50");
        println!("option name BrilliancyMaxScore type spin default 300 min 0 max 600");
        println!("option name EvalFeatures type spin default 15 min 0 max 15");
        println!("option name FullBudget type check default false");
        println!("option name UseNNUE type check default false");
        println!("option name EvalFile type string default <empty>");
        println!("option name Adaptive type check default false");
        println!("option name AdaptiveMargin type spin default {} min 0 max 1000", adaptive::DEFAULT_MARGIN);
        println!("option name AdaptiveStyle type spin default {} min 0 max {}", adaptive::DEFAULT_STYLE_BIAS, adaptive::STYLE_WINDOW_CP);
        println!("option name UCI_LimitStrength type check default false");
        println!("option name UCI_Elo type spin default {} min {} max {}", MAX_ELO, MIN_ELO, MAX_ELO);
        println!("option name Seed type spin default 0 min 0 max 9223372036854775807");
        println!("option name CalibrationFile type string default <empty>");
        println!("uciok");
    }

    fn isready(&self) {
        println!("readyok");
    }

    fn ucinewgame(&mut self) {
        self.search_engine.new_game();
        self.board = BoardState::default();
        self.opponent.lock().unwrap().reset();
        self.history.clear();
        if self.seed != 0 {
            self.reseed(); // a seeded game replays the same selection sequence
        }
        if self.debug {
            println!("info string New game started");
        }
    }

    fn position(&mut self, args: &[&str]) {
        if args.is_empty() {
            return;
        }

        let mut move_idx = 1;

        if args[0] == "startpos" {
            self.board = BoardState::default();
        } else if args[0] == "fen" {
            let mut fen_parts = Vec::new();
            while move_idx < args.len() && args[move_idx] != "moves" {
                fen_parts.push(args[move_idx]);
                move_idx += 1;
            }
            
            let fen = fen_parts.join(" ");
            match BoardState::from_fen(&fen) {
                Ok(board) => self.board = board,
                Err(e) => {
                    if self.debug {
                        println!("info string Invalid FEN: {}", e);
                    }
                    return;
                }
            }
        } else {
            return;
        }

        // Apply moves
        self.history.clear();
        if move_idx < args.len() && args[move_idx] == "moves" {
            for move_str in &args[move_idx + 1..] {
                if let Some(mv) = self.parse_uci_move(move_str) {
                    if self.adaptive {
                        self.history.push((self.board.clone(), mv));
                    }
                    self.board.make_move(&mv);
                } else if self.debug {
                    println!("info string Invalid move: {}", move_str);
                }
            }
        }

        if self.board.is_repetition() && self.debug {
            println!("info string Position is a repetition");
        }
    }

    fn go(&mut self, args: &[&str]) {
        let mut depth = 64;
        let mut time_ms = None;
        let mut wtime = None;
        let mut btime = None;
        let mut winc = 0;
        let mut binc = 0;
        let mut movestogo = 40;
        let mut infinite = false;
        let mut ponder = false;
        let mut node_limit: u64 = 0;

        self.finish_search();

        let mut i = 0;
        while i < args.len() {
            match args[i] {
                "depth" => {
                    if i + 1 < args.len() {
                        depth = args[i + 1].parse().unwrap_or(64);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "movetime" => {
                    if i + 1 < args.len() {
                        time_ms = Some(args[i + 1].parse().unwrap_or(1000));
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "wtime" => {
                    if i + 1 < args.len() {
                        wtime = Some(args[i + 1].parse().unwrap_or(60000));
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "btime" => {
                    if i + 1 < args.len() {
                        btime = Some(args[i + 1].parse().unwrap_or(60000));
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "winc" => {
                    if i + 1 < args.len() {
                        winc = args[i + 1].parse().unwrap_or(0);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "binc" => {
                    if i + 1 < args.len() {
                        binc = args[i + 1].parse().unwrap_or(0);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "movestogo" => {
                    if i + 1 < args.len() {
                        movestogo = args[i + 1].parse().unwrap_or(40);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "infinite" => {
                    depth = 100;
                    time_ms = None;
                    infinite = true;
                    i += 1;
                }
                "ponder" => {
                    ponder = true;
                    i += 1;
                }
                "nodes" => {
                    if i + 1 < args.len() {
                        node_limit = args[i + 1].parse().unwrap_or(0);
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                _ => i += 1,
            }
        }

        // Enhanced time management
        if time_ms.is_none() {
            if let (Some(wt), Some(bt)) = (wtime, btime) {
                let my_time: u64 = if self.board.side_to_move == crate::board::Color::White {
                    wt as u64
                } else {
                    bt as u64
                };
                let my_inc = if self.board.side_to_move == crate::board::Color::White {
                    winc
                } else {
                    binc
                };

                // Sophisticated time allocation with deep-thinking support
                let base_fraction = if movestogo > 0 {
                    1.0 / (movestogo + 5) as f64
                } else {
                    let moves_remaining = (50 - self.board.fullmove_number).max(20);
                    1.0 / moves_remaining as f64
                };

                let mut allocated = (my_time as f64 * base_fraction + my_inc as f64 * 0.85) as u64;

                // Abundance factor: when we have lots of time, think much deeper.
                // This scales logarithmically so e.g. 10min pool => ~2.5x, 30min => ~3.2x, 60min => ~3.7x
                if my_time > 30_000 {
                    let abundance = (my_time as f64 / 30_000.0).ln() * 0.8 + 1.0;
                    allocated = (allocated as f64 * abundance) as u64;
                }

                // Game phase adjustments
                let move_num = self.board.fullmove_number;
                if move_num < 8 {
                    // Opening: spend less time (book moves, known theory)
                    allocated = (allocated as f64 * 0.6) as u64;
                } else if move_num >= 12 && move_num <= 35 {
                    // Critical midgame: spend more time for complex tactical positions
                    allocated = (allocated as f64 * 1.5) as u64;
                } else if move_num > 40 {
                    // Late game: moderate increase for endgame precision
                    allocated = (allocated as f64 * 1.3) as u64;
                }

                // Critical position bonus
                if self.board.is_in_check(self.board.side_to_move) {
                    allocated = (allocated as f64 * 1.5) as u64;
                }

                // Safety margin: never use more than 80% of remaining time
                let safety_margin = (my_time / 5).max(1000);
                allocated = allocated.min(my_time.saturating_sub(safety_margin));

                // Minimum time floor (never think less than 200ms)
                allocated = allocated.max(200);

                time_ms = Some(allocated);

                if self.debug {
                    println!("info string Allocated {}ms for this move", allocated);
                }
            }
        }

        // Check for draw
        if self.board.is_draw() && self.debug {
            println!("info string Position is drawn");
        }

        // While pondering the clock is not running: search without a deadline and remember
        // the budget so `ponderhit` can start the timer.
        let ponder_budget_ms = if ponder { time_ms } else { None };
        if ponder {
            time_ms = None;
            depth = 100;
        }
        let hold = infinite || ponder;

        // Reduced strength applies to ordinary searches only; `go infinite` / `go ponder` stay full
        // strength (analysis). With the default settings `active_profile()` is `None` and the
        // code below is the unmodified full-strength path.
        if !hold && self.adaptive {
            self.go_adaptive(depth, node_limit, time_ms);
            return;
        }
        if !hold {
            if let Some(profile) = self.active_profile() {
                self.go_limited(profile, depth, node_limit);
                return;
            }
        }

        self.search_engine.set_node_limit(node_limit);
        let engine = Arc::clone(&self.search_engine);
        let release = Arc::new(Release::new());
        let release_thread = Arc::clone(&release);
        let board = self.board.clone();
        // Ponder on our own position after answering; never after `go infinite` / `go ponder`.
        let own_ponder = self.own_ponder && !hold;
        let ponder_slot = Arc::clone(&self.ponder_slot);

        let handle = thread::spawn(move || {
            let result = engine.search(board.clone(), depth, time_ms);
            // `go infinite` / `go ponder` must not answer until told to.
            if hold {
                release_thread.wait();
            }
            match result.best_move {
                Some(best) => {
                    // No predicted opponent reply is offered: the engine does not guess it.
                    println!("bestmove {}", best.to_uci());
                    if own_ponder {
                        let mut after = board.clone();
                        after.make_move(&best);
                        let mut p = Pondering::new(Arc::clone(&engine));
                        p.start(after);
                        *ponder_slot.lock().unwrap() = Some(p);
                    }
                }
                None => println!("bestmove 0000"),
            }
        });

        self.current = Some(GoState { handle, release, ponder_budget_ms, pondering: ponder });
    }

    fn stop(&mut self) {
        // Stop the running search, let it print its bestmove, and wait for that.
        self.finish_search();
    }

    /// The opponent played the predicted move: the pondering search becomes a normal timed
    /// search. It keeps running; a timer thread stops it when the allocated time is used.
    fn ponderhit(&mut self) {
        let engine = Arc::clone(&self.search_engine);
        if let Some(g) = self.current.as_mut() {
            if g.pondering {
                g.pondering = false;
                g.release.release();
                if let Some(ms) = g.ponder_budget_ms {
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(ms));
                        engine.stop();
                    });
                }
            }
        }
    }

    fn setoption(&mut self, args: &[&str]) {
        if args.len() < 4 || args[0] != "name" {
            return;
        }

        let mut name_parts = Vec::new();
        let mut value_idx = 1;
        
        while value_idx < args.len() && args[value_idx] != "value" {
            name_parts.push(args[value_idx]);
            value_idx += 1;
        }

        let name = name_parts.join(" ").to_lowercase();

        // Button option
        if value_idx >= args.len() {
            if name == "clearhash" {
                self.search_engine.clear_tt();
                if self.debug {
                    println!("info string Hash table cleared");
                }
            }
            return;
        }

        if value_idx + 1 >= args.len() {
            return;
        }

        let value = args[value_idx + 1];

        match name.as_str() {
            "evalfile" => match crate::nnue::load_file(value) {
                Ok(()) => println!("info string NNUE loaded from {value}"),
                Err(e) => println!("info string NNUE load failed: {e}"),
            },
            "usennue" => {
                if let Err(e) = crate::nnue::set_enabled(value == "true") {
                    println!("info string UseNNUE: {e}");
                }
            }
            "hash" => {
                if let Ok(size_mb) = value.parse::<usize>() {
                    self.search_engine.set_hash_size(size_mb);
                    if self.debug {
                        println!("info string Hash table set to {} MB", size_mb);
                    }
                }
            }
            "threads" => {
                if let Ok(threads) = value.parse::<usize>() {
                    if let Some(e) = Arc::get_mut(&mut self.search_engine) {
                        e.set_threads(threads);
                    }
                    if self.debug {
                        println!("info string Threads set to {}", threads);
                    }
                }
            }
            "multipv" => {
                if let Ok(count) = value.parse::<usize>() {
                    if let Some(e) = Arc::get_mut(&mut self.search_engine) {
                        e.set_multi_pv(count);
                    }
                    if self.debug {
                        println!("info string MultiPV set to {}", count);
                    }
                }
            }
            "ponder" => {
                self.own_ponder = value.eq_ignore_ascii_case("true");
            }
            "contempt" => {
                if let Ok(contempt) = value.parse::<i32>() {
                    if let Some(e) = Arc::get_mut(&mut self.search_engine) {
                        e.contempt = contempt;
                    }
                    if self.debug {
                        println!("info string Contempt set to {}", contempt);
                    }
                }
            }
            "brilliancybias" => {
                if let Ok(cp) = value.parse::<i32>() {
                    self.search_engine.set_brilliancy_bias(cp);
                }
            }
            "evalfeatures" => {
                if let Ok(mask) = value.parse::<u32>() {
                    crate::eval::Evaluator::set_features(mask);
                }
            }
            "brilliancymaxscore" => {
                if let Ok(cp) = value.parse::<i32>() {
                    self.search_engine.set_brilliancy_max_score(cp);
                }
            }
            "fullbudget" => {
                self.search_engine.set_full_budget(value.eq_ignore_ascii_case("true"));
            }
            "adaptive" => {
                self.adaptive = value.eq_ignore_ascii_case("true");
                self.history.clear();
            }
            "adaptivemargin" => {
                if let Ok(v) = value.parse::<i32>() {
                    self.adaptive_cfg.margin = v.clamp(0, 1000);
                }
            }
            "adaptivestyle" => {
                if let Ok(v) = value.parse::<i32>() {
                    self.adaptive_cfg.style_bias = v.clamp(0, adaptive::STYLE_WINDOW_CP);
                }
            }
            "uci_limitstrength" => {
                self.limit_strength = value.eq_ignore_ascii_case("true");
            }
            "uci_elo" => {
                if let Ok(elo) = value.parse::<u32>() {
                    self.uci_elo = elo.clamp(MIN_ELO, MAX_ELO);
                }
            }
            "seed" => {
                if let Ok(seed) = value.parse::<u64>() {
                    self.seed = seed;
                    self.reseed();
                }
            }
            "calibrationfile" => {
                // The value is a path and may contain spaces.
                let path = args[value_idx + 1..].join(" ");
                if path.is_empty() || path == "<empty>" {
                    self.calibration = CalibrationTable::default();
                    self.calibration_path = None;
                } else {
                    match CalibrationTable::load(std::path::Path::new(&path)) {
                        Ok(table) => {
                            self.calibration = table;
                            self.calibration_path = Some(path);
                        }
                        Err(e) => println!("info string {}", e),
                    }
                }
            }
            _ => {}
        }
    }

    fn display(&self) {
        println!("\n{}", self.board.to_fen());
        println!();
    }

    fn parse_uci_move(&self, uci: &str) -> Option<Move> {
        if uci.len() < 4 {
            return None;
        }

        let from = parse_square(&uci[0..2])?;
        let to = parse_square(&uci[2..4])?;

        let legal_moves = MoveGenerator::generate_legal_moves(&self.board);
        
        for mv in legal_moves {
            if mv.from == from && mv.to == to {
                if uci.len() == 5 {
                    let promo_char = uci.chars().nth(4)?;
                    let promo_piece = mv.promotion_piece()?;
                    
                    let matches = match promo_char {
                        'n' => promo_piece == crate::board::Piece::Knight,
                        'b' => promo_piece == crate::board::Piece::Bishop,
                        'r' => promo_piece == crate::board::Piece::Rook,
                        'q' => promo_piece == crate::board::Piece::Queen,
                        _ => false,
                    };
                    
                    if matches {
                        return Some(mv);
                    }
                } else {
                    return Some(mv);
                }
            }
        }

        None
    }
}

fn parse_square(s: &str) -> Option<u8> {
    if s.len() != 2 {
        return None;
    }
    
    let file = s.chars().nth(0)? as u8;
    let rank = s.chars().nth(1)? as u8;
    
    if file < b'a' || file > b'h' || rank < b'1' || rank > b'8' {
        return None;
    }
    
    Some((rank - b'1') * 8 + (file - b'a'))
}

pub fn main() {
    let mut engine = UCIEngine::new();
    engine.run();
}