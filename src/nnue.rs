//! NNUE-style evaluation: a small, quantised network evaluated from scratch.
//!
//! Architecture: 768 inputs -> `HIDDEN` (per perspective, shared weights) -> clipped ReLU ->
//! concatenate [side to move, other side] -> 1 output.
//!
//! Input feature for a piece of colour `c` and type `t` on square `s`, seen from perspective
//! `p`: `((c != p) * 6 + (t - 1)) * 64 + (if p is White { s } else { s ^ 56 })`.
//! The accumulator is rebuilt for every evaluation (about 30 sparse row additions per side),
//! which keeps the search free of make/unmake bookkeeping. Results go through the existing
//! evaluation cache.
//!
//! Net file format (little endian): magic `RCNN`, u32 version (1), u32 hidden size,
//! then `i16 ft_weights[768 * hidden]`, `i16 ft_bias[hidden]`, `i16 out_weights[2 * hidden]`,
//! `i32 out_bias`. Quantisation: feature transformer x255, output weights x256, output bias
//! x255*256. Centipawns = raw * SCALE / (255 * 256).
//!
//! Version 2 adds king buckets: header is magic, u32 version (2), u32 hidden size, u32 inputs
//! (`V2_INPUTS`), and the inputs are `V2_BUCKETS` copies of the 768 features, selected by where
//! the perspective's own king stands (see [`v2_features`]). Everything else is as in version 1.

use crate::board::{BoardState, Color};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const INPUTS: usize = 768;
pub const QA: i32 = 255;
pub const QB: i32 = 256;
/// Centipawn scale used when the net was trained (sigmoid(cp / SCALE)).
pub const SCALE: i32 = 400;
const MAGIC: &[u8; 4] = b"RCNN";
const VERSION: u32 = 1;
pub const VERSION_V2: u32 = 2;
/// King buckets of the version 2 feature set.
pub const V2_BUCKETS: usize = 8;
pub const V2_INPUTS: usize = V2_BUCKETS * 768;

/// King bucket for a king on `rel_sq` (already seen from the perspective's side and mirrored so
/// it stands on files a-d): back rank has one bucket per file, rank 2 two, ranks 3-4 one, the
/// rest one.
#[inline]
fn king_bucket(rel_sq: usize) -> usize {
    let (rank, file) = (rel_sq / 8, rel_sq % 8);
    match rank {
        0 => file,
        1 => 4 + file / 2,
        2 | 3 => 6,
        _ => 7,
    }
}

/// Active version 2 feature indices of `pieces` (`pieces[colour][piece 1..=6]`) from
/// `perspective`'s point of view. Returns how many were written to `out` (at most 32).
#[inline]
pub fn v2_features(pieces: &[[u64; 7]; 2], perspective: usize, out: &mut [u16; 32]) -> usize {
    let ksq = pieces[perspective][6].trailing_zeros() as usize & 63;
    let rel_k = if perspective == 0 { ksq } else { ksq ^ 56 };
    let flip = if rel_k % 8 >= 4 { 7 } else { 0 };
    let base = king_bucket(rel_k ^ flip) * 768;
    let mut n = 0;
    for color in 0..2 {
        let rel = if color == perspective { 0 } else { 6 };
        for piece in 1..=6 {
            let mut bb = pieces[color][piece];
            while bb != 0 && n < 32 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let s = (if perspective == 0 { sq } else { sq ^ 56 }) ^ flip;
                out[n] = (base + (rel + piece - 1) * 64 + s) as u16;
                n += 1;
            }
        }
    }
    n
}

pub struct Net {
    pub version: u32,
    pub inputs: usize,
    pub hidden: usize,
    ft_w: Vec<i16>,
    ft_b: Vec<i16>,
    out_w: Vec<i16>,
    out_b: i32,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static NET: RwLock<Option<Arc<Net>>> = RwLock::new(None);

/// Whether the network is both loaded and switched on.
#[inline]
pub fn active() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) -> Result<(), String> {
    if on && NET.read().is_none() {
        return Err("no network loaded".to_string());
    }
    ENABLED.store(on, Ordering::Relaxed);
    Ok(())
}

pub fn is_loaded() -> bool {
    NET.read().is_some()
}

pub fn load_file(path: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    load_bytes(&bytes)
}

pub fn load_bytes(bytes: &[u8]) -> Result<(), String> {
    let net = Net::parse(bytes)?;
    *NET.write() = Some(Arc::new(net));
    Ok(())
}

pub fn unload() {
    ENABLED.store(false, Ordering::Relaxed);
    *NET.write() = None;
}

