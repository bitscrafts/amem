#!/usr/bin/env python3
"""spec-26 R11/R12: print the gain/cost table for lane-h1/h2/h3 and verify
`DEFAULT_HOPS` in `crates/core/src/graph_retrieval.rs` matches the FROZEN
R12 rule applied to the three measured verdicts.

Reads:
  - /projects/_tmp/g5-arms/<arm>/verdict.json for lane-h1, lane-h2, lane-h3
    (an IDENTICAL_TO arm's verdict.json was copied from lane-h1's by
    g5-arm-verdict.py, so this script does not need to special-case it here
    -- the copied verdict already carries lane-h1's numbers).
  - /projects/_tmp/g5-arms/dump-stats.tsv for the cost columns
    (26h-arms-dump.sh writes this from entity_grade's dump-mode stats).
  - /projects/_tmp/g5-arms/q_differs_from_h1.json for the
    q_differs_from_h1 column (also written by 26h-arms-dump.sh).
  - /projects/_tmp/g5-arms/<arm>/IDENTICAL_TO, if present.

The R12 rule (frozen in the spec, reproduced here verbatim so this script IS
the rule rather than a paraphrase of it):

  Let C_h and A_h be arm lane-h{h}'s CLEAN and ALL order-averaged gains.
  1. A hop count h in {2, 3} is ELIGIBLE iff all three hold:
       C_h >= 0.50
       A_h >= 0.50
       C_h >= C_1 + 0.10
  2. If no hop count is eligible, DEFAULT_HOPS = 1.
  3. If exactly one is eligible, it becomes the default.
  4. If both are eligible, DEFAULT_HOPS = 3 only if C_3 >= C_2 + 0.10;
     otherwise it is 2.

Exits 0 iff `DEFAULT_HOPS` in graph_retrieval.rs equals what this rule
computes from the on-disk verdicts. Exits 1 on a mismatch, or 2 if a
required verdict file is missing (measurement incomplete).
"""

from __future__ import annotations

import json
import os
import re
import sys

ARMS_DIR = "/projects/_tmp/g5-arms"
GRAPH_RETRIEVAL_RS = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "..", "crates", "core", "src", "graph_retrieval.rs"
)
BAR = 0.50
MARGIN = 0.10

READER_ON_RECORD = {"clean_gain": 0.375, "all_gain": 0.350}


def load_verdict(arm: str) -> dict | None:
    path = os.path.join(ARMS_DIR, arm, "verdict.json")
    if not os.path.exists(path):
        return None
    with open(path) as f:
        return json.load(f)


def identical_to(arm: str) -> str:
    path = os.path.join(ARMS_DIR, arm, "IDENTICAL_TO")
    if os.path.exists(path):
        return open(path).read().strip()
    return "-"


def load_dump_stats() -> dict[str, dict[str, str]]:
    path = os.path.join(ARMS_DIR, "dump-stats.tsv")
    out: dict[str, dict[str, str]] = {}
    if not os.path.exists(path):
        return out
    with open(path) as f:
        header = f.readline().strip().split("\t")
        for line in f:
            fields = line.rstrip("\n").split("\t")
            row = dict(zip(header, fields))
            out[row["arm"]] = row
    return out


def load_q_differs() -> dict[str, int]:
    path = os.path.join(ARMS_DIR, "q_differs_from_h1.json")
    if not os.path.exists(path):
        return {}
    with open(path) as f:
        return json.load(f)


def wlt(block: dict) -> str:
    return f"{block['win']}/{block['loss']}/{block['tie']}"


def fmt_gain(g: float) -> str:
    return f"{g:+.3f}"


