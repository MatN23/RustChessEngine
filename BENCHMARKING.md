# Difficulty levels, benchmarking and calibration

## What a difficulty level is

`src/difficulty.rs` holds 25 presets (Beginner 100 … Beginner 1000, Intermediate 1100-1500, Advanced 1600-2000, Expert 2100-2400, Maximum = 2500+; the number in a name is its *target* Elo, not a measurement).
**Maximum is the default and is the unmodified engine**: the full-strength search path is not touched by any
of this code, and no calibration file can change it (verified by the deterministic `bench` node count, which
is identical before and after).

A reduced level plays like this (`src/move_picker.rs`, `SearchEngine::score_root_moves`):

1. The engine's own search scores every legal root move, with a depth cap and a node budget.
2. **Blunder check (always on, every reduced level):** the search always reaches at least depth 2, and no move
   that loses more than 800 cp against the best move can be chosen. No profile value or calibration result can
   loosen this; it is enforced in the profile curves, in `DifficultyProfile::validate`, and again inside the picker.
3. Among the remaining candidates the move is drawn from a softmax whose temperature falls as the level rises,
   with an occasional bounded mistake (100 cp up to a per-level cap) and a per-level chance of overlooking a mate.
4. All randomness is seeded (`Seed` option), so games are reproducible.

Every move comes from the legal moves the search scored, so no level can play an illegal move.

UCI options: `UCI_LimitStrength` (default false), `UCI_Elo` (100-2500, default 2500), `Seed`, `CalibrationFile`.
Reduced strength applies to ordinary `go` searches only; `go infinite` / `go ponder` stay full strength (analysis).

## Target, estimate, confidence, status

* **Target Elo** is a label. A fresh level is `Uncalibrated`; its parameters are starting guesses.
* **Estimated Elo** exists only after a benchmark: Stockfish's `UCI_Elo` plus the measured difference.
* **Confidence** is `low (provisional)` / `moderate` / `high`, from games played, interval width and score.
* **Calibration status**: `Calibrated`, `Provisional`, `NotConverged`, `Uncalibrated`, `FullStrength`.

## Running it

```
cargo build --release --bin elo_bench
target/release/elo_bench check-stockfish --stockfish /path/to/stockfish
target/release/elo_bench bench     --stockfish /path/to/stockfish --levels all --games 100
target/release/elo_bench calibrate --stockfish /path/to/stockfish --levels 1500-2300 --games 100 \
        --calibration benchmarks/calibration.json
```

Use `--games 500` or `1000` for tighter intervals, `--workers N` to play games in parallel (each worker has its
own engine processes), `--sf-nodes N` for a clock-independent Stockfish, `--ref-elo N` to use one fixed
reference for every level (for checking that levels are ordered), and `--candidate-uci PATH` to play the real
`chess_uci` binary through UCI instead of the in-process engine. Output goes to `benchmarks/<command>-<time>/`
(`report.json`, `report.csv`, `report.txt`, `games.json`), separate from application data.

Pass `--calibration FILE` to `chess_uci` (`setoption name CalibrationFile value FILE`) to use saved results.

## Method

* Openings: 37 standard lines (4-6 plies), seeded shuffle, played in colour pairs (each opening with both colours).
* Reference: Stockfish through UCI with `UCI_LimitStrength` + `UCI_Elo`, `Threads 1`; options are checked against
  what the installed binary advertises. A judge Stockfish (full strength, fixed depth) scores each candidate move:
  centipawn loss, mistake (>= 100 cp) and blunder (>= 300 cp) rates.
* Score = (W + 0.5 D) / N; Elo difference = 400 log10(S / (1 - S)). A 0% or 100% score is reported as a *bound*.
  The 95% interval uses the trinomial variance (draws count), with a Wilson fallback.
* A reference that crashes, times out or plays an illegal move aborts the run. A candidate illegal move loses
  the game and is recorded as such.
* Calibration moves one scalar (the *knob Elo*) with secant steps until the measurement is within the tolerance
  (default ±100). If it cannot get there it reports `NotConverged`.

## Limits you should know about

* **Stockfish cannot anchor the low levels.** Stockfish 16's `UCI_Elo` starts at 1320. Levels targeting less than
  that are measured against the 1320 floor; the result is an extrapolation and is usually low-confidence.
  They are ordinal evidence, not Elo measurements.
* **Estimated Elo is on Stockfish's `UCI_Elo` scale at the chosen time control.** It is not a chess.com or
  Lichess rating, and `UCI_Elo` itself is only approximately calibrated.
* **Precision:** at a 50% score, 100 games gives about ±70 Elo (95%), 500 games about ±30. The ±100 calibration
  tolerance is barely resolvable with 100 games; such results are labelled `Provisional`.
* Reduced levels are limited by node budget and depth, so their strength does not depend on CPU speed; the
  full-strength engine and Stockfish are limited by the clock, so their strength does.
