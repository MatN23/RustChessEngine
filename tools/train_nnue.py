#!/usr/bin/env python3
"""Train the RCNN net from nnue_datagen output. Pure numpy (no torch needed).

usage: train_nnue.py DATA.bin [DATA2.bin ...] --out net.nnue [--hidden 256] [--epochs 30]
                     [--batch 16384] [--lr 1e-3] [--lambda 0.7] [--seed 1]

Loss: MSE between sigmoid(output) and  lambda*sigmoid(score/400) + (1-lambda)*result,
the usual score/result blend. The float net matches src/nnue.rs: clipped ReLU on both
perspectives (side to move first), single linear output, centipawns = output * 400.
"""
import argparse, struct, sys, time
import numpy as np

REC = np.dtype([("bb", "<u8", 12), ("stm", "u1"), ("res", "u1"), ("score", "<i2")])
assert REC.itemsize == 100
K = 400.0
SQ_FLIP = np.arange(64) ^ 56


def load(paths):
    parts = [np.fromfile(p, dtype=REC) for p in paths]
    return np.concatenate(parts)


def features(bb, stm):
    """bb: (B,12) uint64 -> (X_us, X_them) float32 (B,768)."""
    B = bb.shape[0]
    bits = np.unpackbits(bb.view(np.uint8).reshape(B, 12, 8), axis=2, bitorder="little").reshape(B, 2, 6, 64)
    white = bits.reshape(B, 768)                                   # [white pcs, black pcs], sq as is
    black = bits[:, ::-1][:, :, :, SQ_FLIP].reshape(B, 768)        # [black pcs, white pcs], sq ^ 56
    m = (stm == 0)[:, None]
    us = np.where(m, white, black).astype(np.float32)
    them = np.where(m, black, white).astype(np.float32)
    return us, them


def targets(rec, lam):
    score = rec["score"].astype(np.float32)
    res_w = rec["res"].astype(np.float32) / 2.0                    # white's view 0/.5/1
    res = np.where(rec["stm"] == 0, res_w, 1.0 - res_w)
    return lam / (1.0 + np.exp(-score / K)) + (1.0 - lam) * res if False else \
        lam * (1.0 / (1.0 + np.exp(-score / K))) + (1.0 - lam) * res


