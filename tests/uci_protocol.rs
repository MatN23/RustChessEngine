//! End-to-end UCI protocol tests against the real `chess_uci` binary.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

struct Engine {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Engine {
    fn start() -> Engine {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chess_uci"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn chess_uci");
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut e = Engine { child, stdin, rx };
        e.send("setoption name Hash value 16");
        e
    }

    fn send(&mut self, cmd: &str) {
        writeln!(self.stdin, "{cmd}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Read lines until one starts with `prefix`; panic after `timeout`.
    fn wait_for(&self, prefix: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(line) if line.starts_with(prefix) => return line,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for '{prefix}'"),
            }
        }
    }

    fn quit(mut self) {
        self.send("quit");
        let _ = self.child.wait();
    }
}

#[test]
fn handshake_and_readyok() {
    let mut e = Engine::start();
    e.send("uci");
    e.wait_for("uciok", Duration::from_secs(5));
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(5));
    e.quit();
}

#[test]
fn go_depth_returns_legal_bestmove() {
    let mut e = Engine::start();
    e.send("position startpos moves e2e4 e7e5");
    e.send("go depth 6");
    let line = e.wait_for("bestmove", Duration::from_secs(30));
    assert!(line.split_whitespace().nth(1).map_or(false, |m| m.len() >= 4), "{line}");
    e.quit();
}

#[test]
fn go_infinite_waits_for_stop() {
    let mut e = Engine::start();
    e.send("position fen r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 w - - 0 9");
    e.send("go infinite");
    // isready must be answered while the search is running.
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(5));
    thread::sleep(Duration::from_millis(400));
    e.send("stop");
    let line = e.wait_for("bestmove", Duration::from_secs(5));
    assert!(!line.contains("0000"), "{line}");
    e.quit();
}

#[test]
fn go_nodes_limit_terminates() {
    let mut e = Engine::start();
    e.send("position startpos moves d2d4 d7d5 c2c4 e7e6");
    e.send("go nodes 30000");
    e.wait_for("bestmove", Duration::from_secs(20));
    e.quit();
}

#[test]
fn go_movetime_respects_budget() {
    let mut e = Engine::start();
    e.send("position fen r1bq1rk1/pp2bppp/2n1pn2/3p4/2PP4/2N1PN2/PP2BPPP/R1BQ1RK1 w - - 0 9");
    let t = Instant::now();
    e.send("go movetime 300");
    e.wait_for("bestmove", Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_millis(1500), "overran: {:?}", t.elapsed());
    e.quit();
}

#[test]
fn ponderhit_ends_with_bestmove() {
    let mut e = Engine::start();
    e.send("position startpos moves e2e4 c7c5");
    e.send("go ponder wtime 2000 btime 2000 winc 0 binc 0");
    thread::sleep(Duration::from_millis(200));
    e.send("ponderhit");
    e.wait_for("bestmove", Duration::from_secs(10));
    e.quit();
}

#[test]
fn bench_is_deterministic() {
    let run = || {
        let mut e = Engine::start();
        e.send("bench 5");
        let line = e.wait_for("Nodes searched", Duration::from_secs(120));
        e.quit();
        line
    };
    assert_eq!(run(), run(), "bench node signature must be reproducible");
}

#[test]
fn checkmate_position_reports_null_move() {
    let mut e = Engine::start();
    // Fool's mate: white is checkmated, no legal move exists.
    e.send("position startpos moves f2f3 e7e5 g2g4 d8h4");
    e.send("go depth 3");
    let line = e.wait_for("bestmove", Duration::from_secs(5));
    assert_eq!(line.trim(), "bestmove 0000");
    e.quit();
}

// ---- Elo difficulty options (UCI_LimitStrength / UCI_Elo / Seed / CalibrationFile) ----------

use chess_engine::board::BoardState;
use chess_engine::movegen::MoveGenerator;

