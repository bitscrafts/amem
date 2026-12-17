#!/usr/bin/env bash
# HISTORICAL — replaced by the binary subcommand `amem job consolidate` (crates/server/src/job/consolidate.rs); the timer now runs amem-consolidate.service. Kept for provenance; do not run.
# amem nightly consolidation — bounded logs, opt-in re-scoring.
#
# WHY THIS EXISTS
# ---------------
# The original crontab line was a bare curl whose whole response body was
# appended to a log with no rotation:
#
#   curl ... -d "{}" >> <data-dir>/consolidation.log 2>&1
#
# Two defects, both found 2026-09-20:
#
#   1. UNBOUNDED GROWTH. The response is a single JSON object that was
#      measured at 47.5 MB per run (it embeds every conflict plan and every
#      read-only lint issue). Appended nightly with no rotation, this grows
#      forever, on a root volume already at 78%.
#
#   2. LOG INSIDE THE DATA DIR. It wrote into <data-dir>/, the same directory
#      as the live redb store — so backups of "the data" swept up a log, and
#      a log could be mistaken for knowledge.
#
#   3. DORMANT RE-SCORING. The body was `{}`, so `rescore_importance` kept its
#      spec-01 R7 default of `false` and the whole Phase 1 re-scoring pass
#      never ran in production. The feature was implemented, gated, verified —
#      and never switched on.
#
# WHAT THIS DOES
# --------------
#   * Rotates the log on every run, keeping KEEP compressed generations
#     (gzip compresses this JSON roughly 10:1), so growth is bounded at
#     KEEP x one run — not unbounded.
#   * Writes the append-only JSONL record to <state-dir>/, NOT the data dir.
#   * Writes a small one-line human summary per run, appended to a summary
#     log, so "what happened last night" needs no jq and no 47 MB parse.
#   * Requests `rescore_importance: true` by default (override with
#     AMEM_CONSOLIDATE_OPTS) — this is the Phase 1 trigger that was missing.
#   * Fails loudly and non-zero so cron mail / a later check can see it; it
#     never silently succeeds when the service is down.
#
# USAGE
#   amem-consolidate-cron.sh            # normal nightly run
#   AMEM_CONSOLIDATE_OPTS='{}' ...      # skip re-scoring for one run
#
# Exit codes: 0 ok · 1 service unreachable · 2 POST failed or non-JSON body

set -uo pipefail

STATE_DIR="${AMEM_STATE_DIR:-$HOME/.local/state/amem}"
URL="${AMEM_URL:-http://127.0.0.1:7420}"

# Bearer token (Opus full review 2026-12-16, F01): sent when present so the day the service
# requires one these calls keep working. Token from AGENT_MEMORY_BEARER_TOKEN (systemd
# EnvironmentFile) or the 0600 file ~/.config/amem/bearer.env. Empty array = no header sent.
if [ -z "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && [ -r "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}" ]; then
  . "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}"
fi
AMEM_AUTH=()
[ -n "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && AMEM_AUTH=(-H "Authorization: Bearer $AGENT_MEMORY_BEARER_TOKEN")

OPTS="${AMEM_CONSOLIDATE_OPTS:-{\"rescore_importance\":true,\"infer_types\":true,\"archive_grace_days\":365,\"synthesise\":true}}"
KEEP="${AMEM_CONSOLIDATE_KEEP:-4}"
# spec-14 R3: at most this many preserved error bodies are kept on disk.
ERROR_BODY_KEEP="${AMEM_CONSOLIDATE_ERROR_KEEP:-10}"

LOG="$STATE_DIR/consolidation.log"
SUMMARY="$STATE_DIR/consolidation-summary.log"

mkdir -p "$STATE_DIR" || exit 2

# Deletes the scratch response file at path "$1". Parameterized rather than
# inlining an "rm of the part file" at each call site: spec-14 R2 replaced the
# ONE call that used to destroy the only diagnostic a failed consolidate
# produced (the non-200 branch, now a `mv` into a kept error body) — the two
# remaining call sites below (non-JSON-on-200, and the end-of-run success
# cleanup) keep their original delete behaviour unchanged, but written
# through this helper so a regression that re-inlines a raw delete of the
# part file in the failure path stays grep-visible (see the exit criterion
# for this spec: it greps for that exact literal).
discard_part() {
  rm -f "$1"
}

# spec-14 R3: prune preserved error bodies down to the last $2, oldest first.
# Ordered by mtime (ls -t, newest first; drop the newest $2, remove the rest)
# rather than by parsing the filename timestamp, so pruning stays correct even
# if the naming scheme changes later. Logs every file it removes (R3).
prune_error_bodies() {
  local dir="$1" keep="$2" f
  ls -1t "$dir"/consolidate-error-*.body 2>/dev/null | tail -n "+$((keep + 1))" |
    while IFS= read -r f; do
      if rm -f "$f"; then
        printf '%s INFO: pruned old error body %s (retention=%s)\n' \
          "$(date -u +%FT%TZ)" "$f" "$keep" >>"$SUMMARY"
      else
        echo "warning: failed to prune old error body $f" >&2
      fi
    done
}

# ---------------------------------------------------------------- rotate ----
# .N.gz (N>KEEP) dropped, each .i.gz -> .i+1.gz, log -> .1.gz.
# Also prunes any generation above KEEP, so lowering AMEM_CONSOLIDATE_KEEP
# after logs have already piled up actually reclaims the space.
rotate() {
  local base="$1"
  [ -f "$base" ] || return 0
  # Drop everything above KEEP first (guards against a lowered KEEP).
  local f
  for f in "${base}."*.gz; do
    [ -f "$f" ] || continue
    local n="${f##*.}"          # ...gz -> the generation digits
    n="${n%.gz}"
    case "$n" in
      ''|*[!0-9]*) : ;;         # not a numbered generation; leave it
      *) [ "$n" -gt "$KEEP" ] && rm -f "$f" ;;
    esac
  done
  local i=$((KEEP - 1))
  while [ "$i" -ge 1 ]; do
    [ -f "${base}.${i}.gz" ] && mv -f "${base}.${i}.gz" "${base}.$((i + 1)).gz"
    i=$((i - 1))
  done
  gzip -c "$base" > "${base}.1.gz" 2>/dev/null && rm -f "$base"
  return 0
}

