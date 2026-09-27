#!/usr/bin/env python3
"""spec-13 R5 helper: the per-question judge loop for `13-grade-via-claude.sh`.

For each question in the dumped inputs (`entity_grade --dump-inputs`), makes
THREE separate, independent Claude Code CLI calls:
  1. answer the question from `base_material` ONLY
  2. answer the question from `graph_material` ONLY
  3. a FRESH call: score both answers 0-10 against the gold, presented as
     "ANSWER A" / "ANSWER B" in an order THIS SCRIPT chooses (alternating by
     id) and records as `swap` -- the judge call never sees which arm
     produced which answer, and the two arms' materials are never both in
     the same call (T5.1).

Writes `{"id","base","graph","swap"}` lines to `scores.jsonl`, append-only,
so a re-run resumes from whatever ids are already scored. `base`/`graph`
here are POSITIONAL: `base` is whatever the judge scored as "ANSWER A",
`graph` is whatever it scored as "ANSWER B" -- literally, regardless of
which arm was actually there. `swap` (true when the graph arm's answer was
placed at position "A") is what `entity_grade --ingest-scores`
(`agent_memory_core::grade_gate`) uses to resolve these into the real
per-arm scores. This keeps the swap RESOLUTION in the one tested Rust place;
this script only has to remember, and record, which position it used.

Every model call goes through the Claude Code CLI (`claude -p --model
sonnet`) with no tools enabled -- these are pure text tasks. Nothing here
calls ollama, nvidia, copilot, or api.anthropic.com directly.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time

CLAUDE_BIN = os.environ.get("CLAUDE_BIN", "/root/.local/bin/claude")
MODEL = os.environ.get("MODEL", "sonnet")
EFFORT = os.environ.get("EFFORT", "high")
INPUTS = os.environ.get("INPUTS", "/projects/_tmp/eg/g5-inputs.jsonl")
SCORES = os.environ.get("SCORES", "/projects/_tmp/eg/scores.jsonl")
LOG_DIR = os.environ.get("GRADE_LOG_DIR", "/projects/_tmp/eg/grade-logs")
MAX_RETRIES = int(os.environ.get("MAX_RETRIES", "1"))
CALL_TIMEOUT_S = int(os.environ.get("CALL_TIMEOUT_S", "180"))
# AMENDED 2026-09-27 (orchestrator, after RUNNING it): the cap was a literal 3, and the first full
# run lost three questions to `error_max_turns` ("Reached maximum number of turns (3)") — q13, q22
# and q29 — even though these are pure text tasks with no tools enabled. A tight cap turns a model
# that simply wants to keep thinking into a FAILED question, which silently shrinks the judged
# population. Raised and made settable; the retry/resume path is unchanged.
MAX_TURNS_TEXT = os.environ.get("GRADE_MAX_TURNS", "12")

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
    """One `claude -p` call. Returns the result text, or None on failure.
    No tools are enabled -- every call here is a pure text task."""
    with open(log_path, "w") as f:
        f.write(prompt)
    cmd = [
        CLAUDE_BIN,
        "-p",
        prompt,
        "--model",
        MODEL,
        "--effort",
        EFFORT,
        "--allowedTools",
        "",
        "--max-turns",
        MAX_TURNS_TEXT,
        "--output-format",
        "json",
    ]
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=CALL_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        with open(log_path + ".err", "w") as f:
            f.write("TIMEOUT")
        return None
    if proc.returncode != 0:
        with open(log_path + ".err", "w") as f:
            f.write(f"rc={proc.returncode}\nstdout={proc.stdout}\nstderr={proc.stderr}")
        return None
    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError:
        with open(log_path + ".err", "w") as f:
            f.write(f"non-JSON stdout:\n{proc.stdout}\n{proc.stderr}")
        return None
    result = payload.get("result")
    if not isinstance(result, str) or not result.strip():
        with open(log_path + ".err", "w") as f:
            f.write(f"empty result field: {payload}")
        return None
    return result


def call_with_retries(prompt: str, log_path: str) -> str | None:
    for attempt in range(MAX_RETRIES + 1):
        p = log_path if attempt == 0 else f"{log_path}.retry{attempt}"
        result = call_claude(prompt, p)
        if result is not None:
            return result
    return None


def extract_json_object(text: str) -> dict | None:
    """Lenient extraction: the model is asked for bare JSON, but may wrap it
    in prose or a code fence. Finds the first balanced {...}."""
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
                candidate = text[start : i + 1]
                try:
                    obj = json.loads(candidate)
                except json.JSONDecodeError:
                    return None
                return obj if isinstance(obj, dict) else None
    return None


def already_scored_ids() -> set[int]:
    ids: set[int] = set()
    if not os.path.exists(SCORES):
        return ids
    with open(SCORES) as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                ids.add(json.loads(line)["id"])
            except (json.JSONDecodeError, KeyError):
                continue
    return ids


def main() -> int:
    os.makedirs(LOG_DIR, exist_ok=True)
    if not os.path.exists(INPUTS):
        print(f"FATAL: inputs not found: {INPUTS}", file=sys.stderr)
        return 2

    questions = []
    with open(INPUTS) as f:
        for line in f:
            line = line.strip()
            if line:
                questions.append(json.loads(line))
    print(f"inputs\t{len(questions)}")

    done = already_scored_ids()
    print(f"already_scored\t{len(done)}")

    newly_scored = 0
    failed_ids: list[int] = []

    for q in questions:
        qid = q["id"]
        if qid in done:
            continue

        swap = (qid % 2) == 1  # the driver's own choice, alternating per id

        t0 = time.time()
        a_base = call_with_retries(
            f"QUESTION: {q['question']}\n\nMATERIAL:\n{q['base_material']}",
            f"{LOG_DIR}/q{qid:03d}-answer-base.prompt.txt",
        )
        a_graph = call_with_retries(
            f"QUESTION: {q['question']}\n\nMATERIAL:\n{q['graph_material']}",
            f"{LOG_DIR}/q{qid:03d}-answer-graph.prompt.txt",
        )
        if a_base is None or a_graph is None:
            print(f"[{qid}] FAILED to get both answers ({time.time()-t0:.0f}s); skipping")
            failed_ids.append(qid)
            continue

        # Position assignment: when swap, the GRAPH answer occupies "A".
        pos_a = a_graph if swap else a_base
        pos_b = a_base if swap else a_graph

        judge_prompt = (
            f"{JUDGE_SYSTEM}\n\n"
            f"QUESTION: {q['question']}\n\n"
            f"REFERENCE (the source item):\n{q['gold']}\n\n"
            f"ANSWER A:\n{pos_a}\n\n"
            f"ANSWER B:\n{pos_b}"
        )
        judge_text = call_with_retries(judge_prompt, f"{LOG_DIR}/q{qid:03d}-judge.prompt.txt")
        if judge_text is None:
            print(f"[{qid}] FAILED to get a judge response ({time.time()-t0:.0f}s); skipping")
            failed_ids.append(qid)
            continue

        obj = extract_json_object(judge_text)
        if obj is None or "A" not in obj or "B" not in obj:
            print(f"[{qid}] judge returned no parseable {{A,B}}: {judge_text[:200]!r}")
            failed_ids.append(qid)
            continue

        try:
            score_a = float(obj["A"])
            score_b = float(obj["B"])
        except (TypeError, ValueError):
            print(f"[{qid}] judge scores not numeric: {obj}")
            failed_ids.append(qid)
            continue

        line = {"id": qid, "base": score_a, "graph": score_b, "swap": swap}
        with open(SCORES, "a") as f:
            f.write(json.dumps(line) + "\n")
        newly_scored += 1
        print(
            f"[{qid}] base(A)={score_a:.1f} graph(B)={score_b:.1f}"
            f"{' (order swapped)' if swap else ''}  ({time.time()-t0:.0f}s)"
        )

    total_scored = len(already_scored_ids())
    print(f"newly_scored\t{newly_scored}")
    print(f"failed\t{len(failed_ids)}")
    for fid in failed_ids:
        print(f"  failed_id\t{fid}")
    print(f"total_scored\t{total_scored}/{len(questions)}")

    if total_scored < len(questions):
        print("RUN OUTCOME: task=13-grade-via-claude(judging) verdict=INCOMPLETE rc=1")
        return 1
    print("RUN OUTCOME: task=13-grade-via-claude(judging) verdict=OK rc=0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
