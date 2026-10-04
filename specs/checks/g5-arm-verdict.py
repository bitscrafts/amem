#!/usr/bin/env python3
"""spec-26 R10: compute ALL/CLEAN order-averaged G5 stats for one G5 arm.

Shared by specs 25, 26 and 27 — this is the ONE place the order-averaged gate
arithmetic lives for the arm harness, so every arm (`reader`, `lane-h1`,
`lane-h2`, `lane-h3`, and any future arm spec-25/27 add) agrees by
construction rather than by three independent (and driftable) reimplementations.

Two independent entry points:

`--arm <arm> [--thematic]`
    Reads `/projects/_tmp/g5-arms/<arm>/inputs.jsonl` (one QuestionMaterials-
    shaped line per question: id, question, gold_key, covered, gold_rank,
    gold, base_material, graph_material) and
    `/projects/_tmp/g5-arms/<arm>/order-readings.jsonl` (the `{id, order,
    base, graph, pos_a, pos_b}` lines `17-order-parity.py` appends), computes
    the per-question order-averaged score EXACTLY as `17-order-parity.py`
    does (average the base_first and graph_first readings per question, then
    average the per-question gains), and writes
    `/projects/_tmp/g5-arms/<arm>/verdict.json`.

    If `/projects/_tmp/g5-arms/<arm>/IDENTICAL_TO` exists (spec-26 R11: an
    arm whose graph_material is byte-identical to lane-h1's for every
    question is not separately judged), the target arm's verdict.json is
    copied instead of computing anything -- this arm was never judged, so
    there is nothing to compute from its own (nonexistent) readings.

    Exits 0 whenever the measurement is COMPLETE, whether it PASSes or FAILs
    the bar -- failing the bar is a result, not a script error. Exits 1 with
    `INCOMPLETE <n>/<N>` printed when fewer than all N questions have both
    order readings.

`--reproduce-baseline`
    Reads the ON-RECORD `/projects/_tmp/eg/g5-inputs.jsonl` and
    `/projects/_tmp/g5-rerun/order-readings.jsonl` (NOT the arm harness's own
    paths) and asserts the CLEAN/ALL numbers match the values recorded in
    spec-26's Verified Premises to 3 decimals. This is the proof that this
    script's CLEAN rule is the SAME one the on-record baseline used --
    without it, a subtly different CLEAN filter here could silently produce
    numbers that aren't comparable to the baseline at all.
"""

from __future__ import annotations

import argparse
import json
import os
import statistics
import sys

ARMS_DIR = "/projects/_tmp/g5-arms"
BAR = 0.50

BASELINE_INPUTS = "/projects/_tmp/eg/g5-inputs.jsonl"
BASELINE_READINGS = "/projects/_tmp/g5-rerun/order-readings.jsonl"


def read_jsonl(path: str) -> list[dict]:
    out = []
    with open(path) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            out.append(json.loads(line))
    return out


def read_readings(path: str) -> dict[tuple[int, str], dict]:
    out: dict[tuple[int, str], dict] = {}
    if not os.path.exists(path):
        return out
    for d in read_jsonl(path):
        out[(int(d["id"]), d["order"])] = d
    return out


def per_question_averages(readings: dict[tuple[int, str], dict]) -> dict[int, dict]:
    """Fold `{(id, order): reading}` into `{id: {"base": [.., ..], "graph": [.., ..]}}`,
    exactly as `17-order-parity.py`'s Phase 3 does."""
    per_q: dict[int, dict] = {}
    for (qid, _order), d in readings.items():
        per_q.setdefault(qid, {"base": [], "graph": []})
        per_q[qid]["base"].append(d["base"])
        per_q[qid]["graph"].append(d["graph"])
    return per_q


def fold(ids: set[int], per_q: dict[int, dict]) -> dict:
    """The `{n, base, graph, gain, win, loss, tie}` block for the question
    ids in `ids` that have BOTH order readings. Mirrors
    `17-order-parity.py:238-244` exactly."""
    complete = {qid: v for qid, v in per_q.items() if qid in ids and len(v["base"]) == 2}
    n = len(complete)
    if n == 0:
        return {"n": 0, "base": 0.0, "graph": 0.0, "gain": 0.0, "win": 0, "loss": 0, "tie": 0}
    gains = [statistics.mean(v["graph"]) - statistics.mean(v["base"]) for v in complete.values()]
    base_mean = statistics.mean([statistics.mean(v["base"]) for v in complete.values()])
    graph_mean = statistics.mean([statistics.mean(v["graph"]) for v in complete.values()])
    gain = statistics.mean(gains)
    win = sum(1 for g in gains if g > 0)
    loss = sum(1 for g in gains if g < 0)
    tie = sum(1 for g in gains if g == 0)
    return {
        "n": n,
        "base": base_mean,
        "graph": graph_mean,
        "gain": gain,
        "win": win,
        "loss": loss,
        "tie": tie,
    }


