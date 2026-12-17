#!/usr/bin/env bash
# HISTORICAL — replaced by the binary subcommand `amem job no-loss-gate`; the timer runs amem-no-loss-gate.service. Kept for provenance; do not run.
# amem CI no-loss gate — turns docs/ops/KNOWLEDGE-PRESERVATION.md's promise
# ("knowledge is not lost, ever") from something OBSERVED by hand into
# something ENFORCED nightly.
#
# WHY THIS EXISTS
# ---------------
# `crates/core/src/eval.rs`'s `no_loss_probe` has existed for a while but was
# only ever run by a human, ad hoc, against a manually-made store copy. So a
# change that made retrieval quietly WORSE — exactly the C55 colon-parser bug
# (a single `:` in a query killed the WHOLE query, not one clause; measured
# unreachable jumped 41.79% before the fix, register C55) — could ship and sit
# undetected until someone happened to re-run the probe by hand. This script
# is the harness wired to a threshold, run unattended, every night.
#
# WHAT THIS DOES NOT PROVE
# ------------------------
# `no_loss_probe` measures REACHABILITY: whether an item can be found at all
# by a query built from its OWN vocabulary. It says nothing about ranking
# quality, relevance, or whether the item that comes back is actually useful.
# A rising unreachable rate is real evidence of loss; a flat one is not proof
# retrieval is good, only that it has not regressed on this one axis.
#
# THE COPY, NEVER THE LIVE STORE
# -------------------------------
# redb is single-writer. This script copies `agent-memory.redb`, `fulltext/`
# and `llm-config.json` (fulltext MUST travel with the redb — copying the
# .redb alone gives an empty keyword index and produced an invalid 15.3%
# unreachable reading earlier in this project) into a scratch dir it created
# itself this run, measures the COPY, and deletes the scratch dir on exit.
# It never opens `$DATA_DIR` for writing and never touches the live service.
#
# THE SIZE GUARD (register C62)
# ------------------------------
# The authoritative store must be >= 17,379,328 bytes. A STALE pre-doubling
# copy of the store (8,957,952 bytes), left over from the retired container
# deployment path, has been mistaken for the live one before. This script
# refuses to measure anything smaller than the threshold rather than silently
# reporting a number from the wrong store.
#
# THE PROBE BINARY
# -----------------
# `$PROBE_BIN` is the release build of
# `crates/core/examples/no_loss_gate.rs`, built with the `fastembed-onnx`
# feature so its query embeddings land in the same vector space as the
# persisted item vectors (a `MockEmbedder` here would make the vector lane of
# `retrieve_semantic` contribute noise, not signal — see the register's C63
# note that the harness "effectively never exercises the vector lane" when
# run with a mock model). host has no Rust toolchain (`~/.cargo` exists but is
# empty — see docs/ops/host-native-migration-caveats.md), so this binary is
# built on the same box that builds `amem` itself and shipped over, exactly
# like `deploy/deploy-amem.sh` ships `amem`:
#
#   cargo build --release -p agent-memory-core --features fastembed-onnx \
#     --example no_loss_gate
#   scp target/release/examples/no_loss_gate \
#     mvcorrea@<host>:~/.local/bin/amem-no-loss-probe
#
# This script does not perform that build/ship step itself — see the deploy
# note above; it only invokes whatever is already installed at $PROBE_BIN.
#
# THE THRESHOLD
# --------------
# Default 0.20 (20% unreachable). Rationale — see the header comment further
# down by AMEM_GATE_THRESHOLD's default for the full derivation; in short: the
# most recent real measurement in this repo (HANDOFF.md, post-C55-fix,
# 2026-09-23) is 16.68% unreachable, measured over raw BM25 alone (no vector
# lane, no RRF). This gate's own probe uses the FULL hybrid path
# (BM25 + vector + RRF via `retrieve_semantic`), which can only add a
# retrieval path on top of raw BM25, so 16.68% is a conservative (pessimistic)
# reference point for what this gate should normally see. +3 standard errors
# of a binomial proportion at n=1177 (~3.3pp) covers ordinary night-to-night
# sampling noise; rounding up to 20% adds headroom for the fact this exact
# code path (hybrid + real embedder) has not itself been baselined from a live
# run yet. Treat the FIRST real cron run's number as the actual calibration
# point and tighten AMEM_GATE_THRESHOLD once it is known — see "RECALIBRATING"
# below.
#
# WHAT WOULD MAKE THIS FIRE SPURIOUSLY
# --------------------------------------
# A handful of newly-written items whose distinctive terms happen to be
# unlucky (e.g. several new compound identifiers landing the same night) can
# move the rate by a point or two — that is within the statistical margin
# built into the default threshold. A LARGE batch import landing in one night,
# or the corpus shrinking sharply (small n inflates the variance of the
# proportion), are the realistic false-positive risks; both are visible in the
# printed `total` field and should be checked before assuming a real
# regression.
#
# RECALIBRATING
# --------------
# Run this script by hand once against a fresh copy, read the printed
# `unreachable_rate`, and set AMEM_GATE_THRESHOLD to that number plus a few
# points of margin — do not leave the placeholder default in place
# indefinitely once a real measurement exists.
#
# USAGE
#   no-loss-gate.sh                  # normal run (used by cron)
#   AMEM_GATE_THRESHOLD=0.15 no-loss-gate.sh
#
# Exit codes:
#   0  ok — unreachable_rate at or below threshold
#   1  REGRESSION — unreachable_rate exceeded threshold
#   2  could not safely measure (missing/too-small store copy, copy failed)
#   3  probe binary missing, crashed, or produced unparsable output

