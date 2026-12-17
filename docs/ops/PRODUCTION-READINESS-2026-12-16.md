# Production readiness — detailed analysis (2026-12-16)

Evidence base: commits up to `14bbb99`, gate green (#94), 579 tests in 63 binaries (default features) / 607 in 65 with `--all-features`, live
service `0.1.0+14bbb99` (≈43 500 items, `dirty=false`), the two Opus reviews
(`OPUS-REVIEW-codebase-2026-12-16.md`, `OPUS-REVIEW-rereview-2026-12-16.md`), the
`QUEUE-MASTER.md` register, and the measurements below.

## Verdict

Robust for its real workload (single-node local memory service behind agent hooks) and safe to
run as deployed. **Not yet "production ready" in the strict sense** — five open items in section
3, each with a closure criterion. The gate, falsification and anti-vacuity machinery are in
place, so each closure will be verified by a check that can go red.

## 1. Proven robust (measured)

| Area | Evidence |
|---|---|
| Durable store | redb transactional tables (items, vectors, pending_vectors, archive, archive_versions, topic/global/shared/tag indexes, meta, usage, entity/relation/code tables); 43 493 live items served; `GET /v1/health` reports build id, counts, index state |
| Crash/rebuild integrity | write journal opened before snapshot + replay of writes during index rebuilds (concept graph, HNSW, fulltext); fulltext repopulates when doc count < live keys |
| Graceful shutdown | SIGTERM/SIGINT → drain → `memory.flush()` (fulltext + usage); verified in the journal (3 shutdown lines, exit 0) |
| Boot time | HNSW cache restored from `hnsw-cache/` in ≈1.3 s for 40 531 vectors (`graph restored from the dump and reconciled`) |
| Latency (live) | search 5–8 ms; graph-context 6–10 ms; graph-lane 11–18 ms |
| Write path | ledger write p50 44 ms / p95 55 ms end-to-end with a real embedder; inside it redb fsync p50 4.4 ms / p95 6.7–7.8 ms, other stages microseconds (`WRITE-STAGE-TIMERS-2026-12-16.md`) |
| Contract tests | 579 tests in 63 binaries (default) and 607 in 65 (`--all-features`); anti-vacuity landmarks; all-feature and no-default compiles; every gate falsified (`cargo xtask falsify`) |
| Surfaces | REST `/v1/*` and MCP `/mcp` on one port; 19 MCP tools mirror the REST surface; 401 without token; `AGENT_MEMORY_TELEMETRY` switch |
| Ops quiet | 24 h journal: 0 errors; 2 benign `rmcp tool not found` warnings |
| Cleanliness | 450-line rule absolute (baseline empty); clippy/fmt zero; deps DAG checked; doc-drift checked |

## 2. Known-but-accepted limitations (documented, not defects left silent)

- **HNSW rebuild determinism** (DEF-019 / NEED-013): two independent rebuilds of the same 39 793
  vectors share overlap@10 0.965 (min 0.90 vs brute force), recall@10 0.89. Documented
  limitation; cache restores make a from-scratch rebuild rare. The persistence test asserts the
  result count and a 5 % band on the top fused score (it does not assert an identical set).
- **Concept graph** is opt-in and off by default; it earns no retrieval lane (see
  `CONCEPT-GRAPH.md` and `CONCEPT-GRAPH-EVAL-2026-12-16.txt`).
- **Qdrant backend** is a compiled-in skeleton (`qdrant` feature); embedded HNSW is the runtime
  backend.

## 3. Open blockers, ranked, with closure criteria

| # | Item | Evidence | Impact | Closure criterion |
|---|---|---|---|---|
| 1 | **DEF-032e — no CAS on `metadata.timestamp`** | register row `DEF-032 (F03e, open)` | a long consolidation rewrites items from a minutes-old snapshot and can overwrite a concurrent update (lost update). Mitigations in place: decay-archive cap 2 %, multi-version archive (`ARCHIVE_VERSIONS`), `write_failures` counted | `store_item`-style conditional write refuses a stale expected timestamp; a test plants a concurrent modification during consolidation and proves it survives |
| 2 | **DEF-038 — nightly consolidation failing (HTTP 000000)** | `~/.local/state/amem/consolidation-summary.log`: `ERROR: consolidate HTTP 000000`; 0-byte error bodies kept for 2026-12-03..16; no `consolidation.log` since 2026-10-31; `amem-consolidate-cron.timer` fires daily 05:00 UTC but the POST gets no HTTP response (~5 s) while the health check passes | lifecycle (merge/decay/conflict) dormant in production for ~2 weeks | one nightly run observed succeeding with counters; failure visible in health/metrics |
| 3 | **NEED-003 / DEF-004 — entity-extraction freshness ≈2.7 %** | register row; drain incomplete (LLM `response truncated mid-JSON` errors) | entity/code graph lanes answer from a small fraction of knowledge items | operator decides the coverage denominator (telemetry excluded: `DEF-004` row); drain finishes with zero truncation failures; coverage reported in health/metrics |
| 4 | **DEF-019 / NEED-013 — rebuild overlap 0.965** | `hnsw_overlap_probe` measurement row | restart/rebuild can return a slightly different result set; flakes DEF-030/033/036/037 under parallel load | either a deterministic rebuild (stable ordering) with the set assertion restored, or the band documented as a contract in the test name and docs |
| 5 | **NEED-014 (2b) — concept-graph footprint** | ≈1.1 GB RSS, 6.3 M edges, 103 s boot rebuild on 42 727 items; lexical gates G1/G2/G3 unaddressed | cannot be enabled on large stores without a memory/time budget | RSS cap or streaming/lazy concept graph; boot under the ready budget; lexical quality gates measured |
| 6 | **Ops hygiene (smaller)** | OPS-020 `graph check` absent; NEED-010 mentions missing on the local `amem index` path; DEF-035 `safe-remove.sh --selftest` expects a deleted target dir; flakes DEF-030/033/036/037 | diagnostics gaps, test noise | each register row has its closure evidence |

## 4. Attack order (the operator's "production ready" order)

Executable detail for every item below: [`PRODUCTION-READY-ROADMAP-2026-12-16.md`](PRODUCTION-READY-ROADMAP-2026-12-16.md).

1. Documentation overhaul — this pass (README, AGENTS, HANDOFF, docs/INDEX, this analysis,
   XTASK-AND-GATE, crate READMEs, broken links, archive).
2. GitHub publication (see section 5) — needs the operator's decisions listed below.
3. **DEF-032e** CAS on timestamp (data-loss window: highest severity).
4. **Nightly consolidation** — confirm schedule + logging; fix if dead.
5. **Drain + DEF-004** — finish extraction coverage; report it.
6. **HNSW determinism** — decide deterministic rebuild vs documented band.
7. **Concept graph budget** — RSS cap + quality gates; enable only with a budget.
8. Ops hygiene rows (OPS-020, NEED-010, DEF-035, flakes).

## 5. GitHub publication readiness (audit 2026-12-16)

`public-repo-audit.sh` against `14bbb99`: **0 BLOCKERS**, 6 WARNs.

Fixed in the documentation pass: 6 broken relative markdown links (README, crate READMEs,
docs/INDEX); missing `LICENSE` — added MIT (matches `license = "MIT"` in `Cargo.toml`);
86 MB `fastembed` ONNX model blobs tracked in `.fastembed_cache/` — untracked from the index
(the path is already in `.gitignore`).

Decisions that belong to the owner (not taken by an agent):

- **History**: 214 commits authored `claude-orchestrator <orchestrator@pidag.local>` and 30
  commit-message lines name a tool; the 86 MB model blob is in history; private paths/hosts
  appear in 98 files and tool names in 130 files (mostly dated review/session records). Options:
  (a) publish a fresh-history repository (squash/initial commit of the current tree, sanitised
  docs), or (b) rewrite history (`git filter-repo`) — never done without an explicit decision,
  or (c) keep those dated docs out of the public tree (move `docs/ops/SESSION-*`,
  `HANDOFF-ARCHIVE-*`, `OPUS-REVIEW-*` into a private archive).
- **LICENSE holder** — MIT added with the owner's name/year; confirm or change.
- **Private references in current docs** — the current README/AGENTS/HANDOFF avoid host names,
  IPs and user paths; dated ops/review logs still contain them and need the option above.

## 6. How to re-verify this document

```bash
cargo xtask gate                 # 13 checks, falsified
curl -s http://<host>:7420/v1/health
cargo xtask lint-files           # baseline empty
cargo xtask doc-drift-check      # HANDOFF paths + markdown links
bash ~/.hermes/skills/software-development/public-repo-hygiene/scripts/public-repo-audit.sh .
```
