#!/usr/bin/env bash
# One improvement round for the plain NNUE, with the changes suggested after round 4:
#
#   * deeper labels      (LABEL_NODES, default 25000 instead of 8000)
#   * mixed label source (MIX_HCE percent of the new positions are labelled by the handcrafted eval,
#                         the rest by best.nnue) - labelling everything with the previous net makes
#                         each round inherit its overconfidence, which is what round 4 looked like
#   * two training arms  (LAMBDA_A=1.0 and LAMBDA_B=0.9: B mixes in the game result)
#   * a proper judge     (SPRT on a large opening set instead of 400 games on 24 positions)
#
# Run from the repo root after:  cargo build --release --bin chess_uci --bin adaptive_bench --bin nnue_datagen
# Needs $D/best.nnue and the earlier data files $D/data*.bin.
#
# Nothing is ever deleted. Finished stages are skipped on rerun, an interrupted data file continues.
# A net is promoted to best.nnue only if the SPRT accepts "at least +3 Elo" (or, if the game limit is
# reached first, if its score is above 52%). The previous best is copied to $BACKUP first.
#
# Tunables: ROUND=5 NEW_POS=20000000 LABEL_NODES=25000 MIX_HCE=30 WORKERS=18 TRAIN_THREADS=8
#   MATCH_WORKERS=8 HIDDEN=256 EPOCHS=25 LAMBDA_A=1.0 LAMBDA_B=0.9 MAX_GAMES=3000 MOVETIME=100
#   D=nnue BACKUP=$HOME/nnue_backup OPENINGS=$D/openings_4000.txt
set -uo pipefail

D="${D:-nnue}"; BACKUP="${BACKUP:-$HOME/nnue_backup}"; ROUND="${ROUND:-5}"
NEW_POS="${NEW_POS:-20000000}"; LABEL_NODES="${LABEL_NODES:-25000}"; MIX_HCE="${MIX_HCE:-30}"
WORKERS="${WORKERS:-18}"; TRAIN_THREADS="${TRAIN_THREADS:-8}"; MATCH_WORKERS="${MATCH_WORKERS:-8}"
HIDDEN="${HIDDEN:-256}"; EPOCHS="${EPOCHS:-25}"; LAMBDA_A="${LAMBDA_A:-1.0}"; LAMBDA_B="${LAMBDA_B:-0.9}"
MAX_GAMES="${MAX_GAMES:-3000}"; MOVETIME="${MOVETIME:-100}"; OPENINGS="${OPENINGS:-$D/openings_4000.txt}"
BIN=./target/release; ENGINE="$BIN/chess_uci"

log() { echo "[$(date '+%F %T')] $*"; }
die() { log "ERROR: $*"; exit 1; }

[ -x "$BIN/nnue_datagen" ] && [ -x "$BIN/adaptive_bench" ] && [ -x "$ENGINE" ] || die "build first (see the header)"
[ -f tools/train_nnue.py ] || die "run this from the repo root"
[ -f "$D/best.nnue" ] || die "$D/best.nnue not found"
mkdir -p "$D" "$BACKUP" || die "cannot create $D or $BACKUP"

if [ ! -f "$OPENINGS" ]; then
  log "generating the opening set $OPENINGS (a few minutes)"
  "$BIN/adaptive_bench" gen-openings --out "$OPENINGS" --count 4000 --plies 8 --maxcp 100 --depth 6 \
    --workers "$WORKERS" --seed 11 2>&1 | tail -n 1
fi

datagen() {  # datagen NAME POSITIONS SEED [net|hce]
  local name="$1" target="$2" seed="$3" mode="$4" out="$D/$1.bin" part="$D/$1.bin.part" netarg=()
  [ -f "$out" ] && { log "$name: data already done"; return 0; }
  [ "$mode" = net ] && netarg=(--net "$D/best.nnue")
  local have=0; [ -f "$part" ] && have=$(( $(stat -c %s "$part") / 100 ))
  local need=$(( target - have ))
  if [ "$need" -gt 0 ]; then
    log "$name: generating $need positions ($mode labels, $LABEL_NODES nodes)"
    "$BIN/nnue_datagen" "${netarg[@]}" --out "$part" --games 1000000000 --nodes "$LABEL_NODES" \
      --workers "$WORKERS" --seed "$seed" --limit-positions "$need" 2>&1 | tail -n 3
  fi
  [ -f "$part" ] || die "$name: no data produced"
  mv "$part" "$out"
}

train() {  # train NAME LAMBDA
  local name="$1" lambda="$2" out="$D/$1.nnue"
  [ -f "$out" ] && { log "$name: already trained"; return 0; }
  log "$name: training $EPOCHS epochs, lambda $lambda, on: $DATA"
  OPENBLAS_NUM_THREADS="$TRAIN_THREADS" OMP_NUM_THREADS="$TRAIN_THREADS" \
    python3 tools/train_nnue.py $DATA --out "$out" --hidden "$HIDDEN" --epochs "$EPOCHS" --lambda "$lambda" \
    | awk 'NR<=2 || (/^epoch/ && NR%5==0) || /^best/' || true
  [ -f "$out" ] || die "$name: training produced no net"
  cp "$out" "$out.npz" "$BACKUP/" 2>/dev/null && log "$name: backed up to $BACKUP"
}

judge() {  # judge NAME -> SPRT vs best.nnue
  local name="$1" new="$D/$1.nnue"
  [ -f "$D/$name.result" ] && { log "$name: already judged: $(cat "$D/$name.result")"; return 0; }
  log "$name: SPRT [0,3] vs best.nnue, at most $MAX_GAMES games"
  local out; out=$("$BIN/adaptive_bench" match --player "uci:$ENGINE+$new" --opp-spec "uci:$ENGINE+$D/best.nnue" \
    --games "$MAX_GAMES" --movetime "$MOVETIME" --workers "$MATCH_WORKERS" --seed 21 \
    --openings "$OPENINGS" --sprt 0,3 --pgn "$D/h2h_$name" 2>/dev/null | tail -n 2)
  echo "$name: $(echo "$out" | sed 's#uci:[^ ]*##g')" | tee -a "$D/pipeline_results.txt"
  echo "$out" > "$D/$name.result"
  local score; score=$(echo "$out" | grep -oP 'score \K[0-9.]+(?=%)' | head -n1)
  if echo "$out" | grep -q "H1 accepted" || { echo "$out" | grep -q inconclusive && [ -n "$score" ] && awk "BEGIN{exit !($score > 52.0)}"; }; then
    cp "$D/best.nnue" "$BACKUP/best_before_$name.nnue"
    cp "$new" "$D/best.nnue" && cp "$new" "$BACKUP/best_after_$name.nnue"
    log "$name: promoted to best.nnue"
  else
    log "$name: not promoted (best.nnue unchanged)"
  fi
}

N_HCE=$(( NEW_POS * MIX_HCE / 100 )); N_NET=$(( NEW_POS - N_HCE ))
datagen "data_r${ROUND}_net" "$N_NET" $((500 + ROUND)) net
datagen "data_r${ROUND}_hce" "$N_HCE" $((600 + ROUND)) hce
DATA="$(ls $D/data*.bin | tr '\n' ' ')"
train "net_r${ROUND}a" "$LAMBDA_A"
judge "net_r${ROUND}a"
train "net_r${ROUND}b" "$LAMBDA_B"
judge "net_r${ROUND}b"
log "finished. Results:"; cat "$D/pipeline_results.txt" 2>/dev/null
