#!/usr/bin/env python3
"""spec-27 R10: print the relation-arm comparison table and verify
`DEFAULT_RELATION_TARGETS` in `crates/core/src/graph_retrieval.rs` matches the
FROZEN rule applied to the measured verdicts.

Reads:
  - /projects/_tmp/g5-arms/lane-h{DEFAULT_HOPS}/verdict.json (spec-26)
  - /projects/_tmp/g5-arms/lane-rel/verdict.json (written by
    `g5-arm-verdict.py --arm lane-rel`)
  - /projects/_tmp/g5-arms/dump-stats.tsv for the cost columns
    (`27r-arm-dump.sh` appends the lane-rel row)
  - /projects/_tmp/relation-share/replay.tsv, the per-query TSV that
    `27r-relation-share.py --replay` writes (its pass/fail is computed by
    that script's own `replay_summary`, so the clause applies the same rule)

The frozen R10 rule, reproduced so this script IS the rule:

  Let C_rel/A_rel be lane-rel's CLEAN/ALL order-averaged gains and C_lane the
  CLEAN gain of lane-h{DEFAULT_HOPS}.
  DEFAULT_RELATION_TARGETS = true iff ALL FOUR hold:
    C_rel >= 0.50
    A_rel >= 0.50
    C_rel >= C_lane - 0.10   (the low-level half is not degraded beyond noise)
    27r-relation-share.py --replay exits 0
  Otherwise false.

Exits 0 iff `DEFAULT_RELATION_TARGETS` equals the rule's outcome; 1 on a
mismatch; 2 if a required artefact is missing (measurement incomplete).
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import sys

ARMS_DIR = "/projects/_tmp/g5-arms"
HERE = os.path.dirname(os.path.abspath(__file__))
GRAPH_RETRIEVAL_RS = os.path.join(HERE, "..", "..", "crates", "core", "src", "graph_retrieval.rs")
BAR = 0.50
MARGIN = 0.10

READER_ON_RECORD = {"clean_gain": 0.375, "all_gain": 0.350}


def load_json(path: str) -> dict | None:
    if not os.path.exists(path):
        return None
    with open(path) as f:
        return json.load(f)


def load_arm_stats(arm: str) -> dict[str, str]:
    """The LAST row for `arm` in dump-stats.tsv, under the header line that
    precedes it (27r-arm-dump.sh appends its own header before its row)."""
    path = os.path.join(ARMS_DIR, "dump-stats.tsv")
    out: dict[str, str] = {}
    if not os.path.exists(path):
        return out
    header: list[str] = []
    with open(path) as f:
        for line in f:
            fields = line.rstrip("\n").split("\t")
            if fields and fields[0] == "arm":
                header = fields
            elif fields and fields[0] == arm:
                out = dict(zip(header, fields))
    return out


def source_const(pattern: str, what: str) -> str:
    src = open(GRAPH_RETRIEVAL_RS).read()
    m = re.search(pattern, src)
    if not m:
        print(f"FATAL: could not find {what} in graph_retrieval.rs", file=sys.stderr)
        sys.exit(2)
    return m.group(1)


def fmt_gain(g: float) -> str:
    return f"{g:+.3f}"


def wlt(block: dict) -> str:
    return f"{block['win']}/{block['loss']}/{block['tie']}"


def main() -> int:
    hops = int(source_const(r"pub const DEFAULT_HOPS: u8 = (\d+);", "DEFAULT_HOPS"))
    actual = source_const(
        r"pub const DEFAULT_RELATION_TARGETS: bool = (true|false);", "DEFAULT_RELATION_TARGETS"
    ) == "true"
    lane_arm = f"lane-h{hops}"

    lane = load_json(os.path.join(ARMS_DIR, lane_arm, "verdict.json"))
    rel = load_json(os.path.join(ARMS_DIR, "lane-rel", "verdict.json"))
    missing = [n for n, v in ((lane_arm, lane), ("lane-rel", rel)) if v is None]
    if missing:
        print(f"MISSING verdicts for: {', '.join(missing)} -- run g5-arm-run.sh first", file=sys.stderr)
        return 2

    replay_path = os.path.join("/projects/_tmp/relation-share", "replay.tsv")
    if not os.path.exists(replay_path):
        print(f"MISSING {replay_path} -- run 27r-relation-share.py --replay first", file=sys.stderr)
        return 2
    spec = importlib.util.spec_from_file_location("relshare", os.path.join(HERE, "27r-relation-share.py"))
    relshare = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(relshare)
    replay = relshare.replay_summary(replay_path)

    cols = [
        "arm", "C_gain", "C_W/L/T", "A_gain", "A_W/L/T", "mean_graph_chars",
        "mean_relations_in_material", "replay_share", "offtopic_share",
    ]
    print("\t".join(cols))
    print("\t".join([
        "reader (on record)", fmt_gain(READER_ON_RECORD["clean_gain"]), "-",
        fmt_gain(READER_ON_RECORD["all_gain"]), "-", "-", "-", "-", "-",
    ]))
    for arm, v in ((lane_arm, lane), ("lane-rel", rel)):
        ds = load_arm_stats(arm)
        is_rel = arm == "lane-rel"
        print("\t".join([
            arm,
            fmt_gain(v["clean"]["gain"]), wlt(v["clean"]),
            fmt_gain(v["all"]["gain"]), wlt(v["all"]),
            ds.get("mean_graph_chars", "-"),
            ds.get("mean_relations_in_material", "-") if is_rel else "-",
            f"{replay['replay_share']:.3f}" if is_rel else "-",
            f"{replay['offtopic_share']:.3f}" if is_rel else "-",
        ]))

    c_rel, a_rel = rel["clean"]["gain"], rel["all"]["gain"]
    c_lane = lane["clean"]["gain"]
    clauses = [
        (f"C_rel >= {BAR:.2f}", c_rel >= BAR, f"C_rel={c_rel:+.3f}"),
        (f"A_rel >= {BAR:.2f}", a_rel >= BAR, f"A_rel={a_rel:+.3f}"),
        (f"C_rel >= C_lane - {MARGIN:.2f}", c_rel >= c_lane - MARGIN,
         f"C_rel={c_rel:+.3f} C_lane({lane_arm})={c_lane:+.3f}"),
        ("27r-relation-share.py --replay exits 0", replay["passes"],
         f"{replay['logged_new']}/{replay['logged_total']} logged, "
         f"{replay['offtopic_new']}/{replay['offtopic_total']} off-topic"),
    ]
    print()
    for name, ok, detail in clauses:
        print(f"{name:42s} = {ok}   ({detail})")
    computed = all(ok for _, ok, _ in clauses)
    failed = [name for name, ok, _ in clauses if not ok]
    print(f"computed DEFAULT_RELATION_TARGETS = {str(computed).lower()}"
          + (f"  (decided by failing clause(s): {'; '.join(failed)})" if failed else "  (all four hold)"))
    print(f"DEFAULT_RELATION_TARGETS in graph_retrieval.rs = {str(actual).lower()}")

    if actual == computed:
        print("VERDICT: MATCH")
        return 0
    print(f"VERDICT: MISMATCH (rule says {str(computed).lower()}, source says {str(actual).lower()})",
          file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
