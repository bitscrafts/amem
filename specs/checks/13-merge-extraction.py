#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# ///
"""spec-13 R3: validate the extraction batches produced by
`13-extract-via-claude.sh` and merge them into the extraction cache the Rust
loader (`entity_graph_io::build_from_cache` / `CacheRecord`) reads.

Run from the repo root:  uv run specs/checks/13-merge-extraction.py

What this validates, per record (mirroring `CacheRecord`/`CacheEntity`/
`CacheRelation` in crates/core/src/entity_graph_io.rs):
  - required top-level keys: "key", "entities", "relationships"
  - "key" must be one of the pending keys this run dumped (and not already
    merged into the cache, and not duplicated within this run)
  - each entity needs "name", "type" (one of the 8 ENTITY_TYPES), "description"
    (non-empty, >= 15 chars)
  - each relationship needs "source", "target", both of which must name an
    entity present in the SAME record's "entities" list

Anything that fails validation is counted with its reason and is NEVER
appended to the cache -- the cache only gains lines the Rust loader already
accepts. A batch whose last line does not parse is reported as TRUNCATED, not
silently dropped: this refuses to treat a partial batch as complete.

Nothing here calls any LLM. This script only reads files and appends to the
cache JSONL.
"""

import json
import os
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EG_DIR = Path(os.environ.get("EG_DIR", "/projects/_tmp/eg"))
OUT_DIR = Path(os.environ.get("OUT_DIR", str(EG_DIR / "out")))
BATCH_DIR = Path(os.environ.get("BATCH_DIR", str(EG_DIR / "batches")))
PENDING = Path(os.environ.get("PENDING", str(EG_DIR / "pending-prompts.jsonl")))
CACHE = Path(os.environ.get("CACHE", "/projects/_tmp/entity-cache.jsonl"))

ENTITY_TYPES = {
    "CONCEPT",
    "TOOL",
    "PROJECT",
    "TECHNOLOGY",
    "PERSON",
    "ORGANIZATION",
    "FILE",
    "METRIC",
}
MIN_DESCRIPTION_CHARS = 15


def load_pending_keys() -> set[str]:
    if not PENDING.exists():
        print(f"FATAL: pending file not found: {PENDING}", file=sys.stderr)
        sys.exit(2)
    keys = set()
    with PENDING.open() as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            keys.add(json.loads(line)["key"])
    return keys


def load_cache_keys() -> set[str]:
    """Keys already SUCCESSFULLY present in the cache -- never re-merged."""
    keys = set()
    if not CACHE.exists():
        return keys
    with CACHE.open() as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                rec = json.loads(line)
            except json.JSONDecodeError:
                continue
            if not rec.get("error"):
                keys.add(rec.get("key"))
    return keys


def validate_entity(e: object) -> str | None:
    """Returns an error string, or None if valid."""
    if not isinstance(e, dict):
        return "entity is not an object"
    for k in ("name", "type", "description"):
        if k not in e:
            return f"entity missing key: {k}"
    if not isinstance(e["name"], str) or not e["name"].strip():
        return "entity name is empty"
    if e["type"] not in ENTITY_TYPES:
        return f"unknown entity type: {e['type']!r}"
    if not isinstance(e["description"], str) or len(e["description"].strip()) < MIN_DESCRIPTION_CHARS:
        return f"empty or too-short description (< {MIN_DESCRIPTION_CHARS} chars)"
    return None


def validate_relationship(r: object, entity_names: set[str]) -> str | None:
    if not isinstance(r, dict):
        return "relationship is not an object"
    for k in ("source", "target"):
        if k not in r:
            return f"relationship missing key: {k}"
    if r["source"] not in entity_names:
        return f"relationship source not among this record's entities: {r['source']!r}"
    if r["target"] not in entity_names:
        return f"relationship target not among this record's entities: {r['target']!r}"
    strength = r.get("strength", 0.0)
    if not isinstance(strength, (int, float)) or not (0.0 <= float(strength) <= 1.0):
        return f"strength out of [0.0, 1.0]: {strength!r}"
    return None


def validate_record(rec: object) -> str | None:
    if not isinstance(rec, dict):
        return "record is not a JSON object"
    for k in ("key", "entities", "relationships"):
        if k not in rec:
            return f"missing key: {k}"
    if not isinstance(rec["key"], str) or not rec["key"]:
        return "key is empty"
    if not isinstance(rec["entities"], list):
        return "entities is not a list"
    if not isinstance(rec["relationships"], list):
        return "relationships is not a list"

    entity_names = set()
    for e in rec["entities"]:
        err = validate_entity(e)
        if err:
            return f"entity error: {err}"
        entity_names.add(e["name"])

    for r in rec["relationships"]:
        err = validate_relationship(r, entity_names)
        if err:
            return f"relationship error: {err}"

    return None


