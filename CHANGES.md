# Adaptive mode (`Adaptive`, `AdaptiveMargin`, `AdaptiveStyle`)

New: `src/adaptive.rs` (opponent model, level plan, style tie-break), a small `choose_move_adjusted` hook in
`move_picker.rs` (with no adjustment it is exactly the old function), UCI wiring in `uci.rs`, the `adaptive_bench`
tool and four protocol tests. Off by default: with `Adaptive false` no code path changes (`bench 9` is still
1,077,316 nodes; all 208 library, 21 protocol and 10 perft tests pass).

Benchmark (`adaptive_bench`, in-process, 1 search thread per engine, 16 games per cell = 8 openings x both colours,
50 ms/move for the full-strength search unless noted; opponents are this engine's own difficulty levels, because no
external engine was available in the test sandbox, so none of this is an Elo claim against other programs):

| adaptive (margin 300) vs | W-D-L | score | 95% interval |
|---|---|---|---|
| level 600  | 16-0-0 | 100% | 100-100 |
| level 1000 | 16-0-0 | 100% | 100-100 |
| level 1400 | 16-0-0 | 100% | 100-100 |
| level 1800 | 14-2-0 | 93.8% | 85.6-100 |
| level 2200, 500 ms/move, 8 games | 4-3-1 | 68.8% | 44.6-92.9 |
| full strength (50 ms) | 4-7-5 | 46.9% | 28.6-65.2 |

Controls: a fixed level against the same level scored 50.0, 43.8, 62.5, 68.8 and 37.5% at 600/1000/1400/1800/2200 (a
coin flip, as it should be). Margin 0 against level 1000 scored 43.8%: with no margin it plays at the opponent's
level. Margin sweep, 16 games each (opp 1000 / opp 1800): margin 0 43.8% / 71.9%, 150 84.4% / 53.1%, 300 100% / 90.6%,
600 100% / 90.6%. Fixed full strength against level 2200 at 500 ms: 6-2-0 (87.5%, 8 games), so against a strong
opponent adaptive wins clearly less often than just playing at full strength. The 600, 1000 and margin cells were run
with the first version of the loss table; the final table only changes losses below 41 cp and the prior.
Cost: 60-580 ms per adaptive move on one thread (level search plus ~80 ms to judge the opponent's last move).

What is and is not shown:

* Strength tracking works for opponents up to about level 1400: the estimate is 869 / 1126 / 1680 for true 600 /
  1000 / 1400. Above that the shallow judge cannot separate the levels (mean capped loss: 400 111 cp, 800 74, 1000 46,
  1200 41, 1400 22, 1600 18, 1800 13, 2000 20, 2200 11, full strength 10), and loss seen in real games was higher than in
  calibration, so the table is deliberately set high; an estimate of 2005 for a true 1800 and 2073 for 2200 is as good
  as it gets. Against strong opponents the result is "usually ahead", not "wins most of the time".
* Style imitation is not demonstrated. With planted aggressive/passive opponents the opponent's own move rates barely
  differed, the recovered weights did not match the planted ones, and `AdaptiveStyle 25` against `0` made no measurable
  difference. It is a bounded tie-break, kept because it is harmless, not because it is proven.
* Reduced levels are limited by node budget, not by the clock, so against a high level the full-strength branch only
  keeps up if it gets a real time budget (50 ms was not enough against level 2200; 500 ms was).
* Uncalibrated scale: levels are the engine's own targets (see `CalibrationStatus`), and the adaptive plan ignores any
  `CalibrationFile`. Games are small; treat the intervals above as the claim.

Reproduce: `cargo build --release --bin adaptive_bench`, then
`adaptive_bench match --player adaptive --opp 1000 --games 16 --movetime 50`, `adaptive_bench calibrate --levels 400,800,1200`,
`adaptive_bench style --level 1200 --games 24`.

# Classical-evaluation terms behind `EvalFeatures` (default 15)

New terms modelled on the classical Stockfish evaluation, all original Rust: threats, piece placement,
initiative and drawish-endgame scaling (see the README). Weights: each group started from the size of the
corresponding Stockfish term and was then scaled by one multiplier fitted against Stockfish 16 evaluations
(depth 11) of 2,668 quiet positions from the engine's own games, with 5-fold cross-validation: pawn threats x0.98,
piece threats x1.38, queen threats x0.77, placement x0.31, initiative x1.5 (fit 2.0, capped), scaling x0.89. All six
multipliers were significant (t from 3.0 to 8.0); together they cut the cross-validated squared error against
Stockfish by 5.9% (RMSE 147.2 -> 142.9 cp).

Cost: the per-piece attack sets are built once and the combined attack maps taken from them, so at fixed depth the
evaluation costs no more than before (bench 7: 2,631.8M instructions against 2,655.7M; depth-9 bench nodes 1,077,316
against 1,061,166). With `EvalFeatures 0` the search is exactly the previous one.

Strength, honestly: at the same search depth (7) the new evaluation scored 56.2% over 120 games (W38 D59 L23, about
+44 Elo, interval 0..+89); at equal time (100 ms/move) it scored 50.5% over 102 games (W15 D73 L14, about +3 Elo,
interval -33..+40). So it is a better evaluation per search, but no measurable gain at equal time at this time
control. Longer time controls were not tested.

# Speed optimizations (no change to any search decision)

All of these are pure speed-ups: the node count of `bench 9` is exactly the same before and after
(1,061,166 at the default hash, 1,066,329 at `Hash 16`), so every move is chosen identically, only sooner.

- **Evaluation cache** (`eval_cache` in `src/eval.rs`): `evaluate` is a pure function of the piece placement,
  side to move and castling rights (all in the Zobrist hash) plus the fifty-move rule (checked before the cache),
  and the same position is reached again and again through transpositions and quiescence. A per-thread 4 MiB
  table keyed by the hash now returns it. A test runs real searches with every cache hit compared to a fresh
  evaluation.
- **Legality without making the move** (`MoveGenerator::is_legal`): ordinary king moves are tested by attack
  lookup with the king removed from the occupancy, and pieces on a line through the king by checking whether
  vacating the square opens a slider attack. Castling, en passant and check evasions still use the exact slow
  path. A test compares the legal move list and `has_legal_move` with the make-the-move test on ~28,000 positions
  of random games (it was verified to fail when the pin test is deliberately broken).
- **Pawn terms**: passed-pawn masks come from compile-time tables instead of loops, pawn chains are counted with
  shifts. A test compares both with the original loop implementations (kept as test-only references).
- **Transposition table clear** is one `memset` instead of one atomic store per entry (`ucinewgame`, `ClearHash`).

Measured on a 1-core sandbox with the project's real release profile (fat LTO), best of 3, user CPU seconds for
`bench 9`: original release 1.67 s (`Hash 16`) / 2.41 s (`Hash 512`); before these changes 1.31 s / 2.09 s;
after 0.95 s / 1.62 s, i.e. 1.38x / 1.29x faster than before for identical search results (1.76x / 1.49x faster
than the original release, which also searched more nodes).

Strength: optimized vs pre-optimization build, equal conditions (no pondering, 100 ms/move, 8 middlegame
positions, both colours, 100-ply cut-off = draw), 63 games: W17 D44 L2, 61.9%, +84 Elo (95% CI +40..+131), average
depth 9.47 vs 9.09. Against Stockfish 16 `UCI_Elo 2300` (100 ms/move each side, no pondering), 50 games with
`elo_bench`: W33 D3 L14, 69.0%, +139 Elo (95% CI +46..+256), about 2439 on Stockfish's scale (interval about
2346..2556). The earlier 100-game run of the pre-optimization build scored 55.0% (W49 D12 L39); the difference
(14 points) is about 1.7 standard errors, so it points the same way as the head-to-head result but is not
proof by itself.