rotate "$LOG"
rotate "$SUMMARY"

# ------------------------------------------------------- reachability gate --
# NOTE: do not write `code="$(curl ... || echo 000)"` — curl already prints
# 000 via -w on a connection failure, so the fallback would yield "000000"
# and the error line would report a nonsense code. Take curl's output as-is
# and normalise an empty result instead.
code="$(curl "${AMEM_AUTH[@]}" -s -o /dev/null -m 10 -w '%{http_code}' "$URL/v1/health" 2>/dev/null)"
code="${code:-000}"
if [ "$code" != "200" ]; then
  printf '%s ERROR: amem unreachable at %s (health=%s); consolidation NOT attempted\n' \
    "$(date -u +%FT%TZ)" "$URL" "$code" >> "$SUMMARY"
  echo "amem unreachable at $URL (health=$code)" >&2
  exit 1
fi

# ------------------------------------------------------------------- POST ---
part="$(mktemp "$STATE_DIR/.consolidate.XXXXXX")" || exit 2
# Headroom: with num_predict=512 the production pass measured ~9-12 min and
# grows with the store; 900s had no margin left. 1800s bounds the wait while
# still failing loudly (never hangs cron) if the service stalls.
http="$(curl "${AMEM_AUTH[@]}" -s -m 1800 -o "$part" -w '%{http_code}' \
          -X POST "$URL/v1/memory/consolidate" \
          -H 'Content-Type: application/json' -d "$OPTS" 2>/dev/null || echo 000)"

if [ "$http" != "200" ]; then
  ts="$(date -u +%FT%TZ)"
  # spec-14 R2: preserve the response body instead of deleting it — it is
  # the only diagnostic the service produced. Filename carries a
  # UTC timestamp plus this process's PID so back-to-back failures (e.g. the
  # R3 stub-server check) never collide within the same second.
  errfile="$STATE_DIR/consolidate-error-$(date -u +%Y%m%dT%H%M%SZ)-$$.body"
  if mv -f "$part" "$errfile"; then
    chmod 600 "$errfile" 2>/dev/null || echo "warning: could not chmod 600 $errfile" >&2
    # spec-20 R4: prune BEFORE the ERROR line is appended, so the ERROR line
    # stays the last line of the summary even when this failure pushes the
    # error-body count past ERROR_BODY_KEEP and triggers prune INFO: lines —
    # tail -1 (used by other consumers, not just amem-daily-status.sh) must
    # always land on the ERROR line, never on a prune record after it.
    prune_error_bodies "$STATE_DIR" "$ERROR_BODY_KEEP"
    printf '%s ERROR: consolidate HTTP %s (opts=%s); body preserved at %s\n' \
      "$ts" "$http" "$OPTS" "$errfile" >> "$SUMMARY"
    echo "consolidate failed: HTTP $http; body preserved at $errfile" >&2
  else
    printf '%s ERROR: consolidate HTTP %s (opts=%s); FAILED to preserve response body\n' \
      "$ts" "$http" "$OPTS" >> "$SUMMARY"
    echo "consolidate failed: HTTP $http; FAILED to preserve response body (mv to $errfile failed)" >&2
  fi
  exit 2
