#!/usr/bin/env bash
# EXPERIMENT: king-bucketed net (version 2). Run from the repo root, AFTER nnue_pipeline.sh finished.
#
# The training data written by nnue_pipeline.sh (raw positions + search scores) works for any net
# design, so this reuses all of it and only trains a different net:
#
#   Stage A: train a v2 net on every $D/data*.bin  -> match vs the current best -> promote if > 51%
#   Stage B: (optional) self-play with the current best -> new data -> retrain v2 on everything
#            -> match vs the current best -> promote if > 51%
#
# In a 378k-position test the v2 net had a better loss but LOST to the plain net (35% over 96
# games): the king buckets need much more data. This script exists to find out whether tens of
# millions of positions change that. The match decides; the plain net is never overwritten
# without a backup (best_v1.nnue is kept the first time a v2 net is promoted).
#
# Safe to stop (Ctrl+C) and rerun: finished stages are skipped, an interrupted data file is
# continued. Nothing is ever deleted; every finished net is also copied to $BACKUP.
#
# Tunables:  D=nnue BACKUP=$HOME/nnue_backup HIDDEN=256 EP_A=30 EP_B=30 EXTRA_POS=20000000
#            WORKERS=18 TRAIN_THREADS=16 MATCH_WORKERS=8 NODES=8000 GAMES=400 MOVETIME=100
#            (EXTRA_POS=0 skips stage B)
set -uo pipefail

D="${D:-nnue}"; BACKUP="${BACKUP:-$HOME/nnue_backup}"
HIDDEN="${HIDDEN:-512}"; EP_A="${EP_A:-30}"; EP_B="${EP_B:-30}"; EXTRA_POS="${EXTRA_POS:-20000000}"
WORKERS="${WORKERS:-18}"; TRAIN_THREADS="${TRAIN_THREADS:-16}"; MATCH_WORKERS="${MATCH_WORKERS:-8}"
NODES="${NODES:-8000}"; GAMES="${GAMES:-400}"; MOVETIME="${MOVETIME:-100}"
BIN=./target/release
ENGINE="$BIN/chess_uci"

log() { echo "[$(date '+%F %T')] $*"; }
die() { log "ERROR: $*"; exit 1; }

for b in chess_uci adaptive_bench nnue_datagen nnue_train; do
  [ -x "$BIN/$b" ] || die "build first: cargo build --release --bin chess_uci --bin adaptive_bench --bin nnue_datagen --bin nnue_train"
done
[ -f "$D/data.bin" ] || die "need $D/data.bin (run nnue_pipeline.sh first)"
mkdir -p "$D" "$BACKUP" || die "cannot create $D or $BACKUP"

datafiles() { ls "$D"/data*.bin 2>/dev/null | tr '\n' ' '; }

datagen() {  # datagen NAME TARGET SEED   (labels with best.nnue if there is one, else the handcrafted eval)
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

train() {  # train NAME EPOCHS   (all data files at this moment)
  local name="$1" epochs="$2" out="$D/$1.nnue"
  [ -f "$out" ] && { log "$name: net already trained"; return 0; }
  local files; files=$(datafiles)
  log "$name: training v2 net, hidden $HIDDEN, $epochs epochs on: $files"
  "$BIN/nnue_train" $files --out "$out" --hidden "$HIDDEN" --epochs "$epochs" --lambda 1.0 --threads "$TRAIN_THREADS" \
    | grep -E '^[0-9]+ positions|^epoch|^best' | awk 'NR==1 || /^best/ || NR%5==0' || true
  [ -f "$out" ] || die "$name: training produced no net"
  cp "$out" "$BACKUP/" && log "$name: backed up to $BACKUP"
}

judge() {  # judge NAME   -> head-to-head vs best.nnue (or the handcrafted eval); promotes if it wins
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
    [ -f "$D/best.nnue" ] && [ ! -f "$D/best_v1.nnue" ] && cp "$D/best.nnue" "$D/best_v1.nnue" && cp "$D/best.nnue" "$BACKUP/best_v1.nnue"
    cp "$new" "$D/best.nnue" && cp "$new" "$BACKUP/best_after_$name.nnue"
    log "$name: stronger ($score%) -> promoted to best.nnue (previous best kept as best_v1.nnue)"
  else
    log "$name: not stronger (${score:-no score}%) -> best unchanged"
  fi
}

# ---- Stage A: v2 net on the data we already have ----
train v2 "$EP_A"
judge v2

# ---- Stage B: more data from the current best, retrain ----
if [ "$EXTRA_POS" -gt 0 ]; then
  datagen data_v2 "$EXTRA_POS" 104
  train v2b "$EP_B"
  judge v2b
fi

log "finished. Results:"
cat "$D/pipeline_results.txt" 2>/dev/null
[ -f "$D/best.nnue" ] && log "Strongest net: $D/best.nnue (backup in $BACKUP)"
