//! Background pondering on the engine's *own* position.
//!
//! After the engine has made its move it does not guess the opponent's reply. It keeps
//! searching the position that is actually on the board (opponent to move) with **no time
//! limit**, filling the shared transposition table. When the opponent has moved, the caller
//! stops the ponder and starts the real search; that search finds the table already holding
//! the deeper results for every reply, so it continues from there instead of starting cold.
//!
//! `SearchEngine::search` takes a lock and *resets* its stop flag on entry, so a plain
//! `engine.stop()` can be lost if it lands just before the ponder thread enters `search()`.
//! `stop()` therefore invalidates the generation first and then keeps signalling until the
//! thread has actually exited.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::board::BoardState;
use crate::movegen::MoveGenerator;
use crate::search::SearchEngine;

/// Search recursion + per-ply `BoardState`/`MoveList` frames are large; Rust's default 2 MiB
/// spawned-thread stack is not a comfortable margin. Pages are only committed when touched.
pub const THREAD_STACK: usize = 64 * 1024 * 1024;

/// Depth cap for a ponder search. There is no time limit; the search runs until `stop()`.
pub const PONDER_MAX_DEPTH: u8 = 64;

/// Test-only: parks the ponder thread between its last "am I still wanted?" check and the call
/// into the search (which resets the stop flag), so a test can hit the lost-stop window.
#[cfg(test)]
pub static PRE_SEARCH_DELAY_MS: AtomicU64 = AtomicU64::new(0);

pub struct Pondering {
    engine: Arc<SearchEngine>,
    generation: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl Pondering {
    pub fn new(engine: Arc<SearchEngine>) -> Self {
        Pondering {
            engine,
            generation: Arc::new(AtomicU64::new(0)),
            handle: None,
        }
    }

    /// `board` is the position after *our* move (opponent to move). Any earlier ponder is
    /// stopped first.
    pub fn start(&mut self, board: BoardState) {
        self.stop();
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let gen = Arc::clone(&self.generation);
        let engine = Arc::clone(&self.engine);
        match thread::Builder::new()
            .name("ponder".into())
            .stack_size(THREAD_STACK)
            .spawn(move || ponder_worker(engine, gen, my_gen, board))
        {
            Ok(h) => self.handle = Some(h),
            Err(e) => eprintln!("warning: could not start pondering thread: {e}"),
        }
    }

    /// Blocks until no ponder search is running. After this returns it is safe to call
    /// `engine.search()` and it will not wait on a ponder search.
    pub fn stop(&mut self) {
        if let Some(h) = self.handle.take() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            while !h.is_finished() {
                self.engine.stop();
                thread::sleep(Duration::from_millis(1));
            }
            let _ = h.join();
        }
    }

    pub fn is_active(&self) -> bool {
        self.handle.as_ref().map_or(false, |h| !h.is_finished())
    }
}

impl Drop for Pondering {
    fn drop(&mut self) {
        self.stop();
    }
}

fn ponder_worker(
    engine: Arc<SearchEngine>,
    gen: Arc<AtomicU64>,
    my_gen: u64,
    board: BoardState,
) {
    if gen.load(Ordering::SeqCst) != my_gen {
        return;
    }
    // Nothing to think about in a finished game.
    if MoveGenerator::generate_legal_moves(&board).is_empty() {
        return;
    }
    // A ponder search never has a node budget, whatever the last `go nodes N` set.
    engine.set_node_limit(0);
    #[cfg(test)]
    thread::sleep(Duration::from_millis(PRE_SEARCH_DELAY_MS.load(Ordering::SeqCst)));
    engine.search_quiet(board, PONDER_MAX_DEPTH, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Instant;

    static HEAVY: Mutex<()> = Mutex::new(());

    fn small_engine() -> Arc<SearchEngine> {
        let e = Arc::new(SearchEngine::new(1));
        e.set_hash_size(16);
        e
    }

    fn middlegame() -> BoardState {
        BoardState::from_fen("r1bq1rk1/pp2bppp/2n1pn2/2pp4/3P1B2/2PBPN2/PP1N1PPP/R2QK2R w KQ - 0 12").unwrap()
    }

    #[test]
    fn ponder_runs_without_a_time_limit_until_stopped() {
        let _g = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = Pondering::new(small_engine());
        p.start(middlegame());
        thread::sleep(Duration::from_millis(1500));
        assert!(p.is_active(), "a ponder search must keep running; it has no time limit");
        let t = Instant::now();
        p.stop();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(!p.is_active());
    }

    #[test]
    fn ponder_search_warms_the_table_for_the_real_search() {
        let _g = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
        let engine = small_engine();
        let mut after_ponder_move = middlegame();
        // The reply the "opponent" then plays.
        after_ponder_move.make_move_uci("d1c2").unwrap();
        let mut after_reply = after_ponder_move.clone();
        after_reply.make_move_uci("a7a6").unwrap();

        // Cold: nodes needed to finish depth 8 from an empty table.
        engine.new_game();
        let cold = engine.search_quiet(after_reply.clone(), 8, None).nodes;

        // Warm: ponder the position before the reply for a while, then search after it.
        engine.new_game();
        let mut p = Pondering::new(Arc::clone(&engine));
        p.start(after_ponder_move);
        thread::sleep(Duration::from_millis(3000));
        p.stop();
        let warm = engine.search_quiet(after_reply, 8, None).nodes;
        assert!(warm < cold, "warm search ({warm} nodes) should need fewer nodes than cold ({cold})");
    }

    #[test]
    fn stop_survives_the_stop_flag_reset_race() {
        let _g = HEAVY.lock().unwrap_or_else(|e| e.into_inner());
        let engine = small_engine();
        let mut p = Pondering::new(Arc::clone(&engine));
        PRE_SEARCH_DELAY_MS.store(400, Ordering::SeqCst);
        p.start(middlegame());
        thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        p.stop();
        let took = t.elapsed();
        PRE_SEARCH_DELAY_MS.store(0, Ordering::SeqCst);
        assert!(took < Duration::from_secs(5), "stop() took {took:?}: the stop signal was lost");
        assert!(took >= Duration::from_millis(250), "hook did not engage ({took:?})");
    }
}
