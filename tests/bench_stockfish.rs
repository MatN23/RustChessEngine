//! Stockfish compatibility tests for the benchmark harness. They need a Stockfish binary
//! (`STOCKFISH` env var, `/usr/games/stockfish`, or `stockfish` on PATH) and are skipped, with a
//! message, when none is installed.

use chess_engine::bench::runner::{run_match, CandidateKind, MatchConfig, Outcome, ReferenceConfig};
use chess_engine::bench::uci_client::{GoLimits, UciProcess};
use chess_engine::difficulty::DifficultyProfile;
use std::time::Duration;

fn stockfish() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(p) = std::env::var("STOCKFISH") {
        candidates.push(p);
    }
    candidates.push("/usr/games/stockfish".to_string());
    candidates.push("stockfish".to_string());
    candidates
        .into_iter()
        .find(|c| UciProcess::spawn(c, &[], Duration::from_secs(5)).is_ok())
}

macro_rules! need_stockfish {
    () => {
        match stockfish() {
            Some(p) => p,
            None => {
                eprintln!("SKIPPED: no Stockfish binary found (set STOCKFISH=/path/to/stockfish)");
                return;
            }
        }
    };
}

#[test]
fn stockfish_advertises_the_strength_options_the_harness_needs() {
    let path = need_stockfish!();
    let sf = UciProcess::spawn(&path, &[], Duration::from_secs(5)).unwrap();
    assert!(sf.id_name.starts_with("Stockfish"), "{}", sf.id_name);
    assert!(sf.option("UCI_LimitStrength").is_some());
    let elo = sf.option("UCI_Elo").expect("UCI_Elo");
    assert!(elo.min.unwrap() < elo.max.unwrap());
    assert!(sf.option("Threads").is_some() && sf.option("Hash").is_some());
}

#[test]
fn unsupported_options_and_out_of_range_values_are_rejected_not_ignored() {
    let path = need_stockfish!();
    let mut sf = UciProcess::spawn(&path, &[], Duration::from_secs(5)).unwrap();
    assert!(sf.set_option("NoSuchOption", "1").unwrap_err().contains("does not support"));
    let err = sf.set_option("UCI_Elo", "10").unwrap_err();
    assert!(err.contains("outside the supported range"), "{err}");
    sf.set_option("UCI_LimitStrength", "true").unwrap();
    let min = sf.option("UCI_Elo").unwrap().min.unwrap();
    sf.set_option("UCI_Elo", &min.to_string()).unwrap();
}

#[test]
fn stockfish_answers_go_with_a_legal_move_and_info() {
    let path = need_stockfish!();
    let mut sf = UciProcess::spawn(&path, &[], Duration::from_secs(5)).unwrap();
    sf.set_option("Hash", "16").unwrap();
    sf.new_game().unwrap();
    let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
    let r = sf.go(start, &["e2e4".to_string()], &GoLimits { depth: Some(6), ..Default::default() }).unwrap();
    assert!(r.best_move.len() >= 4, "{}", r.best_move);
    assert!(r.info.depth.is_some() && r.info.nodes.is_some() && r.info.score.is_some());
}

#[test]
fn a_short_match_plays_real_games_and_records_everything() {
    let path = need_stockfish!();
    let cfg = MatchConfig { games: 2, seed: 5, workers: 1, movetime_ms: 20, max_plies: 120, judge_depth: Some(4), hash_mb: 16 };
    let reference = ReferenceConfig { path: path.clone(), hash_mb: 16, elo: Some(1500), skill_level: None, depth: None, nodes: None };
    let candidate = CandidateKind::InProcess(DifficultyProfile::for_target_elo(1200));
    let games = run_match(&cfg, &candidate, &reference, Some(&path), &|_| {}).unwrap();

    assert_eq!(games.len(), 2);
    assert_eq!(games[0].opening, games[1].opening, "a colour pair shares its opening");
    assert_ne!(games[0].candidate_white, games[1].candidate_white, "colours alternate");
    for g in &games {
        assert!(!g.termination.is_empty() && g.plies as usize == g.moves.len());
        assert!(!g.candidate_moves.is_empty());
        // Every move is judged; book moves legitimately report no search depth or nodes.
        assert!(g.candidate_moves.iter().all(|m| m.cpl.is_some()));
        assert!(g.candidate_moves.iter().any(|m| m.depth.is_some() && m.nodes.is_some()));
        assert!(matches!(g.outcome, Outcome::CandidateWin | Outcome::Draw | Outcome::CandidateLoss));
        assert_ne!(g.termination, "candidate_illegal_move");
    }
}

#[test]
fn a_missing_stockfish_fails_the_run_with_an_error() {
    let cfg = MatchConfig { games: 2, seed: 1, workers: 1, movetime_ms: 20, max_plies: 50, judge_depth: None, hash_mb: 16 };
    let reference = ReferenceConfig { path: "/no/such/stockfish".into(), hash_mb: 16, elo: Some(1500), skill_level: None, depth: None, nodes: None };
    let candidate = CandidateKind::InProcess(DifficultyProfile::for_target_elo(1200));
    let err = run_match(&cfg, &candidate, &reference, None, &|_| {}).unwrap_err();
    assert!(err.contains("cannot start"), "{err}");
}
