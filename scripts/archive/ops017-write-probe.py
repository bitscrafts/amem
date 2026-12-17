#!/usr/bin/env python3
# HISTORICAL — one-shot write-path measurement for OPS-017 (2026-12-16); result recorded in docs/ops/OPS-017-WRITE-PATH-2026-12-16.md. Kept for provenance.
"""OPS-017 — reproduce the write-path timing: the hook's ledger row and an upsert.

Sends the exact request shape the Hermes ledger hook sends (`~/.hermes/hooks/agent-memory-ledger.sh`)
to a server bound to a COPY of the store, N times per case, timing the wall clock around the request
with `time.perf_counter()`.

    ledger row   POST /v1/memory/workspace/insights   new key each write
    upsert       POST /v1/memory/workspace/insights   same key, content changed each write

Usage:
  scripts/ops017-write-probe.py --base-url http://127.0.0.1:7431 --n 30 --out raw.txt

Start the server on the copy yourself, e.g.:
  AGENT_MEMORY_ENTITY_GRAPH=true <release amem> --data-dir <copy> --bind-addr 127.0.0.1 --bind-port 7431
Never point this at the live service: it writes items.
"""

import argparse
import datetime
import json
import statistics
import time
import urllib.request


def pct(values, q):
    v = sorted(values)
    if not v:
        return 0.0
    k = min(len(v) - 1, max(0, int(round((q / 100.0) * (len(v) - 1)))))
    return v[k]


def post(url, body):
    data = json.dumps(body).encode()
    req = urllib.request.Request(
        url, data=data, headers={"Content-Type": "application/json"}, method="POST"
    )
    t0 = time.perf_counter()
    with urllib.request.urlopen(req, timeout=60) as resp:
        resp.read()
    return (time.perf_counter() - t0) * 1000.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base-url", default="http://127.0.0.1:7431")
    ap.add_argument("--n", type=int, default=30)
    ap.add_argument("--out", help="write raw per-request timings here (one JSON object per line)")
    args = ap.parse_args()
    url = args.base_url.rstrip("/") + "/v1/memory/workspace/insights"
    now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    # The NEW-KEY case needs keys that do not exist yet: a repeated run on the same copy would turn it
    # into another upsert (measured: 12 ms instead of ~44 ms). A run id keeps the keys fresh.
    run_id = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")

    raw = []
    ledger = []
    for i in range(args.n):
        body = {
            "key": f"workspace/activity/ledger/20261216/ops017-probe-{run_id}-{i}",
            "content": f"[ledger] tool=terminal status=ok dur_ms=12 mem_tool=no mem_state=read-confirmed probe {i}",
            "scope": {"type": "global"},
            "tags": ["hermes", "ledger", "task", "terminal"],
            "importance": 0.3,
            "created_at": now,
        }
        ms = post(url, body)
        ledger.append(ms)
        raw.append({"case": "ledger", "i": i, "ms": round(ms, 3)})

    upsert = []
    key = f"workspace/activity/ledger/20261216/ops017-upsert-probe-{run_id}"
    for i in range(args.n):
        body = {
            "key": key,
            "content": f"[ledger] upsert-probe revision {i} content changed each write",
            "scope": {"type": "global"},
            "tags": ["hermes", "ledger", "probe"],
            "importance": 0.3,
            "created_at": now,
        }
        ms = post(url, body)
        upsert.append(ms)
        raw.append({"case": "upsert", "i": i, "ms": round(ms, 3)})

    for name, vals in (("ledger", ledger), ("upsert", upsert)):
        print(
            "case\t{}\tn\t{}\tp50\t{:.1f}\tp95\t{:.1f}\tmin\t{:.1f}\tmax\t{:.1f}".format(
                name,
                len(vals),
                statistics.median(vals),
                pct(vals, 95),
                min(vals),
                max(vals),
            )
        )
    if args.out:
        with open(args.out, "w") as f:
            for r in raw:
                f.write(json.dumps(r) + "\n")
        print("raw\t" + args.out)


if __name__ == "__main__":
    main()
