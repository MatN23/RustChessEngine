use crate::board::{BoardState, Piece, Color, PIECE_VALUES};
use crate::bitboard::*;

// 
// PROFESSIONAL EVALUATION WEIGHTS (Stockfish-Calibrated)
// 

// Material (tournament-tested values)
const PAWN_VALUE: i32 = 100;
const KNIGHT_VALUE: i32 = 325;
const BISHOP_VALUE: i32 = 335;
const ROOK_VALUE: i32 = 500;
const QUEEN_VALUE: i32 = 975;

// Positional Weights
const BISHOP_PAIR_BONUS: i32 = 55;
const ROOK_OPEN_FILE: i32 = 35;
const ROOK_SEMI_OPEN: i32 = 20;
const ROOK_SEVENTH_RANK: i32 = 30;
const CONNECTED_ROOKS: i32 = 20;
const KNIGHT_OUTPOST: i32 = 40;
const BISHOP_LONG_DIAGONAL: i32 = 25;
const BAD_BISHOP_PENALTY: i32 = 25;
const FIANCHETTO_BONUS: i32 = 18;

// Pawn Structure (significantly heavier penalties)
const DOUBLED_PAWN: i32 = 25;
const ISOLATED_PAWN: i32 = 30;
const BACKWARD_PAWN: i32 = 20;
const PASSED_PAWN_BONUS: [i32; 8] = [0, 8, 15, 30, 55, 90, 180, 0];
const PROTECTED_PASSED_PAWN: [i32; 8] = [0, 4, 8, 14, 22, 35, 50, 0];
const CANDIDATE_PASSED: [i32; 8] = [0, 8, 12, 22, 38, 60, 100, 0];
const PAWN_CHAIN_BONUS: i32 = 10;

// King Safety (much stronger)
const PAWN_SHIELD_BONUS: i32 = 20;
const OPEN_FILE_NEAR_KING: i32 = 35;
const KING_ZONE_ATTACK: i32 = 15;
const CASTLING_RIGHTS_BONUS: i32 = 35;
// Indexed by summed attacker weight (N/B=2, R=3, Q=5). Previously topped out at 1200cp, so one queen
// touching the king zone scored -700. Values here are UNTUNED placeholders; tune with Texel/SPSA.
const KING_ATTACK_WEIGHT: [i32; 8] = [0, 0, 2, 8, 18, 32, 50, 75];


// Space and Mobility (much stronger mobility)
const SPACE_BONUS: i32 = 3;
const SAFE_MOBILITY_BONUS: i32 = 5;
const KNIGHT_MOBILITY: i32 = 7;
const BISHOP_MOBILITY: i32 = 5;
const ROOK_MOBILITY: i32 = 4;
const QUEEN_MOBILITY: i32 = 2;

// Tempo
const TEMPO_BONUS: i32 = 20;

// Connectivity (pieces protecting each other)
const CONNECTIVITY_BONUS: i32 = 4;

// Piece-Square Tables (Stockfish-Calibrated)
// Board layout: a1=0, b1=1, ..., h1=7, a2=8, ..., h8=63
// Tables are from White's perspective and flipped for Black

const PAWN_PST_MG: [i32; 64] = [
      0,   0,   0,   0,   0,   0,   0,   0,  // rank 1 (impossible)
     98, 134,  61,  95,  68, 126,  34, -11,  // rank 7
     -6,   7,  26,  31,  65,  56,  25, -20,  // rank 6
    -14,  13,   6,  21,  23,  12,  17, -23,  // rank 5
    -27,  -2,  -5,  12,  17,   6,  10, -25,  // rank 4
    -26,  -4,  -4, -10,   3,   3,  33, -12,  // rank 3
    -35,  -1, -20, -23, -15,  24,  38, -22,  // rank 2
      0,   0,   0,   0,   0,   0,   0,   0,  // rank 1 (impossible)
];

const PAWN_PST_EG: [i32; 64] = [
      0,   0,   0,   0,   0,   0,   0,   0,
    178, 173, 158, 134, 147, 132, 165, 187,
     94, 100,  85,  67,  56,  53,  82,  84,
     32,  24,  13,   5,  -2,   4,  17,  17,
     13,   9,  -3,  -7,  -7,  -8,   3,  -1,
      4,   7,  -6,   1,   0,  -5,  -1,  -8,
     13,   8,   8,  10,  13,   0,   2,  -7,
      0,   0,   0,   0,   0,   0,   0,   0,
];

const KNIGHT_PST_MG: [i32; 64] = [
   -167, -89, -34, -49,  61, -97, -15,-107,
    -73, -41,  72,  36,  23,  62,   7, -17,
    -47,  60,  37,  65,  84, 129,  73,  44,
     -9,  17,  19,  53,  37,  69,  18,  22,
    -13,   4,  16,  13,  28,  19,  21,  -8,
    -23,  -9,  12,  10,  19,  17,  25, -16,
    -29, -53, -12,  -3,  -1,  18, -14, -19,
   -105, -21, -58, -33, -17, -28, -19, -23,
];

const KNIGHT_PST_EG: [i32; 64] = [
    -58, -38, -13, -28, -31, -27, -63, -99,
    -25,  -8, -25,  -2,  -9, -25, -24, -52,
    -24, -20,  10,   9,  -1,  -9, -19, -41,
    -17,   3,  22,  22,  22,  11,   8, -18,
    -18,  -6,  16,  25,  16,  17,   4, -18,
    -23,  -3,  -1,  15,  10,  -3, -20, -22,
    -42, -20, -10,  -5,  -2, -20, -23, -44,
    -29, -51, -23, -15, -22, -18, -50, -64,
];

const BISHOP_PST_MG: [i32; 64] = [
    -29,   4, -82, -37, -25, -42,   7,  -8,
    -26,  16, -18, -13,  30,  59,  18, -47,
    -16,  37,  43,  40,  35,  50,  37,  -2,
     -4,   5,  19,  50,  37,  37,   7,  -2,
     -6,  13,  13,  26,  34,  12,  10,   4,
      0,  15,  15,  15,  14,  27,  18,  10,
      4,  15,  16,   0,   7,  21,  33,   1,
    -33,  -3, -14, -21, -13, -12, -39, -21,
];

const BISHOP_PST_EG: [i32; 64] = [
    -14, -21, -11,  -8,  -7,  -9, -17, -24,
     -8,  -4,   7, -12,  -3, -13,  -4, -14,
      2,  -8,   0,  -1,  -2,   6,   0,   4,
     -3,   9,  12,   9,  14,  10,   3,   2,
     -6,   3,  13,  19,   7,  10,  -3,  -9,
    -12,  -3,   8,  10,  13,   3,  -7, -15,
    -14, -18,  -7,  -1,   4,  -9, -15, -27,
    -23,  -9, -23,  -5,  -9, -16,  -5, -17,
];

const ROOK_PST_MG: [i32; 64] = [
     32,  42,  32,  51,  63,   9,  31,  43,
     27,  32,  58,  62,  80,  67,  26,  44,
     -5,  19,  26,  36,  17,  45,  61,  16,
    -24, -11,   7,  26,  24,  35,  -8, -20,
    -36, -26, -12,  -1,   9,  -7,   6, -23,
    -45, -25, -16, -17,   3,   0,  -5, -33,
    -44, -16, -20,  -9,  -1,  11,  -6, -71,
    -19, -13,   1,  17,  16,   7, -37, -26,
];

const ROOK_PST_EG: [i32; 64] = [
     13,  10,  18,  15,  12,  12,   8,   5,
     11,  13,  13,  11,  -3,   3,   8,   3,
      7,   7,   7,   5,   4,  -3,  -5,  -3,
      4,   3,  13,   1,   2,   1,  -1,   2,
      3,   5,   8,   4,  -5,  -6,  -8, -11,
     -4,   0,  -5,  -1,  -7, -12,  -8, -16,
     -6,  -6,   0,   2,  -9,  -9, -11,  -3,
     -9,   2,   3,  -1,  -5, -13,   4, -20,
];

const QUEEN_PST_MG: [i32; 64] = [
    -28,   0,  29,  12,  59,  44,  43,  45,
    -24, -39,  -5,   1, -16,  57,  28,  54,
    -13, -17,   7,   8,  29,  56,  47,  57,
    -27, -27, -16, -16,  -1,  17,  -2,   1,
     -9, -26,  -9, -10,  -2,  -4,   3,  -3,
    -14,   2, -11,  -2,  -5,   2,  14,   5,
    -35,  -8,  11,   2,   8,  15,  -3,   1,
     -1, -18,  -9,  10, -15, -25, -31, -50,
];

const QUEEN_PST_EG: [i32; 64] = [
     -9,  22,  22,  27,  27,  19,  10,  20,
    -17,  20,  32,  41,  58,  25,  30,   0,
    -20,   6,   9,  49,  47,  35,  19,   9,
      3,  22,  24,  45,  57,  40,  57,  36,
    -18,  28,  19,  47,  31,  34,  39,  23,
    -16, -27,  15,   6,   9,  17,  10,   5,
    -22, -23, -30, -16, -16, -23, -36, -32,
    -33, -28, -22, -43,  -5, -32, -20, -41,
];

const KING_PST_MG: [i32; 64] = [
    -65,  23,  16, -15, -56, -34,   2,  13,
     29,  -1, -20,  -7,  -8,  -4, -38, -29,
     -9,  24,   2, -16, -20,   6,  22, -22,
    -17, -20, -12, -27, -30, -25, -14, -36,
    -49,  -1, -27, -39, -46, -44, -33, -51,
    -14, -14, -22, -46, -44, -30, -15, -27,
      1,   7,  -8, -64, -43, -16,   9,   8,
    -15,  36,  12, -54,   8, -28,  24,  14,
];