set -uo pipefail

DATA_DIR="${AMEM_DATA_DIR:-$HOME/.local/share/amem/data/rest}"
STATE_DIR="${AMEM_STATE_DIR:-$HOME/.local/state/amem}"
PROBE_BIN="${AMEM_NO_LOSS_PROBE_BIN:-$HOME/.local/bin/amem-no-loss-probe}"

# register C62: the doubled-store size. 8,957,952 is the STALE pre-doubling
# copy from the retired container path; anything below the real size is
# refused rather than silently measured.
MIN_REDB_SIZE="${AMEM_GATE_MIN_REDB_SIZE:-17379328}"

# See "THE THRESHOLD" above for the full derivation.
#
# CALIBRATED 2026-09-23 from the FIRST real run against a live store copy:
#   unreachable_rate = 0.129771 (total=1179 hit=947 sibling=79 unreachable=153)
# via the FULL hybrid path with the real FastEmbed embedder — lower than the
# 16.68% raw-BM25 figure quoted above, as expected, since RRF adds a lane.
# Set to calibrated + ~4pp, which still leaves room for the ~3.3pp binomial
# sampling noise at n≈1179 while firing 3pp sooner than the placeholder 0.20.
# Re-derive if the corpus size changes materially.
THRESHOLD="${AMEM_GATE_THRESHOLD:-0.17}"

K="${AMEM_GATE_K:-10}"
TERMS_PER_QUERY="${AMEM_GATE_TERMS:-2}"

LOG_FILE="${AMEM_GATE_LOG-$STATE_DIR/no-loss-gate.log}"
SUMMARY="${AMEM_GATE_SUMMARY-$STATE_DIR/no-loss-gate-summary.log}"

log() {
  local msg="$*"
  if [ -n "$LOG_FILE" ]; then
    mkdir -p "$(dirname "$LOG_FILE")" 2>/dev/null
    printf '%s %s\n' "$(date -u +%FT%TZ)" "$msg" >> "$LOG_FILE" 2>/dev/null
  fi
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$msg" >&2
}
summarize() {
  if [ -n "$SUMMARY" ]; then
    mkdir -p "$(dirname "$SUMMARY")" 2>/dev/null
    printf '%s %s\n' "$(date -u +%FT%TZ)" "$*" >> "$SUMMARY" 2>/dev/null
  fi
}
die() { log "ERROR: $*"; exit "${2:-2}"; }

# ------------------------------------------------------------ size guard -----
REDB="$DATA_DIR/agent-memory.redb"
[ -f "$REDB" ] || die "store not found: $REDB" 2
SIZE="$(stat -c %s "$REDB" 2>/dev/null || stat -f %z "$REDB" 2>/dev/null)"
[ -n "$SIZE" ] || die "could not stat $REDB" 2
if [ "$SIZE" -lt "$MIN_REDB_SIZE" ]; then
  die "REGRESSION GUARD: $REDB is $SIZE bytes, below the minimum $MIN_REDB_SIZE (register C62) — this looks like a STALE/wrong store, refusing to measure it" 2
