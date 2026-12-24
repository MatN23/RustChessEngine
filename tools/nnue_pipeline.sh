#!/usr/bin/env bash
# Full NNUE pipeline, unattended, from nothing. Run from the repo root.
#
#   Round 1: self-play with the handcrafted eval -> train -> match vs handcrafted eval
#   Round 2: self-play with the best net so far  -> train on all data -> match vs best
#   Round 3: same again
#
# A net becomes "best" only if it scores more than 51% in a head-to-head match.
# If the round-1 net does not beat the handcrafted eval, rounds 2 and 3 keep using the
# handcrafted eval for labelling and the matches are played against it.
#
# Result: $D/best.nnue   (if no net ever wins, it does not exist and the engine stays as it was)
#
# Safe to stop (Ctrl+C) and rerun: finished stages are skipped and an interrupted data file is
# continued. Nothing is ever deleted. Every finished net is also copied to $BACKUP, outside the repo.
#
# Tunables (environment variables):
#   WORKERS=18 TRAIN_THREADS=8 MATCH_WORKERS=8 NODES=8000 HIDDEN=512 GAMES=400 MOVETIME=100
#   R1_POS=8000000 R2_POS=20000000 R3_POS=20000000 EP1=40 EP2=30 EP3=25
#   D=nnue BACKUP=$HOME/nnue_backup
set -uo pipefail

D="${D:-nnue}"; BACKUP="${BACKUP:-$HOME/nnue_backup}"
WORKERS="${WORKERS:-18}"; TRAIN_THREADS="${TRAIN_THREADS:-8}"; MATCH_WORKERS="${MATCH_WORKERS:-8}"
NODES="${NODES:-8000}"; HIDDEN="${HIDDEN:-512}"
R1_POS="${R1_POS:-8000000}"; R2_POS="${R2_POS:-20000000}"; R3_POS="${R3_POS:-20000000}"
EP1="${EP1:-40}"; EP2="${EP2:-30}"; EP3="${EP3:-25}"; GAMES="${GAMES:-400}"; MOVETIME="${MOVETIME:-100}"
BIN=./target/release
ENGINE="$BIN/chess_uci"

log() { echo "[$(date '+%F %T')] $*"; }
die() { log "ERROR: $*"; exit 1; }

[ -x "$BIN/nnue_datagen" ] && [ -x "$BIN/adaptive_bench" ] && [ -x "$ENGINE" ] || die "build first: cargo build --release --bin chess_uci --bin adaptive_bench --bin nnue_datagen"
[ -f tools/train_nnue.py ] || die "run this from the repo root (tools/train_nnue.py not found)"
mkdir -p "$D" "$BACKUP" || die "cannot create $D or $BACKUP"

datagen() {  # datagen NAME TARGET_POSITIONS SEED   (labels with best.nnue if there is one, else handcrafted eval)
  local name="$1" target="$2" seed="$3" out="$D/$1.bin" part="$D/$1.bin.part" netarg=()
  [ -f "$out" ] && { log "$name: data already done ($(( $(stat -c %s "$out") / 100 )) positions)"; return 0; }
  [ -f "$D/best.nnue" ] && netarg=(--net "$D/best.nnue")
  local have=0; [ -f "$part" ] && have=$(( $(stat -c %s "$part") / 100 ))
  local need=$(( target - have ))
  if [ "$need" -gt 0 ]; then
    log "$name: generating $need positions (have $have) ${netarg[*]:-with the handcrafted eval}"
    "$BIN/nnue_datagen" "${netarg[@]}" --out "$part" --games 1000000000 --nodes "$NODES" \
      --workers "$WORKERS" --seed "$seed" --limit-positions "$need" 2>&1 | tail -n 3
  fi
  [ -f "$part" ] || die "$name: no data produced"
  mv "$part" "$out"
}

train() {  # train NAME EPOCHS   (uses every data file listed in $DATA)
  local name="$1" epochs="$2" out="$D/$1.nnue"
  [ -f "$out" ] && { log "$name: net already trained"; return 0; }
  log "$name: training $epochs epochs on: $DATA"
  OPENBLAS_NUM_THREADS="$TRAIN_THREADS" OMP_NUM_THREADS="$TRAIN_THREADS" \
    python3 tools/train_nnue.py $DATA --out "$out" --hidden "$HIDDEN" --epochs "$epochs" --lambda 1.0 \
    | awk 'NR<=2 || (/^epoch/ && NR%5==0) || /^best/' || true
  [ -f "$out" ] || die "$name: training produced no net"
  cp "$out" "$out.npz" "$BACKUP/" && log "$name: backed up to $BACKUP"
}

judge() {  # judge NAME   -> head-to-head vs best.nnue (or the handcrafted eval); promotes the net if it wins
  local name="$1" new="$D/$1.nnue" pgn="$D/h2h_$1" opp="uci:$ENGINE"
  [ -f "$D/$name.result" ] && { log "$name: already judged: $(cat "$D/$name.result")"; return 0; }
  [ -f "$D/best.nnue" ] && opp="uci:$ENGINE+$D/best.nnue"
  log "$name: $GAMES-game match vs ${opp#uci:}"
  local line
  line=$("$BIN/adaptive_bench" match --player "uci:$ENGINE+$new" --opp-spec "$opp" \
    --games "$GAMES" --movetime "$MOVETIME" --workers "$MATCH_WORKERS" --seed 11 --pgn "$pgn" | tail -n 1)
  echo "$name: $(echo "$line" | sed 's#uci:[^ ]*##g')" | tee -a "$D/pipeline_results.txt"
  local score; score=$(echo "$line" | grep -oP 'score \K[0-9.]+(?=%)' | head -n1)
  echo "score ${score:-?}%" > "$D/$name.result"
  if [ -n "$score" ] && awk "BEGIN{exit !($score > 51.0)}"; then
    cp "$new" "$D/best.nnue" && cp "$new" "$BACKUP/best_after_$name.nnue"
    log "$name: stronger ($score%) -> promoted to best.nnue"
  else
    log "$name: not stronger (${score:-no score}%) -> best unchanged"
  fi
}

# ---- Round 1: handcrafted-eval labels ----
datagen data "$R1_POS" 101
DATA="$D/nnue/data.bin"; train net "$EP1"
judge net

# ---- Round 2 ----
datagen data_r2 "$R2_POS" 102
DATA="$D/nnue/data.bin $D/nnue/data_r2.bin"; train net_r2 "$EP2"
judge net_r2

# ---- Round 3 ----
datagen data_r3 "$R3_POS" 103
DATA="$D/nnue/data.bin $D/nnue/data_r2.bin $D/nnue/data_r3.bin"; train net_r3 "$EP3"
judge net_r3

log "finished. Results:"
cat "$D/nnue/pipeline_results.txt" 2>/dev/null
[ -f "$D/nnue/best.nnue" ] && log "Strongest net: $D/nnue/best.nnue (backup in $BACKUP)" || log "No net beat the handcrafted eval."