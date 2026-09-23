#!/usr/bin/env bash
# Proof that `no-loss-gate.sh` can actually FAIL — the defect class this
# project keeps hitting is a gate that cannot fail (see e.g. C55: a residual
# was blamed on ranking for a while because nobody had a harness that could
# say otherwise). This script exercises the wrapper's decision logic and its
# size guard with controlled inputs and asserts the exit code at each step.
#
# It never touches a real store. `AMEM_NO_LOSS_PROBE_BIN` is pointed at tiny
# stub scripts (not the real Rust probe) so every case here runs in
# milliseconds and needs no cargo, no ONNX model, no network.
#
# Usage: deploy/no-loss-gate-selfcheck.sh
# Exit: 0 if every case behaved as expected, 1 if any case did not.

set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$HERE/no-loss-gate.sh"
[ -x "$GATE" ] || { echo "no-loss-gate.sh not found/executable at $GATE" >&2; exit 1; }

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/amem-gate-selfcheck.XXXXXX")"
cleanup() { rm -rf "$SCRATCH"; }
trap cleanup EXIT

FAILURES=0
expect() {
  local name="$1" want="$2" got="$3"
  if [ "$got" = "$want" ]; then
    echo "  ok   $name (exit=$got)"
  else
    echo "  FAIL $name (wanted exit=$want, got exit=$got)"
    FAILURES=$((FAILURES + 1))
  fi
}

# ---- fixtures shared by every case: a data dir with a correctly-sized redb,
# fulltext/ and llm-config.json so the copy step succeeds and only the
# probe/threshold logic is under test (except in the stale-size case, which
# deliberately makes the redb too small).
DATA_OK="$SCRATCH/data-ok"
mkdir -p "$DATA_OK/fulltext"
head -c 17379328 /dev/zero > "$DATA_OK/agent-memory.redb"   # exactly at MIN_REDB_SIZE
echo '{}' > "$DATA_OK/fulltext/placeholder"
echo '{"key":"x"}' > "$DATA_OK/llm-config.json"

DATA_STALE="$SCRATCH/data-stale"
mkdir -p "$DATA_STALE/fulltext"
head -c 8957952 /dev/zero > "$DATA_STALE/agent-memory.redb"  # the known STALE size, C62
echo '{}' > "$DATA_STALE/fulltext/placeholder"

# ---- stub probes: print the tab-separated fields the real binary prints,
# on the specific unreachable_rate each case wants to exercise.
PROBE_LOW="$SCRATCH/probe-low.sh"
cat > "$PROBE_LOW" <<'EOF'
#!/usr/bin/env bash
# Pretends retrieval is healthy: 5% unreachable.
printf 'total\t1177\nhit\t1100\nsibling\t18\nunreachable\t59\nskipped\t0\nunreachable_rate\t0.050000\nmean_hit_rank\t2.100\n'
exit 0
EOF
chmod +x "$PROBE_LOW"

PROBE_HIGH="$SCRATCH/probe-high.sh"
cat > "$PROBE_HIGH" <<'EOF'
#!/usr/bin/env bash
# Pretends retrieval broke: 50% unreachable — an injected "deliberately
# broken retrieve function", the scenario the brief asks this to prove.
printf 'total\t1177\nhit\t580\nsibling\t10\nunreachable\t587\nskipped\t0\nunreachable_rate\t0.500000\nmean_hit_rank\t3.900\n'
exit 0
EOF
chmod +x "$PROBE_HIGH"

PROBE_CRASH="$SCRATCH/probe-crash.sh"
cat > "$PROBE_CRASH" <<'EOF'
#!/usr/bin/env bash
echo "panicked: index out of bounds" >&2
exit 101
EOF
chmod +x "$PROBE_CRASH"

echo "== no-loss-gate.sh self-check =="

# T1: healthy store, healthy probe, default-ish threshold -> PASS (exit 0)
out=$(AMEM_DATA_DIR="$DATA_OK" AMEM_NO_LOSS_PROBE_BIN="$PROBE_LOW" \
      AMEM_GATE_THRESHOLD=0.20 AMEM_GATE_LOG="" AMEM_GATE_SUMMARY="" \
      "$GATE" 2>&1)
expect "T1 healthy probe under threshold passes" 0 $?

# T2: BROKEN retrieval (unreachable=50%) under the same threshold -> FAIL (exit 1)
out=$(AMEM_DATA_DIR="$DATA_OK" AMEM_NO_LOSS_PROBE_BIN="$PROBE_HIGH" \
      AMEM_GATE_THRESHOLD=0.20 AMEM_GATE_LOG="" AMEM_GATE_SUMMARY="" \
      "$GATE" 2>&1); st=$?
expect "T2 broken retrieval trips the gate" 1 "$st"
echo "$out" | grep -q "NO-LOSS GATE FAILED" \
  && echo "  ok   T2 prints a loud failure message" \
  || { echo "  FAIL T2 did not print a loud failure message"; FAILURES=$((FAILURES + 1)); }

# T3: healthy probe (5%), but threshold LOWERED below the observed rate -> FAIL
out=$(AMEM_DATA_DIR="$DATA_OK" AMEM_NO_LOSS_PROBE_BIN="$PROBE_LOW" \
      AMEM_GATE_THRESHOLD=0.01 AMEM_GATE_LOG="" AMEM_GATE_SUMMARY="" \
      "$GATE" 2>&1); st=$?
expect "T3 lowered threshold trips the gate on an otherwise-healthy probe" 1 "$st"

# T4: stale/undersized store copy -> refused BEFORE the probe ever runs (exit 2)
out=$(AMEM_DATA_DIR="$DATA_STALE" AMEM_NO_LOSS_PROBE_BIN="$PROBE_LOW" \
      AMEM_GATE_THRESHOLD=0.20 AMEM_GATE_LOG="" AMEM_GATE_SUMMARY="" \
      "$GATE" 2>&1); st=$?
expect "T4 undersized store is refused (register C62 guard)" 2 "$st"
echo "$out" | grep -q "C62" \
  && echo "  ok   T4 error names the size guard" \
  || { echo "  FAIL T4 error did not name the size guard"; FAILURES=$((FAILURES + 1)); }

# T5: probe binary crashes -> gate reports it distinctly (exit 3), not a false pass
out=$(AMEM_DATA_DIR="$DATA_OK" AMEM_NO_LOSS_PROBE_BIN="$PROBE_CRASH" \
      AMEM_GATE_THRESHOLD=0.20 AMEM_GATE_LOG="" AMEM_GATE_SUMMARY="" \
      "$GATE" 2>&1); st=$?
expect "T5 a crashing probe is reported, not swallowed as a pass" 3 "$st"

echo
if [ "$FAILURES" -eq 0 ]; then
  echo "ALL CASES BEHAVED AS EXPECTED — the gate can fail, and fails for the right reasons."
  exit 0
else
  echo "$FAILURES case(s) did not behave as expected."
  exit 1
fi
