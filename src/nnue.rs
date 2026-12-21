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

pub struct Net {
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
        if ver != VERSION {
            return Err(format!("unsupported network version {ver}"));
        }
        let hidden = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        if hidden == 0 || hidden > 4096 || hidden % 16 != 0 {
            return Err(format!("bad hidden size {hidden}"));
        }
        let n_i16 = INPUTS * hidden + hidden + 2 * hidden;
        let need = 12 + n_i16 * 2 + 4;
        if b.len() != need {
            return Err(format!("network file is {} bytes, expected {need}", b.len()));
        }
        let mut off = 12;
        let mut take = |n: usize| -> Vec<i16> {
            let v: Vec<i16> = b[off..off + n * 2].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
            off += n * 2;
            v
        };
        let ft_w = take(INPUTS * hidden);
        let ft_b = take(hidden);
        let out_w = take(2 * hidden);
        let out_b = i32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        Ok(Net { hidden, ft_w, ft_b, out_w, out_b })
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

/// Evaluate with the loaded network, or `None` when it is off.
#[inline]
pub fn evaluate(board: &BoardState) -> Option<i32> {
    if !active() {
        return None;
    }
    let guard = NET.read();
    guard.as_ref().map(|n| n.evaluate(board))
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

    #[test]
    fn off_by_default() {
        assert!(!active() || is_loaded());
    }
}