const KIWIPETE: &str = "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 10";
/// White's Qg4?? loses the queen to ...hxg4. Qxh5 wins a pawn.
const HANGING_QUEEN: &str = "4k3/8/8/7p/8/8/8/3QK3 w - - 0 1";

fn is_legal(fen: &str, uci: &str) -> bool {
    let board = BoardState::from_fen(fen).unwrap();
    MoveGenerator::generate_legal_moves(&board).iter().any(|m| m.to_uci() == uci)
}

/// Plays one reduced-strength move; returns (bestmove, info string lines seen before it).
fn limited_move(e: &mut Engine, elo: u32, seed: u64, fen: &str) -> (String, Vec<String>) {
    e.send("setoption name UCI_LimitStrength value true");
    e.send(&format!("setoption name UCI_Elo value {elo}"));
    e.send(&format!("setoption name Seed value {seed}"));
    e.send("isready");
    e.wait_for("readyok", Duration::from_secs(5));
    e.send(&format!("position fen {fen}"));
    e.send("go movetime 200");
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = e.rx.recv_timeout(left).expect("timed out waiting for bestmove");
        if let Some(mv) = line.strip_prefix("bestmove ") {
            return (mv.split_whitespace().next().unwrap().to_string(), seen);
        }
        seen.push(line);
    }
}

#[test]
fn difficulty_options_are_advertised_and_default_to_full_strength() {
    let mut e = Engine::start();
    e.send("uci");
    let mut lines = Vec::new();
    loop {
        let l = e.rx.recv_timeout(Duration::from_secs(5)).expect("uciok");
        let done = l == "uciok";
        lines.push(l);
        if done {
            break;
        }
    }
    let has = |s: &str| lines.iter().any(|l| l == s);
    assert!(has("option name UCI_LimitStrength type check default false"));
    assert!(has("option name UCI_Elo type spin default 2500 min 100 max 2500"));
    assert!(lines.iter().any(|l| l.starts_with("option name Seed type spin default 0")));
    assert!(lines.iter().any(|l| l.starts_with("option name CalibrationFile type string")));
    e.quit();
}

#[test]
fn every_difficulty_level_plays_a_legal_move() {
    let mut e = Engine::start();
    for elo in (100..=2400).step_by(100) {
        let (mv, info) = limited_move(&mut e, elo, 3, KIWIPETE);
        assert!(is_legal(KIWIPETE, &mv), "Elo {elo}: illegal move {mv}");
        assert!(info.iter().any(|l| l.starts_with("info string difficulty")), "Elo {elo}: not played as a reduced level");
    }
    e.quit();
}

#[test]
fn full_strength_is_used_unless_limiting_is_on_and_below_maximum() {
    let mut e = Engine::start();
    // Elo set but limit off: ordinary search.
    e.send("setoption name UCI_Elo value 400");
    e.send("position startpos");
    e.send("go depth 4");
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let l = e.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
        if l.starts_with("bestmove") {
            break;
        }
        lines.push(l);
    }
    assert!(!lines.iter().any(|l| l.contains("difficulty")), "limit is off: must be full strength");
    // Limit on but Elo at the maximum: still the ordinary search.
    e.send("setoption name UCI_LimitStrength value true");
    e.send("setoption name UCI_Elo value 2500");
    e.send("go depth 4");
    let mut lines = Vec::new();
    loop {
        let l = e.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
        if l.starts_with("bestmove") {
            break;
        }
        lines.push(l);
    }
    assert!(!lines.iter().any(|l| l.contains("difficulty")), "2500 is Maximum: must be full strength");
    e.quit();
}