impl Net {
    pub fn parse(b: &[u8]) -> Result<Net, String> {
        if b.len() < 12 || &b[0..4] != MAGIC {
            return Err("not an RCNN network file".to_string());
        }
        let ver = u32::from_le_bytes(b[4..8].try_into().unwrap());
        if ver != VERSION && ver != VERSION_V2 {
            return Err(format!("unsupported network version {ver}"));
        }
        let hidden = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        if hidden == 0 || hidden > 1024 || hidden % 16 != 0 {
            return Err(format!("bad hidden size {hidden}"));
        }
        let (inputs, header) = if ver == VERSION {
            (INPUTS, 12)
        } else {
            if b.len() < 16 {
                return Err("truncated version 2 header".to_string());
            }
            let n = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
            if n != V2_INPUTS {
                return Err(format!("version 2 net has {n} inputs, expected {V2_INPUTS}"));
            }
            (n, 16)
        };
        let n_i16 = inputs * hidden + hidden + 2 * hidden;
        let need = header + n_i16 * 2 + 4;
        if b.len() != need {
            return Err(format!("network file is {} bytes, expected {need}", b.len()));
        }
        let mut off = header;
        let mut take = |n: usize| -> Vec<i16> {
            let v: Vec<i16> = b[off..off + n * 2].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            off += n * 2;
            v
        };
        let ft_w = take(inputs * hidden);
        let ft_b = take(hidden);
        let out_w = take(2 * hidden);
        let out_b = i32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        Ok(Net { version: ver, inputs, hidden, ft_w, ft_b, out_w, out_b })
    }

    #[inline]
    fn feature(perspective: usize, color: usize, piece: usize, sq: usize) -> usize {
        let rel = if color == perspective { 0 } else { 6 };
        let s = if perspective == 0 { sq } else { sq ^ 56 };
        (rel + piece - 1) * 64 + s
    }

    fn accumulate(&self, board: &BoardState, perspective: usize, acc: &mut [i16]) {
        let h = self.hidden;
        acc.copy_from_slice(&self.ft_b);
        if self.version == VERSION_V2 {
            let mut idx = [0u16; 32];
            let n = v2_features(&board.pieces, perspective, &mut idx);
            for &i in &idx[..n] {
                let row = &self.ft_w[i as usize * h..][..h];
                for (a, w) in acc.iter_mut().zip(row) {
                    *a += *w;
                }
            }
            return;
        }
        for color in 0..2 {
            for piece in 1..=6 {
                let mut bb = board.pieces[color][piece];
                while bb != 0 {
                    let sq = bb.trailing_zeros() as usize;
                    bb &= bb - 1;
                    let row = &self.ft_w[Self::feature(perspective, color, piece, sq) * h..][..h];
                    for (a, w) in acc.iter_mut().zip(row) {
                        *a += *w;
                    }
                }
            }
        }
    }

    /// Centipawns from the side to move's point of view.
    pub fn evaluate(&self, board: &BoardState) -> i32 {
        let h = self.hidden;
        let stm = board.side_to_move as usize;
        let mut us = [0i16; 1024];
        let mut them = [0i16; 1024];
        let (us, them) = (&mut us[..h], &mut them[..h]);
        self.accumulate(board, stm, us);
        self.accumulate(board, 1 - stm, them);
        let mut sum: i32 = 0;
        for i in 0..h {
            sum += (us[i].clamp(0, QA as i16) as i32) * self.out_w[i] as i32;
            sum += (them[i].clamp(0, QA as i16) as i32) * self.out_w[h + i] as i32;
        }
        (((sum + self.out_b) as i64 * SCALE as i64) / (QA as i64 * QB as i64)) as i32
    }
}

/// Per-thread accumulator cache. For each perspective it remembers the piece bitboards the
/// accumulator was last built for, so the next evaluation only adds and removes the features
/// that differ (typically 2 to 6 rows instead of ~30). Integer arithmetic is exact and
/// order-independent (wrapping, like the from-scratch path), so results are bit-identical to
/// [`Net::evaluate`].
struct CacheEntry {
    valid: bool,
    /// (king-bucket base, file flip) the cached accumulator was built with; (0, 0) for version 1.
    key: (usize, usize),
    bbs: [u64; 12],
    acc: [i16; 1024],
}

struct AccCache {
    net_id: usize,
    e: [CacheEntry; 2],
}

impl AccCache {
    const fn new() -> Self {
        const E: CacheEntry = CacheEntry { valid: false, key: (0, 0), bbs: [0; 12], acc: [0; 1024] };
        AccCache { net_id: 0, e: [E, E] }
    }
}

thread_local! {
    static CACHE: std::cell::RefCell<AccCache> = const { std::cell::RefCell::new(AccCache::new()) };
}

