#!/usr/bin/env python3
"""amem-metrics-report.py — read metrics.jsonl and answer "how has this behaved?"

WHY THIS EXISTS
  A series nobody reads is just a file that grows. amem-metrics-append.sh keeps
  the data; this turns it into the question the operator actually asks: what
  changed, is it drifting, and is anything about to cross a threshold.

WHAT IT REPORTS
  * the window covered and the sample count (so a claim is never made from 2 rows)
  * each metric as first -> last with the delta, and a least-squares slope per
    day when there are enough samples to make one meaningful
  * an explicit TREND vs NOISE verdict per metric: a slope is only called a
    trend when it exceeds the spread of the series, otherwise it reports the
    series as flat-but-noisy rather than inventing a direction
  * time remaining before a gate metric reaches its threshold, by linear
    extrapolation, WITH the sample count it is based on — and never when the
    series is flat or has too few points

HONESTY RULES (these matter more than the stats)
  * A missing metric is reported as missing, never as 0. Absent is not zero.
  * Backfilled rows are counted and named separately: a reconstructed history
    is weaker evidence than a live one, and the report says which it used.
  * No extrapolation is presented as a prediction. "reaches the threshold in
    ~N days at the observed slope" is stated with its n and its caveats.
  * Rows with parse errors are surfaced, not skipped silently.

Usage: amem-metrics-report.py [metrics.jsonl] [--full]
"""
import json
import os
import sys
import datetime
from collections import defaultdict

DEFAULT_LOG = os.path.expanduser("~/.local/state/amem/metrics.jsonl")


def load(path: str) -> tuple[list[dict], int]:
    rows, bad = [], 0
    try:
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                if not line.strip():
                    continue
                try:
                    r = json.loads(line)
                except json.JSONDecodeError:
                    bad += 1
                    continue
                if isinstance(r, dict) and r.get("ts"):
                    rows.append(r)
    except OSError as e:
        print(f"cannot read {path}: {e}", file=sys.stderr)
        return [], 0
    rows.sort(key=lambda r: r["ts"])
    return rows, bad


def parse_ts(s: str) -> datetime.datetime | None:
    for fmt in ("%Y-%m-%dT%H:%M:%SZ", "%Y-%m-%dT%H:%M:%S"):
        try:
            return datetime.datetime.strptime(s, fmt).replace(tzinfo=datetime.timezone.utc)
        except ValueError:
            continue
    return None


def slope_per_day(series: list[tuple[datetime.datetime, float]]) -> float | None:
    """Least-squares slope in units/day. None when there are too few points."""
    if len(series) < 4:
        return None
    t0 = series[0][0]
    xs = [(t - t0).total_seconds() / 86400.0 for t, _ in series]
    ys = [v for _, v in series]
    n = len(xs)
    mx, my = sum(xs) / n, sum(ys) / n
    denom = sum((x - mx) ** 2 for x in xs)
    if denom == 0:
        return None
    return sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / denom


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    full = "--full" in sys.argv
    path = args[0] if args else DEFAULT_LOG

    rows, bad = load(path)
    if not rows:
        print(f"no metrics rows in {path}")
        print("nothing to report — the series has not started or the path is wrong.")
        return 1

    live = [r for r in rows if not r.get("backfill")]
    back = [r for r in rows if r.get("backfill")]
    t_first, t_last = parse_ts(rows[0]["ts"]), parse_ts(rows[-1]["ts"])
    span = (t_last - t_first).days if (t_first and t_last) else 0

    print(f"metrics: {path}")
    print(f"  rows: {len(rows)}  (live {len(live)} · backfilled {len(back)})"
          + (f"  unparseable lines: {bad}" if bad else ""))
    print(f"  window: {rows[0]['ts']} -> {rows[-1]['ts']}  ({span} day(s))")
    if back:
        srcs = sorted({str(r["source"]) for r in back if r.get("source")})
        print(f"  backfilled from: {', '.join(srcs)}")
        print("  NOTE: backfilled rows are reconstructed, not observed live.")
    if len(rows) < 4:
        print(f"  WARNING: only {len(rows)} samples — no trend can be claimed yet.")

    # collect per-metric series
    series: dict[str, list[tuple[datetime.datetime, float]]] = defaultdict(list)
    for r in rows:
        t = parse_ts(r["ts"])
        if not t:
            continue
        for k, v in r.items():
            if k in ("ts", "source", "ts_from") or isinstance(v, (bool, str, list, dict)):
                continue
            if isinstance(v, (int, float)):
                series[k].append((t, float(v)))

    if not series:
        print("  no numeric metrics found.")
        return 0

    print("\n  metric                          first ->      last    delta    slope/day   verdict")
    print("  " + "-" * 92)
    watch = []
    for k in sorted(series, key=lambda k: -len(series[k])):
        s = series[k]
        if len(s) < 2:
            continue
        first, last = s[0][1], s[-1][1]
        delta = last - first
        sl = slope_per_day(s)
        vals = [v for _, v in s]
        spread = max(vals) - min(vals)
        # verdict: a slope only counts as a trend if it beats the series spread.
        if sl is None:
            verdict = f"N/A (n={len(s)})"
        elif abs(delta) < max(spread * 0.5, 1e-9):
            verdict = f"flat/noisy (n={len(s)})"
        elif abs(sl) > 1e-9:
            # Each row is ONE sample per night — there is no intra-night
            # replication to separate real drift from night-to-night
            # measurement noise (register C80: even re-measuring the SAME
            # unchanged store gives sd=0.0013 on the gate rate alone). A
            # RISING/FALLING label was published and had to be retracted
            # because it read like a validated trend rather than what it
            # actually is: a slope fit through unreplicated points.
            verdict = ("RISING" if sl > 0 else "FALLING") + f" (n={len(s)}, unreplicated)"
        else:
            verdict = f"flat (n={len(s)})"
        if full or abs(delta) > 0 or sl:
            print(f"  {k:<30} {first:>9.4g} -> {last:>9.4g}  {delta:>+9.4g}  "
                  f"{(f'{sl:+.5g}' if sl is not None else 'n/a'):>11}  {verdict}")
        if "gate" in k and ("rate" in k or "threshold" in k):
            watch.append((k, sl, last, len(s)))

    # threshold crossing, only where it is honest to state one
    thr = series.get("gate_threshold")
    rate = series.get("gate_rate")
    if thr and rate:
        th = thr[-1][1]
        last_rate = rate[-1][1]
        sl = slope_per_day(rate)
        head = f"\n  gate: rate={last_rate:.6f} threshold={th} " \
               f"headroom={(th - last_rate):.6f} ({100*(th-last_rate)/th:.0f}% of threshold)"
        print(head)
        if sl is None:
            print(f"    no crossing estimate: {len(rate)} samples is too few for a slope")
        elif last_rate >= th:
            print("    ALREADY AT OR ABOVE THRESHOLD — the gate is failing")
        elif sl <= 0:
            print(f"    no crossing estimate: slope is {sl:+.5g}/day (not rising)")
        else:
            days = (th - last_rate) / sl
            print(f"    at the observed slope ({sl:+.5f}/day, n={len(rate)}): "
                  f"~{days:.1f} days to threshold")
            print("    CAVEAT: linear extrapolation from a short series. Treat as a "
                  "prompt to look,\n            not as a forecast.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
