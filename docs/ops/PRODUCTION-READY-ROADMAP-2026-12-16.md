# Path to production ready — work packages (2026-12-16)

Companion to [`PRODUCTION-READINESS-2026-12-16.md`](PRODUCTION-READINESS-2026-12-16.md) (the
analysis and verdict). This file is the executable plan: every work package names its evidence,
its steps, the files involved, and the exact verification that closes it. A package is closed
only when its acceptance commands pass on the gate and the evidence is in the register.

Order: WP-0 → WP-1 → WP-2 → WP-3 → WP-4 → WP-5 → WP-6 → WP-7 (crates refactor, after
publication). WP-1 and WP-2 are independent and can swap; everything else follows.

Current baseline: commit `14bbb99` + documentation overhaul; gate 13 tasks; 65 binaries / 579
tests; live `0.1.0+14bbb99` on ≈43 500 items.

---

## WP-0 — Documentation and publication readiness (mostly done; decisions owned by the operator)

**Goal:** every document says what is true today; the repository is publishable.

Done in this pass: README/AGENTS/CLAUDE/HANDOFF rewritten, `docs/INDEX.md` exhaustive,
`PRODUCTION-READINESS-2026-12-16.md`, `XTASK-AND-GATE.md`, crate READMEs (+ `crates/codeidx`,
`xtask`), crate architecture analysis, PLAN/ARCHITECTURE banners, 6 broken links fixed,
`doc-drift-check` now checks 151 relative markdown links, MIT LICENSE added, 86 MB
`.fastembed_cache` blobs untracked from the index.

**Operator decisions still open (see PRODUCTION-READINESS §5):** history rewrite vs fresh
history (tool-named commit authors, 86 MB blob in history), dated internal docs that contain
private paths/hostnames/tool names (98/130 files), LICENSE holder confirmation.

**Acceptance:** audit 0 blockers; a recorded decision for each open item; `cargo xtask gate` green.

---

## WP-1 — DEF-032e: compare-and-swap on `metadata.timestamp` (lost-update window)

**Evidence:** register row `DEF-032 (F03e, open)`. Consolidation rewrites items from a
minutes-old snapshot (`resolved: HashMap<String, MemoryItem>` captured at the start of
`consolidate`); a concurrent `store_insight` between snapshot and write is silently overwritten.

**Impact:** lost update on a live item. Mitigations already in place: decay-archive cap 2 % per
run, multi-version archive (`ARCHIVE_VERSIONS`), failed writes counted in `write_failures`.

**Steps**
1. Store layer: add a conditional write to `RedbStore`, e.g.
   `store_item_if_timestamp(&self, item: &MemoryItem, expected_ts: Timestamp) -> Result<bool>`
   (reads the current record inside the same write transaction; returns `false` when the stored
   timestamp differs, writes nothing).
2. Call sites: consolidation's snapshot-based rewrites pass the snapshot timestamp
   (`resolved[key].metadata.timestamp`); on `false`, re-read the item, skip that rewrite (do not
   merge/archive the fresh version) and count it in a new report counter
   (`skipped_stale_snapshot`), logged with `tracing::warn!`.
3. Tests (core integration): (a) modify an item during consolidation and prove the concurrent
   change survives and the stale rewrite is counted; (b) control — without a concurrent change the
   rewrite lands; (c) timestamp equality is not a false refusal.

**Closure verification**
```bash
cargo test -p agent-memory-core --all-features --test integration_consolidate   --test integration_concurrent_writes 2>&1 | grep "test result"
cargo xtask gate
```
**Risk:** changing the write primitive touches consolidation, decay archive, type inference and
conflict tagging; each call site needs its own test. **Estimate:** 1–2 days + 1 gate per step.