impl Net {
    #[inline]
    fn persp_key(&self, pieces: &[[u64; 7]; 2], perspective: usize) -> (usize, usize) {
        if self.version == VERSION_V2 {
            let ksq = pieces[perspective][6].trailing_zeros() as usize & 63;
            let rel_k = if perspective == 0 { ksq } else { ksq ^ 56 };
            let flip = if rel_k % 8 >= 4 { 7 } else { 0 };
            (king_bucket(rel_k ^ flip) * 768, flip)
        } else {
            (0, 0)
        }
    }

    #[inline(always)]
    fn row_add(acc: &mut [i16], row: &[i16]) {
        for (a, w) in acc.iter_mut().zip(row) {
            *a = a.wrapping_add(*w);
        }
    }

    #[inline(always)]
    fn row_sub(acc: &mut [i16], row: &[i16]) {
        for (a, w) in acc.iter_mut().zip(row) {
            *a = a.wrapping_sub(*w);
        }
    }

    fn update_entry(&self, e: &mut CacheEntry, pieces: &[[u64; 7]; 2], perspective: usize) {
        let h = self.hidden;
        let (base, flip) = self.persp_key(pieces, perspective);
        if !e.valid || e.key != (base, flip) {
            e.acc[..h].copy_from_slice(&self.ft_b);
            e.bbs = [0; 12];
            e.key = (base, flip);
            e.valid = true;
        }
        let acc = &mut e.acc[..h];
        for color in 0..2 {
            let rel = if color == perspective { 0 } else { 6 };
            for piece in 1..=6 {
                let slot = color * 6 + piece - 1;
                let old = e.bbs[slot];
                let new = pieces[color][piece];
                let mut rem = old & !new;
                let mut add = new & !old;
                let fbase = base + (rel + piece - 1) * 64;
                while rem != 0 {
                    let sq = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    let s = (if perspective == 0 { sq } else { sq ^ 56 }) ^ flip;
                    Self::row_sub(acc, &self.ft_w[(fbase + s) * h..][..h]);
                }
                while add != 0 {
                    let sq = add.trailing_zeros() as usize;
                    add &= add - 1;
                    let s = (if perspective == 0 { sq } else { sq ^ 56 }) ^ flip;
                    Self::row_add(acc, &self.ft_w[(fbase + s) * h..][..h]);
                }
                e.bbs[slot] = new;
            }
        }
    }

    /// Same result as [`Net::evaluate`], using the calling thread's accumulator cache.
    pub fn evaluate_cached(&self, board: &BoardState, net_id: usize) -> i32 {
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if c.net_id != net_id {
                c.net_id = net_id;
                c.e[0].valid = false;
                c.e[1].valid = false;
            }
            let h = self.hidden;
            let stm = board.side_to_move as usize;
            let (a, b) = c.e.split_at_mut(1);
            let (e0, e1) = (&mut a[0], &mut b[0]);
            self.update_entry(e0, &board.pieces, 0);
            self.update_entry(e1, &board.pieces, 1);
            let (us, them) = if stm == 0 { (&e0.acc[..h], &e1.acc[..h]) } else { (&e1.acc[..h], &e0.acc[..h]) };
            let (w_us, w_them) = self.out_w.split_at(h);
            let mut sum: i32 = 0;
            for i in 0..h {
                sum += (us[i].clamp(0, QA as i16) as i32) * w_us[i] as i32;
            }
            for i in 0..h {
                sum += (them[i].clamp(0, QA as i16) as i32) * w_them[i] as i32;
            }
            (((sum + self.out_b) as i64 * SCALE as i64) / (QA as i64 * QB as i64)) as i32
        })
    }
}

/// Evaluate with the loaded network, or `None` when it is off.
#[inline]
pub fn evaluate(board: &BoardState) -> Option<i32> {
    if !active() {
        return None;
    }
    let guard = NET.read();
    // NNUE_NO_CACHE=1: from-scratch accumulators (A/B switch; results must be identical).
    static NO_CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let no_cache = *NO_CACHE.get_or_init(|| std::env::var_os("NNUE_NO_CACHE").is_some());
    guard.as_ref().map(|n| {
        if no_cache {
            n.evaluate(board)
        } else {
            n.evaluate_cached(board, Arc::as_ptr(n) as usize)
        }
    })
}

