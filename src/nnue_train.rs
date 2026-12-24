//! nnue_train: multithreaded trainer for the version 2 (king-bucketed) net.
//!
//! ```text
//! nnue_train DATA.bin [DATA2.bin ...] --out net.nnue [--hidden 512] [--epochs 30] [--batch 16384]
//!            [--lr 1e-3] [--lambda 1.0] [--threads N] [--seed 1] [--max-val 200000]
//! ```
//!
//! Reads the records written by `nnue_datagen` (see that file for the layout) and fits
//! `sigmoid(net / 400)` to `lambda * sigmoid(score / 400) + (1 - lambda) * result` with MSE and
//! Adam. The features come from `chess_engine::nnue::v2_features`, the same function the engine
//! uses, so training and play cannot disagree about square numbering or king buckets.
//!
//! Each batch is split over the threads; every thread accumulates gradients into its own buffer,
//! then the buffers are summed and the Adam step is applied in parallel over slices of the weights.

use chess_engine::nnue::{v2_features, V2_INPUTS, QA, QB};
use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

const REC: usize = 100;
/// Rows of the weight matrix: the bucketed features plus one shared copy of the 768 base features
/// that every king bucket builds on (merged into the bucketed rows at export).
const ROWS: usize = V2_INPUTS + 768;
const K: f32 = 400.0;

#[derive(Clone)]
struct Params {
    w: Vec<f32>,
    b: Vec<f32>,
    wo: Vec<f32>,
    bo: f32,
}

struct Grad {
    gw: Vec<f32>,
    gb: Vec<f32>,
    gwo: Vec<f32>,
    gbo: f32,
    loss: f64,
    count: usize,
    au: Vec<f32>,
    at: Vec<f32>,
    du: Vec<f32>,
    dt: Vec<f32>,
}

impl Grad {
    fn new(h: usize) -> Grad {
        Grad {
            gw: vec![0.0; ROWS * h],
            gb: vec![0.0; h],
            gwo: vec![0.0; 2 * h],
            gbo: 0.0,
            loss: 0.0,
            count: 0,
            au: vec![0.0; h],
            at: vec![0.0; h],
            du: vec![0.0; h],
            dt: vec![0.0; h],
        }
    }
}

struct Sample {
    us: [u16; 64],
    nu: usize,
    them: [u16; 64],
    nt: usize,
    target: f32,
}

