//! Perft regression suite: node counts from the Chess Programming Wiki reference positions.
//! Any mismatch means move generation is wrong; nothing else in the engine matters until
//! this passes.

use chess_engine::board::BoardState;
use chess_engine::movegen::MoveGenerator;

fn perft(board: &BoardState, depth: u32) -> u64 {
    if depth == 0 {
        return 1;
    }
    let moves = MoveGenerator::generate_legal_moves(board);
    if depth == 1 {
        return moves.len() as u64;
    }
    moves
        .into_iter()
        .map(|mv| {
            let mut child = board.clone();
            child.make_move(&mv);
            perft(&child, depth - 1)
        })
        .sum()
}

fn check(name: &str, fen: &str, expected: &[u64]) {
    let board = BoardState::from_fen(fen).expect(name);
    for (i, &want) in expected.iter().enumerate() {
        let depth = i as u32 + 1;
        assert_eq!(perft(&board, depth), want, "{name}: perft({depth}) mismatch");
    }
}

#[test]
fn startpos() {
    check("startpos", "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1", &[20, 400, 8902, 197281, 4865609]);
}

#[test]
fn kiwipete() {
    check("kiwipete", "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", &[48, 2039, 97862, 4085603]);
}

#[test]
fn position3_endgame_ep_pins() {
    check("pos3", "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1", &[14, 191, 2812, 43238, 674624, 11030083]);
}

#[test]
fn position4_promotions_castling() {
    check("pos4", "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1", &[6, 264, 9467, 422333, 15833292]);
}

#[test]
fn position4_mirrored() {
    check("pos4m", "r2q1rk1/pP1p2pp/Q4n2/bbp1p3/Np6/1B3NBn/pPPP1PPP/R3K2R b KQ - 0 1", &[6, 264, 9467, 422333]);
}

#[test]
fn position5() {
    check("pos5", "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8", &[44, 1486, 62379, 2103487]);
}

#[test]
fn position6() {
    check("pos6", "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10", &[46, 2079, 89890, 3894594]);
}

#[test]
fn en_passant_discovered_check() {
    // The classic horizontal en-passant pin: capturing e.p. would expose the king.
    check("ep-pin", "8/8/8/8/k2Pp2Q/8/8/3K4 b - d3 0 1", &[6, 136, 863, 20471]);
}

#[test]
fn castling_rights_and_attacked_squares() {
    check("castle", "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", &[26, 568, 13744, 314346]);
}

#[test]
fn promotions_all_types() {
    check("promo", "n1n5/PPPk4/8/8/8/8/4Kppp/5N1N b - - 0 1", &[24, 496, 9483, 182838]);
}