#[allow(dead_code)]
pub fn side(board: &BoardState) -> Color {
    board.side_to_move
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_net() -> Vec<u8> {
        let h = 16usize;
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&(h as u32).to_le_bytes());
        for i in 0..INPUTS * h {
            b.extend_from_slice(&(((i * 7919) % 41) as i16 - 20).to_le_bytes());
        }
        for i in 0..h {
            b.extend_from_slice(&((i as i16) * 3).to_le_bytes());
        }
        for i in 0..2 * h {
            b.extend_from_slice(&(((i * 31) % 17) as i16 - 8).to_le_bytes());
        }
        b.extend_from_slice(&123i32.to_le_bytes());
        b
    }

    #[test]
    fn rejects_bad_files() {
        assert!(Net::parse(b"nope").is_err());
        let mut n = tiny_net();
        n.pop();
        assert!(Net::parse(&n).is_err());
    }

    #[test]
    fn colour_symmetry() {
        // A position and its colour-mirrored twin must evaluate identically for the side to move.
        let net = Net::parse(&tiny_net()).unwrap();
        let a = BoardState::from_fen("rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2").unwrap();
        let b = BoardState::from_fen("rnbqkb1r/pppp1ppp/5n2/4p3/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 1 2").unwrap();
        assert_eq!(net.evaluate(&a), net.evaluate(&b));
    }

    fn tiny_v2_net() -> Vec<u8> {
        let h = 16usize;
        let mut b = Vec::new();
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&VERSION_V2.to_le_bytes());
        b.extend_from_slice(&(h as u32).to_le_bytes());
        b.extend_from_slice(&(V2_INPUTS as u32).to_le_bytes());
        for i in 0..V2_INPUTS * h {
            b.extend_from_slice(&(((i * 7919) % 41) as i16 - 20).to_le_bytes());
        }
        for i in 0..h {
            b.extend_from_slice(&((i as i16) * 3).to_le_bytes());
        }
        for i in 0..2 * h {
            b.extend_from_slice(&(((i * 31) % 17) as i16 - 8).to_le_bytes());
        }
        b.extend_from_slice(&123i32.to_le_bytes());
        b
    }

    #[test]
    fn v2_loads_and_is_colour_symmetric() {
        let net = Net::parse(&tiny_v2_net()).unwrap();
        assert_eq!(net.version, VERSION_V2);
        let a = BoardState::from_fen("r1bqk2r/pppp1ppp/2n2n2/2b1p3/2B1P3/2N2N2/PPPP1PPP/R1BQ1RK1 b kq - 5 5").unwrap();
        let b = BoardState::from_fen("r1bq1rk1/pppp1ppp/2n2n2/2b1p3/2B1P3/2N2N2/PPPP1PPP/R1BQK2R w KQ - 5 5").unwrap();
        assert_eq!(net.evaluate(&a), net.evaluate(&b));
    }

    #[test]
    fn v2_features_count_pieces_and_stay_in_range() {
        let b = BoardState::default();
        for persp in 0..2 {
            let mut idx = [0u16; 32];
            let n = v2_features(&b.pieces, persp, &mut idx);
            assert_eq!(n, 32);
            assert!(idx[..n].iter().all(|&i| (i as usize) < V2_INPUTS));
        }
    }

    #[test]
    fn v2_rejects_wrong_input_count() {
        let mut n = tiny_v2_net();
        n[12..16].copy_from_slice(&768u32.to_le_bytes());
        assert!(Net::parse(&n).is_err());
    }

    /// The accumulator cache must give exactly the from-scratch result, across random games,
    /// jumps between unrelated positions, and for both feature sets (v2 changes king bucket).
    #[test]
    fn cached_evaluation_matches_from_scratch() {
        use crate::movegen::MoveGenerator;
        for bytes in [tiny_net(), tiny_v2_net()] {
            let net = Net::parse(&bytes).unwrap();
            let id = &net as *const Net as usize;
            let mut rng = 0x1234_5678_9abc_def1u64;
            let mut next = move || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };
            let mut checked = 0;
            for _game in 0..60 {
                let mut b = BoardState::default();
                for _ply in 0..120 {
                    assert_eq!(net.evaluate_cached(&b, id), net.evaluate(&b));
                    checked += 1;
                    // evaluating a sibling-ish position in between must not break the cache
                    let moves = MoveGenerator::generate_legal_moves(&b);
                    if moves.is_empty() {
                        break;
                    }
                    let mv = moves[(next() % moves.len() as u64) as usize];
                    let mut child = b.clone();
                    child.make_move(&mv);
                    assert_eq!(net.evaluate_cached(&child, id), net.evaluate(&child));
                    checked += 1;
                    let mv2 = moves[(next() % moves.len() as u64) as usize];
                    b.make_move(&mv2);
                }
            }
            assert!(checked > 3000);
        }
    }

    #[test]
    fn off_by_default() {
        assert!(!active() || is_loaded());
    }
}
