# Write-stage timers — what is in a ledger write (Opus review 2026-12-16, M4)

> **Status: reference (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

Command: `cargo run -p agent-memory-core --all-features --example write_stage_timers`
(200 hook-shaped `workspace/activity/ledger/...` writes on a throw-away store, MockEmbedder — the
embed column is the non-ONNX floor; the live service adds ONNX inference to `embed`).

| stage | graph_on p50 us | graph_on p95 us | graph_off p50 us | graph_off p95 us |
|---|---|---|---|---|
| embed (mock) | 23 | 35 | 34 | 35 |
| redb (fsync) | 4447 | 6668 | 4638 | 7301 |
| hnsw | 18 | 25 | 18 | 26 |
| fulltext | 89 | 110 | 89 | 91 |
| concept graph | 0 | 0 | 0 | 0 |
| total | 4625 | 6916 | 4815 | 7839 |

Finding: the stage behind the ledger write is **redb** (the durable write + fsync): p50 ~4.5 ms,
p95 6.7-7.3 ms — the only stage whose p95 exceeds the 5 ms threshold. hnsw (~20 us), fulltext
(~90 us) and the concept graph (0 us for telemetry after O1) are noise against it. The graph stage
is 0 for telemetry rows because O1 keeps `workspace/activity/...` out of the concept graph.

Consequence for the plan: O2 (usage flush outside the lock) was implemented in the same block
because search waited behind a flush holding the deltas mutex; O7/O8 (keep telemetry out of the
vector/BM25 candidate pools) remain gated on M5/R1 and are NOT applied.