class Net:
    def __init__(self, h, rng):
        self.h = h
        self.p = {
            "W": rng.uniform(-0.12, 0.12, (768, h)).astype(np.float32),
            "b": np.zeros(h, np.float32),
            "Wo": rng.normal(0, 0.08, (2 * h,)).astype(np.float32),
            "bo": np.zeros(1, np.float32),
        }
        self.m = {k: np.zeros_like(v) for k, v in self.p.items()}
        self.v = {k: np.zeros_like(v) for k, v in self.p.items()}
        self.t = 0

    def forward(self, xu, xt):
        p = self.p
        au = np.clip(xu @ p["W"] + p["b"], 0, 1)
        at = np.clip(xt @ p["W"] + p["b"], 0, 1)
        y = au @ p["Wo"][: self.h] + at @ p["Wo"][self.h:] + p["bo"][0]
        return y, au, at

    def step(self, xu, xt, tgt, lr):
        p = self.p
        h = self.h
        y, au, at = self.forward(xu, xt)
        s = 1.0 / (1.0 + np.exp(-y))
        loss = float(np.mean((s - tgt) ** 2))
        dy = (2.0 * (s - tgt) * s * (1 - s) / len(tgt)).astype(np.float32)
        g = {}
        g["bo"] = np.array([dy.sum()], np.float32)
        g["Wo"] = np.concatenate([au.T @ dy, at.T @ dy])
        du = np.outer(dy, p["Wo"][:h]) * ((au > 0) & (au < 1))
        dt = np.outer(dy, p["Wo"][h:]) * ((at > 0) & (at < 1))
        g["W"] = xu.T @ du + xt.T @ dt
        g["b"] = du.sum(0) + dt.sum(0)
        self.t += 1
        b1, b2, eps = 0.9, 0.999, 1e-8
        for k in p:
            self.m[k] = b1 * self.m[k] + (1 - b1) * g[k]
            self.v[k] = b2 * self.v[k] + (1 - b2) * g[k] * g[k]
            mh = self.m[k] / (1 - b1 ** self.t)
            vh = self.v[k] / (1 - b2 ** self.t)
            p[k] -= (lr * mh / (np.sqrt(vh) + eps)).astype(np.float32)
        # keep weights inside the i16 quantisation range
        p["W"] = np.clip(p["W"], -1.98, 1.98)
        p["b"] = np.clip(p["b"], -1.98, 1.98)
        p["Wo"] = np.clip(p["Wo"], -1.98, 1.98)
        return loss

    def export(self, path):
        p, h = self.p, self.h
        q = lambda a, s: np.clip(np.round(a * s), -32767, 32767).astype("<i2")
        with open(path, "wb") as f:
            f.write(b"RCNN" + struct.pack("<II", 1, h))
            f.write(q(p["W"], 255).tobytes())
            f.write(q(p["b"], 255).tobytes())
            f.write(q(p["Wo"], 256).tobytes())
            f.write(struct.pack("<i", int(round(float(p["bo"][0]) * 255 * 256))))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("data", nargs="+")
    ap.add_argument("--out", required=True)
    ap.add_argument("--hidden", type=int, default=256)
    ap.add_argument("--epochs", type=int, default=30)
    ap.add_argument("--batch", type=int, default=16384)
    ap.add_argument("--lr", type=float, default=1e-3)
    ap.add_argument("--lambda", dest="lam", type=float, default=0.7)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--init", default="", help="resume from a .npz saved by a previous run")
    a = ap.parse_args()

    rng = np.random.default_rng(a.seed)
    rec = load(a.data)
    n = len(rec)
    idx = rng.permutation(n)
    nval = max(1000, n // 20)
    val, tr = idx[:nval], idx[nval:]
    print(f"{n} positions ({len(tr)} train / {len(val)} val)", flush=True)
    tg_all = targets(rec, a.lam).astype(np.float32)

    net = Net(a.hidden, rng)
    if a.init:
        z = np.load(a.init)
        for k in net.p:
            net.p[k] = z[k]
    steps_per_epoch = max(1, len(tr) // a.batch)
    total = steps_per_epoch * a.epochs
    done = 0
    best = (9e9, None)
    t0 = time.time()
    for ep in range(a.epochs):
        rng.shuffle(tr)
        tl = 0.0
        for s in range(steps_per_epoch):
            b = tr[s * a.batch:(s + 1) * a.batch]
            xu, xt = features(rec["bb"][b], rec["stm"][b])
            lr = a.lr * (0.5 * (1 + np.cos(np.pi * done / total)) * 0.98 + 0.02)
            tl += net.step(xu, xt, tg_all[b], lr)
            done += 1
        # validation
        vl = 0.0
        for s in range(0, len(val), 8192):
            b = val[s:s + 8192]
            xu, xt = features(rec["bb"][b], rec["stm"][b])
            y, _, _ = net.forward(xu, xt)
            vl += float(np.sum((1 / (1 + np.exp(-y)) - tg_all[b]) ** 2))
        vl /= len(val)
        print(f"epoch {ep + 1}/{a.epochs} train {tl / steps_per_epoch:.5f} val {vl:.5f} "
              f"lr {lr:.2e} {time.time() - t0:.0f}s", flush=True)
        if vl < best[0]:
            best = (vl, {k: v.copy() for k, v in net.p.items()})
    net.p = best[1]
    net.export(a.out)
    np.savez(a.out + ".npz", **net.p)
    print(f"best val {best[0]:.5f}; wrote {a.out}", flush=True)


if __name__ == "__main__":
    main()