# Brilliancy: window and default bias

- `BrilliancyBias` default 15 -> 30; new option `BrilliancyMaxScore` (default 300, was a fixed 600): the
  sacrifice bonus and the `info string brilliant move` note now apply only up to a +3 pawn advantage, because
  a sacrifice in an already clearly won position is rarely rated a brilliancy. `BrilliancyBias 15` +
  `BrilliancyMaxScore 600` restores the old behaviour.
- Not shown to increase sound brilliancies: on 311 engine-self-play positions the engine flagged 2-5
  sacrifices per setting (old default 3, new default 2), none of them sound by a Stockfish judge, and the one
  clearly sound sacrifice in the pool (Bxh7+) was already played without any bonus.

# Root search: the brilliancy window is only widened for sacrifices

- The root widened its alpha window by `BrilliancyBias` for *every* non-first root move, although only a
  sacrifice can earn the bonus. It now widens it only for moves whose static exchange marks them as sacrifices.
  A non-sacrifice can only be chosen by beating the best score outright, which the normal window already finds.
- Effect on `bench 9` (nodes to reach depth 9 on the bench positions): bias 0 = 1,014,480; the old code at bias
  15 = 1,368,563 and at bias 30 = 1,977,691; the new code at bias 15 = 1,031,623 and at bias 30 = 1,061,166.
  The previous release's `bench 9` signature of 1,368,563 is therefore gone; the new default gives 1,061,166.
- Moves are not bit-identical to before (29 of 120 pool positions chose a different move at fixed depth 8):
  the changed windows change what lands in the table. Stockfish-judged quality on 311 positions at 200 ms was the
  same (mean centipawn loss 29.8 vs 30.1).