const KING_PST_EG: [i32; 64] = [
    -74, -35, -18, -18, -11,  15,   4, -17,
    -12,  17,  14,  17,  17,  38,  23,  11,
     10,  17,  23,  15,  20,  45,  44,  13,
     -8,  22,  24,  27,  26,  33,  26,   3,
    -18,  -4,  21,  24,  27,  23,   9, -11,
    -19,  -3,  11,  21,  23,  16,   7,  -9,
    -27, -11,   4,  13,  14,   4,  -5, -17,
    -53, -34, -21, -11, -28, -14, -24, -43,
];

/// Squares that must be free of enemy pawns for a pawn to be passed (its file and both neighbours,
/// all ranks ahead of it), and the squares straight ahead of it on its own file. Index: [white=0 /
/// black=1][square].
struct PawnMasks {
    passed_ahead: [[Bitboard; 64]; 2],
    file_ahead: [[Bitboard; 64]; 2],
}

const fn build_pawn_masks() -> PawnMasks {
    let mut passed_ahead = [[0u64; 64]; 2];
    let mut file_ahead = [[0u64; 64]; 2];
    let mut sq = 0usize;
    while sq < 64 {
        let file = sq % 8;
        let rank = sq / 8;
        let mut r = rank + 1;
        while r < 8 {
            if file > 0 {
                passed_ahead[0][sq] |= 1u64 << (r * 8 + file - 1);
            }
            passed_ahead[0][sq] |= 1u64 << (r * 8 + file);
            if file < 7 {
                passed_ahead[0][sq] |= 1u64 << (r * 8 + file + 1);
            }
            file_ahead[0][sq] |= 1u64 << (r * 8 + file);
            r += 1;
        }
        let mut r = 0;
        while r < rank {
            if file > 0 {
                passed_ahead[1][sq] |= 1u64 << (r * 8 + file - 1);
            }
            passed_ahead[1][sq] |= 1u64 << (r * 8 + file);
            if file < 7 {
                passed_ahead[1][sq] |= 1u64 << (r * 8 + file + 1);
            }
            file_ahead[1][sq] |= 1u64 << (r * 8 + file);
            r += 1;
        }
        sq += 1;
    }
    PawnMasks { passed_ahead, file_ahead }
}

static PAWN_MASKS: PawnMasks = build_pawn_masks();

pub struct Evaluator;

/// Per-thread evaluation cache keyed by the position hash.
///
/// `evaluate` is a pure function of the piece placement, the side to move and the castling rights
/// (all covered by the Zobrist hash) plus the fifty-move draw rule (checked before the cache is
/// used), so a hit returns exactly what a fresh evaluation would. It is by far the most expensive
/// part of a node, and the same position is reached again and again through transpositions and in
/// the quiescence search.
mod eval_cache {
    use std::cell::UnsafeCell;

    #[derive(Clone, Copy)]
    struct Entry {
        key: u64,
        score: i32,
        tactical: bool,
        valid: bool,
    }

    const EMPTY: Entry = Entry { key: 0, score: 0, tactical: false, valid: false };
    /// 2^18 entries * 16 bytes = 4 MiB per search thread.
    const SIZE: usize = 1 << 18;

    thread_local! {
        static CACHE: UnsafeCell<Box<[Entry]>> = UnsafeCell::new(vec![EMPTY; SIZE].into_boxed_slice());
    }

    #[cfg(test)]
    pub static VERIFY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    #[inline]
    pub fn get_or_compute(key: u64, compute: impl FnOnce() -> (i32, bool)) -> (i32, bool) {
        CACHE.with(|cell| {
            // SAFETY: the cache is thread-local and `compute` never touches it, so there is no
            // other reference to the table while this one is alive.
            let table = unsafe { &mut *cell.get() };
            let slot = &mut table[(key as usize) & (SIZE - 1)];
            if slot.valid && slot.key == key {
                let hit = (slot.score, slot.tactical);
                #[cfg(test)]
                if VERIFY.load(std::sync::atomic::Ordering::Relaxed) {
                    assert_eq!(compute(), hit, "evaluation cache returned a stale value for hash {key:#x}");
                }
                return hit;
            }
            let (score, tactical) = compute();
            *slot = Entry { key, score, tactical, valid: true };
            (score, tactical)
        })
    }
}

/// Percent weight applied to each evaluation term, in `term_breakdown` order:
/// [material+PST, pawn_structure, mobility, king_safety, space, rook, bishop,
///  knight, tempo, connectivity, hanging].
///
/// Fitted against Stockfish on ~2,300 natural midgame positions: the full-strength
/// pawn-structure, king-safety, space, rook and knight terms were anti-correlated
/// with Stockfish's judgement and pushed the engine into positions its own
/// evaluation over-rewarded (it believed it was +100..+240 while Stockfish had it at
/// -50..-350 for ~40 plies of the middlegame). Halving them scored 75% in a 16-game
/// head-to-head against the previous weights (25% weights: 62.5%, regression fit: 56%).
const EVAL_WEIGHTS: [i32; 11] = [100, 50, 100, 50, 50, 50, 100, 50, 100, 100, 100];

impl Evaluator {
    /// Per-term breakdown (White perspective) written to stderr; used by the `evalterms` UCI command.
    pub fn debug_terms(board: &BoardState) {
        let phase = Self::game_phase(board);
        let (mg, eg) = Self::material_and_pst(board);
        eprintln!("phase={} material+pst mg={} eg={} tapered={}", phase, mg, eg, Self::tapered_eval(mg, eg, phase));
        eprintln!("pawn_structure   {}", Self::pawn_structure(board, phase));
        eprintln!("passed_pawns     {}", Self::passed_pawn_evaluation(board, phase));
        eprintln!("pawn_chains      {}", Self::pawn_chains(board, phase));
        let wa = build_attack_map(board, 0, &ATTACK_TABLES);
        let ba = build_attack_map(board, 1, &ATTACK_TABLES);
        eprintln!("mobility         {}", Self::piece_mobility_safe(board, phase, wa, ba));
        eprintln!("king_safety      {}", Self::king_safety_advanced(board, phase));
        eprintln!("space            {}", Self::space_evaluation(board, phase, wa, ba));
        eprintln!("rook             {}", Self::rook_evaluation(board));
        eprintln!("bishop           {}", Self::bishop_evaluation(board));
        eprintln!("knight           {}", Self::knight_evaluation(board));
        eprintln!("tempo            {}", Self::tempo_bonus(board));
        eprintln!("connectivity     {}", Self::piece_connectivity(board, phase, wa, ba));
        eprintln!("hanging_pieces   {}", Self::hanging_piece_evaluation(board, wa, ba).0);
    }

    pub fn evaluate(board: &BoardState) -> i32 {
        Self::evaluate_with_tactical_info(board).0
    }

    /// Per-term contributions from White's point of view, in this order:
    /// [material+PST (tapered), pawn_structure, mobility, king_safety, space, rook,
    ///  bishop, knight, tempo, connectivity, hanging]. Used by the tuning tools.
    pub fn term_breakdown(board: &BoardState) -> [i32; 11] {
        let phase = Self::game_phase(board);
        let (mg, eg) = Self::material_and_pst(board);
        let wa = build_attack_map(board, 0, &ATTACK_TABLES);
        let ba = build_attack_map(board, 1, &ATTACK_TABLES);
        [
            Self::tapered_eval(mg, eg, phase),
            Self::pawn_structure(board, phase),
            Self::piece_mobility_safe(board, phase, wa, ba),
            Self::king_safety_advanced(board, phase),
            Self::space_evaluation(board, phase, wa, ba),
            Self::rook_evaluation(board),
            Self::bishop_evaluation(board),
            Self::knight_evaluation(board),
            Self::tempo_bonus(board),
            Self::piece_connectivity(board, phase, wa, ba),
            Self::hanging_piece_evaluation(board, wa, ba).0,
        ]
    }

    /// Returns the side-to-move evaluation and whether that side has an
    /// unprotected piece that the opponent can win in a static exchange.
    /// Sharing this result avoids rebuilding attack maps in the search.
    pub fn evaluate_with_tactical_info(board: &BoardState) -> (i32, bool) {
        // The fifty-move rule is not part of the position hash, so it bypasses the cache.
        if board.halfmove_clock >= 100 {
            return (0, false);
        }
        eval_cache::get_or_compute(board.hash, || Self::evaluate_uncached(board))
    }

    fn evaluate_uncached(board: &BoardState) -> (i32, bool) {
        // Quick draw detection
        if board.is_insufficient_material() || board.halfmove_clock >= 100 {
            return (0, false);
        }

        let phase = Self::game_phase(board);
        
        // Core evaluation components
        let (mg_score, eg_score) = Self::material_and_pst(board);
        let w = &EVAL_WEIGHTS;
        let mut score = Self::tapered_eval(mg_score, eg_score, phase) * w[0] / 100;

        // Positional evaluation
        score += Self::pawn_structure(board, phase) * w[1] / 100;
        // Attack maps are used by four terms; build them once per evaluation.
        let white_attacks = build_attack_map(board, 0, &ATTACK_TABLES);
        let black_attacks = build_attack_map(board, 1, &ATTACK_TABLES);
        score += Self::piece_mobility_safe(board, phase, white_attacks, black_attacks) * w[2] / 100;
        score += Self::king_safety_advanced(board, phase) * w[3] / 100;
        score += Self::space_evaluation(board, phase, white_attacks, black_attacks) * w[4] / 100;
        score += Self::rook_evaluation(board) * w[5] / 100;
        score += Self::bishop_evaluation(board) * w[6] / 100;
        score += Self::knight_evaluation(board) * w[7] / 100;
        score += Self::tempo_bonus(board) * w[8] / 100;
        score += Self::piece_connectivity(board, phase, white_attacks, black_attacks) * w[9] / 100;
        let (hanging_score, side_to_move_has_hanging_piece) =
            Self::hanging_piece_evaluation(board, white_attacks, black_attacks);
        score += hanging_score * w[10] / 100;

        // Return from side-to-move perspective, while preserving the tactical
        // danger signal for selective-search safeguards.
        let side_to_move_score = if board.side_to_move == Color::Black {
            -score
        } else {
            score
        };
        (side_to_move_score, side_to_move_has_hanging_piece)
    }