def cmd_arm(arm: str, thematic: bool) -> int:
    arm_dir = os.path.join(ARMS_DIR, arm)
    identical_to_path = os.path.join(arm_dir, "IDENTICAL_TO")
    if os.path.exists(identical_to_path):
        target = open(identical_to_path).read().strip()
        target_verdict_path = os.path.join(ARMS_DIR, target, "verdict.json")
        with open(target_verdict_path) as f:
            target_verdict = json.load(f)
        verdict = {**target_verdict, "arm": arm, "identical_to": target}
        os.makedirs(arm_dir, exist_ok=True)
        with open(os.path.join(arm_dir, "verdict.json"), "w") as f:
            json.dump(verdict, f, indent=2)
        print(json.dumps(verdict, indent=2))
        return 0

    inputs_path = os.path.join(arm_dir, "inputs.jsonl")
    readings_path = os.path.join(arm_dir, "order-readings.jsonl")
    if not os.path.exists(inputs_path):
        print(f"FATAL: inputs not found: {inputs_path}", file=sys.stderr)
        return 2

    inputs = read_jsonl(inputs_path)
    all_ids = {int(q["id"]) for q in inputs}
    clean_ids = {
        int(q["id"]) for q in inputs if q.get("covered") and q.get("gold_rank") is not None
    }

    readings = read_readings(readings_path)
    per_q = per_question_averages(readings)

    have_both = {qid for qid, v in per_q.items() if len(v["base"]) == 2}
    missing = all_ids - have_both
    if missing:
        print(f"INCOMPLETE {len(have_both & all_ids)}/{len(all_ids)}", file=sys.stderr)
        return 1

    all_stats = fold(all_ids, per_q)
    clean_stats = None if thematic else fold(clean_ids, per_q)

    verdict = {
        "arm": arm,
        "all": all_stats,
        "clean": clean_stats,
        "bar": BAR,
    }
    os.makedirs(arm_dir, exist_ok=True)
    with open(os.path.join(arm_dir, "verdict.json"), "w") as f:
        json.dump(verdict, f, indent=2)
    print(json.dumps(verdict, indent=2))
    return 0


def cmd_reproduce_baseline() -> int:
    inputs = read_jsonl(BASELINE_INPUTS)
    clean_ids = {
        int(q["id"]) for q in inputs if q.get("covered") and q.get("gold_rank") is not None
    }
    all_ids = {int(q["id"]) for q in inputs}

    readings = read_readings(BASELINE_READINGS)
    per_q = per_question_averages(readings)

    clean_stats = fold(clean_ids, per_q)
    all_stats = fold(all_ids, per_q)

    print("CLEAN:", json.dumps(clean_stats, indent=2))
    print("ALL:  ", json.dumps(all_stats, indent=2))

    def close(a: float, b: float) -> bool:
        return round(a, 3) == round(b, 3)

    ok = (
        clean_stats["n"] == 36
        and close(clean_stats["base"], 8.153)
        and close(clean_stats["graph"], 8.528)
        and close(clean_stats["gain"], 0.375)
        and (clean_stats["win"], clean_stats["loss"], clean_stats["tie"]) == (11, 3, 22)
        and all_stats["n"] == 40
        and close(all_stats["gain"], 0.350)
        and (all_stats["win"], all_stats["loss"], all_stats["tie"]) == (13, 4, 23)
    )
    if ok:
        print("REPRODUCE-BASELINE: OK")
        return 0
    print("REPRODUCE-BASELINE: MISMATCH", file=sys.stderr)
    return 1


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--arm")
    p.add_argument("--thematic", action="store_true")
    p.add_argument("--reproduce-baseline", action="store_true")
    args = p.parse_args()

    if args.reproduce_baseline:
        return cmd_reproduce_baseline()
    if args.arm:
        return cmd_arm(args.arm, args.thematic)
    print("usage: g5-arm-verdict.py --arm <arm> [--thematic] | --reproduce-baseline", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
