#!/usr/bin/env python3
"""spec-17 R1: judge the 40 G5 questions in BOTH orders, then resolve the slot bias.

WHY THIS EXISTS. The G5 verdict on record (+0.44 on the CLEAN population, bar >= +0.50) was produced by
`13-grade-via-claude.py`, which assigns a question's position ONCE, alternating by id:

    swap = (qid % 2) == 1        # graph answer sits at "A" for odd ids, "B" for even ids

Each question is therefore judged in exactly ONE order. A judge that simply prefers the second answer (a
known LLM-judge bias) adds a constant to whichever arm sits at "B" for that question -- and because the
assignment alternates, that bias does NOT cancel: it splits the population, so the arm averages are pulled
in opposite directions in a way that depends on the id parity, not on the material. The report itself
flagged the symptom: slot B won 10 of 13 decisive calls.

THE FIX. Judge every question in BOTH orders -- once with the base answer at "A", once with it at "B" --
then average the two readings per question. A per-position bias then enters both readings with opposite
sign and cancels within each question, which is the only form that removes it.

    per question:  score(base) = mean( base_at_A , base_at_B )
                   score(graph) = mean( graph_at_A , graph_at_B )
    G5 gain      = mean over questions of (score(graph) - score(base))
    gate         = +0.50 (frozen in the spec, taken from the report; NOT moved after seeing numbers)

WHAT IS REUSED vs REGENERATED. `13-grade-via-claude.py` saves only PROMPTS, never the answers it received,
so the answers cannot be re-judged from disk -- they must be regenerated. The judge PROMPTS are saved here
under grade-logs/ for every reading, so any disagreement can be read by hand.

COST. 40 questions x (2 answers + 2 judge calls) = 160 calls, vs 120 for the old instrument. The answer
calls are per-arm and reusable across orders (the same base_material yields the same answer prompt), so the
marginal cost of order-parity is 40 extra judge calls, not 160.

Append-only output, one line per (id, order) reading, so a re-run resumes and only the missing PAIRS are
requested (R3).

Nothing here calls ollama, nvidia, copilot or api.anthropic.com directly -- every model call goes through
the Claude Code CLI with no tools enabled (these are pure text tasks).
"""

from __future__ import annotations

import json
import os
import statistics
import subprocess
import sys
import time

CLAUDE_BIN = os.environ.get("CLAUDE_BIN", "/root/.local/bin/claude")
MODEL = os.environ.get("MODEL", "sonnet")
EFFORT = os.environ.get("EFFORT", "high")
INPUTS = os.environ.get("INPUTS", "/projects/_tmp/eg/g5-inputs.jsonl")
READINGS = os.environ.get("READINGS", "/projects/_tmp/g5-rerun/order-readings.jsonl")
LOG_DIR = os.environ.get("GRADE_LOG_DIR", "/projects/_tmp/g5-rerun/grade-logs")
MAX_RETRIES = int(os.environ.get("MAX_RETRIES", "1"))
CALL_TIMEOUT_S = int(os.environ.get("CALL_TIMEOUT_S", "180"))
MAX_TURNS_TEXT = os.environ.get("GRADE_MAX_TURNS", "12")
# Frozen in the spec BEFORE the run; do not edit after reading numbers.
BAR = float(os.environ.get("G5_BAR", "0.50"))

ANSWER_SYSTEM = (
    "You answer a question using ONLY the supplied material. Be specific and "
    "cite item keys when you use them. If the material does not contain the "
    "answer, say so."
)
JUDGE_SYSTEM = (
    "You are a strict evaluator. Score each answer 0-10 for correctness "
    "against the reference. Respond with ONLY JSON on a single line, nothing "
    'else: {"A": <0-10>, "B": <0-10>}'
)


