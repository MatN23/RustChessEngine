//! nnue_datagen: self-play training data for the NNUE net.
//!
//! ```text
//! nnue_datagen --out data.bin [--games G] [--nodes N] [--workers W] [--seed S]
//!              [--random-plies 8] [--net net.nnue] [--limit-positions P]
//! ```
//!
//! Each game starts with a few random plies (kept only if a shallow search finds the position
//! balanced), then the engine plays itself with a node-limited search. Quiet positions (not in
//! check, best move not a capture or promotion) are recorded.
//!
//! Record (100 bytes, little endian): 12 x u64 bitboards `pieces[colour][piece 1..=6]`
//! (white pawn..king, then black pawn..king), u8 side to move (0 white), u8 game result from
//! White's view (0 loss, 1 draw, 2 win), i16 search score in cp from the side to move's view.
//! Features are derived from the raw bitboards by the trainer, so there is no FEN parsing and
//! no square-numbering mismatch with the engine.

use chess_engine::board::BoardState;
use chess_engine::movegen::MoveGenerator;
use chess_engine::search::SearchEngine;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

struct Rec {
    bbs: [u64; 12],
    stm: u8,
    score: i16,
}

fn encode(r: &Rec, result_white: u8) -> [u8; 100] {
    let mut out = [0u8; 100];
    for (i, b) in r.bbs.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&b.to_le_bytes());
    }
    out[96] = r.stm;
    out[97] = result_white;
    out[98..100].copy_from_slice(&r.score.to_le_bytes());
    out
}

fn record(b: &BoardState, score: i32) -> Rec {
    let mut bbs = [0u64; 12];
    for c in 0..2 {
        for p in 1..=6 {
            bbs[c * 6 + p - 1] = b.pieces[c][p];
        }
    }
    Rec { bbs, stm: b.side_to_move as u8, score: score.clamp(-3000, 3000) as i16 }
}

fn play_game(engine: &SearchEngine, nodes: u64, random_plies: usize, rng: &mut StdRng) -> Option<(Vec<Rec>, u8)> {
    let mut board = BoardState::default();
    // Random opening, kept only if roughly balanced.
    let n = random_plies + rng.gen_range(0..2);
    for _ in 0..n {
        let moves = MoveGenerator::generate_legal_moves(&board);
        if moves.is_empty() {
            return None;
        }
        let m = moves[rng.gen_range(0..moves.len())];
        board.make_move(&m);
    }
    if board.is_game_over() {
        return None;
    }
    engine.new_game();
    engine.set_node_limit(4000);
    let probe = engine.search_quiet(board.clone(), 64, None);
    if probe.score.abs() > 250 {
        return None;
    }
    engine.set_node_limit(nodes);

    let mut recs: Vec<Rec> = Vec::new();
    let mut win_streak = [0u32; 2];
    let mut result: Option<u8> = None; // White's view: 0 loss, 1 draw, 2 win
    for ply in 0..400 {
        if board.is_draw() {
            result = Some(1);
            break;
        }
        let moves = MoveGenerator::generate_legal_moves(&board);
        if moves.is_empty() {
            result = Some(if board.is_in_check(board.side_to_move) {
                if board.side_to_move as usize == 0 { 0 } else { 2 }
            } else {
                1
            });
            break;
        }
        let res = engine.search_quiet(board.clone(), 64, None);
        let Some(mv) = res.best_move else {
            result = Some(1);
            break;
        };
        let stm = board.side_to_move as usize;
        let score = res.score;
        let quiet = !mv.is_capture() && mv.promotion_piece().is_none();
        if ply >= 8 && quiet && !board.is_in_check(board.side_to_move) && score.abs() < 2500 {
            recs.push(record(&board, score));
        }
        // Adjudicate decisive games.
        if score >= 1500 {
            win_streak[stm] += 1;
            win_streak[1 - stm] = 0;
        } else if score <= -1500 {
            win_streak[1 - stm] += 1;
            win_streak[stm] = 0;
        } else {
            win_streak = [0, 0];
        }
        if win_streak[0] >= 4 {
            result = Some(2);
            break;
        }
        if win_streak[1] >= 4 {
            result = Some(0);
            break;
        }
        // Draw adjudication: long dead-equal stretch.
        if ply > 120 && score.abs() < 10 && board.halfmove_clock > 30 {
            result = Some(1);
            break;
        }
        board.make_move(&mv);
    }
    let result = result.unwrap_or(1);
    Some((recs, result))
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    while i + 1 < argv.len() {
        kv.insert(argv[i].trim_start_matches("--").to_string(), argv[i + 1].clone());
        i += 2;
    }
    let get = |k: &str, d: &str| kv.get(k).cloned().unwrap_or_else(|| d.to_string());
    let games: u64 = get("games", "1000").parse().unwrap();
    let nodes: u64 = get("nodes", "5000").parse().unwrap();
    let workers: usize = get("workers", "2").parse().unwrap();
    let seed: u64 = get("seed", "1").parse().unwrap();
    let random_plies: usize = get("random-plies", "8").parse().unwrap();
    let limit: u64 = get("limit-positions", "0").parse().unwrap();
    let out_path = get("out", "data.bin");
    let net = get("net", "");
    if !net.is_empty() {
        chess_engine::nnue::load_file(&net).expect("load net");
        chess_engine::nnue::set_enabled(true).unwrap();
        eprintln!("labelling with net {net}");
    }

    let file = Arc::new(Mutex::new(std::io::BufWriter::new(
        std::fs::OpenOptions::new().create(true).append(true).open(&out_path).expect("open out"),
    )));
    let next = Arc::new(AtomicU64::new(0));
    let positions = Arc::new(AtomicU64::new(0));
    let stats = Arc::new(Mutex::new([0u64; 3]));
    let start = std::time::Instant::now();
    let mut handles = Vec::new();
    for w in 0..workers {
        let (file, next, positions, stats) = (file.clone(), next.clone(), positions.clone(), stats.clone());
        handles.push(std::thread::spawn(move || {
            let engine = SearchEngine::new(1);
            engine.set_hash_size(16);
            let mut rng = StdRng::seed_from_u64(seed * 1000 + w as u64);
            loop {
                let g = next.fetch_add(1, Ordering::Relaxed);
                if g >= games || (limit > 0 && positions.load(Ordering::Relaxed) >= limit) {
                    break;
                }
                let Some((recs, result)) = play_game(&engine, nodes, random_plies, &mut rng) else { continue };
                {
                    let mut f = file.lock().unwrap();
                    for r in &recs {
                        f.write_all(&encode(r, result)).unwrap();
                    }
                    f.flush().unwrap();
                }
                stats.lock().unwrap()[result as usize] += 1;
                let total = positions.fetch_add(recs.len() as u64, Ordering::Relaxed) + recs.len() as u64;
                if g % 20 == 0 {
                    let s = stats.lock().unwrap();
                    eprintln!(
                        "game {g}: {total} positions, {:.0}/s, results L{} D{} W{}",
                        total as f64 / start.elapsed().as_secs_f64(),
                        s[0], s[1], s[2]
                    );
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let s = stats.lock().unwrap();
    println!(
        "done: {} positions in {:.0}s (white L{} D{} W{})",
        positions.load(Ordering::Relaxed),
        start.elapsed().as_secs_f64(),
        s[0], s[1], s[2]
    );
}