#[test]
fn infinite_search_stays_full_strength_even_when_limited() {
    let mut e = Engine::start();
    e.send("setoption name UCI_LimitStrength value true");
    e.send("setoption name UCI_Elo value 300");
    e.send(&format!("position fen {KIWIPETE}"));
    e.send("go infinite");
    e.wait_for("info depth", Duration::from_secs(10));
    thread::sleep(Duration::from_millis(300));
    e.send("stop");
    let mut lines = Vec::new();
    let best = loop {
        let l = e.rx.recv_timeout(Duration::from_secs(10)).expect("bestmove after stop");
        if l.starts_with("bestmove") {
            break l;
        }
        lines.push(l);
    };
    assert!(!lines.iter().any(|l| l.contains("difficulty")), "analysis must not be weakened");
    assert!(is_legal(KIWIPETE, best.split_whitespace().nth(1).unwrap()));
    e.quit();
}

#[test]
fn same_seed_gives_the_same_moves_in_a_new_process() {
    let play = |seed: u64| -> Vec<String> {
        let mut e = Engine::start();
        let moves: Vec<String> = [KIWIPETE, HANGING_QUEEN, "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"]
            .iter()
            .map(|fen| limited_move(&mut e, 500, seed, fen).0)
            .collect();
        e.quit();
        moves
    };
    assert_eq!(play(11), play(11));
}

#[test]
fn the_blunder_check_is_active_at_every_level_in_the_real_engine() {
    let mut e = Engine::start();
    for elo in [100, 300, 600, 1000, 1500, 2000, 2400] {
        for seed in 1..=12 {
            let (mv, _) = limited_move(&mut e, elo, seed, HANGING_QUEEN);
            assert_ne!(mv, "d1g4", "Elo {elo}, seed {seed}: hung the queen");
            assert!(is_legal(HANGING_QUEEN, &mv));
        }
    }
    e.quit();
}