def call_claude(prompt: str, log_path: str) -> str | None:
    with open(log_path, "w") as f:
        f.write(prompt)
    cmd = [
        CLAUDE_BIN, "-p", prompt,
        "--model", MODEL, "--effort", EFFORT,
        "--allowedTools", "",
        "--max-turns", MAX_TURNS_TEXT,
        "--output-format", "json",
    ]
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=CALL_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        open(log_path + ".err", "w").write("TIMEOUT")
        return None
    if proc.returncode != 0:
        open(log_path + ".err", "w").write(f"rc={proc.returncode}\nstderr={proc.stderr}")
        return None
    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError:
        open(log_path + ".err", "w").write(f"non-JSON stdout:\n{proc.stdout[:2000]}")
        return None
    result = payload.get("result")
    if not isinstance(result, str) or not result.strip():
        open(log_path + ".err", "w").write(f"empty result: {payload}")
        return None
    return result


def call_with_retries(prompt: str, log_path: str) -> str | None:
    for attempt in range(MAX_RETRIES + 1):
        p = log_path if attempt == 0 else f"{log_path}.retry{attempt}"
        r = call_claude(prompt, p)
        if r is not None:
            return r
    return None


def extract_json_object(text: str) -> dict | None:
    start = text.find("{")
    if start < 0:
        return None
    depth = 0
    for i in range(start, len(text)):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
            if depth == 0:
                try:
                    obj = json.loads(text[start : i + 1])
                except json.JSONDecodeError:
                    return None
                return obj if isinstance(obj, dict) else None
    return None


def read_readings() -> dict[tuple[int, str], dict]:
    out: dict[tuple[int, str], dict] = {}
    if not os.path.exists(READINGS):
        return out
    with open(READINGS) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                d = json.loads(line)
                out[(int(d["id"]), d["order"])] = d
            except (json.JSONDecodeError, KeyError):
                continue
    return out


