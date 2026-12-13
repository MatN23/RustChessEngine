#!/usr/bin/env python3
"""Which SearchFeatures technique (if any) makes version B stronger?  An overnight ablation against Stockfish.

For every configuration the engine plays the SAME openings with the SAME colours against Stockfish at a fixed
UCI_Elo, so configurations can be compared game by game:

    B (all)            SearchFeatures 127   every technique on
    plain (0)          SearchFeatures 0     the previous search
    B minus <name>     127 with one bit off (seven of these)

Needs:  Python 3.9+, `pip3 install chess`, Stockfish (`brew install stockfish`), and an engine built from the
version-B patch (`cargo build --release`, binary target/release/chess_uci).

Usage:
    python3 ablation.py --engine target/release/chess_uci --stockfish $(which stockfish) --games 200
    python3 ablation.py --report                 # print the table from the results file at any time
Interrupt it whenever you like (Ctrl-C); running it again resumes where it stopped.

Time: roughly  games * 9 configs * 2 * movetime * ~100 plies / workers  seconds. At the default 100 ms that is
about 12 s per game, so 200 games per config is 1800 games = about 6 hours with --workers 1. Use --workers 2..4
only if your machine has that many idle cores (each worker needs one core to itself or the timing is distorted).
A longer --movetime (e.g. 300) gives the techniques more depth to work with but costs proportionally more time.
"""
import argparse, json, math, os, sys, threading, time
from concurrent.futures import ThreadPoolExecutor, as_completed

import chess
import chess.engine

# Short, well-known opening lines (UCI moves). Each is played with both colours.
OPENINGS = [
    "e2e4 e7e5 g1f3 b8c6 f1b5 a7a6",
    "e2e4 c7c5 g1f3 d7d6 d2d4 c5d4 f3d4 g8f6 b1c3 a7a6",
    "d2d4 d7d5 c2c4 e7e6 b1c3 g8f6 c1g5 f8e7",
    "d2d4 g8f6 c2c4 g7g6 b1c3 f8g7 e2e4 d7d6",
    "e2e4 e7e6 d2d4 d7d5 b1c3 g8f6 c1g5 f8e7",
    "e2e4 c7c6 d2d4 d7d5 b1c3 d5e4 c3e4 c8f5",
    "c2c4 e7e5 b1c3 g8f6 g1f3 b8c6 g2g3 d7d5",
    "g1f3 d7d5 g2g3 g8f6 f1g2 e7e6 e1g1 f8e7",
    "d2d4 g8f6 c2c4 e7e6 g1f3 b7b6 g2g3 c8b7",
    "e2e4 e7e5 g1f3 g8f6 f3e5 d7d6 e5f3 f6e4",
    "d2d4 d7d5 c2c4 c7c6 g1f3 g8f6 b1c3 d5c4",
    "e2e4 c7c5 b1c3 b8c6 g2g3 g7g6 f1g2 f8g7",
    "e2e4 e7e5 g1f3 b8c6 d2d4 e5d4 f3d4 g8f6",
    "d2d4 f7f5 g2g3 g8f6 f1g2 g7g6 g1f3 f8g7",
    "e2e4 d7d6 d2d4 g8f6 b1c3 g7g6 f2f4 f8g7",
    "d2d4 g8f6 g1f3 e7e6 c1g5 h7h6 g5h4 d7d5",
]

TECHNIQUES = [
    (1, "cut-node reductions"),
    (2, "internal iterative reduction"),
    (4, "TT-score evaluation"),
    (8, "correction history"),
    (16, "ProbCut"),
    (32, "deeper pruning"),
    (64, "two-ply continuation history"),
]
ALL = 127


def configurations():
    cfgs = [("B (all)", ALL), ("plain (0)", 0)]
    cfgs += [(f"B minus {name}", ALL & ~bit) for bit, name in TECHNIQUES]
    return cfgs


def check_openings():
    for line in OPENINGS:
        b = chess.Board()
        for m in line.split():
            b.push_uci(m)  # raises on an illegal move


