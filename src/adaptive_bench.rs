//! adaptive_bench: measures the adaptive mode.
//!
//! ```text
//! adaptive_bench match     --player adaptive|level:N|max --opp N [--games G] [--movetime MS]
//!                          [--margin M] [--style B] [--workers W] [--seed S]
//! adaptive_bench calibrate --levels 400,800,... [--games G]       fit mean loss -> level
//! adaptive_bench style     [--games G] [--level N]                 planted-style recovery/imitation
//! ```
//!
//! Everything runs in-process with one search thread per engine. Opponents are the engine's own
//! difficulty levels (`--opp N`, 2500 = full strength at `--movetime`) or a level with a planted
//! style (`--opp-style aggressive|passive`). Games start from fixed openings, both colours.

use chess_engine::adaptive::{self, AdaptiveConfig, OpponentModel, Plan, FEATURE_NAMES, NFEAT};
use chess_engine::board::{BoardState, Color, Piece};
use chess_engine::difficulty::DifficultyProfile;
use chess_engine::move_picker::{choose_move_adjusted, choose_move_detailed};
use chess_engine::movegen::{Move, MoveGenerator, KING_CASTLE, QUEEN_CASTLE};
use chess_engine::search::{RootMoveScore, SearchEngine};
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const OPENINGS: [&str; 12] = [
    "e2e4 e7e5 g1f3 b8c6 f1b5 a7a6",
    "d2d4 d7d5 c2c4 e7e6 b1c3 g8f6",
    "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4",
    "d2d4 g8f6 c2c4 g7g6 b1c3 f8g7",
    "e2e4 e7e6 d2d4 d7d5 b1c3 g8f6",
    "c2c4 e7e5 b1c3 g8f6 g1f3 b8c6",
    "g1f3 d7d5 g2g3 g8f6 f1g2 e7e6",
    "e2e4 c7c6 d2d4 d7d5 e4e5 c8f5",
    "e2e4 e7e5 g1f3 g8f6 f3e5 d7d6",
    "d2d4 d7d5 g1f3 g8f6 c1f4 e7e6",
    "e2e4 g7g6 d2d4 f8g7 b1c3 d7d6",
    "c2c4 c7c5 g1f3 g8f6 b1c3 b8c6",
];

const MAX_PLIES: usize = 240;

#[derive(Clone)]
enum Kind {
    Adaptive(AdaptiveConfig),
    Level(u32),
    Styled { level: u32, weights: [f64; NFEAT] },
    /// An external UCI engine (Stockfish) at `UCI_Elo` (None = unrestricted).
    Uci { path: String, elo: Option<u32>, net: Option<String> },
}

/// A UCI engine child process.
struct UciProc {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}

impl UciProc {
    fn start(path: &str, elo: Option<u32>, net: Option<&str>) -> UciProc {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start UCI engine");
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut p = UciProc { child, stdin, out };
        p.send("uci");
        p.wait("uciok");
        p.send("setoption name Threads value 1");
        p.send("setoption name Hash value 16");
        if let Some(n) = net {
            p.send(&format!("setoption name EvalFile value {n}"));
            p.send("setoption name UseNNUE value true");
        }
        if let Some(e) = elo {
            p.send("setoption name UCI_LimitStrength value true");
            p.send(&format!("setoption name UCI_Elo value {e}"));
        }
        p.send("isready");
        p.wait("readyok");
        p.send("ucinewgame");
        p
    }
    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }
    fn wait(&mut self, prefix: &str) -> String {
        let mut line = String::new();
        loop {
            line.clear();
            if self.out.read_line(&mut line).unwrap() == 0 {
                panic!("UCI engine exited while waiting for '{prefix}'");
            }
            if line.starts_with(prefix) {
                return line.trim().to_string();
            }
        }
    }
    fn best(&mut self, fen: &str, movetime: u64) -> String {
        self.send(&format!("position fen {fen}"));
        self.send(&format!("go movetime {movetime}"));
        let l = self.wait("bestmove");
        l.split_whitespace().nth(1).unwrap_or("0000").to_string()
    }
}