    /// True when `color` has an attacked, undefended non-king piece that
    /// appears to lose material in a static exchange. Used to protect defensive
    /// moves from shallow forward pruning.
    pub fn has_unprotected_attacked_piece(board: &BoardState, color: Color) -> bool {
        let victim_color = color as usize;
        let enemy_attacks = build_attack_map(board, 1 - victim_color, &ATTACK_TABLES);
        let own_attacks = build_attack_map(board, victim_color, &ATTACK_TABLES);
        Self::hanging_piece_risk(board, victim_color, enemy_attacks, own_attacks) > 0
    }

    /// Fractional, side-to-move-aware penalty for immediately capturable
    /// undefended pieces. SEE is a tactical approximation, not a legal-move
    /// proof, so this deliberately contributes only part of the estimated gain.
    fn hanging_piece_evaluation(
        board: &BoardState,
        white_attacks: Bitboard,
        black_attacks: Bitboard,
    ) -> (i32, bool) {
        let white_risk = Self::hanging_piece_risk(
            board, Color::White as usize, black_attacks, white_attacks,
        );
        let black_risk = Self::hanging_piece_risk(
            board, Color::Black as usize, white_attacks, black_attacks,
        );

        // `white_risk` is the value of WHITE pieces that Black attacks (and vice versa). The
        // attacker only collects if it is on the move; otherwise the victim's side can still
        // save the piece, so the threat is worth much less. (The weights used to be attached to
        // the victim's side, which made a mere threat look better than capturing the piece.)
        let white_attacker_weight = if board.side_to_move == Color::White { 65 } else { 20 };
        let black_attacker_weight = if board.side_to_move == Color::Black { 65 } else { 20 };
        let evaluation =
            (black_risk * white_attacker_weight - white_risk * black_attacker_weight) / 100;
        let side_to_move_has_hanging_piece = if board.side_to_move == Color::White {
            white_risk > 0
        } else {
            black_risk > 0
        };

        (evaluation, side_to_move_has_hanging_piece)
    }

    fn hanging_piece_risk(
        board: &BoardState,
        victim_color: usize,
        enemy_attack_map: Bitboard,
        own_attack_map: Bitboard,
    ) -> i32 {
        let attacker_color = 1 - victim_color;
        let mut total_risk = 0;

        // Pawns through queens; king safety is handled separately.
        for piece_type in 1..=5 {
            let mut victims = board.pieces[victim_color][piece_type] & enemy_attack_map;
            while victims != 0 {
                let (remaining, square_opt) = pop_lsb(victims);
                victims = remaining;
                let square = square_opt.unwrap();
                let target_bit = 1u64 << square;

                // Ignore defended pieces; this term targets obvious loose pieces.
                if own_attack_map & target_bit != 0 {
                    continue;
                }

                let mut candidates = Self::attackers_to(
                    board, square, board.all_pieces, &ATTACK_TABLES,
                ) & board.color_bb[attacker_color];
                let mut best_gain = 0;
                while candidates != 0 {
                    let (rest, attacker_square) = pop_lsb(candidates);
                    candidates = rest;
                    let gain = Self::see(
                        board,
                        attacker_square.unwrap(),
                        square,
                        piece_type,
                        attacker_color,
                    );
                    best_gain = best_gain.max(gain);
                }

                if best_gain > 0 {
                    total_risk += best_gain;
                }
            }
        }

        total_risk.min(2000)
    }

    //  SEE - Static Exchange Evaluation (Swap List)
    
    /// Piece values indexed by piece type for SEE (same order as Piece enum).
    /// Index 0 = Empty, 1 = Pawn, 2 = Knight, 3 = Bishop, 4 = Rook, 5 = Queen, 6 = King.
    const SEE_VALUES: [i32; 7] = [0, 100, 320, 330, 500, 900, 20000];

    /// Returns a bitboard of ALL pieces (both colors) that attack `square`
    /// given the supplied `occupied` mask. Recomputing with an updated occupancy
    /// is what reveals x-ray / battery attacks after a piece is removed.
    #[inline(always)]
    pub fn attackers_to(board: &BoardState, square: u8, occupied: u64, tables: &AttackTables) -> u64 {
        let all_pawns_w = board.pieces[0][Piece::Pawn as usize];
        let all_pawns_b = board.pieces[1][Piece::Pawn as usize];
        let knights = (board.pieces[0][Piece::Knight as usize]
                     | board.pieces[1][Piece::Knight as usize]) & occupied;
        let kings   = (board.pieces[0][Piece::King as usize]
                     | board.pieces[1][Piece::King as usize]) & occupied;
        let diag_sliders = ((board.pieces[0][Piece::Bishop as usize]
                           | board.pieces[1][Piece::Bishop as usize])
                          | (board.pieces[0][Piece::Queen as usize]
                           | board.pieces[1][Piece::Queen as usize])) & occupied;
        let orth_sliders = ((board.pieces[0][Piece::Rook as usize]
                           | board.pieces[1][Piece::Rook as usize])
                          | (board.pieces[0][Piece::Queen as usize]
                           | board.pieces[1][Piece::Queen as usize])) & occupied;

        // Reverse-lookup: "which pawns attack this square?"
        // White pawns that attack `square` are found via black's pawn-attack pattern.
        let pawn_att = (tables.pawn_attacks[1][square as usize] & all_pawns_w)
                     | (tables.pawn_attacks[0][square as usize] & all_pawns_b);

        pawn_att
            | (tables.knight_attacks[square as usize] & knights)
            | (tables.get_bishop_attacks(square, occupied) & diag_sliders)
            | (tables.get_rook_attacks(square, occupied)   & orth_sliders)
            | (tables.king_attacks[square as usize]   & kings)
    }

    /// Among the bits set in `attackers`, find the square of the least valuable
    /// piece belonging to `color`. Returns `(square, piece_type_index)` or None.
    #[inline(always)]
    fn find_least_valuable_attacker_from(
        attackers: u64,
        board: &BoardState,
        color: usize,
    ) -> Option<(u8, usize)> {
        // Iterate in LVA order: Pawn(1) -> Knight(2) -> Bishop(3) -> Rook(4) -> Queen(5) -> King(6)
        for pt in 1..=6usize {
            let subset = attackers & board.pieces[color][pt];
            if subset != 0 {
                let sq = subset.trailing_zeros() as u8;
                return Some((sq, pt));
            }
        }
        None
    }

    /// Full swap-list SEE for a capture move from `from` -> `to`.
    ///
    /// `target_piece` is the piece type index (1-6) of the piece currently on `to`
    /// (the initial victim). `side` is the color (0/1) of the side making the
    /// initial capture (i.e., the side that owns the piece on `from`).
    ///
    /// Returns the net material gain from the perspective of `side`.
    pub fn see(board: &BoardState, from: u8, to: u8, target_piece: usize, side: usize) -> i32 {
        let tables = &ATTACK_TABLES;

        // Swap list on the stack (max 32 captures in a chain is more than enough).
        let mut gain: [i32; 32] = [0; 32];
        let mut depth: usize = 0;

        // The moving piece is the attacker piece that starts the sequence.
        let attacker_piece = {
            let mut found = 0usize;
            for pt in 1..=6usize {
                if board.pieces[side][pt] & (1u64 << from) != 0 {
                    found = pt;
                    break;
                }
            }
            found
        };
        if attacker_piece == 0 {
            return 0;
        }

        // Initial gain: we capture target_piece.
        gain[0] = Self::SEE_VALUES[target_piece];

        // Simulated occupancy - remove the initial attacker.
        let mut occupied = board.all_pieces & !(1u64 << from);

        // The piece now sitting on `to` (i.e., the attacker that just moved).
        let mut current_piece_value = Self::SEE_VALUES[attacker_piece];

        // Side that gets to recapture next.
        let mut side_to_move = 1 - side;

        // Recompute attackers to `to` with updated occupancy (reveals x-rays).
        let mut all_attackers = Self::attackers_to(board, to, occupied, tables);
        // Only consider pieces still on the board.
        all_attackers &= occupied;

        loop {
            depth += 1;
            if depth >= 32 {
                break;
            }

            // Negamax-style: gain[d] = value_of_piece_just_placed - gain[d-1]
            gain[depth] = current_piece_value - gain[depth - 1];

            // Early prune: if even capturing for free can't improve the position
            // for either side, stop.
            if (-gain[depth - 1]).max(gain[depth]) < 0 {
                break;
            }

            // Find the least valuable attacker for `side_to_move`.
            let (attacker_sq, pt) = match Self::find_least_valuable_attacker_from(
                all_attackers, board, side_to_move,
            ) {
                Some(v) => v,
                None => break, // No more attackers for this side - sequence ends.
            };

            // Don't allow king captures if the opponent still has attackers.
            if pt == Piece::King as usize {
                let opponent = 1 - side_to_move;
                if all_attackers & board.color_bb[opponent] & occupied != 0 {
                    break;
                }
            }

            // Remove the attacker from occupancy (simulates moving it to `to`).
            occupied ^= 1u64 << attacker_sq;
            current_piece_value = Self::SEE_VALUES[pt];

            // Recompute attackers - this is what discovers x-ray sliders.
            all_attackers = Self::attackers_to(board, to, occupied, tables);
            all_attackers &= occupied;

            side_to_move = 1 - side_to_move;
        }

        // Backward propagation (minimax on the gain array).
        // At each depth, the side to move picks the better of:
        //   - stand pat  -> keeps -gain[d-1]
        //   - recapture  -> gets  gain[d]
        while depth > 1 {
            depth -= 1;
            gain[depth - 1] = -((-gain[depth - 1]).max(gain[depth]));
        }

        gain[0]
    }