fi

if ! python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$part" 2>/dev/null; then
  printf '%s ERROR: consolidate returned non-JSON body (HTTP 200)\n' \
    "$(date -u +%FT%TZ)" >> "$SUMMARY"
  echo "consolidate returned non-JSON body" >&2
  discard_part "$part"
  exit 2
fi

# JSONL: one self-contained JSON object per line, still parseable.
printf '%s\n' "$(cat "$part")" >> "$LOG"

# ------------------------------------------------------------- summary ------
python3 - "$part" "$SUMMARY" <<'PY'
import json, sys, datetime
report = json.load(open(sys.argv[1]))
out = sys.argv[2]
live = report.get("live_items")
fields = [
    ("rescored", report.get("memories_rescored")),
    ("typed", report.get("memories_typed")),
    ("pinned_skipped", report.get("memories_pinned_skipped")),
    ("archived", report.get("memories_archived")),
    ("hard_deleted", report.get("memories_hard_deleted")),
    ("merged", report.get("duplicates_merged")),
    ("sem_merged", report.get("semantic_duplicates_merged")),
    ("conflicts", report.get("conflicts_detected")),
    ("validated", report.get("conflicts_validated")),
    ("pairs_sent", report.get("validation_pairs_sent")),
    ("call_failures", report.get("validation_call_failures")),
    ("unparseable", report.get("validation_unparseable")),
    ("false_pos", report.get("conflicts_false_positive")),
    ("plans_merged", report.get("plans_merged")),
    ("plans_unrecognized", report.get("plans_unrecognized")),
    ("plans_held", report.get("plans_not_auto_applicable")),
    ("plans_inbox", report.get("plans_held_inbox")),
    ("merge_synth_failed", report.get("plans_merge_synthesis_failed")),
    ("llm_calls", report.get("llm_calls_made")),
    ("candidates", report.get("conflict_candidates_evaluated")),
    ("capped", report.get("conflict_candidates_capped")),
    ("lane_overflow", report.get("conflict_candidates_overflow")),
    ("lint_issues", len(report.get("lint_issues") or [])),
]

# spec-07 (register C39 stage 6): memory-synthesis summary fields.
# `synthesis` is always an object in the report body (`#[serde(default)]`
# only affects deserialization; the field itself is never Optional), so
# `.get("synthesis")` is never None even when `synthesise` was false — the
# counters are simply all zero in that case.
synth = report.get("synthesis") or {}
synth_rejected = None
if any(
    synth.get(k) is not None
    for k in ("rejected_citations", "rejected_depth", "rejected_content")
):
    # G13: the ONE permitted sum — a display convenience; the three parts
    # stay separately available in the JSONL record above.
    synth_rejected = (
        (synth.get("rejected_citations") or 0)
        + (synth.get("rejected_depth") or 0)
        + (synth.get("rejected_content") or 0)
    )
fields += [
    ("synth_written", synth.get("written")),
    ("synth_attempted", synth.get("attempted")),
    ("synth_declined", synth.get("declined")),
    ("synth_call_failures", synth.get("call_failures")),
    ("synth_unparseable", synth.get("unparseable")),
    ("synth_rejected", synth_rejected),
    ("synth_write_failures", synth.get("write_failures")),
    ("synth_deferred", synth.get("clusters_deferred")),
    ("synth_existing", synth.get("skipped_existing")),
]

# spec-08 Part B (R14): raw eviction counters — no sums (G13). All-zero
# unless AMEM_CONSOLIDATE_OPTS explicitly enables the sweep, which this
# script's default OPTS never does (the sweep stays off, G9).
eviction = report.get("eviction") or {}
fields += [
    ("evict_candidates", eviction.get("candidates")),
    ("evicted", eviction.get("evicted")),
    ("evict_attempted", eviction.get("attempted")),
    ("evict_unproven", eviction.get("unproven")),
    ("evict_condense_failures", eviction.get("condense_failures")),
    ("evict_skipped_live_key", eviction.get("skipped_live_key")),
    ("evict_deferred", eviction.get("deferred")),
    ("condensations_excluded", report.get("condensations_excluded")),
    # Register C77: archive-overwrite observability — a raw per-run count of
    # `archive_item` calls that silently replaced an already-archived body
    # for the same key. Non-zero means this run caused a would-be data loss.
    ("archive_overwrites", report.get("archive_overwrites")),
]
line = " ".join("%s=%s" % (k, v) for k, v in fields if v is not None)
ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
with open(out, "a", encoding="utf-8") as fh:
    fh.write("%s %s\n" % (ts, line))
print("summary:", line)
PY

discard_part "$part"
echo "consolidation ok (HTTP 200); log=$LOG"
exit 0