**Update 2026-12-17 — implemented:** store CAS primitives `store_item_if_timestamp` /
`archive_item_if_timestamp` plus guards at every snapshot rewrite site (lexical/semantic merge, LLM
merge plan, rescore, type inference, #conflict tag, decay archive, archive plans); report counter
`skipped_stale_snapshot` (REST DTO + job summary `skipped_stale`); tests in
`crates/core/tests/integration_timestamp_cas/main.rs` (refusal + fresh body survives, equal-timestamp
control, absent key, archive CAS).

---

## WP-2 — DEF-038: nightly consolidation has been failing (HTTP 000000)

**Evidence (measured 2026-12-16):** `~/.local/state/amem/consolidation-summary.log`:
`ERROR: consolidate HTTP 000000 (opts={"rescore_importance":true,"infer_types":true,"archive_grace_days":365,"synthesise":true})`;
preserved error bodies `consolidate-error-20261203…`, `…1204…`, `…1205…`, `…1206…`, `…1207…`,
`…1208…`, `…1211…`, `…1212…`, `…1214…`, `…1216…` are all **0 bytes**; no
`consolidation.log` since 2026-10-31 (rotated `.1.gz`–`.4.gz` stop there). The timer
`amem-consolidate-cron.timer` fired 2026-12-16 05:00 UTC; the job unit logged nothing to the amem
journal between 05:25 and 06:10. The run fails ~5 s after start with curl code `000` (no HTTP
response at all), while the script's health check (same URL, `-m 10`) passed before it.

**Impact:** duplicates are not merged, decay does not archive, conflicts are not detected — the
whole lifecycle is dormant in production for ~2 weeks, silently.

**Steps**
1. Reproduce by hand: `bash -x ~/.local/bin/amem-consolidate-cron.sh` against the live service
   (with the bearer env loaded) and capture curl `-v` output for the POST.
2. Determine why curl reports 000: timeout (`-m 1800`), connection reset by the server, a
   service restart during the run, or proxy environment inside the systemd user unit. Check the
   job unit environment (`systemctl --user show amem-job@amem-consolidate-cron.sh.service`).
3. Fix the root cause (script, unit, or server route); if the server drops the request, the fix
   is in the server and gets a test.
4. Add observability so this cannot be silent again: the consolidation timer's failure must be
   visible (a metrics counter or a health field carrying last successful consolidation time).
5. `consolidate-health.timer` (07:00 UTC) should flag the missing run on its own — verify it does.

**Closure verification:** one full nightly run observed in `consolidation-summary.log` with a
non-zero counters line and the health timer green; a deliberate failed run visible in health.

**Estimate:** diagnosis first (unknown root cause), then usually <1 day.

**Update 2026-12-17 — root cause found:** the Hermes cron `amem-write-watchdog.sh` probed `POST /v1/memory/workspace/insights` without a bearer token (HTTP 401), treated 401 as a dead write path and, once process age exceeded its 2 h boot budget, restarted the healthy service every ~2 h. The 05:00:21 restart landed 17 s into the nightly consolidation (SIGTERM → shutdown wait → 90 s → SIGKILL), so curl reported `000000` with a 0-byte body. Watchdog patched 2026-12-17 (bearer header from `$AGENT_MEMORY_TOKEN_FILE`; 401/403 = auth error, no restart; probe now 200 silent). Remaining steps 4–5 (observability, health state) and the `amem job consolidate` move into the binary are tracked as OPS-024 in `docs/ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md`.

---

## WP-3 — NEED-003 / DEF-004: extraction freshness (≈2.7 % coverage)

**Evidence:** register rows `NEED-003`, `DEF-004`, `DEF-003/005`. Entity extraction covers a
small fraction of knowledge items; the drain (`amem entity-graph drain --data-dir <copy>
[--cache] [--limit] [--idle-secs] [--concurrency]`) was interrupted with
`LLM response truncated mid-JSON` errors (`max_retries 3`, `num_predict 512`).

**Steps**
1. Operator decision (DEF-004): the coverage denominator excludes telemetry
   (`workspace/activity/*`); confirm the recorded rule.
2. Make the drain robust to truncated JSON: validate/repair or fail per item and continue (no
   silent loss); keep `entity-extraction-cache.jsonl` incremental.
3. Run the drain to completion on a copy, verify coverage, then on the live store within the idle
   window.
4. Report coverage in `/v1/health` (knowledge items with entities / knowledge items).

**Update 2026-12-17 — steps 2+4 done:** `/v1/health` carries `graph_coverage` (`knowledge_items`, `covered_knowledge_items`, `ratio`, `telemetry_items`; `available:false` when the graph is not serving); `GraphStats` gained `covered_knowledge_items`; test `health_reports_extraction_coverage_when_graph_serves`. Step 2 confirmed already true of the minimal runner: a truncated/unparseable item writes an error CacheRecord and the loop continues; `ok_keys` includes only successful records, so failed items stay pending and are retried. Step 3 (the real drain over ~2 543 uncovered knowledge items, LLM cost) remains, for an operator window.

**Closure verification:** coverage report in health; drain completes with zero lost items;
`docs/ops/QUEUE-MASTER.md` row closed with the measured number.

---

## WP-4 — retrieval determinism and eval determinism

**Update 2026-12-17:** DEF-037 root cause found — the two stores in `integration_concept_graph_flag` were seeded with `Utc::now()` sequentially; decay is wall-clock dependent, so under load their timestamps differed by seconds and the score by ~1.04e-6 relative (tolerance 1e-6). Fixed by seeding both stores with one shared timestamp (assertion unchanged).

**Evidence:** `hnsw_overlap_probe` measured overlap@10 0.965 (min 0.90 vs brute force) and
recall@10 0.89 (register rows `DEF-019 / NEED-013`). Under parallel load four tests flake:
DEF-030 (`integration_phase5_quantization`), DEF-033/037 (`integration_concept_graph_flag::
retrieval_is_identical_with_and_without_the_graph` — failed again in gate #96), DEF-036
(`integration_persistence::test_search_survives_restart`, score band 5 %). The persistence test
asserts count + 5 % band, not an identical set.

**Steps**
1. Root-cause the parallel-load flake: run `cargo test -p agent-memory-core --all-features
   --test integration_concept_graph_flag` under load (parallel) 20× and capture the diff; the
   earlier hypothesis (BM25 segment layout from background commits) was mitigated in that test
   with `merge_to_one_segment` but it still flakes — measure where the variance enters.
2. Determinism decision: make the rebuild insert in a stable order (or sort the top-k result
   before fusing) until overlap@10 = 1.000, or contract the 5 % band explicitly in the test name
   and docs.
3. Restore a set assertion if step 2 gives determinism; otherwise keep the band but make the test
   robust against unrelated load while remaining honest about the contract.

**Closure verification:** 20/20 runs green in isolation and under load; if deterministic,
overlap@10 = 1.000 on the 40 k copy.

---

## WP-5 — NEED-014 (2b): concept-graph budget and lexical quality gates

**Evidence:** ≈1.1 GB RSS with 6.3 M edges on 42 727 items; boot rebuild 103 s (petgraph
`find_edge`); lexical lane gates G1/G2/G3 (2026-09-25) unaddressed; concept graph is off by
default and earns no retrieval lane (`CONCEPT-GRAPH.md`, `CONCEPT-GRAPH-EVAL-2026-12-16.txt`).

**Steps:** cap edges/nodes or move to a compact adjacency representation; lazy/streamed build so
boot stays under the ready budget; measure G1/G2/G3 on the gold set
(`docs/ops/GRAPH-LANE-GOLD-2026-12-16.jsonl`, `examples/concept_graph_eval.rs`).

**Closure verification:** a documented RSS/time budget and the measurement that fits it; or the
capability stays off with the evidence recorded.

---

## WP-6 — Ops hygiene (smaller rows)

- **OPS-020**: `amem graph check` — count relations whose source/target is not an `ENTITY` key,
  per kind; must report 0 live; test plants a dangling relation.
- **NEED-010**: `mentions` rebuilt on the local `amem index` path and after a corpus load.
- **DEF-035**: `safe-remove.sh --selftest` expects `/projects/demo-repo/target` (targets moved to
  the shared `_cache`); make the self-test create its own fixture directory.
- **DEF-004** decision recorded (see WP-3).

---

## WP-7 — Functional-module refactor (crates)

Plan and detail: [`../04-development/2026-12-16-functional-modules-refactor-plan.md`](../04-development/2026-12-16-functional-modules-refactor-plan.md).
Sequence after WP-1..WP-6 and publication: `agent-memory-llm` → `agent-memory-graph` →
eval harness out of the runtime library; each step is mechanical, gate-verified and leaves the
450-line baseline empty.

---

## Backlog beyond the production blockers

Every finding and proposal from the two Opus plans (full review F01–F25, O1–O10, M1–M10; improvements I-01–I-17, R0–R5) is mapped to a state in [`REVIEW-TRACKING-2026-12-16.md`](REVIEW-TRACKING-2026-12-16.md): closed / partial / open / unverified / proposed. The unverified ones were triaged into DEF-039..DEF-042, OPS-023 and NEED-016.

## Summary table

| WP | id(s) | severity | state | closes when |
|---|---|---|---|---|
| 0 | DOCS-001, PUB-001 | — | docs done; operator decisions open | audit 0 blockers + decisions recorded |
| 1 | DEF-032e | high (lost update) | open | CAS test + gate green |
| 2 | DEF-038 | high (lifecycle dormant) | open | nightly run succeeds + visible in health |
| 3 | NEED-003, DEF-004 | medium | open | drain complete + coverage in health |
| 4 | DEF-019/013/030/033/036/037 | medium | open | deterministic or contracted band; 20/20 green |
| 5 | NEED-014 2b | low (opt-in) | open | measured budget or off with evidence |
| 6 | OPS-020, NEED-010, DEF-035 | low | open | each row's evidence |
| 7 | ARCH-001, ARCH-002 | structural | planned | crate split gate green |