    /// Evaluate whether a move `mv` has SEE >= `threshold`.
    /// Now handles both captures and quiet moves.
    pub fn see_capture(board: &BoardState, mv: &crate::movegen::Move, threshold: i32) -> bool {
        let (target_piece, side) = if mv.flags == crate::movegen::EP_CAPTURE {
            (Piece::Pawn as usize, if board.side_to_move == Color::White { 0 } else { 1 })
        } else {
            let target = match board.piece_at(mv.to) {
                Some((p, _)) => p as usize,
                None => 0, // Empty square for quiet moves
            };
            let side = if get_bit(board.color_bb[0], mv.from) { 0 } else { 1 };
            (target, side)
        };

        Self::see(board, mv.from, mv.to, target_piece, side) >= threshold
    }

    // 
    // GAME PHASE AND TAPERING
    // 
    
    fn game_phase(board: &BoardState) -> i32 {
        let mut phase = 0;
        phase += count_bits(board.pieces[0][Piece::Knight as usize]) as i32;
        phase += count_bits(board.pieces[1][Piece::Knight as usize]) as i32;
        phase += count_bits(board.pieces[0][Piece::Bishop as usize]) as i32;
        phase += count_bits(board.pieces[1][Piece::Bishop as usize]) as i32;
        phase += count_bits(board.pieces[0][Piece::Rook as usize]) as i32 * 2;
        phase += count_bits(board.pieces[1][Piece::Rook as usize]) as i32 * 2;
        phase += count_bits(board.pieces[0][Piece::Queen as usize]) as i32 * 4;
        phase += count_bits(board.pieces[1][Piece::Queen as usize]) as i32 * 4;
        phase.min(24)
    }

    fn tapered_eval(mg_score: i32, eg_score: i32, phase: i32) -> i32 {
        (mg_score * phase + eg_score * (24 - phase)) / 24
    }

    // 
    // MATERIAL AND PIECE-SQUARE TABLES
    // 
    
    fn material_and_pst(board: &BoardState) -> (i32, i32) {
        let mut mg_score = 0;
        let mut eg_score = 0;

        for color in 0..2 {
            let sign = if color == 0 { 1 } else { -1 };

            for piece_type in 1..=6 {
                let pieces = board.pieces[color][piece_type];
                let count = count_bits(pieces) as i32;
                let material = PIECE_VALUES[piece_type] * count;
                mg_score += sign * material;
                eg_score += sign * material;

                let mut temp = pieces;
                while temp != 0 {
                    let (new_bb, sq) = pop_lsb(temp);
                    temp = new_bb;
                    let square = sq.unwrap();
                    
                    // PST tables are written a8-first (PeSTO layout); squares here are a1=0, so White must be flipped.
                    let pst_sq = if color == 0 { square ^ 56 } else { square };
                    
                    let (mg_bonus, eg_bonus) = match piece_type {
                        1 => (PAWN_PST_MG[pst_sq as usize], PAWN_PST_EG[pst_sq as usize]),
                        2 => (KNIGHT_PST_MG[pst_sq as usize], KNIGHT_PST_EG[pst_sq as usize]),
                        3 => (BISHOP_PST_MG[pst_sq as usize], BISHOP_PST_EG[pst_sq as usize]),
                        4 => (ROOK_PST_MG[pst_sq as usize], ROOK_PST_EG[pst_sq as usize]),
                        5 => (QUEEN_PST_MG[pst_sq as usize], QUEEN_PST_EG[pst_sq as usize]),
                        6 => (KING_PST_MG[pst_sq as usize], KING_PST_EG[pst_sq as usize]),
                        _ => (0, 0),
                    };
                    
                    mg_score += sign * mg_bonus;
                    eg_score += sign * eg_bonus;
                }
            }
        }

        (mg_score, eg_score)
    }

    // 
    // PAWN STRUCTURE
    // 
    
    fn pawn_structure(board: &BoardState, phase: i32) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        // Doubled, isolated, backward pawns
        for file in 0..8 {
            let file_mask = FILE_A << file;
            
            // White doubled pawns
            let white_on_file = count_bits(white_pawns & file_mask);
            if white_on_file > 1 {
                score -= DOUBLED_PAWN * (white_on_file - 1) as i32;
            }

            // Black doubled pawns
            let black_on_file = count_bits(black_pawns & file_mask);
            if black_on_file > 1 {
                score += DOUBLED_PAWN * (black_on_file - 1) as i32;
            }

            // Isolated pawns
            let mut adjacent_files = 0u64;
            if file > 0 {
                adjacent_files |= FILE_A << (file - 1);
            }
            if file < 7 {
                adjacent_files |= FILE_A << (file + 1);
            }

            if (white_pawns & file_mask) != 0 && (white_pawns & adjacent_files) == 0 {
                score -= ISOLATED_PAWN;
            }

            if (black_pawns & file_mask) != 0 && (black_pawns & adjacent_files) == 0 {
                score += ISOLATED_PAWN;
            }
        }

        // Passed pawns
        score += Self::passed_pawn_evaluation(board, phase);
        
        // Pawn chains
        score += Self::pawn_chains(board, phase);

        // Pawn-storm scoring is omitted until castling side and actual attack
        // potential are evaluated rather than inferred from file proximity.