# Benchmarks of the final build (pondering + brilliancy changes), 1 core, 100 ms/move

- Head-to-head vs the previous version (GUI-style play, the human "thinks" 1 s, 16 games from 8 middlegame
  positions, both colours, 100-ply cut-off = draw): W12 D4 L0, 87.5% (+338 Elo, 95% CI +209..+686).
- Against Stockfish 16 `UCI_Elo` 2300, 100 games with `elo_bench` (no pondering, 100 ms/move both sides, 5 chunks
  of 20 games with different opening seeds): W49 D12 L39, 55.0%, +35 Elo (95% CI -29..+101), i.e. about 2335 on
  Stockfish's UCI_Elo scale at this time control (interval about 2271..2401). Engine as White 57.0%, as Black 53.0%.
  No illegal moves, crashes or timeouts. Not a chess.com or Lichess rating.

# Pondering on the engine's own position

- Removed the opponent-move guess: the Lichess bot's depth-6 prediction and the `ponder <move>` that
  `bestmove` used to carry.
- While the opponent is thinking, the engine searches the real position with no time limit
  (`src/ponder.rs`, shared by the UCI engine and the Lichess bot; `search_quiet` prints nothing).
  UCI: `setoption name Ponder value true` (default off). Lichess: `PONDER=1`; `PONDER_MAX_MS` removed.
- `finish_search` keeps signalling until the search thread has really stopped (a stop could be lost if it
  landed before `search()` reset its flag).
- Unchanged: perft, reduced levels. (The `bench 9` node count changed, see the brilliancy section below.)
- Head-to-head vs the previous version (GUI-style play, 100 ms/move, the human "thinks" 1 s, 16 games from 8
  middlegame positions, both colours, 100-ply cut-off = draw): W9 D7 L0, 78.1% (+221 Elo, 95% CI +115..+387).
  Control with the same persistent table but no pondering, 8 games: W2 D5 L1, 56.2% (CI -104..+210).

# Strength regression fix

## Root cause
Commits 65807c5 / 29e527b / bea0e2e (Nov 2) added `tactical_danger`: whenever the side to
move had an attacked, undefended piece, reverse futility, null-move, razoring, LMR, LMP,
history pruning and futility were all switched off. That is true in a large share of
ordinary nodes, so selective search was disabled almost everywhere:
depth-7 cost 5.4M nodes (vs ~0.4M before) and quiescence (full legal movegen + board
copies at every leaf) made it worse. Under the Lichess bot's 0.5-5 s budget the engine
searched several plies shallower, and the global TT write lock hurt multi-thread runs.

## Changes
search.rs
- Removed the `tactical_danger` gating (static eval already scores loose pieces).
- Quiescence: captures only (+ evasions in check), no quiet-check generation, no
  stalemate movegen at quiet leaves, proper delta pruning, SEE computed once, mate score
  uses ply distance.
- Move ordering scores each move once (was recomputed inside the sort comparator).
- Lock-free transposition table (XOR-verified atomic slots); sane replacement policy
  (old one almost never replaced entries within a search).
- Repetition: first repeat in search is a draw (was 3-fold). Contempt now relative to the
  root side. Null move: no two in a row; en-passant key removed from the hash.
- Root: previous best move searched first; helpers use scoped threads and stop when the
  main thread finishes an iteration (rayon gave no guarantee thread 0 ran concurrently);
  forced move returns immediately; no iteration is started that cannot finish;
  history is decayed between searches instead of wiped.
eval.rs: attack maps built once per evaluation instead of four times.
movegen.rs / board.rs: legality test only for moves that can expose the king (king moves,
  en passant, pieces on a line with the king, or in check) using a history-free board copy.
Tests: updated TT/quiescence tests; added perft, captures-subset, repetition and a
  node-budget regression test (guards against pruning being disabled again).

## Verification (single thread, 1 core sandbox)
- perft exact on 10 positions; `cargo test`: all pass.
- Depth-7 benchmark over 6 positions: HEAD 5.4M nodes / 20.3 s  ->  0.43M nodes / 1.07 s.
- Head-to-head, 0.5 s/move, 12 games: fixed build 9 wins, 1 draw, 2 losses vs HEAD.

