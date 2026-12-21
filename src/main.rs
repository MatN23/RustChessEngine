mod adaptive;
mod nnue;
mod board;
mod bitboard;
mod brilliance;
mod difficulty;
mod move_picker;
mod movegen;
mod search;
mod eval;
mod zobrist;
mod opening_book;
mod ponder;
mod uci;

fn main() {
    let mut engine = uci::UCIEngine::new();
    engine.run();
}