
//! Native Rust Lichess bot. Native replacement for the old Python bot.

#![allow(dead_code, unused_imports, unused_variables)]

mod bitboard;
mod brilliance;
mod board;
mod eval;
mod nnue;
mod lichess;
mod movegen;
mod opening_book;
mod ponder;
mod search;
mod zobrist;

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let cfg = match lichess::Config::from_env(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n");
            eprintln!("Usage: lichess_bot [LICHESS_TOKEN] (or set LICHESS_TOKEN)");
            eprintln!("Optional env: LICHESS_URL ENGINE_THREADS ENGINE_HASH MOVE_OVERHEAD");
            eprintln!("              SEARCH_DEPTH PONDER(1/0) MAX_GAMES NNUE_FILE");
            std::process::exit(2);
        }
    };

    // Load and activate NNUE before connecting to Lichess.
    match std::env::var("NNUE_FILE") {
        Ok(path) if !path.trim().is_empty() => {
            let path = path.trim();

            if let Err(e) = nnue::load_file(path)
                .and_then(|_| nnue::set_enabled(true))
            {
                eprintln!("error: failed to initialize NNUE: {e}");
                std::process::exit(1);
            }

            eprintln!("NNUE enabled: {path}");
        }
        Ok(_) => {
            eprintln!("error: NNUE_FILE is empty");
            std::process::exit(1);
        }
        Err(_) => {
            eprintln!("NNUE_FILE not set; using classical evaluation");
        }
    }

    let bot = match lichess::bot::Bot::connect(cfg) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };

    let shutdown = Arc::new(AtomicBool::new(false));

    if let Err(e) = bot.run(&shutdown) {
        eprintln!("fatal: {e}");
        std::process::exit(1);
    }
}