def main() -> int:
    pending_keys = load_pending_keys()
    already_cached = load_cache_keys()

    batch_files = sorted(BATCH_DIR.glob("batch-*.jsonl")) if BATCH_DIR.exists() else []
    if not batch_files:
        print(f"FATAL: no batch files found in {BATCH_DIR}", file=sys.stderr)
        return 2

    produced = 0
    accepted_records: list[dict] = []
    rejected: list[tuple[str, str]] = []  # (key-or-line, reason)
    seen_keys_this_run: set[str] = set()
    truncated_batches: list[str] = []

    for batch in batch_files:
        out_path = OUT_DIR / batch.name
        if not out_path.exists():
            # A batch never dispatched successfully: nothing to merge, not an error.
            continue
        lines = out_path.read_text().splitlines()
        non_empty = [ln for ln in lines if ln.strip()]

        with batch.open() as bf:
            expected_keys = [json.loads(ln)["key"] for ln in bf if ln.strip()]

        # A truncated batch: either the last non-empty line does not parse
        # (caught mid-write), or the line count does not match the input.
        # Refuse the WHOLE batch rather than cherry-picking the valid-looking
        # lines from it -- "not silently dropped" means the gap stays visible
        # (as `unresolved`, next run's job), not partially patched over.
        is_truncated = len(non_empty) != len(expected_keys)
        if non_empty and not is_truncated:
            try:
                json.loads(non_empty[-1])
            except json.JSONDecodeError:
                is_truncated = True
        if is_truncated:
            truncated_batches.append(str(out_path))
            continue

        for i, line in enumerate(lines):
            line = line.strip()
            if not line:
                continue
            produced += 1
            try:
                rec = json.loads(line)
            except json.JSONDecodeError as e:
                rejected.append((f"{out_path.name}:{i}", f"malformed JSON: {e}"))
                continue

            key = rec.get("key") if isinstance(rec, dict) else None
            label = key if isinstance(key, str) and key else f"{out_path.name}:{i}"

            err = validate_record(rec)
            if err:
                rejected.append((label, err))
                continue

            if key not in pending_keys:
                rejected.append((label, "key is not among the pending keys this run dumped"))
                continue
            if key in already_cached:
                rejected.append((label, "key already has a successful record in the cache"))
                continue
            if key in seen_keys_this_run:
                rejected.append((label, "duplicate key within this merge run"))
                continue

            seen_keys_this_run.add(key)
            accepted_records.append(
                {
                    "key": rec["key"],
                    "entities": rec["entities"],
                    "relationships": rec["relationships"],
                    "truncated": bool(rec.get("truncated", False)),
                }
            )

    unresolved = sorted(pending_keys - already_cached - seen_keys_this_run)

    entities_written = sum(len(r["entities"]) for r in accepted_records)
    relations_written = sum(len(r["relationships"]) for r in accepted_records)

    if truncated_batches:
        print("TRUNCATED BATCHES (refused, not merged as complete):")
        for b in truncated_batches:
            print(f"  {b}")

    if accepted_records:
        with CACHE.open("a") as cf:
            for rec in accepted_records:
                cf.write(json.dumps(rec) + "\n")

    new_cache_count = 0
    if CACHE.exists():
        with CACHE.open() as cf:
            new_cache_count = sum(1 for ln in cf if ln.strip())

    print(f"produced\t{produced}")
    print(f"accepted\t{len(accepted_records)}")
    print(f"rejected\t{len(rejected)}")
    for label, reason in rejected:
        print(f"  rejected\t{label}\t{reason}")
    print(f"unresolved\t{len(unresolved)}")
    for k in unresolved[:50]:
        print(f"  unresolved\t{k}")
    print(f"entities_written\t{entities_written}")
    print(f"relations_written\t{relations_written}")
    print(f"cache_record_count\t{new_cache_count}")
    print(f"truncated_batches\t{len(truncated_batches)}")

    if truncated_batches:
        print("RUN OUTCOME: task=13-merge-extraction verdict=TRUNCATED_INPUT rc=1")
        return 1
    print("RUN OUTCOME: task=13-merge-extraction verdict=OK rc=0")
    return 0


if __name__ == "__main__":
    sys.exit(main())
