#!/usr/bin/env bash
# amem-metrics-append.sh — append one JSONL metrics row per run.
#
# WHY THIS EXISTS
#   Every instrument amem has today is either a snapshot or a rotating short
#   log: `consolidate-health-baseline.env` is overwritten each night (so it can
#   see yesterday but not a trend), and `consolidation.log` keeps only KEEP=4
#   generations. Nothing answers "how has this behaved over the last N days?".
#   That question cannot be answered retroactively — the data has to be kept as
#   it is produced. This script is the one place that keeps it.
#
# WHAT IT WRITES
#   One JSON object per line to $AMEM_METRICS_LOG (default
#   ~/.local/state/amem/metrics.jsonl). Append-only, never rewritten, never
#   rotated by generation count. Each row is self-contained so a partial file
#   is still readable line by line.
#
# DESIGN RULES
#   * ABSENT IS NOT ZERO. A counter that could not be read is written as null
#     (JSON null), never as 0 — otherwise a broken reader looks like a quiet
#     night, which is the `validated=0` failure mode already recorded (C37).
#   * Every row carries `ts` (UTC ISO-8601) and `source` (which files it read)
#     so a row can be audited after the fact.
#   * It never fails the caller: a metrics append that breaks the nightly job
#     would be worse than no metrics. Errors go to stderr, exit stays 0.
set -uo pipefail

STATE_DIR="${AMEM_STATE_DIR:-$HOME/.local/state/amem}"
LOG="${AMEM_METRICS_LOG:-$STATE_DIR/metrics.jsonl}"

mkdir -p "$(dirname "$LOG")" 2>/dev/null || true

python3 - "$STATE_DIR" "$LOG" <<'PY'
import json, os, re, sys, datetime

state, log = sys.argv[1], sys.argv[2]
sources = []

def rd(name):
    p = os.path.join(state, name)
    try:
        with open(p, encoding="utf-8", errors="replace") as fh:
            sources.append(name)
            return fh.read()
    except OSError:
        return None

def num(s):
    """Absent is None, never 0. See design rule 1."""
    if s is None:
        return None
    try:
        return int(s)
    except (TypeError, ValueError):
        return None

row = {"ts": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")}

# --- no-loss gate: the last summary line --------------------------------
txt = rd("no-loss-gate-summary.log")
if txt:
    last = [l for l in txt.splitlines() if l.strip()]
    if last:
        l = last[-1]
        row["gate_ts"] = l.split()[0]
        row["gate_ok"] = "REGRESSION" not in l
        for key, pat in (("gate_rate", r"rate=([0-9.]+)"),
                         ("gate_threshold", r"threshold=([0-9.]+)"),
                         ("gate_total", r"total=(\d+)"),
                         ("gate_unreachable", r"unreachable=(\d+)")):
            m = re.search(pat, l)
            if not m:
                row[key] = None
            elif key in ("gate_rate", "gate_threshold"):
                row[key] = float(m.group(1))
            else:
                row[key] = int(m.group(1))

# --- consolidation: the last summary JSON ---------------------------------
txt = rd("consolidation.log")
if txt:
    last = [l for l in txt.splitlines() if l.strip()]
    if last:
        try:
            d = json.loads(last[-1])
            for k in ("duplicates_merged", "semantic_duplicates_merged", "memories_archived",
                      "memories_hard_deleted", "conflicts_validated", "conflicts_false_positive",
                      "llm_calls_made", "plans_held_inbox", "plans_not_auto_applicable",
                      "synthesis_merge_guarded"):
                if k in d:
                    row["cons_" + k] = d[k]
            syn = d.get("synthesis") or {}
            for k in ("written", "attempted", "declined", "call_failures",
                      "unparseable", "write_failures", "skipped_existing"):
                if k in syn:
                    row["synth_" + k] = syn[k]
        except json.JSONDecodeError:
            row["cons_parse_error"] = True

# --- consolidation-summary.log: the compact per-night line ----------------
# This is a SEPARATE, smaller file the cron writes as `k=v` pairs. It exists
# alongside consolidation.log (which holds the full JSON) and it is the one a
# human reads. Missed on the first pass of this script; both are read so the
# series does not depend on which one survives rotation.
txt = rd("consolidation-summary.log")
if txt:
    last = [l for l in txt.splitlines() if l.strip()]
    if last:
        l = last[-1]
        row["summary_ts"] = l.split()[0]
        for key, pat in (("sum_archived", r"archived=(\d+)"),
                         ("sum_hard_deleted", r"hard_deleted=(\d+)"),
                         ("sum_merged", r"merged=(\d+)"),
                         ("sum_sem_merged", r"sem_merged=(\d+)"),
                         ("sum_rescored", r"rescored=(\d+)"),
                         ("sum_typed", r"typed=(\d+)"),
                         ("sum_validated", r"validated=(\d+)"),
                         ("sum_false_pos", r"false_pos=(\d+)"),
                         ("sum_lint_issues", r"lint_issues=(\d+)")):
            m = re.search(pat, l)
            row[key] = int(m.group(1)) if m else None

# --- health watcher: the baseline env ------------------------------------
txt = rd("consolidate-health-baseline.env")
if txt:
    for line in txt.splitlines():
        if "=" in line:
            k, _, v = line.partition("=")
            row["health_" + k.strip().removeprefix("B_")] = num(v.strip())

row["sources"] = sources

try:
    with open(log, "a", encoding="utf-8") as fh:
        fh.write(json.dumps(row, sort_keys=True) + "\n")
    print(f"metrics: appended to {log}")
except OSError as e:
    print(f"metrics: FAILED to append to {log}: {e}", file=sys.stderr)
PY
exit 0