def main() -> int:
    arms = ["lane-h1", "lane-h2", "lane-h3"]
    verdicts = {arm: load_verdict(arm) for arm in arms}
    missing = [arm for arm, v in verdicts.items() if v is None]
    if missing:
        print(f"MISSING verdicts for: {', '.join(missing)} -- run g5-arm-run.sh first", file=sys.stderr)
        return 2

    dump_stats = load_dump_stats()
    q_differs = load_q_differs()

    cols = [
        "arm", "C_gain", "C_W/L/T", "A_gain", "A_W/L/T", "identical_to",
        "mean_graph_chars", "mean_candidates", "mean_candidates_capped",
        "mean_fanout_capped", "mean_hub_items_skipped", "lat_ms_mean",
        "lat_ms_p95", "q_differs_from_h1",
    ]
    print("\t".join(cols))

    print(
        "\t".join([
            "reader (on record)",
            fmt_gain(READER_ON_RECORD["clean_gain"]),
            "-", fmt_gain(READER_ON_RECORD["all_gain"]), "-", "-",
            "-", "-", "-", "-", "-", "-", "-", "-",
        ])
    )

    gains: dict[str, dict[str, float]] = {}
    for arm in arms:
        v = verdicts[arm]
        clean, allb = v["clean"], v["all"]
        gains[arm] = {"C": clean["gain"], "A": allb["gain"]}
        ds = dump_stats.get(arm, {})
        row = [
            arm,
            fmt_gain(clean["gain"]),
            wlt(clean),
            fmt_gain(allb["gain"]),
            wlt(allb),
            v.get("identical_to", identical_to(arm)),
            ds.get("mean_graph_chars", "-"),
            ds.get("mean_candidates", "-"),
            ds.get("mean_candidates_capped", "-"),
            ds.get("mean_fanout_capped", "-"),
            ds.get("mean_hub_items_skipped", "-"),
            ds.get("lat_ms_mean", "-"),
            ds.get("lat_ms_p95", "-"),
            str(q_differs.get(arm, 0)),
        ]
        print("\t".join(row))

    c1, a1 = gains["lane-h1"]["C"], gains["lane-h1"]["A"]
    c2, a2 = gains["lane-h2"]["C"], gains["lane-h2"]["A"]
    c3, a3 = gains["lane-h3"]["C"], gains["lane-h3"]["A"]

    eligible_2 = c2 >= BAR and a2 >= BAR and c2 >= c1 + MARGIN
    eligible_3 = c3 >= BAR and a3 >= BAR and c3 >= c1 + MARGIN

    if not eligible_2 and not eligible_3:
        computed_default = 1
        clause = "R12.2: no hop count eligible -> DEFAULT_HOPS = 1"
    elif eligible_2 and not eligible_3:
        computed_default = 2
        clause = "R12.3: only hops=2 eligible -> DEFAULT_HOPS = 2"
    elif eligible_3 and not eligible_2:
        computed_default = 3
        clause = "R12.3: only hops=3 eligible -> DEFAULT_HOPS = 3"
    else:
        if c3 >= c2 + MARGIN:
            computed_default = 3
            clause = "R12.4: both eligible, C_3 >= C_2 + 0.10 -> DEFAULT_HOPS = 3"
        else:
            computed_default = 2
            clause = "R12.4: both eligible, C_3 < C_2 + 0.10 -> DEFAULT_HOPS = 2"

    print()
    print(f"eligible(hops=2) = {eligible_2}  (C_2={c2:+.3f} A_2={a2:+.3f} C_1={c1:+.3f})")
    print(f"eligible(hops=3) = {eligible_3}  (C_3={c3:+.3f} A_3={a3:+.3f} C_1={c1:+.3f})")
    print(f"computed DEFAULT_HOPS = {computed_default}  ({clause})")

    src = open(GRAPH_RETRIEVAL_RS).read()
    m = re.search(r"pub const DEFAULT_HOPS: u8 = (\d+);", src)
    if not m:
        print("FATAL: could not find `pub const DEFAULT_HOPS: u8 = N;` in graph_retrieval.rs", file=sys.stderr)
        return 2
    actual_default = int(m.group(1))
    print(f"DEFAULT_HOPS in graph_retrieval.rs = {actual_default}")

    if actual_default == computed_default:
        print("VERDICT: MATCH")
        return 0
    print(f"VERDICT: MISMATCH (rule says {computed_default}, source says {actual_default})", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