def play_game(args, mask, game):
    """One game. Returns points from the engine's point of view (1 / 0.5 / 0) and the ply count."""
    opening = OPENINGS[(game // 2) % len(OPENINGS)]
    engine_white = game % 2 == 0
    eng = chess.engine.SimpleEngine.popen_uci(args.engine)
    sf = chess.engine.SimpleEngine.popen_uci(args.stockfish)
    try:
        try:
            eng.configure({"Hash": args.hash, "Threads": 1, "SearchFeatures": mask})
        except chess.engine.EngineError as e:
            sys.exit(f"The engine rejected SearchFeatures ({e}). Build it from the version-B patch.")
        sf.configure({"Hash": args.hash, "Threads": 1, "UCI_LimitStrength": True, "UCI_Elo": args.elo})
        board = chess.Board()
        for m in opening.split():
            board.push_uci(m)
        limit = chess.engine.Limit(time=args.movetime / 1000.0)
        while not board.is_game_over(claim_draw=True) and board.ply() < args.max_plies:
            engine_to_move = (board.turn == chess.WHITE) == engine_white
            player = eng if engine_to_move else sf
            move = player.play(board, limit).move
            if move is None:
                break
            board.push(move)
        result = board.result(claim_draw=True) if board.is_game_over(claim_draw=True) else "1/2-1/2"
        points_white = {"1-0": 1.0, "0-1": 0.0}.get(result, 0.5)
        points = points_white if engine_white else 1.0 - points_white
        return points, board.ply()
    finally:
        for p in (eng, sf):
            try:
                p.quit()
            except Exception:
                pass


def load_results(path):
    rows = []
    if os.path.exists(path):
        for line in open(path):
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def elo_from_score(s):
    s = min(max(s, 1e-3), 1 - 1e-3)
    return 400 * math.log10(s / (1 - s))


def report(path, elo, reference="B (all)"):
    rows = load_results(path)
    if not rows:
        print("no results yet")
        return
    by_cfg = {}
    for r in rows:
        by_cfg.setdefault(r["config"], {})[r["game"]] = r["points"]
    order = [name for name, _ in configurations() if name in by_cfg]
    ref = by_cfg.get(reference, {})
    print(f"Stockfish UCI_Elo {elo}.  Elo is relative to that scale at this time control (not a chess.com / Lichess rating).\n")
    print(f"{'configuration':38s} {'games':>5s} {'W-D-L':>11s} {'score':>6s} {'Elo':>5s} {'95% interval':>14s}   vs {reference}: points, z (paired)")
    for name in order:
        pts = list(by_cfg[name].values())
        n = len(pts)
        w = sum(p == 1.0 for p in pts)
        d = sum(p == 0.5 for p in pts)
        l = n - w - d
        s = sum(pts) / n
        var = sum((p - s) ** 2 for p in pts) / n
        se = math.sqrt(var / n)
        lo, hi = elo_from_score(s - 1.96 * se), elo_from_score(s + 1.96 * se)
        cmp_txt = ""
        if name != reference and ref:
            common = [g for g in by_cfg[name] if g in ref]
            if len(common) > 2:
                diffs = [by_cfg[name][g] - ref[g] for g in common]
                m = sum(diffs) / len(diffs)
                sd = math.sqrt(sum((x - m) ** 2 for x in diffs) / (len(diffs) - 1))
                z = m / (sd / math.sqrt(len(diffs))) if sd > 0 else 0.0
                cmp_txt = f"{m * 100:+6.1f} pts, z = {z:+.2f}   ({len(common)} paired games)"
        print(f"{name:38s} {n:5d} {w:4d}-{d:2d}-{l:3d} {s:6.1%} {elo + elo_from_score(s):5.0f} [{elo + lo:5.0f},{elo + hi:5.0f}]   {cmp_txt}")
    print("\nHow to read it: a technique helps if 'B minus it' scores clearly BELOW 'B (all)' (negative points, z below about -2),")
    print("and hurts if it scores above. |z| under 2 means the difference could easily be luck.")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--engine", help="path to the version-B chess_uci binary")
    ap.add_argument("--stockfish", help="path to Stockfish")
    ap.add_argument("--games", type=int, default=200, help="games per configuration (default 200)")
    ap.add_argument("--elo", type=int, default=2350, help="Stockfish UCI_Elo (default 2350)")
    ap.add_argument("--movetime", type=int, default=100, help="milliseconds per move for both sides (default 100)")
    ap.add_argument("--hash", type=int, default=64)
    ap.add_argument("--workers", type=int, default=1)
    ap.add_argument("--max-plies", type=int, default=400)
    ap.add_argument("--out", default="ablation_results.jsonl")
    ap.add_argument("--report", action="store_true", help="only print the table from the results file")
    args = ap.parse_args()

    if args.report:
        report(args.out, args.elo)
        return
    if not args.engine or not args.stockfish:
        ap.error("--engine and --stockfish are required (or use --report)")
    check_openings()

    cfgs = configurations()
    done = {(r["config"], r["game"]) for r in load_results(args.out)}
    # game-major order: every configuration plays game g before any plays g+1, so a stopped run stays balanced
    todo = [(name, mask, g) for g in range(args.games) for name, mask in cfgs if (name, g) not in done]
    total = len(cfgs) * args.games
    print(f"{len(done)} of {total} games already done, {len(todo)} to go "
          f"(about {len(todo) * 110 * args.movetime / 1000 / 60 / max(args.workers, 1):.0f} min at {args.movetime} ms/move, "
          f"assuming ~110 plies per game).")
    lock = threading.Lock()
    started = time.time()
    finished = 0

    def job(item):
        name, mask, g = item
        points, plies = play_game(args, mask, g)
        return name, mask, g, points, plies

    try:
        with ThreadPoolExecutor(max_workers=max(args.workers, 1)) as pool:
            futures = [pool.submit(job, it) for it in todo]
            for fut in as_completed(futures):
                name, mask, g, points, plies = fut.result()
                with lock:
                    with open(args.out, "a") as f:
                        f.write(json.dumps({"config": name, "mask": mask, "game": g, "points": points, "plies": plies}) + "\n")
                    finished += 1
                    rate = (time.time() - started) / finished
                    eta = rate * (len(todo) - finished) / 60
                    print(f"[{finished}/{len(todo)}] {name:38s} game {g:3d}  {points:.1f}   ETA {eta:5.0f} min", flush=True)
    except KeyboardInterrupt:
        print("\nstopped; run again to resume.")
    report(args.out, args.elo)


if __name__ == "__main__":
    main()