## Midgame evaluation fix (second part)
Observed: strong in the opening (book) and endgame, loses level-7 games in the middlegame.
Replaying lost games with Stockfish showed the engine's static eval was 100-240 cp
optimistic for ~40 plies of the middlegame while Stockfish had it 50-350 cp worse
(mean +163 cp bias; material+PST alone was closer to Stockfish than the full eval).
A least-squares fit of one weight per eval term on ~2,300 Stockfish-labelled midgame
positions (held-out check: 290 -> 177 cp mean error) found pawn_structure, king_safety,
space, rook and knight anti-correlated with Stockfish. The eval is colour-symmetric
(new test), so this is miscalibration, not a sign bug.
Fix: `EVAL_WEIGHTS` in eval.rs scales the terms; pawn structure, king safety, space, rook,
knight and tempo are halved (50%). Head-to-head vs the previous weights, same engine:
- 50% weights: 75% (10W 4D 2L, 300 ms/move) and 71.9% (9W 5D 2L, 500 ms/move)
- 25%: 62.5%, all five terms removed: 43.8%, regression-fit weights: 56%.
These are self-play results (32 games for the chosen setting). Against Stockfish level 7
at 10 s/move the engine was 0-2 in the only finished games BEFORE this change; it has not
been re-measured against Stockfish levels since this change.

## Review-driven fixes and validation (third part)
Real bugs found by writing tests for the review checklist:
- Missed shorter mates (pre-existing): a mate in 3 was reported as mate in 4/5/7 and only
  found at depth 14. Reverse futility and null-move pruning treated the defender as safe
  whenever the window was a mate score; razoring/futility/LMP/history pruning and LMR hid
  quiet mating moves. All are now off in mate windows, and quiet-move reductions/pruning are
  off at <= 4 pieces (TINY_ENDGAME_PIECES). Mate in 3 is now found at depth 5 and stable.
- The early stop on "mate found" now requires the PV to replay legally to checkmate in exactly
  the claimed number of plies, only for mates we deliver, and only once depth >= mate length.
- Stalemate now scores exactly 0 (it returned -contempt in the main search and was not detected
  in quiescence). Quiescence uses a cheap early-exit `has_legal_move`, only when the mover has
  <= 6 pieces.
- TT depth arithmetic is overflow-safe; compile-time check for native 64-bit atomics.
- Delta pruning is skipped when the mover has a pawn on its 7th rank. End to end it keeps the
  same best move in 18/21 test positions (mean score shift 27 cp) with 2.4x fewer nodes.
- `BoardState::make_null_move` (hash-consistent) replaces the inline null-move code.
New tests (66 per engine target): legality filter vs brute force on 6,000 random positions,
9 reference perft positions, 26 independently counted tricky positions (pins, ep, double
check, castling, promotions), stalemate/evasions/mate distance, null-move hash and
no-consecutive-null, repetition semantics, TT concurrency (8 threads x 300k ops), TT age wrap
and replacement, bounded history, Lazy SMP abort/reuse/time limits, aspiration recovery,
colour-symmetric evaluation on 3,000 random positions.
Tuning validation: `blunder_scan fit` now cross-validates BY GAME (4 folds). Mean |static - Stockfish|
on held-out games: old weights 284, shipped 245, fit 197 (the fit was NOT shipped: its head-to-head
score was 56% vs 75% for the shipped 50% weights).
`sf_match`: even game count (balanced colours), SF_ADJ_CP / SF_ADJ_PLIES / SF_NO_ADJ,
per-colour tallies, new-game handshake.
Regression check of this part vs the previous commit (300 ms/move, 44 games): 15W 12D 17L,
i.e. no measurable strength change (about 5-10% slower on the depth-7 benchmark).

## Tools added (Rust only)
- `sf_match <level 1-8|0> <think_ms> <games> [path]`: plays the engine in-process vs
  Stockfish at a Lichess AI level (or, with level 0, vs another UCI engine binary).
- `blunder_scan`: replays logged games with Stockfish (eval drops) and fits term weights
  (`blunder_scan fit <step> <depth> <logs...>`).

## Known remaining issues (not changed)
- UCI `go` is synchronous: `go infinite` cannot be stopped.
- Default Threads=4 regardless of core count; eval is not incremental; some eval terms
  untuned (mobility counts pawn-attacked squares if defended; duplicate material constants).

## NNUE experiment (net trained on 378k self-play positions, 100 ms/move, 1 thread each)

| match | result |
|---|---|
| net, blended targets (lambda 0.7) vs handcrafted eval | 6-7-83, 9.9% (about -384 Elo) |
| net, pure score targets (lambda 1.0) vs handcrafted eval | 22-17-57, 31.8% (about -133 Elo) |
| handcrafted eval vs Stockfish 17.1 UCI_Elo 2500 | 30-7-11, 69.8% |
| net (lambda 1.0) vs Stockfish 17.1 UCI_Elo 2500 | 15-17-16, 49.0% |

Static-eval error against search-score labels (400 positions): handcrafted 79 cp mean, net 69 cp.
Speed is unchanged (about 462k vs 466k nps in `bench 9`). Not enabled by default.