        score
    }

    #[cfg(test)]
    fn passed_pawn_evaluation_reference(board: &BoardState, phase: i32) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        let mut white = white_pawns;
        while white != 0 {
            let (remaining, square_opt) = pop_lsb(white);
            white = remaining;
            let square = square_opt.unwrap();
            let file = square % 8;
            let rank = square / 8;

            let mut enemy_pawns_ahead = 0u64;
            for r in (rank + 1)..8 {
                if file > 0 {
                    enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file - 1);
                }
                enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file);
                if file < 7 {
                    enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file + 1);
                }
            }

            if black_pawns & enemy_pawns_ahead == 0 {
                let mut bonus = PASSED_PAWN_BONUS[rank as usize];
                let mut protection_mask = 0u64;
                if file > 0 && square >= 9 {
                    protection_mask |= 1u64 << (square - 9);
                }
                if file < 7 && square >= 7 {
                    protection_mask |= 1u64 << (square - 7);
                }
                if white_pawns & protection_mask != 0 {
                    bonus += PROTECTED_PASSED_PAWN[rank as usize];
                }

                // A piece in the promotion file can blockade the pawn.
                let mut blockaded = false;
                for r in (rank + 1)..8 {
                    if get_bit(board.all_pieces, r * 8 + file) {
                        blockaded = true;
                        break;
                    }
                }
                if blockaded {
                    bonus /= 2;
                }

                // Use the queening square for king proximity. A distant king
                // must not generate a negative proximity bonus.
                let promotion_square = 56 + file;
                if let Some(king_sq) = board.get_king_square(Color::White) {
                    let distance = ((king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus += ((7 - distance).max(0) * (24 - phase)) / 12;
                }
                if let Some(enemy_king_sq) = board.get_king_square(Color::Black) {
                    let distance = ((enemy_king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((enemy_king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus -= ((7 - distance).max(0) * (24 - phase)) / 8;
                }
                score += bonus;
            }
        }

        let mut black = black_pawns;
        while black != 0 {
            let (remaining, square_opt) = pop_lsb(black);
            black = remaining;
            let square = square_opt.unwrap();
            let file = square % 8;
            let rank = square / 8;

            let mut enemy_pawns_ahead = 0u64;
            for r in 0..rank {
                if file > 0 {
                    enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file - 1);
                }
                enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file);
                if file < 7 {
                    enemy_pawns_ahead = set_bit(enemy_pawns_ahead, r * 8 + file + 1);
                }
            }

            if white_pawns & enemy_pawns_ahead == 0 {
                let relative_rank = (7 - rank) as usize;
                let mut bonus = PASSED_PAWN_BONUS[relative_rank];
                let mut protection_mask = 0u64;
                if file > 0 && square + 7 < 64 {
                    protection_mask |= 1u64 << (square + 7);
                }
                if file < 7 && square + 9 < 64 {
                    protection_mask |= 1u64 << (square + 9);
                }
                if black_pawns & protection_mask != 0 {
                    bonus += PROTECTED_PASSED_PAWN[relative_rank];
                }

                let mut blockaded = false;
                for r in 0..rank {
                    if get_bit(board.all_pieces, r * 8 + file) {
                        blockaded = true;
                        break;
                    }
                }
                if blockaded {
                    bonus /= 2;
                }

                let promotion_square = file;
                if let Some(king_sq) = board.get_king_square(Color::Black) {
                    let distance = ((king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus += ((7 - distance).max(0) * (24 - phase)) / 12;
                }
                if let Some(enemy_king_sq) = board.get_king_square(Color::White) {
                    let distance = ((enemy_king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((enemy_king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus -= ((7 - distance).max(0) * (24 - phase)) / 8;
                }
                score -= bonus;
            }
        }
        score
    }

    //  Pawn Storm Evaluation
    fn passed_pawn_evaluation(board: &BoardState, phase: i32) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        let mut white = white_pawns;
        while white != 0 {
            let (remaining, square_opt) = pop_lsb(white);
            white = remaining;
            let square = square_opt.unwrap();
            let file = square % 8;
            let rank = square / 8;

            let enemy_pawns_ahead = PAWN_MASKS.passed_ahead[0][square as usize];

            if black_pawns & enemy_pawns_ahead == 0 {
                let mut bonus = PASSED_PAWN_BONUS[rank as usize];
                let mut protection_mask = 0u64;
                if file > 0 && square >= 9 {
                    protection_mask |= 1u64 << (square - 9);
                }
                if file < 7 && square >= 7 {
                    protection_mask |= 1u64 << (square - 7);
                }
                if white_pawns & protection_mask != 0 {
                    bonus += PROTECTED_PASSED_PAWN[rank as usize];
                }

                // A piece in the promotion file can blockade the pawn.
                let blockaded = board.all_pieces & PAWN_MASKS.file_ahead[0][square as usize] != 0;
                if blockaded {
                    bonus /= 2;
                }

                // Use the queening square for king proximity. A distant king
                // must not generate a negative proximity bonus.
                let promotion_square = 56 + file;
                if let Some(king_sq) = board.get_king_square(Color::White) {
                    let distance = ((king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus += ((7 - distance).max(0) * (24 - phase)) / 12;
                }
                if let Some(enemy_king_sq) = board.get_king_square(Color::Black) {
                    let distance = ((enemy_king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((enemy_king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus -= ((7 - distance).max(0) * (24 - phase)) / 8;
                }
                score += bonus;
            }
        }

        let mut black = black_pawns;
        while black != 0 {
            let (remaining, square_opt) = pop_lsb(black);
            black = remaining;
            let square = square_opt.unwrap();
            let file = square % 8;
            let rank = square / 8;

            let enemy_pawns_ahead = PAWN_MASKS.passed_ahead[1][square as usize];

            if white_pawns & enemy_pawns_ahead == 0 {
                let relative_rank = (7 - rank) as usize;
                let mut bonus = PASSED_PAWN_BONUS[relative_rank];
                let mut protection_mask = 0u64;
                if file > 0 && square + 7 < 64 {
                    protection_mask |= 1u64 << (square + 7);
                }
                if file < 7 && square + 9 < 64 {
                    protection_mask |= 1u64 << (square + 9);
                }
                if black_pawns & protection_mask != 0 {
                    bonus += PROTECTED_PASSED_PAWN[relative_rank];
                }

                let blockaded = board.all_pieces & PAWN_MASKS.file_ahead[1][square as usize] != 0;
                if blockaded {
                    bonus /= 2;
                }

                let promotion_square = file;
                if let Some(king_sq) = board.get_king_square(Color::Black) {
                    let distance = ((king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus += ((7 - distance).max(0) * (24 - phase)) / 12;
                }
                if let Some(enemy_king_sq) = board.get_king_square(Color::White) {
                    let distance = ((enemy_king_sq / 8) as i32 - (promotion_square / 8) as i32)
                        .abs()
                        .max(((enemy_king_sq % 8) as i32 - (promotion_square % 8) as i32).abs());
                    bonus -= ((7 - distance).max(0) * (24 - phase)) / 8;
                }
                score -= bonus;
            }
        }
        score
    }

    /// +PAWN_CHAIN_BONUS for every white pawn defended by a white pawn, minus the same for black.
    #[inline]
    fn pawn_chain_score(white_pawns: Bitboard, black_pawns: Bitboard) -> i32 {
        let white_defended = white_pawns & (((white_pawns << 9) & !FILE_A) | ((white_pawns << 7) & !FILE_H));
        let black_defended = black_pawns & (((black_pawns >> 9) & !FILE_H) | ((black_pawns >> 7) & !FILE_A));
        PAWN_CHAIN_BONUS * (count_bits(white_defended) as i32 - count_bits(black_defended) as i32)
    }

    #[cfg(test)]
    fn pawn_chain_score_reference(board: &BoardState) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];
        let tables = &ATTACK_TABLES;
        // White pawn chains - count pawns defended by other pawns
        let mut temp = white_pawns;
        while temp != 0 {
            let (new_bb, sq) = pop_lsb(temp);
            temp = new_bb;
            let square = sq.unwrap();
            
            // Check if defended by a pawn (diagonal behind)
            let pawn_defenders = tables.pawn_attacks[1][square as usize] & white_pawns;
            if pawn_defenders != 0 {
                score += PAWN_CHAIN_BONUS;
            }
        }
        
        // Black pawn chains
        let mut temp = black_pawns;
        while temp != 0 {
            let (new_bb, sq) = pop_lsb(temp);
            temp = new_bb;
            let square = sq.unwrap();
            
            let pawn_defenders = tables.pawn_attacks[0][square as usize] & black_pawns;
            if pawn_defenders != 0 {
                score -= PAWN_CHAIN_BONUS;
            }
        }
        score
    }

    fn pawn_chains(board: &BoardState, _phase: i32) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];
        let tables = &ATTACK_TABLES;

        // Pawns defended by another pawn (the defender stands diagonally behind), counted with shifts.
        score += Self::pawn_chain_score(white_pawns, black_pawns);

        // Backward pawns - pawns that can't advance because enemy pawns control the stop square
        // and no friendly pawns on adjacent files can support them
        for file in 0..8u8 {
            let file_mask = FILE_A << file;
            
            // White backward pawns
            let mut pawns_on_file = white_pawns & file_mask;
            while pawns_on_file != 0 {
                let (new_bb, sq) = pop_lsb(pawns_on_file);
                pawns_on_file = new_bb;
                let square = sq.unwrap();
                let rank = square / 8;
                
                if rank >= 6 { continue; } // 7th rank can't be backward
                
                let stop_square = square + 8;
                
                // Check if enemy pawns attack the stop square
                let stop_attacked = tables.pawn_attacks[1][stop_square as usize] & black_pawns;
                if stop_attacked == 0 { continue; }
                
                // Check if any friendly pawn on adjacent files can support
                let mut has_support = false;
                for adj in [file.wrapping_sub(1), file + 1] {
                    if adj < 8 {
                        let adj_mask = FILE_A << adj;
                        let friendly_adj = white_pawns & adj_mask;
                        // Check if any pawn on adjacent file is on same rank or behind
                        let mut check = friendly_adj;
                        while check != 0 {
                            let (nb, ps) = pop_lsb(check);
                            check = nb;
                            let p_rank = ps.unwrap() / 8;
                            if p_rank <= rank {
                                has_support = true;
                                break;
                            }
                        }
                    }
                    if has_support { break; }
                }
                
                if !has_support {
                    score -= BACKWARD_PAWN;
                }
            }
            
            // Black backward pawns
            let mut pawns_on_file = black_pawns & file_mask;
            while pawns_on_file != 0 {
                let (new_bb, sq) = pop_lsb(pawns_on_file);
                pawns_on_file = new_bb;
                let square = sq.unwrap();
                let rank = square / 8;
                
                if rank <= 1 { continue; }
                
                let stop_square = square - 8;
                
                let stop_attacked = tables.pawn_attacks[0][stop_square as usize] & white_pawns;
                if stop_attacked == 0 { continue; }
                
                let mut has_support = false;
                for adj in [file.wrapping_sub(1), file + 1] {
                    if adj < 8 {
                        let adj_mask = FILE_A << adj;
                        let friendly_adj = black_pawns & adj_mask;
                        let mut check = friendly_adj;
                        while check != 0 {
                            let (nb, ps) = pop_lsb(check);
                            check = nb;
                            let p_rank = ps.unwrap() / 8;
                            if p_rank >= rank {
                                has_support = true;
                                break;
                            }
                        }
                    }
                    if has_support { break; }
                }
                
                if !has_support {
                    score += BACKWARD_PAWN;
                }
            }
        }
        
        score
    }

    fn count_king_zone_attackers(board: &BoardState, king_sq: u8, by_color: Color) -> i32 {
        let tables = &ATTACK_TABLES;
        let king_zone = tables.king_attacks[king_sq as usize] | (1u64 << king_sq);
        let color = by_color as usize;
        
        let mut attackers = 0;
        
        // Weight attackers by piece type - queens are far more dangerous than knights
        let piece_weights: [i32; 6] = [0, 0, 2, 2, 3, 5]; // Pawn, Knight, Bishop, Rook, Queen
        
        for piece_type in 2..=5 {  // Knight to Queen
            let mut pieces = board.pieces[color][piece_type];
            
            while pieces != 0 {
                let (new_bb, sq) = pop_lsb(pieces);
                pieces = new_bb;
                let square = sq.unwrap();
                
                let attacks = match piece_type {
                    2 => tables.knight_attacks[square as usize],
                    3 => tables.get_bishop_attacks(square, board.all_pieces),
                    4 => tables.get_rook_attacks(square, board.all_pieces),
                    5 => tables.get_queen_attacks(square, board.all_pieces),
                    _ => 0,
                };
                
                if (attacks & king_zone) != 0 {
                    attackers += piece_weights[piece_type];
                }
            }
        }
        
        attackers
    }

    // 
    // PIECE-SPECIFIC EVALUATIONS
    // 
    
    fn rook_evaluation(board: &BoardState) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        // White rooks
        let mut rooks = board.pieces[0][Piece::Rook as usize];
        let mut white_rook_files = Vec::new();
        
        while rooks != 0 {
            let (new_bb, sq) = pop_lsb(rooks);
            rooks = new_bb;
            let square = sq.unwrap();
            let file = square % 8;
            let rank = square / 8;
            let file_mask = FILE_A << file;

            white_rook_files.push(file);

            // Open file
            if (white_pawns & file_mask) == 0 && (black_pawns & file_mask) == 0 {
                score += ROOK_OPEN_FILE;
            } 
            // Semi-open file
            else if (white_pawns & file_mask) == 0 {
                score += ROOK_SEMI_OPEN;
            }

            // 7th rank bonus
            if rank == 6 {
                score += ROOK_SEVENTH_RANK;
                if let Some(enemy_king) = board.get_king_square(Color::Black) {
                    if enemy_king / 8 == 7 {
                        score += ROOK_SEVENTH_RANK;
                    }
                }
            }
        }

        // Connected rooks
        if white_rook_files.len() == 2 {
            if white_rook_files[0].abs_diff(white_rook_files[1]) == 1 {
                score += CONNECTED_ROOKS;
            }
        }

        // Black rooks
        let mut rooks = board.pieces[1][Piece::Rook as usize];
        let mut black_rook_files = Vec::new();
        
        while rooks != 0 {
            let (new_bb, sq) = pop_lsb(rooks);
            rooks = new_bb;
            let square = sq.unwrap();
            let file = square % 8;
            let rank = square / 8;
            let file_mask = FILE_A << file;

            black_rook_files.push(file);

            if (white_pawns & file_mask) == 0 && (black_pawns & file_mask) == 0 {
                score -= ROOK_OPEN_FILE;
            } else if (black_pawns & file_mask) == 0 {
                score -= ROOK_SEMI_OPEN;
            }

            if rank == 1 {
                score -= ROOK_SEVENTH_RANK;
                if let Some(enemy_king) = board.get_king_square(Color::White) {
                    if enemy_king / 8 == 0 {
                        score -= ROOK_SEVENTH_RANK;
                    }
                }
            }
        }

        if black_rook_files.len() == 2 {
            if black_rook_files[0].abs_diff(black_rook_files[1]) == 1 {
                score -= CONNECTED_ROOKS;
            }
        }

        score
    }

    fn bishop_evaluation(board: &BoardState) -> i32 {
        let mut score = 0;
        
        // Bishop pair bonus
        let white_bishops = count_bits(board.pieces[0][Piece::Bishop as usize]);
        let black_bishops = count_bits(board.pieces[1][Piece::Bishop as usize]);

        if white_bishops >= 2 {
            score += BISHOP_PAIR_BONUS;
        }
        if black_bishops >= 2 {
            score -= BISHOP_PAIR_BONUS;
        }

        // Bad bishop detection
        score += Self::bad_bishop_penalty(board);
        
        // Fianchetto patterns
        score += Self::fianchetto_patterns(board);

        score
    }
    
    //  Fianchetto Pattern Recognition
    fn fianchetto_patterns(board: &BoardState) -> i32 {
        let mut score = 0;
        let white_bishops = board.pieces[0][Piece::Bishop as usize];
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_bishops = board.pieces[1][Piece::Bishop as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        // White kingside: bishop g2, supported by f2, g3, or h2.
        if get_bit(white_bishops, 14)
            && (get_bit(white_pawns, 13)
                || get_bit(white_pawns, 22)
                || get_bit(white_pawns, 15))
        {
            score += FIANCHETTO_BONUS;
        }
        // White queenside: bishop b2, supported by a2, b3, or c2.
        if get_bit(white_bishops, 9)
            && (get_bit(white_pawns, 8)
                || get_bit(white_pawns, 17)
                || get_bit(white_pawns, 10))
        {
            score += FIANCHETTO_BONUS;
        }
        // Black kingside: bishop g7, supported by f7, g6, or h7.
        if get_bit(black_bishops, 54)
            && (get_bit(black_pawns, 53)
                || get_bit(black_pawns, 46)
                || get_bit(black_pawns, 55))
        {
            score -= FIANCHETTO_BONUS;
        }
        // Black queenside: bishop b7, supported by a7, b6, or c7.
        if get_bit(black_bishops, 49)
            && (get_bit(black_pawns, 48)
                || get_bit(black_pawns, 41)
                || get_bit(black_pawns, 50))
        {
            score -= FIANCHETTO_BONUS;
        }
        score
    }

    fn bad_bishop_penalty(board: &BoardState) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];
        
        // White bishops
        let mut bishops = board.pieces[0][Piece::Bishop as usize];
        while bishops != 0 {
            let (new_bb, sq) = pop_lsb(bishops);
            bishops = new_bb;
            let square = sq.unwrap();
            
            let is_light_square = (square / 8 + square % 8) % 2 == 0;
            
            let mut blocked_count = 0;
            let mut temp_pawns = white_pawns;
            while temp_pawns != 0 {
                let (new_p, p_sq) = pop_lsb(temp_pawns);
                temp_pawns = new_p;
                let pawn_square = p_sq.unwrap();
                let pawn_is_light = (pawn_square / 8 + pawn_square % 8) % 2 == 0;
                
                if pawn_is_light == is_light_square && pawn_square / 8 >= 3 {
                    blocked_count += 1;
                }
            }
            
            if blocked_count >= 4 {
                score -= BAD_BISHOP_PENALTY;
            }
        }
        
        // Black bishops
        let mut bishops = board.pieces[1][Piece::Bishop as usize];
        while bishops != 0 {
            let (new_bb, sq) = pop_lsb(bishops);
            bishops = new_bb;
            let square = sq.unwrap();
            
            let is_light_square = (square / 8 + square % 8) % 2 == 0;
            
            let mut blocked_count = 0;
            let mut temp_pawns = black_pawns;
            while temp_pawns != 0 {
                let (new_p, p_sq) = pop_lsb(temp_pawns);
                temp_pawns = new_p;
                let pawn_square = p_sq.unwrap();
                let pawn_is_light = (pawn_square / 8 + pawn_square % 8) % 2 == 0;
                
                if pawn_is_light == is_light_square && pawn_square / 8 <= 4 {
                    blocked_count += 1;
                }
            }
            
            if blocked_count >= 4 {
                score += BAD_BISHOP_PENALTY;
            }
        }
        
        score
    }

    fn knight_evaluation(board: &BoardState) -> i32 {
        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        // White knight outposts
        let mut knights = board.pieces[0][Piece::Knight as usize];
        while knights != 0 {
            let (new_bb, sq) = pop_lsb(knights);
            knights = new_bb;
            let square = sq.unwrap();
            let rank = square / 8;
            let file = square % 8;

            if rank >= 4 {
                let mut protected = false;
                if file > 0 && square >= 9 && get_bit(white_pawns, square - 9) {
                    protected = true;
                }
                if file < 7 && square >= 7 && get_bit(white_pawns, square - 7) {
                    protected = true;
                }
                
                if protected {
                    score += KNIGHT_OUTPOST;
                    
                    let mut can_be_attacked = false;
                    if file > 0 {
                        let ahead_file = FILE_A << (file - 1);
                        if (black_pawns & ahead_file) != 0 {
                            can_be_attacked = true;
                        }
                    }
                    if file < 7 {
                        let ahead_file = FILE_A << (file + 1);
                        if (black_pawns & ahead_file) != 0 {
                            can_be_attacked = true;
                        }
                    }
                    
                    if !can_be_attacked {
                        score += KNIGHT_OUTPOST / 2;
                    }
                }
            }
        }

        // Black knight outposts
        let mut knights = board.pieces[1][Piece::Knight as usize];
        while knights != 0 {
            let (new_bb, sq) = pop_lsb(knights);
            knights = new_bb;
            let square = sq.unwrap();
            let rank = square / 8;
            let file = square % 8;

            if rank <= 3 {
                let mut protected = false;
                if file > 0 && square < 56 && get_bit(black_pawns, square + 7) {
                    protected = true;
                }
                if file < 7 && square < 56 && get_bit(black_pawns, square + 9) {
                    protected = true;
                }
                
                if protected {
                    score -= KNIGHT_OUTPOST;
                    
                    let mut can_be_attacked = false;
                    if file > 0 {
                        let ahead_file = FILE_A << (file - 1);
                        if (white_pawns & ahead_file) != 0 {
                            can_be_attacked = true;
                        }
                    }
                    if file < 7 {
                        let ahead_file = FILE_A << (file + 1);
                        if (white_pawns & ahead_file) != 0 {
                            can_be_attacked = true;
                        }
                    }
                    
                    if !can_be_attacked {
                        score -= KNIGHT_OUTPOST / 2;
                    }
                }
            }
        }

        score
    }

    fn tempo_bonus(board: &BoardState) -> i32 {
        if board.side_to_move == Color::White {
            TEMPO_BONUS
        } else {
            -TEMPO_BONUS
        }
    }

    // 
    // SAFE MOBILITY (ONLY COUNT SAFE SQUARES)
    // 
    
    fn piece_mobility_safe(board: &BoardState, phase: i32, white_attacks: Bitboard, black_attacks: Bitboard) -> i32 {
        let mut white_mobility = 0;
        let mut black_mobility = 0;
        let tables = &ATTACK_TABLES;

        // Knights - safe mobility
        let mut knights = board.pieces[0][Piece::Knight as usize];
        while knights != 0 {
            let (new_bb, sq) = pop_lsb(knights);
            knights = new_bb;
            let square = sq.unwrap();
            let attacks = tables.knight_attacks[square as usize] & !board.color_bb[0];
            // Include tradeable squares (attacked and defended)
            let safe_attacks = attacks & (!black_attacks | white_attacks);
            white_mobility += count_bits(safe_attacks) as i32 * KNIGHT_MOBILITY;
        }

        let mut knights = board.pieces[1][Piece::Knight as usize];
        while knights != 0 {
            let (new_bb, sq) = pop_lsb(knights);
            knights = new_bb;
            let square = sq.unwrap();
            let attacks = tables.knight_attacks[square as usize] & !board.color_bb[1];
            let safe_attacks = attacks & (!white_attacks | black_attacks);
            black_mobility += count_bits(safe_attacks) as i32 * KNIGHT_MOBILITY;
        }

        // Bishops - safe mobility
        let mut bishops = board.pieces[0][Piece::Bishop as usize];
        while bishops != 0 {
            let (new_bb, sq) = pop_lsb(bishops);
            bishops = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_bishop_attacks(square, board.all_pieces) & !board.color_bb[0];
            let safe_attacks = attacks & (!black_attacks | white_attacks);
            white_mobility += count_bits(safe_attacks) as i32 * BISHOP_MOBILITY;
        }

        let mut bishops = board.pieces[1][Piece::Bishop as usize];
        while bishops != 0 {
            let (new_bb, sq) = pop_lsb(bishops);
            bishops = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_bishop_attacks(square, board.all_pieces) & !board.color_bb[1];
            let safe_attacks = attacks & (!white_attacks | black_attacks);
            black_mobility += count_bits(safe_attacks) as i32 * BISHOP_MOBILITY;
        }

        // Rooks - safe mobility
        let mut rooks = board.pieces[0][Piece::Rook as usize];
        while rooks != 0 {
            let (new_bb, sq) = pop_lsb(rooks);
            rooks = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_rook_attacks(square, board.all_pieces) & !board.color_bb[0];
            let safe_attacks = attacks & !black_attacks;
            white_mobility += count_bits(safe_attacks) as i32 * ROOK_MOBILITY;
        }

        let mut rooks = board.pieces[1][Piece::Rook as usize];
        while rooks != 0 {
            let (new_bb, sq) = pop_lsb(rooks);
            rooks = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_rook_attacks(square, board.all_pieces) & !board.color_bb[1];
            let safe_attacks = attacks & !white_attacks;
            black_mobility += count_bits(safe_attacks) as i32 * ROOK_MOBILITY;
        }

        // Queens - safe mobility
        let mut queens = board.pieces[0][Piece::Queen as usize];
        while queens != 0 {
            let (new_bb, sq) = pop_lsb(queens);
            queens = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_queen_attacks(square, board.all_pieces) & !board.color_bb[0];
            // High-value pieces (Queens/Rooks) only count unattacked squares for safe mobility
            let safe_attacks = attacks & !black_attacks;
            white_mobility += count_bits(safe_attacks) as i32 * QUEEN_MOBILITY;
        }

        let mut queens = board.pieces[1][Piece::Queen as usize];
        while queens != 0 {
            let (new_bb, sq) = pop_lsb(queens);
            queens = new_bb;
            let square = sq.unwrap();
            let attacks = tables.get_queen_attacks(square, board.all_pieces) & !board.color_bb[1];
            // High-value pieces (Queens/Rooks) only count unattacked squares for safe mobility
            let safe_attacks = attacks & !white_attacks;
            black_mobility += count_bits(safe_attacks) as i32 * QUEEN_MOBILITY;
        }

        ((white_mobility - black_mobility) * phase) / 24
    }

    // 
    // SPACE EVALUATION
    // 
    
    fn space_evaluation(board: &BoardState, phase: i32, white_control: Bitboard, black_control: Bitboard) -> i32 {
        // Space matters more in middlegame
        if phase < 12 {
            return 0;
        }
        
        // Define center and extended center
        const CENTER: Bitboard = 0x0000001818000000; // e4,d4,e5,d5
        const EXTENDED_CENTER: Bitboard = 0x00003C3C3C3C0000; // Ranks 3-6, files c-f
        
        let white_center = count_bits(white_control & CENTER) as i32;
        let black_center = count_bits(black_control & CENTER) as i32;
        
        let white_extended = count_bits(white_control & EXTENDED_CENTER) as i32;
        let black_extended = count_bits(black_control & EXTENDED_CENTER) as i32;
        
        let center_score = (white_center - black_center) * SPACE_BONUS * 2;
        let extended_score = (white_extended - black_extended) * SPACE_BONUS;
        
        ((center_score + extended_score) * phase) / 24
    }

    // 
    // ELITE KING SAFETY
    // 
    
    fn king_safety_advanced(board: &BoardState, phase: i32) -> i32 {
        // King safety mainly matters in middlegame
        if phase < 10 {
            return 0;
        }

        let mut score = 0;
        let white_pawns = board.pieces[0][Piece::Pawn as usize];
        let black_pawns = board.pieces[1][Piece::Pawn as usize];

        // White king safety
        if let Some(king_sq) = board.get_king_square(Color::White) {
            let mut safety = 0;
            let king_file = king_sq % 8;
            let king_rank = king_sq / 8;

            // Pawn shield
            for df in -1..=1 {
                let f = king_file as i8 + df;
                if f >= 0 && f < 8 {
                    for dr in 1..=2 {
                        let r = king_rank as i8 + dr;
                        if r < 8 {
                            let sq = (r * 8 + f) as u8;
                            if get_bit(white_pawns, sq) {
                                safety += PAWN_SHIELD_BONUS * (3 - dr as i32);
                            } else {
                                safety -= PAWN_SHIELD_BONUS / 2;
                            }
                        }
                    }
                }
            }

            // Open files near king
            for df in -1..=1 {
                let f = king_file as i8 + df;
                if f >= 0 && f < 8 {
                    let file_mask = FILE_A << f;
                    if (white_pawns & file_mask) == 0 {
                        safety -= OPEN_FILE_NEAR_KING;
                        // Extra penalty if enemy rooks/queens on the file
                        if (board.pieces[1][Piece::Rook as usize] & file_mask) != 0 ||
                            (board.pieces[1][Piece::Queen as usize] & file_mask) != 0 {
                            safety -= OPEN_FILE_NEAR_KING;
                        }
                    }
                }
            }

            // Attack pattern recognition
            let attackers = Self::count_king_zone_attackers(board, king_sq, Color::Black);
            if attackers > 0 {
                let attack_index = (attackers as usize).min(7);
                safety -= KING_ATTACK_WEIGHT[attack_index];
            }

            // Penalty for king in center during middlegame
            if phase > 18 && king_file >= 2 && king_file <= 5 && king_rank <= 2 {
                safety -= 50;
            }

            // Castling rights bonus
            if board.castling_rights & 3 != 0 {
                safety += CASTLING_RIGHTS_BONUS;
            }

            score += (safety * phase) / 24;
        }

        // Black king safety
        if let Some(king_sq) = board.get_king_square(Color::Black) {
            let mut safety = 0;
            let king_file = king_sq % 8;
            let king_rank = king_sq / 8;

            for df in -1..=1 {
                let f = king_file as i8 + df;
                if f >= 0 && f < 8 {
                    for dr in -2..=-1 {
                        let r = king_rank as i8 + dr;
                        if r >= 0 {
                            let sq = (r * 8 + f) as u8;
                            if get_bit(black_pawns, sq) {
                                safety += PAWN_SHIELD_BONUS * (3 + dr as i32);
                            } else {
                                safety -= PAWN_SHIELD_BONUS / 2;
                            }
                        }
                    }
                }
            }

            for df in -1..=1 {
                let f = king_file as i8 + df;
                if f >= 0 && f < 8 {
                    let file_mask = FILE_A << f;
                    if (black_pawns & file_mask) == 0 {
                        safety -= OPEN_FILE_NEAR_KING;
                        if (board.pieces[0][Piece::Rook as usize] & file_mask) != 0 ||
                            (board.pieces[0][Piece::Queen as usize] & file_mask) != 0 {
                            safety -= OPEN_FILE_NEAR_KING;
                        }
                    }
                }
            }

            let attackers = Self::count_king_zone_attackers(board, king_sq, Color::White);
            if attackers > 0 {
                let attack_index = (attackers as usize).min(7);
                safety -= KING_ATTACK_WEIGHT[attack_index];
            }

            if phase > 18 && king_file >= 2 && king_file <= 5 && king_rank >= 5 {
                safety -= 50;
            }

            if board.castling_rights & 12 != 0 {
                safety += CASTLING_RIGHTS_BONUS;
            }

            score -= (safety * phase) / 24;
        }

        score
    }

    // 
    // PIECE CONNECTIVITY (pieces protecting each other)
    // 
    
    fn piece_connectivity(board: &BoardState, phase: i32, white_attacks: Bitboard, black_attacks: Bitboard) -> i32 {
        
        let mut score = 0;
        
        // White pieces defended by other white pieces
        for piece_type in 2..=5 { // Knight to Queen
            let pieces = board.pieces[0][piece_type];
            let defended = count_bits(pieces & white_attacks) as i32;
            score += defended * CONNECTIVITY_BONUS;
        }
        
        // Black pieces defended by other black pieces
        for piece_type in 2..=5 {
            let pieces = board.pieces[1][piece_type];
            let defended = count_bits(pieces & black_attacks) as i32;
            score -= defended * CONNECTIVITY_BONUS;
        }
        
        // Scale by phase (more valuable in middlegame)
        (score * phase) / 24
    }
}

// Helper function moved outside impl block
fn build_attack_map(board: &BoardState, color: usize, tables: &AttackTables) -> Bitboard {
    let mut attacks = 0u64;
    
    // Pawn attacks
    let mut pawns = board.pieces[color][Piece::Pawn as usize];
    while pawns != 0 {
        let (new_bb, sq) = pop_lsb(pawns);
        pawns = new_bb;
        let square = sq.unwrap();
        attacks |= tables.pawn_attacks[color][square as usize];
    }
    
    // Knight attacks
    let mut knights = board.pieces[color][Piece::Knight as usize];
    while knights != 0 {
        let (new_bb, sq) = pop_lsb(knights);
        knights = new_bb;
        let square = sq.unwrap();
        attacks |= tables.knight_attacks[square as usize];
    }
    
    // Bishop attacks
    let mut bishops = board.pieces[color][Piece::Bishop as usize];
    while bishops != 0 {
        let (new_bb, sq) = pop_lsb(bishops);
        bishops = new_bb;
        let square = sq.unwrap();
        attacks |= tables.get_bishop_attacks(square, board.all_pieces);
    }
    
    // Rook attacks
    let mut rooks = board.pieces[color][Piece::Rook as usize];
    while rooks != 0 {
        let (new_bb, sq) = pop_lsb(rooks);
        rooks = new_bb;
        let square = sq.unwrap();
        attacks |= tables.get_rook_attacks(square, board.all_pieces);
    }
    
    // Queen attacks
    let mut queens = board.pieces[color][Piece::Queen as usize];
    while queens != 0 {
        let (new_bb, sq) = pop_lsb(queens);
        queens = new_bb;
        let square = sq.unwrap();
        attacks |= tables.get_queen_attacks(square, board.all_pieces);
    }
    
    // King attacks
    let king = board.pieces[color][Piece::King as usize];
    if king != 0 {
        let square = lsb(king).unwrap();
        attacks |= tables.king_attacks[square as usize];
    }
    
    attacks
}

#[cfg(test)]
mod evaluation_regression_tests {
    use super::*;
    use crate::board::BoardState;

    /// A loose enemy piece is worth more to the side that is on the move (it can take it now)
    /// than to the side that is not (the victim can still save it). The weights used to be
    /// attached to the victim's side, so a mere threat scored higher than taking the piece.
    #[test]
    fn hanging_piece_credit_goes_to_the_side_that_can_capture() {
        // White queen h5 attacks the undefended black bishop on h2 (black's queen is blocked
        // by its own h7 pawn). Same placement, different side to move.
        let eval = |fen: &str| {
            let b = BoardState::from_fen(fen).unwrap();
            Evaluator::hanging_piece_evaluation(
                &b,
                build_attack_map(&b, 0, &ATTACK_TABLES),
                build_attack_map(&b, 1, &ATTACK_TABLES),
            )
            .0
        };
        let white_to_move = eval("7q/kp5p/p7/2p4Q/P7/2N1P3/1PP4b/2K5 w - - 5 34");
        let black_to_move = eval("7q/kp5p/p7/2p4Q/P7/2N1P3/1PP4b/2K5 b - - 5 34");
        assert!(white_to_move > 0, "white can take a free bishop: {white_to_move}");
        assert!(
            white_to_move > black_to_move,
            "credit must be larger when the attacker is on the move: {white_to_move} vs {black_to_move}"
        );
    }

    #[test]
    fn dead_material_evaluates_to_zero() {
        let board =
            BoardState::from_fen("7k/8/8/8/8/8/4B3/4K3 w - - 0 1").unwrap();
        assert_eq!(Evaluator::evaluate(&board), 0);
    }

    #[test]
    fn fianchetto_bonus_uses_g2_not_g1() {
        let g2_bishop =
            BoardState::from_fen("7k/8/8/8/8/8/5PB1/7K w - - 0 1").unwrap();
        let g1_bishop =
            BoardState::from_fen("7k/8/8/8/8/8/5P2/6BK w - - 0 1").unwrap();
        assert_eq!(Evaluator::fianchetto_patterns(&g2_bishop), FIANCHETTO_BONUS);
        assert_eq!(Evaluator::fianchetto_patterns(&g1_bishop), 0);
    }

    /// The mask-based passed-pawn code and the shift-based pawn-chain count must equal the original
    /// loop implementations on every position of many random games.
    #[test]
    fn faster_pawn_terms_equal_the_original_loops() {
        let positions = crate::movegen::random_playout_positions(4000, 11);
        assert!(positions.len() >= 4000);
        for board in &positions {
            for phase in [0, 8, 16, 24] {
                assert_eq!(
                    Evaluator::passed_pawn_evaluation(board, phase),
                    Evaluator::passed_pawn_evaluation_reference(board, phase),
                    "passed pawns differ in {}",
                    board.to_fen()
                );
            }
            let white = board.pieces[0][Piece::Pawn as usize];
            let black = board.pieces[1][Piece::Pawn as usize];
            assert_eq!(
                Evaluator::pawn_chain_score(white, black),
                Evaluator::pawn_chain_score_reference(board),
                "pawn chains differ in {}",
                board.to_fen()
            );
        }
    }

    /// The evaluation cache must be invisible: every hit, anywhere in a real search (null moves,
    /// promotions, en passant, castling included), has to equal a fresh evaluation.
    #[test]
    fn evaluation_cache_never_returns_a_stale_value_inside_a_search() {
        use crate::search::SearchEngine;
        use std::sync::atomic::Ordering;
        let fens = [
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
            "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
            "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8",
            "8/8/4k3/8/2p5/8/B2P2K1/8 w - - 0 1",
        ];
        super::eval_cache::VERIFY.store(true, Ordering::SeqCst);
        let engine = SearchEngine::new(1);
        for fen in fens {
            let board = BoardState::from_fen(fen).unwrap();
            engine.new_game();
            engine.search_quiet(board, 6, None);
        }
        super::eval_cache::VERIFY.store(false, Ordering::SeqCst);
    }

    #[test]
    fn black_fianchetto_bonus_uses_g7_not_g8() {
        let g7_bishop =
            BoardState::from_fen("7k/5pb1/8/8/8/8/8/7K w - - 0 1").unwrap();
        assert_eq!(Evaluator::fianchetto_patterns(&g7_bishop), -FIANCHETTO_BONUS);
    }

    #[test]
    fn undefended_attacked_rook_is_detected_and_penalized() {
        let hanging =
            BoardState::from_fen("7k/8/8/4p3/5R2/8/8/K7 w - - 0 1").unwrap();
        let safe =
            BoardState::from_fen("7k/8/8/4p3/8/5R2/8/K7 w - - 0 1").unwrap();

        assert!(Evaluator::has_unprotected_attacked_piece(&hanging, Color::White));
        assert!(!Evaluator::has_unprotected_attacked_piece(&safe, Color::White));
        assert!(Evaluator::hanging_piece_evaluation(&hanging, build_attack_map(&hanging,0,&ATTACK_TABLES), build_attack_map(&hanging,1,&ATTACK_TABLES)).0 < 0);
        assert_eq!(Evaluator::hanging_piece_evaluation(&safe, build_attack_map(&safe,0,&ATTACK_TABLES), build_attack_map(&safe,1,&ATTACK_TABLES)).0, 0);
        assert!(Evaluator::evaluate_with_tactical_info(&hanging).1);
        assert!(!Evaluator::evaluate_with_tactical_info(&safe).1);
    }

    /// Colour-flip a FEN (mirror ranks, swap piece colours, side to move, castling, ep).
    fn mirror_fen(fen: &str) -> String {
        let p: Vec<&str> = fen.split_whitespace().collect();
        let board: Vec<String> = p[0]
            .split('/')
            .rev()
            .map(|r| r.chars().map(|c| if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c }).collect())
            .collect();
        let stm = if p[1] == "w" { "b" } else { "w" };
        let mut castle: Vec<char> = p[2].chars().map(|c| if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c }).collect();
        castle.sort_by_key(|c| match c { 'K' => 0, 'Q' => 1, 'k' => 2, 'q' => 3, _ => 4 });
        let castle: String = castle.into_iter().collect();
        let ep = if p[3] == "-" { "-".to_string() } else {
            let f = p[3].chars().next().unwrap();
            let r = p[3].chars().nth(1).unwrap().to_digit(10).unwrap();
            format!("{}{}", f, 9 - r)
        };
        format!("{} {} {} {} {} {}", board.join("/"), stm, castle, ep, p.get(4).unwrap_or(&"0"), p.get(5).unwrap_or(&"1"))
    }

    #[test]
    fn evaluation_is_colour_symmetric() {
        let fens = [
            "r1bq1rk1/4bppp/8/p1pp4/8/2BQ1N2/PPP2PPP/R3R1K1 w - - 0 15",
            "r5k1/4Rbp1/q4p1p/p1pp4/8/2P2NBP/PP3PP1/3R2K1 w - - 1 23",
            "8/3r1bpk/1q3p1p/2pp4/p4B2/P1P2N1P/1P1R1PP1/4R1K1 w - - 1 29",
            "r1bq1rk1/pp2bppp/2n1pn2/2pp4/3P1B2/2PBPN2/PP1N1PPP/R2QK2R w KQ - 0 9",
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
        ];
        let mut bad = Vec::new();
        for fen in fens {
            let a = Evaluator::evaluate(&BoardState::from_fen(fen).unwrap());
            let b = Evaluator::evaluate(&BoardState::from_fen(&mirror_fen(fen)).unwrap());
            if a != b {
                bad.push(format!("{} -> {} vs mirrored {}", fen, a, b));
            }
        }
        assert!(bad.is_empty(), "asymmetric evaluation: {:#?}", bad);
    }

    #[test]
    fn evaluation_is_colour_symmetric_on_random_positions() {
        // Mirror every position (flip ranks, swap colours, side to move, castling, ep): the
        // score from the mover's point of view must be identical.
        let positions = crate::movegen::random_playout_positions(3000, 0x5111);
        let mut bad = Vec::new();
        for b in &positions {
            let fen = b.to_fen();
            let m = BoardState::from_fen(&mirror_fen(&fen)).unwrap();
            let (a, c) = (Evaluator::evaluate(b), Evaluator::evaluate(&m));
            if a != c {
                bad.push(format!("{} -> {} vs mirrored {}", fen, a, c));
                if bad.len() >= 5 {
                    break;
                }
            }
        }
        assert!(bad.is_empty(), "asymmetric evaluation on {} positions: {:#?}", positions.len(), bad);
    }
}