#[test]
fn calibration_file_loads_and_a_bad_one_is_reported() {
    let dir = std::env::temp_dir().join(format!("rce_uci_cal_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("good cal.json"); // note the space: paths must survive
    std::fs::write(
        &good,
        r#"{"version":1,"entries":[{"target_elo":800,"knob_elo":1500.0,"estimated_elo":null,"ci_low":null,"ci_high":null,"games":0,"status":"Provisional","reference":"test"}]}"#,
    )
    .unwrap();
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "not json").unwrap();

    let mut e = Engine::start();
    e.send(&format!("setoption name CalibrationFile value {}", good.display()));
    let (mv, info) = limited_move(&mut e, 800, 5, KIWIPETE);
    assert!(is_legal(KIWIPETE, &mv));
    assert!(info.iter().any(|l| l.contains("difficulty Beginner_800")), "{info:?}");

    e.send(&format!("setoption name CalibrationFile value {}", bad.display()));
    e.wait_for("info string invalid calibration file", Duration::from_secs(5));
    e.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn difficulties_command_lists_every_level_with_maximum_as_default() {
    let mut e = Engine::start();
    e.send("difficulties");
    let line = e.wait_for("difficulties ", Duration::from_secs(5));
    let v: serde_json::Value = serde_json::from_str(line.strip_prefix("difficulties ").unwrap()).unwrap();
    assert_eq!(v["levels"].as_array().unwrap().len(), 25);
    assert_eq!(v["default_index"], 24);
    assert_eq!(v["levels"][24]["label"], "Maximum");
    assert_eq!(v["levels"][24]["status"], "FullStrength");
    assert_eq!(v["levels"][7]["label"], "Beginner 800");
    assert_eq!(v["levels"][7]["status"], "Uncalibrated");
    assert!(v["levels"][7]["estimated_elo"].is_null(), "nothing is measured without a calibration file");
    assert!(v["calibration_file"].is_null());
    e.quit();
}

#[test]
fn difficulties_reports_saved_calibration_but_never_for_maximum() {
    let dir = std::env::temp_dir().join(format!("rce_uci_cat_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("calibration.json");
    let entry = |t: u32| format!(r#"{{"target_elo":{t},"knob_elo":900.0,"estimated_elo":870.0,"ci_low":800.0,"ci_high":940.0,"games":100,"status":"Calibrated","reference":"test"}}"#);
    std::fs::write(&file, format!(r#"{{"version":1,"entries":[{},{}]}}"#, entry(800), entry(2500))).unwrap();

    let mut e = Engine::start();
    e.send(&format!("setoption name CalibrationFile value {}", file.display()));
    e.send("difficulties");
    let line = e.wait_for("difficulties ", Duration::from_secs(5));
    let v: serde_json::Value = serde_json::from_str(line.strip_prefix("difficulties ").unwrap()).unwrap();
    assert_eq!(v["levels"][7]["status"], "Calibrated");
    assert_eq!(v["levels"][7]["estimated_elo"], 870.0);
    assert_eq!(v["levels"][7]["games"], 100);
    assert_eq!(v["levels"][24]["status"], "FullStrength");
    assert!(v["levels"][24]["estimated_elo"].is_null());
    assert!(v["calibration_file"].as_str().unwrap().ends_with("calibration.json"));
    e.quit();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- adaptive mode ------------------------------------------------------------------------

#[test]
fn adaptive_is_off_by_default_and_prints_nothing_about_it() {
    let mut e = Engine::start();
    e.send("position startpos");
    e.send("go depth 4");
    // No "info string adaptive ..." line may appear before the bestmove.
    loop {
        let line = e.wait_for("", Duration::from_secs(10));
        assert!(!line.contains("adaptive"), "unexpected: {line}");
        if line.starts_with("bestmove") {
            break;
        }
    }
    e.quit();
}

#[test]
fn adaptive_option_is_advertised() {
    let mut e = Engine::start();
    e.send("uci");
    let mut seen = Vec::new();
    loop {
        let line = e.wait_for("", Duration::from_secs(5));
        seen.push(line.clone());
        if line == "uciok" {
            break;
        }
    }
    for name in ["Adaptive type check", "AdaptiveMargin type spin", "AdaptiveStyle type spin"] {
        assert!(seen.iter().any(|l| l.contains(name)), "missing option {name}");
    }
    e.quit();
}

#[test]
fn adaptive_plays_legal_moves_from_history_and_from_fens_only() {
    let mut e = Engine::start();
    e.send("setoption name Adaptive value true");
    e.send("ucinewgame");
    // History form: a full game prefix, the engine (White) to move after 12 plies.
    e.send("position startpos moves e2e4 e7e5 g1f3 b8c6 f1b5 a7a6 b5a4 g8f6 e1g1 f8e7 f1e1 b7b5");
    e.send("go depth 6");
    let info = e.wait_for("info string adaptive", Duration::from_secs(30));
    assert!(info.contains("opponent_level") && info.contains("target"), "{info}");
    let best = e.wait_for("bestmove", Duration::from_secs(30));
    assert_ne!(best, "bestmove 0000");

    // FEN-only form (what the GUI sends): the engine's own move, then the opponent's reply.
    e.send("ucinewgame");
    e.send("position fen rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    e.send("go depth 4");
    let best = e.wait_for("bestmove", Duration::from_secs(30));
    assert_ne!(best, "bestmove 0000");
    e.send("position fen rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1");
    e.send("go depth 4");
    let best = e.wait_for("bestmove", Duration::from_secs(30));
    assert_ne!(best, "bestmove 0000");
    e.quit();
}

#[test]
fn adaptive_with_a_huge_margin_is_full_strength_and_mates_in_one() {
    let mut e = Engine::start();
    e.send("setoption name Adaptive value true");
    e.send("setoption name AdaptiveMargin value 1000");
    e.send("position fen 6k1/5ppp/8/8/8/8/5PPP/3R2K1 w - - 0 1");
    e.send("go movetime 200");
    let best = e.wait_for("bestmove", Duration::from_secs(10));
    assert_eq!(best, "bestmove d1d8");
    e.quit();
}
