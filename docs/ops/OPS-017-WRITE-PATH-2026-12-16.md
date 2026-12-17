# OPS-017 — the write path, measured

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

**Date**: 2026-12-16. **Question** (Opus review Q5 / analysis §2.4): before any storage-engine discussion,
what does the write path actually cost — the hook's ledger row (one per tool call) and an upsert?

**How it was measured.** The live service was NOT written to. A copy of the live store
(`/projects/_tmp/amem-bench-store/agent-memory.redb`, 539 504 640 bytes, taken 2026-12-15 23:01Z; 42 727 live
items) was opened by the deployed release binary `0.1.0+ba9b510` bound to `127.0.0.1:7431`, and the exact
request the hook sends (`~/.hermes/hooks/agent-memory-ledger.sh`) was issued 30 times per case with
`curl`-equivalent timing (Python `urllib`, wall clock around the request):

```
POST /v1/memory/workspace/insights
{"key":"workspace/activity/ledger/20261216/ops017-probe-<i>",
 "content":"[ledger] tool=terminal status=ok dur_ms=12 mem_tool=no …",
 "scope":{"type":"global"},"tags":["hermes","ledger","task","terminal"],
 "importance":0.3,"created_at":"…"}
```

and once per iteration with a fixed key for the upsert case.

## Results

| write | n | p50 | p95 | min | max |
|---|---|---|---|---|---|
| ledger row (new key each write) | 30 | **43.9 ms** | **55.2 ms** | 29.1 | 62.4 |
| upsert (same key, content changed each time) | 30 | **9.5 ms** | **10.9 ms** | 8.5 | 16.6 |

Reference on the same server, same copy: `GET /v1/memory/workspace/search?q=redb single writer&k=6` 5.1–5.5 ms
(10 ms first call); entity-graph readers on the live service 3–20 ms (earlier this night).

**Correction (2026-12-16, same day).** The first version of this doc quoted a search reference of 0.30–0.38 ms.
That figure was a `405 Method Not Allowed`: the probe used `POST` on a `GET` route, and axum answers a wrong
method without reading the body, so it measured an error response. Re-measured on the correct route: 5.1 ms.

## What the numbers say

- The hook pays **~44 ms (p95 55 ms) per tool call** for the ledger row, and that is a NEW item: the same
  store accepts an upsert of an existing key in **9.5 ms**. The ~34 ms difference is what a new item costs
  beyond a replacement — embedding the content, the new vector's HNSW insert, the fulltext entry and the
  item write. The process embeds in-process (`FastEmbedEmbedder::default_model()` in
  `crates/server/src/main.rs:266`), so no network hop is in this figure.
- Nothing here changes the conclusion about the storage engine: the ledger already writes a new key per
  tool call at 44 ms while a search answers in 5 ms, so the write is not the read bottleneck and the read
  path is not what limits the product. The cost that matters is in the OTHER direction (coverage: the
  entity-graph writer's 2.7 % of items), which NEED-003 addresses.
- Boot, observed on the same run (NEED-004 data point): first log line `01:35:38.231Z` (persisted vectors
  read from the store) → `amem listening` at `01:35:41.166Z` (2.9 s, REST answers) → HNSW rebuild done at
  `01:35:46.001Z` (**7.8 s** to full semantic readiness; the rebuild is 4.8 s of it).

## Verdict

OPS-017 closed: both writes measured on a copy of the live store with the deployed binary; the ledger's
44 ms p50 / 55 ms p95 is the price of a new item and needs no storage-engine change.

## Reproduction (records hygiene, 2026-12-16)

The probe is committed: `scripts/archive/ops017-write-probe.py --base-url http://127.0.0.1:7435 --n 30 --out <raw>`,
against a release binary bound to a COPY of the store (never the live one — it writes items). The raw
per-request timings of a run are in `docs/ops/OPS-017-raw-timings-2026-12-16.txt`.

Run on the same copy (`_tmp/amem-ops017`, which by then already held earlier probe items) with
`0.1.0+9a81724`:

```
case    ledger  n 30  p50 11.3  p95 19.3  min 11.1  max 38.6
case    upsert  n 30  p50  9.4  p95 11.6  min  7.8  max 49.7
```

Two things a re-run must get right, learned the hard way in this probe:
- the NEW-KEY case needs keys that do not exist yet: a second run with the same keys turns it into an
  upsert (measured 12.2 ms instead of a new-item cost) — the script now prefixes the keys with a run id;
- the 43.9/55.2 ms figures above were measured with `0.1.0+ba9b510` on a store copy taken before any probe
  item existed; the re-run's 11.3 ms for a new key is recorded as observed and is NOT explained by the
  code changes of that day (no write-path change landed); the ratio new-key / upsert (11.3 vs 9.4 ms)
  no longer shows the ~34 ms new-item premium of the first measurement. Treat the first figure as the
  conservative one until the difference is explained.