fi

[ -x "$PROBE_BIN" ] || die "probe binary not found/executable: $PROBE_BIN (set AMEM_NO_LOSS_PROBE_BIN, or build+ship crates/core/examples/no_loss_gate.rs — see this script's header)" 3

# --------------------------------------------------------------- scratch -----
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/amem-no-loss-gate.XXXXXX")" || die "mktemp failed" 2
cleanup() { rm -rf "$SCRATCH"; }
trap cleanup EXIT

cp -a "$REDB" "$SCRATCH/" || die "copy of store failed" 2
if [ -d "$DATA_DIR/fulltext" ]; then
  cp -a "$DATA_DIR/fulltext" "$SCRATCH/" || die "copy of fulltext failed" 2
else
  die "fulltext/ missing from $DATA_DIR — copying the .redb alone gives an empty keyword index and an invalid reading (this happened once already in this project)" 2
fi
if [ -f "$DATA_DIR/llm-config.json" ]; then
  cp -a "$DATA_DIR/llm-config.json" "$SCRATCH/" || die "copy of llm-config failed" 2
fi

# ----------------------------------------------------------------- probe -----
OUT="$SCRATCH/.probe-out"
ERR="$SCRATCH/.probe-err"
"$PROBE_BIN" "$SCRATCH" "$K" "$TERMS_PER_QUERY" > "$OUT" 2> "$ERR"
PROBE_STATUS=$?
if [ "$PROBE_STATUS" -ne 0 ]; then
  log "ERROR: probe exited $PROBE_STATUS"
  sed -n '1,20p' "$ERR" >&2
  summarize "ERROR probe_exit=$PROBE_STATUS"
  exit 3
fi

RATE="$(awk -F'\t' '$1=="unreachable_rate"{print $2}' "$OUT")"
TOTAL="$(awk -F'\t' '$1=="total"{print $2}' "$OUT")"
HIT="$(awk -F'\t' '$1=="hit"{print $2}' "$OUT")"
SIBLING="$(awk -F'\t' '$1=="sibling"{print $2}' "$OUT")"
UNREACHABLE="$(awk -F'\t' '$1=="unreachable"{print $2}' "$OUT")"
SKIPPED="$(awk -F'\t' '$1=="skipped"{print $2}' "$OUT")"

case "$RATE" in
  ''|*[!0-9.]*) die "probe produced no parsable unreachable_rate; raw output follows: $(cat "$OUT")" 3 ;;
esac

# ------------------------------------------------------------- decision ------
REGRESSED="$(awk -v r="$RATE" -v t="$THRESHOLD" 'BEGIN{print (r>t)?1:0}')"

if [ "$REGRESSED" = "1" ]; then
  log "REGRESSION: unreachable_rate=$RATE > threshold=$THRESHOLD (total=$TOTAL hit=$HIT sibling=$SIBLING unreachable=$UNREACHABLE skipped=$SKIPPED)"
  summarize "REGRESSION rate=$RATE threshold=$THRESHOLD total=$TOTAL unreachable=$UNREACHABLE"
  echo "!! NO-LOSS GATE FAILED: unreachable_rate=$RATE exceeds threshold=$THRESHOLD !!" >&2
  echo "   total=$TOTAL hit=$HIT sibling=$SIBLING unreachable=$UNREACHABLE skipped=$SKIPPED" >&2
  echo "   full probe stderr (unreachable item detail) follows:" >&2
  cat "$ERR" >&2
  exit 1
fi

log "ok: unreachable_rate=$RATE <= threshold=$THRESHOLD (total=$TOTAL hit=$HIT sibling=$SIBLING unreachable=$UNREACHABLE skipped=$SKIPPED)"
summarize "ok rate=$RATE threshold=$THRESHOLD total=$TOTAL unreachable=$UNREACHABLE"
echo "no-loss gate PASSED: unreachable_rate=$RATE <= threshold=$THRESHOLD"
echo "  total=$TOTAL hit=$HIT sibling=$SIBLING unreachable=$UNREACHABLE skipped=$SKIPPED"
exit 0