impl Drop for UciProc {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Player {
    kind: Kind,
    engine: SearchEngine,
    model: OpponentModel,
    rng: StdRng,
    movetime: u64,
    /// Time spent choosing moves (ms) and moves chosen.
    spent_ms: f64,
    moves: u32,
    uci: Option<UciProc>,
    name: String,
    /// Adaptive only: target level of each move and whether it was played at full strength.
    targets: Vec<f64>,
    full_moves: u32,
}

impl Player {
    fn new(kind: Kind, movetime: u64, seed: u64) -> Self {
        let engine = SearchEngine::new(1);
        engine.set_hash_size(16);
        let uci = match &kind {
            Kind::Uci { path, elo, net } => Some(UciProc::start(path, *elo, net.as_deref())),
            _ => None,
        };
        let name = match &kind {
            Kind::Adaptive(c) => format!("RustChessEngine adaptive (margin {}, style {})", c.margin, c.style_bias),
            Kind::Level(l) if *l >= 2500 => "RustChessEngine full strength".to_string(),
            Kind::Level(l) => format!("RustChessEngine level {l}"),
            Kind::Styled { level, .. } => format!("RustChessEngine level {level} (styled)"),
            Kind::Uci { path, elo, net } => {
                let base = if path.to_lowercase().contains("stockfish") { "Stockfish".to_string() } else { format!("uci:{}", path.rsplit('/').next().unwrap_or(path)) };
                format!("{base}{}{}", elo.map(|e| format!(" UCI_Elo {e}")).unwrap_or_default(), net.as_ref().map(|n| format!(" +NNUE({})", n.rsplit('/').next().unwrap_or(n))).unwrap_or_default())
            }
        };
        Player {
            kind,
            name,
            engine,
            model: OpponentModel::new(),
            rng: StdRng::seed_from_u64(seed),
            movetime,
            spent_ms: 0.0,
            moves: 0,
            uci,
            targets: Vec::new(),
            full_moves: 0,
        }
    }

