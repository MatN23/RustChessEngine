<p align="center"><img src="assets/logo.png" alt="Gossan logo" width="128" height="128" /></p>

# Gossan

*Formerly RustChessEngine. The GitHub repository, the crate and the binaries (`chess_uci`, `adaptive_bench`, ...) keep
their old names.*

A chess engine written in pure Rust: bitboards, magic move generation, a Lazy-SMP principal-variation
search, a handcrafted tapered evaluation, a UCI front end and a native Lichess bot. There is no Python
and no PyO3 anywhere in the build.

No Elo figure is claimed here. Strength depends on hardware, threads and time control; measure it with
the tools below (`sf_match`) on your own machine.

## Build

```
cargo build --release
```

Binaries (in `target/release/`):

| binary         | purpose                                                              |
|----------------|----------------------------------------------------------------------|
| `chess_uci`    | UCI engine for GUIs and match runners                                |
| `lichess_bot`  | native Lichess bot (token via `LICHESS_TOKEN`)                       |
| `sf_match`     | plays the engine against Stockfish configured like a Lichess AI level |
| `blunder_scan` | analysis helper for finding blunders in game logs                    |

## UCI

Supported: `uci`, `isready`, `ucinewgame`, `position`, `go` (`depth`, `movetime`, `nodes`, `wtime/btime/winc/binc`,
`movestogo`, `infinite`, `ponder`), `stop`, `ponderhit`, `setoption`, `debug`, `quit`. Searches run on their own
thread, so `isready` and `stop` are answered while thinking. Extra commands: `perft <n>`, `bench [depth]`
(deterministic single-thread node signature), `d`, `evalterms`.

| option          | default | meaning                                                                  |
|-----------------|---------|--------------------------------------------------------------------------|
| Hash            | 512     | transposition table size in MB                                           |
| Threads         | cores (max 4) | Lazy-SMP threads                                                  |
| MultiPV         | 1       | number of principal variations (1-5)                                     |
| Contempt        | 20      | draw avoidance in centipawns                                             |
| Ponder          | false   | after a full-strength move, keep searching the position on the board (see below) |
| FullBudget      | false   | keep the result of an interrupted iteration, use nearly all of the time  |
| BrilliancyBias  | 30      | root tie-break (cp, 0-50) toward sound sacrifices; 0 disables it         |
| BrilliancyMaxScore | 300  | highest search score (cp, 0-600) at which a sacrifice still gets that bonus |
| EvalFeatures    | 15      | bitmask of extra evaluation terms, 0 = the previous evaluation (see "Classical evaluation terms") |
| Adaptive        | false   | play like the opponent, but better (see "Adaptive mode")                 |
| AdaptiveMargin  | 300     | levels above the estimated opponent level to play at (0-1000)           |
| AdaptiveStyle   | 25      | style tie-break in cp among moves rated equal (0-40, 0 = off)           |
| ClearHash       | -       | clear the transposition table                                            |

## Brilliant moves

`src/brilliance.rs` defines what counts as brilliant and the engine reports it:

* A **brilliancy** is a move that gives up at least a minor piece's worth of material on its destination
  square (static exchange evaluation, captures and quiet moves alike), that search nevertheless scores
  between -60 and `BrilliancyMaxScore` (+300) cp at depth 8 or more. The engine prints
  `info string brilliant move <move> (gives up N cp, search score S cp at depth D)`.
* **BrilliancyBias** lets such a sacrifice win a tie: root moves are searched with the window lowered by
  the bias, and a qualifying sacrifice gets at most `bias` centipawns of credit. It can only reorder moves
  the search already rates within `bias` centipawns of each other, never choose a clearly worse move, and
  it is disabled near mate scores and when the position is already clearly winning or losing.
* Search itself does not prune sacrifices (no SEE pruning of captures; checks are never reduced or
  futility-pruned), so sacrifices are judged by calculation.

## Tests

```
cargo test --release
```

* unit tests inside the modules (movegen, search, eval, Lichess client, brilliance);
* `tests/perft.rs` - reference perft counts on ten standard positions;
* `tests/uci_protocol.rs` - protocol tests against the real binary (`go infinite` + `stop`, `go nodes`,
  `ponderhit`, movetime budget, deterministic `bench`, mate/no-move reporting).

## Measuring strength

```
cargo run --release --bin sf_match -- <level 1-8> <think_ms> <games> [stockfish] [threads] [hash_mb]
```

Level 1-8 mirrors the fishnet configuration used by Lichess AI (skill, depth and move time). Level 0
plays against another UCI binary (`sf_match 0 <ms> <games> /path/to/other_engine`), which is the way to
A/B two builds. Sixteen games cannot resolve small differences; use hundreds of games before trusting a
change, and never quote a rating from a handful of games.