/// Active rows for one perspective: the bucketed features, then their shared counterparts.
fn rows(pieces: &[[u64; 7]; 2], persp: usize, out: &mut [u16; 64]) -> usize {
    let mut f = [0u16; 32];
    let n = v2_features(pieces, persp, &mut f);
    for i in 0..n {
        out[i] = f[i];
        out[n + i] = (V2_INPUTS + f[i] as usize % 768) as u16;
    }
    2 * n
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn decode(rec: &[u8], lambda: f32) -> Sample {
    let mut pieces = [[0u64; 7]; 2];
    for c in 0..2 {
        for p in 1..=6 {
            let o = (c * 6 + p - 1) * 8;
            pieces[c][p] = u64::from_le_bytes(rec[o..o + 8].try_into().unwrap());
        }
    }
    let stm = rec[96] as usize & 1;
    let res_white = rec[97] as f32 / 2.0;
    let res = if stm == 0 { res_white } else { 1.0 - res_white };
    let score = i16::from_le_bytes([rec[98], rec[99]]) as f32;
    let mut s = Sample { us: [0; 64], nu: 0, them: [0; 64], nt: 0, target: lambda * sigmoid(score / K) + (1.0 - lambda) * res };
    s.nu = rows(&pieces, stm, &mut s.us);
    s.nt = rows(&pieces, 1 - stm, &mut s.them);
    s
}

#[inline]
fn forward(p: &Params, h: usize, s: &Sample, au: &mut [f32], at: &mut [f32]) -> f32 {
    au.copy_from_slice(&p.b);
    at.copy_from_slice(&p.b);
    for &i in &s.us[..s.nu] {
        let row = &p.w[i as usize * h..][..h];
        for k in 0..h {
            au[k] += row[k];
        }
    }
    for &i in &s.them[..s.nt] {
        let row = &p.w[i as usize * h..][..h];
        for k in 0..h {
            at[k] += row[k];
        }
    }
    let mut y = p.bo;
    for k in 0..h {
        y += au[k].clamp(0.0, 1.0) * p.wo[k] + at[k].clamp(0.0, 1.0) * p.wo[h + k];
    }
    y
}

fn train_chunk(p: &Params, h: usize, data: &[u8], idx: &[u32], lambda: f32, batch: usize, g: &mut Grad) {
    for &i in idx {
        let rec = &data[i as usize * REC..][..REC];
        let s = decode(rec, lambda);
        let y = forward(p, h, &s, &mut g.au, &mut g.at);
        let sg = sigmoid(y);
        let e = sg - s.target;
        g.loss += (e * e) as f64;
        g.count += 1;
        let dy = 2.0 * e * sg * (1.0 - sg) / batch as f32;
        g.gbo += dy;
        for k in 0..h {
            let (a, b) = (g.au[k], g.at[k]);
            g.gwo[k] += a.clamp(0.0, 1.0) * dy;
            g.gwo[h + k] += b.clamp(0.0, 1.0) * dy;
            g.du[k] = if a > 0.0 && a < 1.0 { p.wo[k] * dy } else { 0.0 };
            g.dt[k] = if b > 0.0 && b < 1.0 { p.wo[h + k] * dy } else { 0.0 };
            g.gb[k] += g.du[k] + g.dt[k];
        }
        for &f in &s.us[..s.nu] {
            let row = &mut g.gw[f as usize * h..][..h];
            for k in 0..h {
                row[k] += g.du[k];
            }
        }
        for &f in &s.them[..s.nt] {
            let row = &mut g.gw[f as usize * h..][..h];
            for k in 0..h {
                row[k] += g.dt[k];
            }
        }
    }
}

fn adam_chunk(p: &mut [f32], m: &mut [f32], v: &mut [f32], mut gs: Vec<&mut [f32]>, lr: f32, bc1: f32, bc2: f32) {
    for i in 0..p.len() {
        let mut g = 0.0f32;
        for gb in gs.iter_mut() {
            g += gb[i];
            gb[i] = 0.0;
        }
        m[i] = 0.9 * m[i] + 0.1 * g;
        v[i] = 0.999 * v[i] + 0.001 * g * g;
        p[i] = (p[i] - lr * (m[i] / bc1) / ((v[i] / bc2).sqrt() + 1e-8)).clamp(-1.98, 1.98);
    }
}

struct Adam {
    mw: Vec<f32>,
    vw: Vec<f32>,
    mb: Vec<f32>,
    vb: Vec<f32>,
    mwo: Vec<f32>,
    vwo: Vec<f32>,
    mbo: f32,
    vbo: f32,
    t: i32,
}

fn step(p: &mut Params, a: &mut Adam, grads: &mut [Grad], lr: f32, threads: usize) {
    a.t += 1;
    let bc1 = 1.0 - 0.9f32.powi(a.t);
    let bc2 = 1.0 - 0.999f32.powi(a.t);
    let h = p.b.len();
    // Small parameters: sum on this thread.
    let mut gb = vec![0.0f32; h];
    let mut gwo = vec![0.0f32; 2 * h];
    let mut gbo = 0.0f32;
    for g in grads.iter_mut() {
        for k in 0..h {
            gb[k] += g.gb[k];
            g.gb[k] = 0.0;
        }
        for k in 0..2 * h {
            gwo[k] += g.gwo[k];
            g.gwo[k] = 0.0;
        }
        gbo += g.gbo;
        g.gbo = 0.0;
    }
    {
        let gs = vec![gb.as_mut_slice()];
        adam_chunk(&mut p.b, &mut a.mb, &mut a.vb, gs, lr, bc1, bc2);
        let gs = vec![gwo.as_mut_slice()];
        adam_chunk(&mut p.wo, &mut a.mwo, &mut a.vwo, gs, lr, bc1, bc2);
        let mut one = [gbo];
        let (mut pb, mut mb, mut vb) = ([p.bo], [a.mbo], [a.vbo]);
        adam_chunk(&mut pb, &mut mb, &mut vb, vec![&mut one[..]], lr, bc1, bc2);
        p.bo = pb[0].clamp(-100.0, 100.0);
        a.mbo = mb[0];
        a.vbo = vb[0];
    }
    // Feature transformer weights: summed and updated in parallel slices.
    let csz = (p.w.len() + threads - 1) / threads;
    std::thread::scope(|sc| {
        let mut gch: Vec<std::slice::ChunksMut<f32>> = grads.iter_mut().map(|g| g.gw.chunks_mut(csz)).collect();
        for (pw, (mw, vw)) in p.w.chunks_mut(csz).zip(a.mw.chunks_mut(csz).zip(a.vw.chunks_mut(csz))) {
            let gs: Vec<&mut [f32]> = gch.iter_mut().map(|it| it.next().unwrap()).collect();
            sc.spawn(move || adam_chunk(pw, mw, vw, gs, lr, bc1, bc2));
        }
    });
}

fn evaluate(p: &Params, h: usize, data: &[u8], idx: &[u32], lambda: f32, threads: usize) -> f64 {
    let csz = (idx.len() + threads - 1) / threads.max(1);
    let total: f64 = std::thread::scope(|sc| {
        let hs: Vec<_> = idx
            .chunks(csz.max(1))
            .map(|c| {
                sc.spawn(move || {
                    let (mut au, mut at) = (vec![0.0f32; h], vec![0.0f32; h]);
                    let mut sum = 0.0f64;
                    for &i in c {
                        let s = decode(&data[i as usize * REC..][..REC], lambda);
                        let e = sigmoid(forward(p, h, &s, &mut au, &mut at)) - s.target;
                        sum += (e * e) as f64;
                    }
                    sum
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).sum()
    });
    total / idx.len().max(1) as f64
}

fn export(p: &Params, path: &str) {
    let h = p.b.len();
    let q = |x: f32, s: f32| ((x * s).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(16 + (V2_INPUTS * h + 3 * h) * 2 + 4);
    out.extend_from_slice(b"RCNN");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(h as u32).to_le_bytes());
    out.extend_from_slice(&(V2_INPUTS as u32).to_le_bytes());
    for f in 0..V2_INPUTS {
        let shared = V2_INPUTS + f % 768;
        for k in 0..h {
            out.extend_from_slice(&q((p.w[f * h + k] + p.w[shared * h + k]).clamp(-1.98, 1.98), QA as f32));
        }
    }
    for &x in &p.b {
        out.extend_from_slice(&q(x, QA as f32));
    }
    for &x in &p.wo {
        out.extend_from_slice(&q(x, QB as f32));
    }
    out.extend_from_slice(&((p.bo * (QA * QB) as f32).round() as i32).to_le_bytes());
    std::fs::File::create(path).expect("create out").write_all(&out).expect("write out");
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        if let Some(k) = argv[i].strip_prefix("--") {
            kv.insert(k.to_string(), argv.get(i + 1).cloned().unwrap_or_default());
            i += 2;
        } else {
            files.push(argv[i].clone());
            i += 1;
        }
    }
    let get = |k: &str, d: &str| kv.get(k).cloned().unwrap_or_else(|| d.to_string());
    let out_path = get("out", "");
    if files.is_empty() || out_path.is_empty() {
        eprintln!("usage: nnue_train DATA.bin [...] --out net.nnue [--hidden 512] [--epochs 30] [--batch 16384] [--lr 1e-3] [--lambda 1.0] [--threads N]");
        std::process::exit(2);
    }
    let h: usize = get("hidden", "512").parse().unwrap();
    assert!(h % 16 == 0 && h <= 1024, "--hidden must be a multiple of 16, at most 1024");
    let epochs: usize = get("epochs", "30").parse().unwrap();
    let batch: usize = get("batch", "16384").parse().unwrap();
    let lr0: f32 = get("lr", "1e-3").parse().unwrap();
    let lambda: f32 = get("lambda", "1.0").parse().unwrap();
    let seed: u64 = get("seed", "1").parse().unwrap();
    let max_val: usize = get("max-val", "200000").parse().unwrap();
    let threads: usize = get("threads", "0").parse().unwrap();
    let threads = if threads == 0 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) } else { threads };

    let mut data: Vec<u8> = Vec::new();
    for f in &files {
        let mut b = std::fs::read(f).unwrap_or_else(|e| panic!("cannot read {f}: {e}"));
        assert!(b.len() % REC == 0, "{f}: size is not a multiple of {REC}");
        data.append(&mut b);
    }
    let n = data.len() / REC;
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut order: Vec<u32> = (0..n as u32).collect();
    for i in (1..n).rev() {
        order.swap(i, (rng.next() % (i as u64 + 1)) as usize);
    }
    let nval = (n / 20).clamp(1, max_val.max(1)).min(n.saturating_sub(1));
    let (val, mut train) = {
        let (v, t) = order.split_at(nval);
        (v.to_vec(), t.to_vec())
    };
    drop(order);
    println!("{n} positions ({} train / {} val), hidden {h}, {threads} threads", train.len(), val.len());

    let mut p = Params {
        w: (0..ROWS * h).map(|i| if i < V2_INPUTS * h { 0.0 } else { (rng.unit() - 0.5) * 0.24 }).collect(),
        b: vec![0.0; h],
        wo: (0..2 * h).map(|_| (rng.unit() - 0.5) * 0.28).collect(),
        bo: 0.0,
    };
    let mut adam = Adam {
        mw: vec![0.0; p.w.len()],
        vw: vec![0.0; p.w.len()],
        mb: vec![0.0; h],
        vb: vec![0.0; h],
        mwo: vec![0.0; 2 * h],
        vwo: vec![0.0; 2 * h],
        mbo: 0.0,
        vbo: 0.0,
        t: 0,
    };
    let mut grads: Vec<Grad> = (0..threads).map(|_| Grad::new(h)).collect();
    let steps = (train.len() / batch).max(1);
    let total = (steps * epochs) as f32;
    let mut done = 0usize;
    let mut best: (f64, Option<Params>) = (f64::MAX, None);
    let t0 = Instant::now();
    for ep in 0..epochs {
        for i in (1..train.len()).rev() {
            train.swap(i, (rng.next() % (i as u64 + 1)) as usize);
        }
        let mut loss = 0.0f64;
        let mut cnt = 0usize;
        let mut lr = lr0;
        for s in 0..steps {
            let b = &train[s * batch..((s + 1) * batch).min(train.len())];
            lr = lr0 * (0.5 * (1.0 + (std::f32::consts::PI * done as f32 / total).cos()) * 0.98 + 0.02);
            let csz = (b.len() + threads - 1) / threads;
            {
                let (pr, dr) = (&p, &data[..]);
                std::thread::scope(|sc| {
                    for (g, c) in grads.iter_mut().zip(b.chunks(csz)) {
                        sc.spawn(move || train_chunk(pr, h, dr, c, lambda, b.len(), g));
                    }
                });
            }
            for g in grads.iter_mut() {
                loss += g.loss;
                cnt += g.count;
                g.loss = 0.0;
                g.count = 0;
            }
            step(&mut p, &mut adam, &mut grads, lr, threads);
            done += 1;
            if steps >= 200 && s > 0 && s % (steps / 4).max(1) == 0 {
                println!("  epoch {}/{} {}% {:.0}s", ep + 1, epochs, s * 100 / steps, t0.elapsed().as_secs_f64());
            }
        }
        let vl = evaluate(&p, h, &data, &val, lambda, threads);
        println!(
            "epoch {}/{} train {:.5} val {:.5} lr {:.2e} {:.0}s",
            ep + 1,
            epochs,
            loss / cnt.max(1) as f64,
            vl,
            lr,
            t0.elapsed().as_secs_f64()
        );
        if vl < best.0 {
            best = (vl, Some(p.clone()));
            export(best.1.as_ref().unwrap(), &out_path);
        }
    }
    println!("best val {:.5}; wrote {out_path}", best.0);
}