    fn pick(&mut self, board: &BoardState) -> Option<Move> {
        let t = Instant::now();
        let mv = match self.kind.clone() {
            Kind::Adaptive(cfg) => {
                self.model.sync(&self.engine, board, &[]);
                self.targets.push(adaptive::target_level(&self.model, &cfg));
                match adaptive::plan(&self.model, &cfg) {
                    Plan::Full => {
                        self.full_moves += 1;
                        self.engine.search(board.clone(), 64, Some(self.movetime)).best_move
                    }
                    Plan::Limited(p) => {
                        adaptive::choose_limited(&self.engine, board, &p, &self.model, &cfg, &mut self.rng).map(|c| c.mv)
                    }
                }
            }
            Kind::Level(l) => {
                let profile = DifficultyProfile::for_target_elo(l);
                choose_move_detailed(&self.engine, board, &profile, Some(self.movetime), &mut self.rng).map(|c| c.mv)
            }
            Kind::Uci { .. } => {
                let fen = board.to_fen();
                let best = self.uci.as_mut().unwrap().best(&fen, self.movetime);
                MoveGenerator::generate_legal_moves(board).into_iter().find(|m| m.to_uci() == best)
            }
            Kind::Styled { level, weights } => {
                let profile = DifficultyProfile::for_target_elo(level);
                let adjust = move |b: &BoardState, m: &mut Vec<RootMoveScore>| adaptive::apply_style(b, m, &weights, 40);
                choose_move_adjusted(&self.engine, board, &profile, Some(self.movetime), &mut self.rng, Some(&adjust))
                    .map(|c| c.mv)
            }
        };
        self.spent_ms += t.elapsed().as_secs_f64() * 1000.0;
        self.moves += 1;
        if let (Kind::Adaptive(_), Some(m)) = (&self.kind, mv) {
            let mut next = board.clone();
            next.make_move(&m);
            self.model.set_after_own(next);
        }
        mv
    }
}

/// Standard algebraic notation for `mv` in `board`.
fn san(board: &BoardState, mv: &Move) -> String {
    let uci = mv.to_uci();
    let (from_sq, to_sq) = (&uci[0..2], &uci[2..4]);
    let piece = board.piece_at(mv.from).map(|(p, _)| p).unwrap_or(Piece::Pawn);
    let mut out = String::new();
    if mv.flags == KING_CASTLE {
        out.push_str("O-O");
    } else if mv.flags == QUEEN_CASTLE {
        out.push_str("O-O-O");
    } else if piece == Piece::Pawn {
        if mv.is_capture() {
            out.push_str(&from_sq[0..1]);
            out.push('x');
        }
        out.push_str(to_sq);
        if let Some(p) = mv.promotion_piece() {
            out.push('=');
            out.push(match p {
                Piece::Queen => 'Q',
                Piece::Rook => 'R',
                Piece::Bishop => 'B',
                _ => 'N',
            });
        }
    } else {
        out.push(match piece {
            Piece::Knight => 'N',
            Piece::Bishop => 'B',
            Piece::Rook => 'R',
            Piece::Queen => 'Q',
            _ => 'K',
        });
        let rivals: Vec<String> = MoveGenerator::generate_legal_moves(board)
            .into_iter()
            .filter(|m| m.to == mv.to && m.from != mv.from && board.piece_at(m.from).map(|(p, _)| p) == Some(piece))
            .map(|m| m.to_uci()[0..2].to_string())
            .collect();
        if !rivals.is_empty() {
            let same_file = rivals.iter().any(|r| r[0..1] == from_sq[0..1]);
            let same_rank = rivals.iter().any(|r| r[1..2] == from_sq[1..2]);
            if !same_file {
                out.push_str(&from_sq[0..1]);
            } else if !same_rank {
                out.push_str(&from_sq[1..2]);
            } else {
                out.push_str(from_sq);
            }
        }
        if mv.is_capture() {
            out.push('x');
        }
        out.push_str(to_sq);
    }
    let mut child = board.clone();
    child.make_move(mv);
    if child.is_in_check(child.side_to_move) {
        out.push(if MoveGenerator::generate_legal_moves(&child).is_empty() { '#' } else { '+' });
    }
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    WhiteWin,
    BlackWin,
    Draw,
}

fn outcome(board: &BoardState, plies: usize) -> Option<Outcome> {
    if MoveGenerator::generate_legal_moves(board).is_empty() {
        return Some(if board.is_in_check(board.side_to_move) {
            if board.side_to_move == Color::White { Outcome::BlackWin } else { Outcome::WhiteWin }
        } else {
            Outcome::Draw
        });
    }
    if board.is_draw() || plies >= MAX_PLIES {
        return Some(Outcome::Draw);
    }
    None
}

#[derive(Clone, Default)]
struct StyleRates {
    moves: f64,
    chosen: [f64; NFEAT],
}

struct GameResult {
    /// Score for the first player (1 / 0.5 / 0).
    score: f64,
    plies: usize,
    /// First player's final estimate of the second (adaptive only).
    est_level: Option<f64>,
    est_weights: [f64; NFEAT],
    spent_ms: f64,
    moves: u32,
    first_rates: StyleRates,
    second_rates: StyleRates,
    /// Capped losses of each player's analysed moves (calibration / move quality).
    first_losses: Vec<f64>,
    second_losses: Vec<f64>,
    first_targets: Vec<f64>,
    first_full: u32,
    /// For PGN output.
    white: String,
    black: String,
    san: Vec<String>,
    termination: String,
    result_tag: &'static str,
}

/// Analyser used to judge the moves of both players with the same shallow search.
struct Probes {
    first: OpponentModel,
    second: OpponentModel,
    engine: SearchEngine,
}

fn play_game(first: &mut Player, second: &mut Player, opening: &str, first_is_white: bool, probes: Option<&mut Probes>) -> GameResult {
    let mut board = BoardState::default();
    let mut san_moves: Vec<String> = Vec::new();
    for u in opening.split_whitespace() {
        let m = MoveGenerator::generate_legal_moves(&board)
            .into_iter()
            .find(|m| m.to_uci() == u)
            .expect("opening move legal");
        san_moves.push(san(&board, &m));
        board.make_move(&m);
    }
    let mut plies = opening.split_whitespace().count();
    let mut first_rates = StyleRates::default();
    let mut second_rates = StyleRates::default();
    let mut probes = probes;
    let result = loop {
        if let Some(o) = outcome(&board, plies) {
            break o;
        }
        let first_to_move = (board.side_to_move == Color::White) == first_is_white;
        let player = if first_to_move { &mut *first } else { &mut *second };
        let Some(mv) = player.pick(&board) else { break Outcome::Draw };
        let legal = MoveGenerator::generate_legal_moves(&board);
        assert!(legal.contains(&mv), "illegal move {}", mv.to_uci());
        if legal.len() > 1 {
            let f = adaptive::move_features(&board, &mv);
            let rates = if first_to_move { &mut first_rates } else { &mut second_rates };
            rates.moves += 1.0;
            for i in 0..NFEAT {
                rates.chosen[i] += f[i] as u8 as f64;
            }
        }
        if let Some(p) = probes.as_deref_mut() {
            let model = if first_to_move { &mut p.first } else { &mut p.second };
            model.observe(&p.engine, &board, mv);
        }
        san_moves.push(san(&board, &mv));
        board.make_move(&mv);
        plies += 1;
    };
    let termination = if MoveGenerator::generate_legal_moves(&board).is_empty() {
        if board.is_in_check(board.side_to_move) { "checkmate" } else { "stalemate" }
    } else if plies >= MAX_PLIES {
        "move limit (240 plies)"
    } else {
        "draw by repetition, 50-move rule or insufficient material"
    }
    .to_string();
    let result_tag = match result {
        Outcome::WhiteWin => "1-0",
        Outcome::BlackWin => "0-1",
        Outcome::Draw => "1/2-1/2",
    };
    let (white, black) = if first_is_white { (first.name.clone(), second.name.clone()) } else { (second.name.clone(), first.name.clone()) };
    let score = match (result, first_is_white) {
        (Outcome::Draw, _) => 0.5,
        (Outcome::WhiteWin, true) | (Outcome::BlackWin, false) => 1.0,
        _ => 0.0,
    };
    let (est_level, est_weights) = match first.kind {
        Kind::Adaptive(_) => (Some(first.model.estimated_level()), first.model.style_weights()),
        _ => (None, [0.0; NFEAT]),
    };
    GameResult {
        score,
        plies,
        est_level,
        est_weights,
        spent_ms: first.spent_ms,
        moves: first.moves,
        first_rates,
        second_rates,
        first_losses: probes.as_deref().map(|p| p.first.raw_losses().to_vec()).unwrap_or_default(),
        second_losses: probes.as_deref().map(|p| p.second.raw_losses().to_vec()).unwrap_or_default(),
        first_targets: first.targets.clone(),
        first_full: first.full_moves,
        white,
        black,
        san: san_moves,
        termination,
        result_tag,
    }
}

struct Args {
    map: HashMap<String, String>,
}

impl Args {
    fn parse(v: &[String]) -> Args {
        let mut map = HashMap::new();
        let mut i = 0;
        while i < v.len() {
            if let Some(k) = v[i].strip_prefix("--") {
                map.insert(k.to_string(), v.get(i + 1).cloned().unwrap_or_default());
                i += 2;
            } else {
                i += 1;
            }
        }
        Args { map }
    }
    fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.map.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
    fn str(&self, k: &str, d: &str) -> String {
        self.map.get(k).cloned().unwrap_or_else(|| d.to_string())
    }
}

fn kind_from(spec: &str, args: &Args) -> Kind {
    if spec == "adaptive" {
        Kind::Adaptive(AdaptiveConfig { margin: args.num("margin", adaptive::DEFAULT_MARGIN), style_bias: args.num("style", adaptive::DEFAULT_STYLE_BIAS) })
    } else if spec == "max" {
        Kind::Level(2500)
    } else if let Some(rest) = spec.strip_prefix("uci:") {
        // uci:PATH[@ELO][+NETFILE]
        let (rest, net) = match rest.split_once('+') { Some((a, b)) => (a, Some(b.to_string())), None => (rest, None) };
        let (path, elo) = match rest.split_once('@') { Some((a, b)) => (a, Some(b.parse().expect("@ELO"))), None => (rest, None) };
        Kind::Uci { path: path.to_string(), elo, net }
    } else if let Some(n) = spec.strip_prefix("level:") {
        Kind::Level(n.parse().expect("level:N"))
    } else {
        panic!("unknown player '{spec}'")
    }
}

fn planted(name: &str) -> [f64; NFEAT] {
    // capture, check, pawn, sacrifice
    match name {
        "aggressive" => [0.9, 0.9, -0.5, 0.9],
        "passive" => [-0.9, -0.6, 0.8, -0.9],
        _ => [0.0; NFEAT],
    }
}

/// Runs `games` games in parallel; `mk` builds the two players for game `i` (index decides colour).
fn run_games<F>(games: usize, workers: usize, mk: F) -> Vec<GameResult>
where
    F: Fn(usize) -> (Player, Player, Option<Probes>) + Send + Sync + 'static,
{
    let mk = Arc::new(mk);
    let next = Arc::new(Mutex::new(0usize));
    let out = Arc::new(Mutex::new(Vec::new()));
    let mut hs = Vec::new();
    for _ in 0..workers {
        let (mk, next, out) = (Arc::clone(&mk), Arc::clone(&next), Arc::clone(&out));
        hs.push(std::thread::spawn(move || loop {
            let i = {
                let mut n = next.lock().unwrap();
                if *n >= games {
                    break;
                }
                *n += 1;
                *n - 1
            };
            let (mut a, mut b, probe) = mk(i);
            let opening = OPENINGS[(i / 2) % OPENINGS.len()];
            let first_is_white = i % 2 == 0;
            let r = match probe {
                Some(mut p) => play_game(&mut a, &mut b, opening, first_is_white, Some(&mut p)),
                None => play_game(&mut a, &mut b, opening, first_is_white, None),
            };
            eprintln!("game {} done: score {} plies {}", i + 1, r.score, r.plies);
            out.lock().unwrap().push((i, r));
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let mut v = Arc::try_unwrap(out).ok().unwrap().into_inner().unwrap();
    v.sort_by_key(|(i, _)| *i);
    v.into_iter().map(|(_, r)| r).collect()
}

fn pgn(r: &GameResult, round: usize, opening: &str) -> String {
    let mut out = String::new();
    out.push_str("[Event \"adaptive_bench\"]\n[Site \"-\"]\n");
    out.push_str(&format!("[Round \"{round}\"]\n[White \"{}\"]\n[Black \"{}\"]\n[Result \"{}\"]\n", r.white, r.black, r.result_tag));
    out.push_str(&format!("[Termination \"{}\"]\n[PlyCount \"{}\"]\n", r.termination, r.san.len()));
    out.push_str(&format!("[Annotator \"first {} plies are a fixed opening: {}\"]\n\n", opening.split_whitespace().count(), opening));
    let mut text = String::new();
    for (i, m) in r.san.iter().enumerate() {
        if i % 2 == 0 {
            text.push_str(&format!("{}. ", i / 2 + 1));
        }
        text.push_str(m);
        text.push(' ');
    }
    text.push_str(r.result_tag);
    // Wrap at 80 columns.
    let mut line = String::new();
    for w in text.split(' ') {
        if line.len() + w.len() + 1 > 80 {
            out.push_str(line.trim_end());
            out.push('\n');
            line.clear();
        }
        line.push_str(w);
        line.push(' ');
    }
    out.push_str(line.trim_end());
    out.push_str("\n\n");
    out
}

fn elo(s: f64) -> f64 {
    let s = s.clamp(0.001, 0.999);
    -400.0 * (1.0 / s - 1.0).log10()
}

fn summary(label: &str, rs: &[GameResult]) {
    let n = rs.len() as f64;
    let w = rs.iter().filter(|r| r.score == 1.0).count();
    let d = rs.iter().filter(|r| r.score == 0.5).count();
    let l = rs.iter().filter(|r| r.score == 0.0).count();
    let s = rs.iter().map(|r| r.score).sum::<f64>() / n;
    let var = rs.iter().map(|r| (r.score - s).powi(2)).sum::<f64>() / n;
    let se = (var / n).sqrt();
    let (lo, hi) = ((s - 1.96 * se).max(0.0), (s + 1.96 * se).min(1.0));
    println!(
        "{label}: games {} W{w} D{d} L{l} score {:.1}% [{:.1}%, {:.1}%] elo {:+.0} [{:+.0}, {:+.0}] win-rate {:.0}%",
        rs.len(), s * 100.0, lo * 100.0, hi * 100.0, elo(s), elo(lo), elo(hi), w as f64 / n * 100.0
    );
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = argv.first().cloned().unwrap_or_default();
    let args = Args::parse(&argv[1.min(argv.len())..]);
    let games: usize = args.num("games", 16);
    let movetime: u64 = args.num("movetime", 100);
    let workers: usize = args.num("workers", 2);
    let seed: u64 = args.num("seed", 1);

    match cmd.as_str() {
        "match" => {
            let player = args.str("player", "adaptive");
            let opp: u32 = args.num("opp", 1200);
            let style = args.str("opp-style", "");
            let pk = kind_from(&player, &args);
            let sf_path = args.str("sf", "");
            let sf_elo: u32 = args.num("sf-elo", 0);
            let probe = args.str("probe", "") == "true";
            let opp_spec = args.str("opp-spec", "");
            let ok = if !opp_spec.is_empty() {
                kind_from(&opp_spec, &args)
            } else if !sf_path.is_empty() {
                Kind::Uci { path: sf_path.clone(), elo: if sf_elo == 0 { None } else { Some(sf_elo) }, net: None }
            } else if style.is_empty() {
                Kind::Level(opp)
            } else {
                Kind::Styled { level: opp, weights: planted(&style) }
            };
            let pk2 = pk.clone();
            let rs = run_games(games, workers, move |i| {
                let probes = probe.then(|| {
                    let e = SearchEngine::new(1);
                    e.set_hash_size(16);
                    Probes { first: OpponentModel::new(), second: OpponentModel::new(), engine: e }
                });
                (Player::new(pk2.clone(), movetime, seed * 1000 + i as u64), Player::new(ok.clone(), movetime, seed * 7000 + i as u64), probes)
            });
            let opp_label = if !opp_spec.is_empty() {
                opp_spec.clone()
            } else if !sf_path.is_empty() {
                if sf_elo == 0 { "Stockfish 17.1 (unrestricted)".to_string() } else { format!("Stockfish 17.1 UCI_Elo {sf_elo}") }
            } else {
                format!("level {opp}{}", if style.is_empty() { String::new() } else { format!(" ({style})") })
            };
            summary(&format!("{player} vs {opp_label}"), &rs);
            let pgn_prefix = args.str("pgn", "");
            if !pgn_prefix.is_empty() {
                // Scores are from the tested player's side: 1.0 win, 0.5 draw, 0.0 loss.
                let (mut all, mut draws, mut wins, mut keep) = (String::new(), String::new(), String::new(), String::new());
                for (i, r) in rs.iter().enumerate() {
                    let text = pgn(r, i + 1, OPENINGS[(i / 2) % OPENINGS.len()]);
                    all.push_str(&text);
                    if r.score == 0.5 {
                        draws.push_str(&text);
                    }
                    if r.score == 1.0 {
                        wins.push_str(&text);
                    }
                    if r.score >= 0.5 {
                        keep.push_str(&text);
                    }
                }
                std::fs::write(format!("{pgn_prefix}_all.pgn"), all).unwrap();
                std::fs::write(format!("{pgn_prefix}_draws.pgn"), draws).unwrap();
                std::fs::write(format!("{pgn_prefix}_wins.pgn"), wins).unwrap();
                std::fs::write(format!("{pgn_prefix}_draws_and_wins.pgn"), keep).unwrap();
            }
            if probe {
                let mean = |v: Vec<f64>| if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 };
                let a: Vec<f64> = rs.iter().flat_map(|r| r.first_losses.iter().copied()).collect();
                let b: Vec<f64> = rs.iter().flat_map(|r| r.second_losses.iter().copied()).collect();
                println!("  own-move quality (mean capped loss, cp; lower = stronger): {player} {:.1} ({} moves), opponent {:.1} ({} moves)", mean(a.clone()), a.len(), mean(b.clone()), b.len());
            }
            if matches!(pk, Kind::Adaptive(_)) {
                let t: Vec<f64> = rs.iter().flat_map(|r| r.first_targets.iter().copied()).collect();
                let full: u32 = rs.iter().map(|r| r.first_full).sum();
                let mut sorted = t.clone();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let q = |f: f64| sorted[((sorted.len() - 1) as f64 * f) as usize];
                println!(
                    "  plan: {} moves, {:.1}% at full strength, target level mean {:.0} (min {:.0}, median {:.0}, max {:.0})",
                    t.len(), full as f64 / t.len() as f64 * 100.0, t.iter().sum::<f64>() / t.len() as f64, q(0.0), q(0.5), q(1.0)
                );
            }
            if matches!(pk, Kind::Adaptive(_)) {
                let ests: Vec<f64> = rs.iter().filter_map(|r| r.est_level).collect();
                let mean = ests.iter().sum::<f64>() / ests.len() as f64;
                let mae = ests.iter().map(|e| (e - opp as f64).abs()).sum::<f64>() / ests.len() as f64;
                let ms = rs.iter().map(|r| r.spent_ms).sum::<f64>() / rs.iter().map(|r| r.moves as f64).sum::<f64>();
                println!("  estimated opponent level: mean {mean:.0}, mean abs error {mae:.0} (true {opp}); mean {ms:.0} ms per adaptive move");
            }
        }
        "calibrate" => {
            let levels: Vec<u32> = args.str("levels", "400,800,1200,1600,2000").split(',').filter_map(|v| v.parse().ok()).collect();
            for lvl in levels {
                let control = (lvl + 300).min(2500);
                let rs = run_games(games, workers, move |i| {
                    let e = SearchEngine::new(1);
                    e.set_hash_size(16);
                    (
                        Player::new(Kind::Level(control), movetime, seed * 1000 + i as u64),
                        Player::new(Kind::Level(lvl), movetime, seed * 7000 + i as u64),
                        Some(Probes { first: OpponentModel::new(), second: OpponentModel::new(), engine: e }),
                    )
                });
                let all: Vec<f64> = rs.iter().flat_map(|r| r.second_losses.iter().copied()).collect();
                let mean = all.iter().sum::<f64>() / all.len() as f64;
                let mut sorted = all.clone();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let sd = (all.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / all.len() as f64).sqrt();
                println!(
                    "level {lvl}: analysed moves {} mean capped loss {:.1} cp (se {:.1}) median {:.0}",
                    all.len(), mean, sd / (all.len() as f64).sqrt(), sorted[sorted.len() / 2]
                );
            }
        }
        "style" => {
            let level: u32 = args.num("level", 1500);
            for style in ["aggressive", "passive"] {
                for bias in [0i32, 25] {
                    let w = planted(style);
                    let cfg = AdaptiveConfig { margin: args.num("margin", adaptive::DEFAULT_MARGIN), style_bias: bias };
                    let rs = run_games(games, workers, move |i| {
                        (
                            Player::new(Kind::Adaptive(cfg), movetime, seed * 1000 + i as u64),
                            Player::new(Kind::Styled { level, weights: w }, movetime, seed * 7000 + i as u64),
                            None,
                        )
                    });
                    let agg = |f: &dyn Fn(&GameResult) -> &StyleRates| {
                        let mut tot = StyleRates::default();
                        for r in &rs {
                            let s = f(r);
                            tot.moves += s.moves;
                            for i in 0..NFEAT {
                                tot.chosen[i] += s.chosen[i];
                            }
                        }
                        tot
                    };
                    let (a, o) = (agg(&|r| &r.first_rates), agg(&|r| &r.second_rates));
                    let rate = |t: &StyleRates| FEATURE_NAMES.iter().enumerate().map(|(i, n)| format!("{n} {:.1}%", t.chosen[i] / t.moves * 100.0)).collect::<Vec<_>>().join(", ");
                    let mut wsum = [0.0; NFEAT];
                    for r in &rs {
                        for i in 0..NFEAT {
                            wsum[i] += r.est_weights[i] / rs.len() as f64;
                        }
                    }
                    println!("opponent style {style}, adaptive style_bias {bias}:");
                    println!("  opponent move rates: {}", rate(&o));
                    println!("  adaptive move rates: {}", rate(&a));
                    println!("  recovered weights (planted {:?}): {:?}", w, wsum.iter().map(|x| (x * 100.0).round() / 100.0).collect::<Vec<_>>());
                    summary("  result", &rs);
                }
            }
        }
        _ => eprintln!("usage: adaptive_bench match|calibrate|style [--games G] [--movetime MS] ..."),
    }
}