## Adaptive mode

`setoption name Adaptive value true` makes ordinary `go` searches adapt to the opponent (`go infinite` /
`go ponder` stay full strength; `UCI_LimitStrength` is ignored while it is on).

* **Strength.** Each opponent move is re-scored with a shallow search (depth 7, 80k nodes); the average
  centipawn loss (recent moves weigh more, a prior covers the first moves, opening moves are skipped) is mapped to a
  level on the same scale as `UCI_Elo`. The engine plays at that level plus `AdaptiveMargin`. Below level 2450 that is
  an ordinary reduced-strength level (same blunder check as every level); at or above it the unmodified full-strength
  search runs with the normal clock.
* **Style.** For captures, checks, pawn moves and sacrifices the model compares what the opponent chose with what was
  available; among moves the search rates within 40 cp of each other, `AdaptiveStyle` cp of bonus favour that style. It
  cannot lift a clearly worse move. This part is weak, see CHANGES.md.
* **Observation sources.** `position ... moves` history, and, for front ends that send only a FEN (such as the GUI), the
  difference between the position left after the engine's own move and the position it is asked about now. A move is
  never counted twice. `ucinewgame` resets the model. Each adaptive move prints `info string adaptive opponent_level ...`.
* `AdaptiveMargin 0` plays at the opponent's level; larger values trade resemblance for win rate. Measured results,
  limits (the estimate cannot resolve levels above about 1400) and the benchmark command are in CHANGES.md.

## Pondering

The engine does not guess the opponent's reply and never prints a `ponder <move>` after `bestmove`.
With `setoption name Ponder value true`, once a full-strength search has answered, the engine keeps
searching the position that is actually on the board (opponent to move) with **no time limit**, silently.
Any next command (`position`, `go`, `stop`, ...) ends that search; the next real search then starts from a
transposition table that already holds the deeper results for every reply. Reduced-strength levels and
`go infinite` / `go ponder` do not start one. The Lichess bot (`PONDER=1`, the default) does the same;
`PONDER_MAX_MS` no longer exists.

## Classical evaluation terms (`EvalFeatures`)

Ideas from the classical (pre-NNUE) Stockfish evaluation, written from scratch in Rust: bit 1 threats (safe pawn
attacks, pawn-push threats, knights/bishops/rooks/king attacking weak or firmly defended pieces, pieces eyeing the
queen), bit 2 placement (minor behind a pawn, king protector, rook on the queen's file, trapped rook, bishop
outposts), bit 4 initiative (a leader gains in open, pawn-rich endgames and loses in blocked ones, never past
zero), bit 8 drawish-endgame scaling (opposite-coloured bishops, few pawns and a small edge).
`setoption name EvalFeatures value 0` restores the previous evaluation exactly (`bench 9` = 1,061,166 nodes).
The UCI command `evalrow` prints the raw feature values for the fitting scripts.

## NNUE (experimental)

A small quantised network (768 inputs -> 256 per side -> 1, clipped ReLU) can replace the
handcrafted evaluation. It is **off by default**. UCI options: `EvalFile <path>` loads a net,
`UseNNUE true` switches it on (the engine prints `info string NNUE loaded ...`).

Train your own:

```
cargo build --release --bin nnue_datagen
./target/release/nnue_datagen --out data.bin --games 100000 --nodes 8000 --workers 4 --limit-positions 5000000
python3 tools/train_nnue.py data.bin --out net.nnue --hidden 256 --epochs 60 --lambda 1.0   # needs numpy
```

`--lambda 1.0` (pure search-score targets) matters: blending game results in distorted the
centipawn scale and cost about 250 Elo. To compare against the handcrafted eval use
`adaptive_bench match --player "uci:./chess_uci+net.nnue" --opp-spec "uci:./chess_uci"`
(`uci:PATH[@ELO][+NETFILE]`, also usable with `--sf`).

The net bundled results in CHANGES.md are weaker than the handcrafted eval: it was trained on
only ~380k positions. Expect NNUE to pay off with tens of millions.

### NNUE v2 (experimental, king buckets)

`nnue_train` (Rust, multithreaded) trains a king-bucketed net from the same data files; the engine
loads both file versions through `EvalFile`. In a small test (378k positions) it did **worse** than
the plain net, so it is only worth using if a match says so: see `tools/nnue_v2_pipeline.sh`, which
trains it on all data from `tools/nnue_pipeline.sh` and promotes it only if it wins a head-to-head.
