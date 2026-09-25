#!/usr/bin/env python3
"""Backfill metrics.jsonl from the history that still exists on disk.

WHY: amem-metrics-append.sh starts a series going FORWARD. But there is already
usable history — the gate's own summary log (7 samples back to 2026-09-23) and
the rotated consolidation logs (KEEP=4 generations) — and it is being discarded
by rotation. A series that only starts today cannot answer "how has this
behaved over the last few days" until a few days have passed, which is the exact
question this instrumentation exists to answer. So recover what is recoverable,
and mark each row with where it came from.

HONESTY RULE: a backfilled row carries `backfill: true` and `source` naming the
file it came from. A reconstructed row must never be indistinguishable from a
live one — `live` rows are written by amem-metrics-append.sh as they happen, and
their absence of `backfill` is meaningful.

Absent is not zero: missing fields are omitted, never written as 0.

Usage:  python3 backfill-metrics.py <state_dir> <out.jsonl>
"""
import json
import os
import re
import sys
import gzip
import datetime


def gate_rows(state: str) -> list[dict]:
    """no-loss-gate-summary.log: one line per gate run, oldest first."""
    path = os.path.join(state, "no-loss-gate-summary.log")
    rows = []
    try:
        with open(path, encoding="utf-8", errors="replace") as fh:
            lines = [ln for ln in fh.read().splitlines() if ln.strip()]
    except OSError:
        return rows
    for ln in lines:
        r = {"ts": ln.split()[0], "backfill": True,
             "source": "no-loss-gate-summary.log",
             "gate_ok": "REGRESSION" not in ln}
        for key, pat in (("gate_rate", r"rate=([0-9.]+)"),
                         ("gate_threshold", r"threshold=([0-9.]+)"),
                         ("gate_total", r"total=(\d+)"),
                         ("gate_unreachable", r"unreachable=(\d+)")):
            m = re.search(pat, ln)
            if m:
                r[key] = float(m.group(1)) if "rate" in key or "threshold" in key else int(m.group(1))
        rows.append(r)
    return rows


def consolidation_rows(state: str) -> list[dict]:
    """consolidation.log + .N.gz: each file holds one JSON summary line."""
    rows = []
    names = ["consolidation.log"] + [f"consolidation.log.{i}.gz" for i in range(1, 10)]
    for name in names:
        path = os.path.join(state, name)
        if not os.path.exists(path):
            continue
        try:
            if name.endswith(".gz"):
                with gzip.open(path, "rt", encoding="utf-8", errors="replace") as fh:
                    txt = fh.read()
            else:
                with open(path, encoding="utf-8", errors="replace") as fh:
                    txt = fh.read()
        except OSError:
            continue
        for ln in [l for l in txt.splitlines() if l.strip()]:
            try:
                d = json.loads(ln)
            except json.JSONDecodeError:
                continue
            r = {"backfill": True, "source": name}
            # the summary has no timestamp of its own; use the file mtime
            try:
                mt = os.path.getmtime(path)
                r["ts"] = datetime.datetime.fromtimestamp(
                    mt, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
                r["ts_from"] = "file_mtime"
            except OSError:
                pass
            for k in ("duplicates_merged", "semantic_duplicates_merged", "memories_archived",
                      "memories_hard_deleted", "conflicts_validated", "conflicts_false_positive",
                      "llm_calls_made", "plans_held_inbox", "plans_not_auto_applicable",
                      "synthesis_merge_guarded"):
                if k in d:
                    r["cons_" + k] = d[k]
            syn = d.get("synthesis") or {}
            for k in ("written", "attempted", "declined", "call_failures", "unparseable",
                      "write_failures", "skipped_existing"):
                if k in syn:
                    r["synth_" + k] = syn[k]
            rows.append(r)
    return rows


def summary_rows(state: str) -> list[dict]:
    """consolidation-summary.log[.N.gz]: the compact per-night `k=v` line."""
    rows = []
    names = ["consolidation-summary.log"] + [f"consolidation-summary.log.{i}.gz" for i in range(1, 10)]
    for name in names:
        path = os.path.join(state, name)
        if not os.path.exists(path):
            continue
        try:
            if name.endswith(".gz"):
                with gzip.open(path, "rt", encoding="utf-8", errors="replace") as fh:
                    txt = fh.read()
            else:
                with open(path, encoding="utf-8", errors="replace") as fh:
                    txt = fh.read()
        except OSError:
            continue
        for ln in [l for l in txt.splitlines() if l.strip()]:
            r = {"backfill": True, "source": name}
            if ln[:1].isdigit() and "T" in ln.split()[0]:
                r["ts"] = ln.split()[0]
            for key, pat in (("sum_archived", r"archived=(\d+)"),
                             ("sum_hard_deleted", r"hard_deleted=(\d+)"),
                             ("sum_merged", r"merged=(\d+)"),
                             ("sum_sem_merged", r"sem_merged=(\d+)"),
                             ("sum_validated", r"validated=(\d+)"),
                             ("sum_false_pos", r"false_pos=(\d+)"),
                             ("sum_lint_issues", r"lint_issues=(\d+)")):
                m = re.search(pat, ln)
                if m:
                    r[key] = int(m.group(1))
            if len(r) > 2:
                rows.append(r)
    return rows


def main() -> int:
    state, out = sys.argv[1], sys.argv[2]
    rows = gate_rows(state) + summary_rows(state) + consolidation_rows(state)
    if not rows:
        print("nothing to backfill — no readable history in " + state, file=sys.stderr)
        return 1
    # dedupe: the same night can appear in both consolidation.log and
    # consolidation-summary.log. Prefer the summary row (it has better counters)
    # and keep the full-JSON row only when no summary exists for that timestamp.
    seen: dict[str, dict] = {}
    for r in rows:
        key = (r.get("ts") or "")[:16]
        if key in seen and r.get("source", "").startswith("consolidation.log"):
            if "sum_" in "".join(seen[key].keys()):
                continue
        seen[key] = {**seen.get(key, {}), **r}
    rows = list(seen.values())
    rows.sort(key=lambda r: r.get("ts") or "")
    with open(out, "w", encoding="utf-8") as fh:
        for r in rows:
            fh.write(json.dumps(r, sort_keys=True) + "\n")
    gates = sum(1 for r in rows if "gate_rate" in r)
    summs = sum(1 for r in rows if any(k.startswith("sum_") for k in r))
    cons = sum(1 for r in rows if r.get("source", "").startswith("consolidation.log"))
    print(f"backfilled {len(rows)} rows into {out}")
    print(f"  gate rows: {gates}   summary rows: {summs}   full-JSON rows: {cons}")
    if rows:
        print(f"  oldest ts: {rows[0].get('ts')}")
        print(f"  newest ts: {rows[-1].get('ts')}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