def main() -> int:
    os.makedirs(LOG_DIR, exist_ok=True)
    os.makedirs(os.path.dirname(READINGS), exist_ok=True)
    if not os.path.exists(INPUTS):
        print(f"FATAL: inputs not found: {INPUTS}", file=sys.stderr)
        return 2

    questions = [json.loads(l) for l in open(INPUTS) if l.strip()]
    have = read_readings()
    print(f"inputs\t{len(questions)}")
    print(f"readings_on_disk\t{len(have)}")

    # -------- Phase 1: one answer per arm per question (reused across both orders) --------
    answers: dict[tuple[int, str], str] = {}
    missing_pairs = []
    for q in questions:
        qid = q["id"]
        for arm, key in (("base", "base_material"), ("graph", "graph_material")):
            if (qid, arm) not in answers:
                a = call_with_retries(
                    f"QUESTION: {q['question']}\n\nMATERIAL:\n{q[key]}",
                    f"{LOG_DIR}/q{qid:03d}-answer-{arm}.prompt.txt",
                )
                if a is None:
                    print(f"[{qid}] FAILED answer ({arm})")
                    continue
                answers[(qid, arm)] = a
        if (qid, "base") in answers and (qid, "graph") in answers:
            need = [o for o in ("base_first", "graph_first") if (qid, o) not in have]
            if need:
                missing_pairs.append((qid, need))

    print(f"questions_needing_judging\t{len(missing_pairs)}")

    # -------- Phase 2: judge EACH order --------
    for q in questions:
        qid = q["id"]
        if (qid, "base") not in answers or (qid, "graph") not in answers:
            continue
        a_base, a_graph = answers[(qid, "base")], answers[(qid, "graph")]
        for order in ("base_first", "graph_first"):
            if (qid, order) in have:
                continue
            # base_first: base at A, graph at B.  graph_first: the reverse.
            pos_a, pos_b = (a_base, a_graph) if order == "base_first" else (a_graph, a_base)
            judge_prompt = (
                f"{JUDGE_SYSTEM}\n\n"
                f"QUESTION: {q['question']}\n\n"
                f"REFERENCE (the source item):\n{q['gold']}\n\n"
                f"ANSWER A:\n{pos_a}\n\n"
                f"ANSWER B:\n{pos_b}"
            )
            t0 = time.time()
            jt = call_with_retries(judge_prompt, f"{LOG_DIR}/q{qid:03d}-judge-{order}.prompt.txt")
            if jt is None:
                print(f"[{qid}/{order}] FAILED judge")
                continue
            obj = extract_json_object(jt)
            if obj is None or "A" not in obj or "B" not in obj:
                print(f"[{qid}/{order}] unparseable judge: {jt[:160]!r}")
                continue
            try:
                sa, sb = float(obj["A"]), float(obj["B"])
            except (TypeError, ValueError):
                print(f"[{qid}/{order}] non-numeric: {obj}")
                continue
            # resolve to ARMS using this order's assignment
            base_s, graph_s = (sa, sb) if order == "base_first" else (sb, sa)
            line = {"id": qid, "order": order, "base": base_s, "graph": graph_s,
                    "pos_a": sa, "pos_b": sb}
            with open(READINGS, "a") as f:
                f.write(json.dumps(line) + "\n")
            have[(qid, order)] = line
            print(f"[{qid}/{order}] base={base_s:.1f} graph={graph_s:.1f} "
                  f"(posA={sa:.1f} posB={sb:.1f})  ({time.time()-t0:.0f}s)")

    # -------- Phase 3: the order-averaged verdict --------
    per_q: dict[int, dict] = {}
    for (qid, order), d in have.items():
        per_q.setdefault(qid, {"base": [], "graph": [], "posA": [], "posB": []})
        per_q[qid]["base"].append(d["base"])
        per_q[qid]["graph"].append(d["graph"])
        per_q[qid]["posA"].append(d["pos_a"])
        per_q[qid]["posB"].append(d["pos_b"])

    complete = {q: v for q, v in per_q.items() if len(v["base"]) == 2}
    print(f"\ncomplete_pairs\t{len(complete)}/{len(questions)}")
    if not complete:
        print("RUN OUTCOME: task=17-order-parity verdict=INCOMPLETE rc=1")
        return 1

    gains = [statistics.mean(v["graph"]) - statistics.mean(v["base"]) for v in complete.values()]
    base_mean = statistics.mean([statistics.mean(v["base"]) for v in complete.values()])
    graph_mean = statistics.mean([statistics.mean(v["graph"]) for v in complete.values()])
    gain = statistics.mean(gains)
    win = sum(1 for g in gains if g > 0)
    loss = sum(1 for g in gains if g < 0)
    tie = sum(1 for g in gains if g == 0)
    posA = statistics.mean([statistics.mean(v["posA"]) for v in complete.values()])
    posB = statistics.mean([statistics.mean(v["posB"]) for v in complete.values()])

    print("\n=== spec-17 G5, judged in BOTH orders (per-question averages) ===")
    print(f"population            : {len(complete)} questions")
    print(f"base  mean            : {base_mean:.3f}")
    print(f"graph mean            : {graph_mean:.3f}")
    print(f"GAIN (graph - base)   : {gain:+.3f}   vs bar >= +{BAR:.2f}")
    print(f"win/loss/tie          : {win}/{loss}/{tie}")
    print(f"slot bias check       : mean(posA)={posA:.3f}  mean(posB)={posB:.3f}  "
          f"delta={posB-posA:+.3f}  (the bias this run removes)")
    print(f"VERDICT: {'PASS' if gain >= BAR else 'FAIL'}")
    print(f"RUN OUTCOME: task=17-order-parity verdict={'OK' if gain >= BAR else 'FAIL'} rc={0 if gain >= BAR else 1}")

    with open("/projects/_tmp/g5-rerun/verdict.json", "w") as f:
        json.dump({"population": len(complete), "base": base_mean, "graph": graph_mean,
                   "gain": gain, "bar": BAR, "win": win, "loss": loss, "tie": tie,
                   "posA": posA, "posB": posB,
                   "verdict": "PASS" if gain >= BAR else "FAIL"}, f, indent=2)
    return 0 if gain >= BAR else 1


if __name__ == "__main__":
    sys.exit(main())
