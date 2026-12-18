# amem documentation

Exhaustive index of every document in this repository: `docs/` and `specs/` plus the top-level
documents. Status legend: **current** (describes today), **register** (living record),
**review** (dated review/audit report), **analysis** (dated research), **historical**
(superseded or dated record, kept for provenance), **reference** (dated measurement or run).
One fact lives in one place — link, don't restate.

## Top level

| Doc | What it is |
|---|---|
| [`README.md`](../README.md) | A compact, pure-Rust persistent memory service for agentic LLM systems: one binary, one port, one |
| [`ARCHITECTURE.md`](../ARCHITECTURE.md) | Companion to PLAN.md (staged implementation spec) and |
| [`AGENTS.md`](../AGENTS.md) | Instructions for agents working in this repository. Read HANDOFF.md first: it is the current |
| [`CLAUDE.md`](../CLAUDE.md) | The project instructions for agents live in AGENTS.md — read it first, then |
| [`HANDOFF.md`](../HANDOFF.md) | **Current state (2026-12-16, commit 14bbb99, gate green, deployed 0.1.0+14bbb99).** |
| [`PLAN.md`](../PLAN.md) | Agent Memory Service — Implementation Plan |
| [`LICENSE`](../LICENSE) | MIT license |
| [`crates/core/README.md`](../crates/core/README.md) | Pure-Rust library: all storage, indexing, retrieval, consolidation and graph logic for the |
| [`crates/codeidx/README.md`](../crates/codeidx/README.md) | Rust code indexing for the agent-memory code graph (code-index feature): scans a repository, |
| [`crates/mcp/README.md`](../crates/mcp/README.md) | The **MCP tool surface** for agent-memory — a **library**, not a service. It no longer ships a |
| [`crates/server/README.md`](../crates/server/README.md) | The amem binary: REST API (axum) and MCP (/mcp) in one process on one port over one store. |
| [`scripts/README.md`](../scripts/README.md) | **scripts/ — repository scripts** — active scripts, archive (historical), where cron/systemd/hooks/xtask live |
| [`xtask/README.md`](../xtask/README.md) | Standalone task runner for the repository (deliberately outside the Cargo workspace so |

## docs/ops — operating, registers, reviews, measurements

| Doc | Title / summary | Status |
|---|---|---|
| [`ops/DOCUMENTATION-REVIEW-2026-12-17.md`](ops/DOCUMENTATION-REVIEW-2026-12-17.md) | **Documentation review (2026-12-17)** — full corpus review, scrub verification, banners, consistency table, open items for the owner | current |
| [`ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md`](ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md) | **Context injection — optimisation gaps and plan** — measured state, OPT-1…OPT-10 gaps, phases, owner decisions | current |
| [`ops/CONFIG.md`](ops/CONFIG.md) | **Configuration — amem.json, env vars, precedence** — schema, validation, secrets, config show/check, systemd | current |
| [`ops/AGENT-INTEGRATION.md`](ops/AGENT-INTEGRATION.md) | **Using amem from any agent** — server config, MCP HTTP clients, REST examples, prompt hook pattern, checklist | current |
| [`ops/CI-CD.md`](ops/CI-CD.md) | **CI/CD — how the tree is verified and delivered** — gate-in-CI, falsify, deploy workflow (manual), secrets, release/versioning, deploy checklist | current |
| [`ops/INSTALL-AND-SYSTEMD.md`](ops/INSTALL-AND-SYSTEMD.md) | **Install, systemd units, timers and state** — paths, deploy flow, unit/timer table, verification, rollback, troubleshooting | current |
| [`ops/HOOKS.md`](ops/HOOKS.md) | **Hooks — search and insert into amem** — the Hermes hook set (gate/pre/ledger/write), contracts, telemetry, sync and troubleshooting | current |
| [`ops/MCP.md`](ops/MCP.md) | **MCP — the tool surface at /mcp and the stdio bridge** — connection, auth, 19 tools, Hermes bridge, behaviour notes | current |
| [`ops/OPUS-REVIEW-fullreview-plan-2026-12-16.md`](ops/OPUS-REVIEW-fullreview-plan-2026-12-16.md) | **Opus whole-codebase review (2026-12-16)** — findings F01–F25, optimizations O1–O10, measurements M1–M10, gate blindness | review |
| [`ops/OPUS-REVIEW-improvements-plan-2026-12-16.md`](ops/OPUS-REVIEW-improvements-plan-2026-12-16.md) | **Opus improvements plan (2026-12-16)** — I-01–I-17, experiments R0–R5, retire list, ordering | review |
| [`ops/REVIEW-TRACKING-2026-12-16.md`](ops/REVIEW-TRACKING-2026-12-16.md) | **Review tracking (2026-12-16)** — every finding/proposal from the two Opus plans (F01–F25, O1–O10, M1–M10, I-01–I-17, R0–R5) mapped to a state with evidence | review |
| [`ops/PRODUCTION-READY-ROADMAP-2026-12-16.md`](ops/PRODUCTION-READY-ROADMAP-2026-12-16.md) | **Path to production ready — work packages (2026-12-16)** — WP-0..WP-7 with evidence, steps and closure verification | current |
| [`ops/AMEM-OUTAGE-2026-12-13.md`](ops/AMEM-OUTAGE-2026-12-13.md) | **AMEM-OUTAGE-2026-12-13 — the memory service stopped serving and took every agent's tools with it** — **Status**: incident closed (service restored), causes recorded, spec-28 open for the durable fix. | reference |
| [`ops/AMEM-PERFORMANCE-ANALYSIS-2026-12-15.md`](ops/AMEM-PERFORMANCE-ANALYSIS-2026-12-15.md) | **amem performance analysis — is a new engine the way?** — **Date**: 2026-12-15. **Source of the question**: the operator pasted an option list (replace/evolve the redb | reference |
| [`ops/CODE-GRAPH-PERFORMANCE-OPTIONS-2026-12-16.md`](ops/CODE-GRAPH-PERFORMANCE-OPTIONS-2026-12-16.md) | **Making the amem code graph faster — the four-layer recipe against what amem measures** — **Date**: 2026-12-16. **Question** (operator, verbatim): «analise e documente a analise abaixo, veja se ha alguma | reference |
| [`ops/CONCEPT-GRAPH.md`](ops/CONCEPT-GRAPH.md) | **The concept graph — a derived view of items** — **Status**: current as of 2026-09-22 (spec-05, commit c833e5d) | current |
| [`ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`](ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md) | **Deploying the opt-in entity-graph lane (2026-09-27)** — **One sentence:** production now runs a binary that *contains* the entity-graph lane built in | reference |
| [`ops/DISASTER-RECOVERY.md`](ops/DISASTER-RECOVERY.md) | **Disaster recovery — restore from backup** — Companion to ../ARCHITECTURE.md §11 (the archive, and the | current |
| [`ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md`](ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md) | **F15 — the code graph of amem against demo-repo graph on demo-repo** — **Date**: 2026-12-15. **Repo under measurement**: /projects/demo-repo (316 .rs files). | reference |
| [`ops/HANDOFF-ARCHIVE-2026-12-16.md`](ops/HANDOFF-ARCHIVE-2026-12-16.md) | **HANDOFF archive — everything up to 2026-12-16** — This is the previous HANDOFF.md (kept verbatim for history; the current handoff is | historical |
| [`ops/HERMES-GRAPH-CONTEXT-HOOK.md`](ops/HERMES-GRAPH-CONTEXT-HOOK.md) | **The Hermes hook that injects graph context (2026-09-27, rebalanced 2026-09-28)** — **One sentence:** every model call in Hermes now receives a block of typed entity-graph context for | reference |
| [`ops/KNOWLEDGE-PRESERVATION.md`](ops/KNOWLEDGE-PRESERVATION.md) | **Knowledge preservation — a hard rule, not a preference** — **User directive (2026-09-20, verbatim):** *"its mandatory not to loose any | current |
| [`ops/HOST-NATIVE-CUTOVER.md`](ops/HOST-NATIVE-CUTOVER.md) | **HOST-NATIVE-CUTOVER.md — runnable procedure** — Executable companion to | historical |
| [`ops/MEASUREMENT-HARNESS.md`](ops/MEASUREMENT-HARNESS.md) | **Memory-quality evaluation — the measurement harness** — **Status**: current as of 2026-09-22 (commit 268c0e7) | current |
| [`ops/MEMORY-SYNTHESIS.md`](ops/MEMORY-SYNTHESIS.md) | **Memory synthesis — items that generalise other items** — Companion to ARCHITECTURE.md §6 (consolidation) and | current |
| [`ops/OBSERVABILITY.md`](ops/OBSERVABILITY.md) | **Observability — the metrics series** — Companion to ARCHITECTURE.md §10 and | current |
| [`ops/OLLAMA-CLOUD-COST-AND-LIMITS.md`](ops/OLLAMA-CLOUD-COST-AND-LIMITS.md) | **Ollama Cloud: cost, quota, and per-model usage** — **Written**: 2026-09-20 · **Status**: measured against the live API | reference |
| [`ops/OPERATOR-DECISIONS-2026-12-16.md`](ops/OPERATOR-DECISIONS-2026-12-16.md) | **Operator decisions — 2026-12-16 (the 6 open questions of the closing round)** — The operator was given six open questions with options; the decisions below are his (message of | reference |
| [`ops/OPS-017-WRITE-PATH-2026-12-16.md`](ops/OPS-017-WRITE-PATH-2026-12-16.md) | **OPS-017 — the write path, measured** — **Date**: 2026-12-16. **Question** (Opus review Q5 / analysis §2.4): before any storage-engine discussion, | reference |
| [`ops/OPUS-REVIEW-codebase-2026-12-16.md`](ops/OPUS-REVIEW-codebase-2026-12-16.md) | **amem — whole-codebase review for defects and optimizations (2026-12-16, HEAD 22a1caf)** — The operator asked: *«podemos tambem chamar uma analise ao opus para rever toda a codebase do amem. a procura de otimizações e possiveis defeitos»*. | review |
| [`ops/OPUS-REVIEW-graph-functional-2026-12-15.md`](ops/OPUS-REVIEW-graph-functional-2026-12-15.md) | **OPUS REVIEW — what is missing for the graph to be fully functional** — *Analysis only. Repo /projects/amem @ 621d4f0 plus uncommitted spec-33 WIP. Live service http://192.0.2.10:7420. Measured 2026-12-15.* | review |
| [`ops/OPUS-REVIEW-rereview-2026-12-16.md`](ops/OPUS-REVIEW-rereview-2026-12-16.md) | **Re-review: amem entity/code graph closure pass (2026-12-15/16), NEED-004 + F4..F15** — *Read-only. Repo /projects/amem at HEAD dbe1dae, clean tree. Live service http://192.0.2.10:7420. Measured 2026-12-16.* | review |
| [`ops/PRODUCTION-READINESS-2026-12-16.md`](ops/PRODUCTION-READINESS-2026-12-16.md) | **Production readiness — detailed analysis (2026-12-16)** — Evidence base: commits up to 14bbb99, gate green (#94), 65 test binaries / 607 tests, live | current |
| [`ops/QUEUE-MASTER.md`](ops/QUEUE-MASTER.md) | **QUEUE-MASTER — amem** — **Rule**: every row has an id, a state, a criterion and an evidence path. State lives in the row, never in the id. | register |
| [`ops/PRODUCTION-GAPS-2026-12-18.md`](ops/PRODUCTION-GAPS-2026-12-18.md) | **What is still missing for production (2026-12-18 night)** — open items: clean night (then three), rebuild cutover (operator window), off-device copy + retention, code.redb verification limits, A7 hardening, operator decisions, certificate checklist | open |
| [`ops/RETIRED-two-process-topology.md`](ops/RETIRED-two-process-topology.md) | **RETIRED: the two-process topology (and why it failed)** — **Status**: **RETIRED 2026-09-20** by spec-01 Phase 2. Replaced by the | historical |
| [`ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md`](ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md) | **Session record — the whole-codebase review, its specs, and the spec-runner standard (2026-09-27/28)** — **Scope**: one continuous session. It produced (a) a frontier review of the entire repository, (b) a set of | historical |
| [`ops/SINGLE-PROCESS-TOPOLOGY.md`](ops/SINGLE-PROCESS-TOPOLOGY.md) | **Single-process topology (spec-01 Phase 2)** — **Date**: 2026-09-20 · **Spec**: specs/01-idle-time-condensation-v1.md, Phase 2 | current |
| [`ops/USING-AMEM-FROM-A-NEW-CONTAINER.md`](ops/USING-AMEM-FROM-A-NEW-CONTAINER.md) | **Using amem from a NEW container** — **Goal**: a fresh container should be able to talk to amem in one step, with no | current |
| [`ops/USING-AMEM.md`](ops/USING-AMEM.md) | **Using amem — install and operation** — **Audience**: whoever installs, runs, or calls amem. | current |
| [`ops/WRITE-STAGE-TIMERS-2026-12-16.md`](ops/WRITE-STAGE-TIMERS-2026-12-16.md) | **Write-stage timers — what is in a ledger write (Opus review 2026-12-16, M4)** — Command: cargo run -p agent-memory-core --all-features --example write_stage_timers | reference |
| [`ops/XTASK-AND-GATE.md`](ops/XTASK-AND-GATE.md) | **xtask and the gate** — xtask (directory xtask/, a standalone package outside the workspace so cargo metadata | current |
| [`ops/host-native-migration-caveats.md`](ops/host-native-migration-caveats.md) | **amem on host — caveats, and the path off the container** — **Status**: **CUTOVER DONE — 2026-09-20.** amem runs natively on host under | historical |
| [`ops/single-process-deploy-caveats.md`](ops/single-process-deploy-caveats.md) | **Caveats — deploying the single-process amem (spec-01 Phase 2)** — **Status**: **CUTOVER DONE — 2026-09-20, verified on the host.** The single | reference |
| [`ops/spec31-graph-walk-20261215.md`](ops/spec31-graph-walk-20261215.md) | **spec-31 R5 — a walk on the real store, recorded 2026-12-15T09:32:46Z** — Host: hermes · service: amem at http://192.0.2.10:7420 (systemctl --user, unit amem.service) | reference |

## docs/04-development — analysis and developer notes

| Doc | Title / summary | Status |
|---|---|---|
| [`04-development/2026-12-16-functional-modules-refactor-plan.md`](04-development/2026-12-16-functional-modules-refactor-plan.md) | **Functional-module refactor plan** — target crates (graph, llm, eval), seams, moves, step sequence R-0..R-8, risk register | current |
| [`04-development/2026-09-25-external-research-graph-retrieval.md`](04-development/2026-09-25-external-research-graph-retrieval.md) | **External research — graph-assisted retrieval, and what it says about amem's concept graph** — **Date**: 2026-09-25 | analysis |
| [`04-development/2026-12-16-crates-architecture-analysis.md`](04-development/2026-12-16-crates-architecture-analysis.md) | **Crates-folder architecture analysis (2026-12-16)** — crate snapshot, DAG, subsystem split, findings A1–A7, ARCH-001/002 proposals | current |
| [`04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`](04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md) | **amem — Detailed Improvement Report (analysis only)** — *Author: Claude (Opus 5.5), orchestrating three read-only Sonnet explorers · 2026-09-28 · repo /projects/amem @ ad54c97 (branch experiment/auto-202... | review |
| [`04-development/2026-09-28-graph-consumption-certification.md`](04-development/2026-09-28-graph-consumption-certification.md) | **Graph insights — CONSUMPTION certification (2026-09-28)** — **Question asked:** are graph insights *consumed* by Hermes (or pi / Claude), or only injected? | analysis |
| [`04-development/2026-09-29-g5-order-averaged-verdict.md`](04-development/2026-09-29-g5-order-averaged-verdict.md) | **G5, judged in BOTH orders — the order-averaged verdict (spec-17, 2026-09-29)** — The G5 verdict on record (+0.44 on the clean population, bar >= +0.50) came from 13-grade-via-claude.py, | analysis |
| [`04-development/2026-09-29-graph-production-readiness-and-graphrag-comparison.md`](04-development/2026-09-29-graph-production-readiness-and-graphrag-comparison.md) | **What is missing for a production-ready graph, and how we compare to a generic GraphRAG** — **Date**: 2026-09-29 · **Author**: orchestrator (claude) · **Status**: assessment, no code change | analysis |
| [`04-development/2026-10-03-graphrag-intervention-ledger.md`](04-development/2026-10-03-graphrag-intervention-ledger.md) | **The GraphRAG intervention — 2026-09-29 → 2026-10-03** — **Status:** closing. This is the single document for the arc whose goal is *"a fully functional | analysis |
| [`04-development/analysis-dreaming-and-pii-comparison.md`](04-development/analysis-dreaming-and-pii-comparison.md) | **amem — idle-time condensation, pii-memory comparison, and a dreaming benchmark** — Analysis-only note. Sources: crates/core/src/{consolidate,conflict}.rs, crates/core/src/llm/mod.rs, and /projects/pi-improved/crates/pii-memory/src... | analysis |
| [`04-development/research-memory-synthesis-self-improvement-and-automation.md`](04-development/research-memory-synthesis-self-improvement-and-automation.md) | **Memory synthesis, self-improvement, and pipeline automation** — **Status**: research + decision document. No code. For review. | current |

## docs/01-research — research notes

| Doc | Title / summary | Status |
|---|---|---|
| [`01-research/2026-12-13-codebase-indexing-prior-art.md`](01-research/2026-12-13-codebase-indexing-prior-art.md) | **Prior art for indexing a codebase into amem — three decisions the literature settles** — **Date**: 2026-12-13 · **Project**: /projects/amem · **Serves**: NEED-006 (index codebases) and NEED-007 (update the subgraph) | analysis |

## docs/ — root-level documents

| Doc | Title / summary | Status |
|---|---|---|
| [`04-codebase-audit.md`](04-codebase-audit.md) | **Codebase audit — reachability of every public function** — **2026-09-24** · verified against the tree at 2284d80 · tool: deploy/audit-reachability.py | review |

## specs/ — numbered specifications

| Spec | Title / summary |
|---|---|
| [`01-idle-time-condensation-v1.md`](../specs/01-idle-time-condensation-v1.md) | **amem — spec-01: idle-time condensation v1** — Every claim below was checked by reading the code on 2026-09-19 before writing this spec. |
| [`02-truncation-and-holds-hardening.md`](../specs/02-truncation-and-holds-hardening.md) | **amem — spec-02: truncation recovery, holds inbox hardening, counter parity** — (a truncated merge can overwrite a live item) plus the review's ranked defects. |
| [`03-retention-law-and-protected-items-SHARED.md`](../specs/03-retention-law-and-protected-items-SHARED.md) | **amem — spec-03 SHARED: conventions binding every part** — Every part of spec-03 references this file instead of restating it. If a part |
| [`03-retention-law-and-protected-items-part1.md`](../specs/03-retention-law-and-protected-items-part1.md) | **amem — spec-03: Retention law and protected items (part 1/3)** — **Part 1 — protection + observability.** Adds a pinned tag convention and one |
| [`03-retention-law-and-protected-items-part2.md`](../specs/03-retention-law-and-protected-items-part2.md) | **amem — spec-03: Retention law and protected items (part 2/3)** — **Part 2 — the retention law.** Replaces the single global half-life with a |
| [`03-retention-law-and-protected-items-part3.md`](../specs/03-retention-law-and-protected-items-part3.md) | **amem — spec-03: Retention law and protected items (part 3/3)** — **Part 3 — stop the hard-delete.** Enables a long archive grace period so nothing |
| [`04-read-side-usage-counters.md`](../specs/04-read-side-usage-counters.md) | **amem — spec-04: read-side usage counters (USAGE table)** — machine recurrence. **Nothing records whether a memory was ever USED**, so |
| [`05-concept-graph-derived-from-items-part1.md`](../specs/05-concept-graph-derived-from-items-part1.md) | **Spec: concept graph v2 — part 1 of 3 (extraction)** — **Project**: /projects/amem |
| [`05-concept-graph-derived-from-items.md`](../specs/05-concept-graph-derived-from-items.md) | **Spec: concept graph v2 — derive from live items, correct extraction, bounded size** — **Project**: /projects/amem |
| [`06-usage-driven-retention.md`](../specs/06-usage-driven-retention.md) | amem — spec-06: usage-driven retention (consume the USAGE counters) |
| [`07-memory-synthesis.md`](../specs/07-memory-synthesis.md) | amem — spec-07: memory synthesis (register C39 stage 6) |
| [`08-condense-before-evict.md`](../specs/08-condense-before-evict.md) | amem — spec-08: condense before evict (S5) |
| [`09-graph-lane-a-harness-that-can-see-the-lane-and-a-df-that-counts-items.md`](../specs/09-graph-lane-a-harness-that-can-see-the-lane-and-a-df-that-counts-items.md) | **amem — spec-09: Graph lane: a harness that can see the lane, and a df that counts items** — observe it; every later stage of the re-plan depends on this landing first. |
| [`10-graph-lane-pair-the-arms-and-fix-the-round-trip.md`](../specs/10-graph-lane-pair-the-arms-and-fix-the-round-trip.md) | **spec-09 AMENDMENT — implement opus's ordered fixes 1–5** — Append this as **spec-09b** (specs/10-graph-lane-pair-the-arms-and-fix-the-round-trip.md). |
| [`11-graph-stage7-thematic-family-recall.md`](../specs/11-graph-stage7-thematic-family-recall.md) | **Spec: concept graph — stage 7, the thematic (family) recall gate** — **Project**: /projects/amem |
| [`12-entity-graph-gate-and-surface.md`](../specs/12-entity-graph-gate-and-surface.md) | **amem — spec-12: the entity-graph lane's own gate, its judge population, and its opt-in surface** — tests are ungated, its graded-answer harness reports a confounded denominator, and no caller can |
| [`13-extraction-and-judged-g5-via-claude-code.md`](../specs/13-extraction-and-judged-g5-via-claude-code.md) | **amem — spec-13: complete the extraction and run the judged G5 — through Claude Code** — entities because their extraction died on ollama-cloud HTTP 429, and ollama-cloud is at **100% of |
| [`14-cron-consolidation-failures-must-be-visible.md`](../specs/14-cron-consolidation-failures-must-be-visible.md) | **amem — spec-14: consolidation failures must be visible (log the API error, keep the body)** — Both CONFIRMED by reading on 2026-09-27 (HEAD ad54c97): |
| [`15-injected-block-carries-memories-not-headlines.md`](../specs/15-injected-block-carries-memories-not-headlines.md) | **amem — spec-15: the injected block must carry memories, not headlines** — CONFIRMED by reading ~/.hermes/hooks/agent-memory-pre.sh on 2026-09-27 (allowlist entry approved that day): |
| [`16-repo-must-reproduce-production.md`](../specs/16-repo-must-reproduce-production.md) | **amem — spec-16: the repo must reproduce production (deploy drift)** — CONFIRMED by reading on 2026-09-27 (HEAD ad54c97): |
| [`17-rejudge-g5-in-both-orders-before-deciding-the-graph-lane.md`](../specs/17-rejudge-g5-in-both-orders-before-deciding-the-graph-lane.md) | **amem — spec-17: re-judge the 40 G5 materials in BOTH orders before any product decision on the graph lane** — 13 decisive questions **slot B won 10**; graph in slot B (no swap) **6W/0L**; graph in slot A **2W/2L** plus 2 |
| [`18-recall-pool-topic-scope-and-bookkeeping-hygiene.md`](../specs/18-recall-pool-topic-scope-and-bookkeeping-hygiene.md) | **amem — spec-18: recall must not waste top-3 slots on bookkeeping, and the pool scope is a measured decision** — ("TASK START … got 3 hits"), the model loses knowledge *and* pays tokens for the loss. This is the highest-ranked |
| [`19-status-must-not-call-a-failed-night-ok.md`](../specs/19-status-must-not-call-a-failed-night-ok.md) | **amem — spec-19: the daily status must not report a failed night as ok** — nothing *tells anyone*, so a failed night still reads as a good one. |
| [`20-status-must-survive-repeated-failures.md`](../specs/20-status-must-survive-repeated-failures.md) | **amem — spec-20: the failure alert must survive repeated failures** — outage it exists to catch. Found by the verification review, demonstrated end to end, and confirmed here by |
| [`21-mcp-tool-failures-must-be-visible.md`](../specs/21-mcp-tool-failures-must-be-visible.md) | **amem — spec-21: an MCP tool failure must be visible** — JSON-RPC result carrying {"error": …}, and logs nothing. An agent (which is how consolidation is normally |
| [`22-hook-skip-rules-must-mean-what-they-say.md`](../specs/22-hook-skip-rules-must-mean-what-they-say.md) | **amem — spec-22: the hook's housekeeping rules must mean what they say** — and the other skips real questions. The commit f7b977c is therefore inaccurate, which is its own defect. |
| [`23-graph-must-earn-its-place-fix-the-three-failure-classes.md`](../specs/23-graph-must-earn-its-place-fix-the-three-failure-classes.md) | **amem — spec-23: the graph must earn its place — fix the three measured failure classes** — not yet helping reliably. The report names three causes, each measured, each fixable. Fixing them is how the graph |
| [`24-graph-must-participate-in-retrieval.md`](../specs/24-graph-must-participate-in-retrieval.md) | **amem — spec-24: the graph must participate in RETRIEVAL (GraphRAG), not only in injection** — graph is structurally outside the query path. Today the graph *describes*; it does not *select*. This spec adds |
| [`25-graph-communities-and-hierarchical-summaries.md`](../specs/25-graph-communities-and-hierarchical-summaries.md) | **amem — spec-25: graph communities and hierarchical summaries** — references in crates/. Global retrieval is the one regime where the literature documents graphs beating |
| [`26-graph-multi-hop-traversal.md`](../specs/26-graph-multi-hop-traversal.md) | **amem — spec-26: graph multi-hop traversal** — on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator |
| [`27-relations-as-retrieval-targets.md`](../specs/27-relations-as-retrieval-targets.md) | **amem — spec-27: relations as retrieval targets** — but zero relations, and only 35/80 carried any relation. This spec makes relations matchable, so they can |
| [`28-the-service-states-its-phase-and-cannot-take-the-fleet-down.md`](../specs/28-the-service-states-its-phase-and-cannot-take-the-fleet-down.md) | **amem — spec-28: the service states its phase, serves before it is expensive, and cannot take the fleet down** — serving and nothing said why: systemctl reported active, the journal was silent, the port refused connections, |
| [`29-boot-is-seconds-not-an-hour.md`](../specs/29-boot-is-seconds-not-an-hour.md) | **amem — spec-29: the boot is seconds, not an hour: serve while building, persist, then parallelise** — restart: **22 236 of 39 645 vectors at 30 minutes**, rate decaying 90 → 9.7 vectors/s, projected **≈62 minutes** for |
| [`30-total-operability-plan.md`](../specs/30-total-operability-plan.md) | **amem — spec-30: total operability, ordered so the first restart is the last expensive one** — produced this order found the reason his symptom persisted for 40 days: **the graph is not compiled into the running |
| [`31-a-graph-you-can-walk.md`](../specs/31-a-graph-you-can-walk.md) | **amem — spec-31: a graph you can walk, not a list you paste** — **«que nos serve um grafo que não conseguimos navegar?»** — a graph whose only consumer is a prompt that receives a flat |
| [`32-a-restart-that-costs-seconds.md`](../specs/32-a-restart-that-costs-seconds.md) | **amem — spec-32: a restart that costs seconds, because the index was written down** — cut the build from ~56 min to **326 s** (measured: 39 645 vectors, ~121 vectors/s). Both are real, and both leave the |
| [`33-codebase-indexing-in-amem.md`](../specs/33-codebase-indexing-in-amem.md) | **amem — spec-33: indexing a codebase into amem** — graphify, e outros, isso poderia ser uma feature do amem!»* and the standing decision of 2026-12-02 — the code |
| [`34-entity-graph-snapshot.md`](../specs/34-entity-graph-snapshot.md) | **Spec 34 — The entity graph in memory, and a release deploy** — **Status**: implemented 2026-12-15; gate + deploy pending when this file was written. |

## Rules for this tree

- **One fact, one place.** Link to it rather than restating it; a restated fact is a future stale fact.
- **Say what is true now, and mark dated material as dated.** Retired designs are kept, labelled — never reading as current.
- **New ops doc** → `docs/ops/`; **new analysis** → `docs/04-development/`; **new research** → `docs/01-research/`; then regenerate this index.
- **Current state**: `HANDOFF.md` · **Open work**: `docs/ops/QUEUE-MASTER.md` · **Readiness analysis**: `docs/ops/PRODUCTION-READINESS-2026-12-16.md` · **Gate**: `docs/ops/XTASK-AND-GATE.md`.

| [`docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`](ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md) | Review report (OPUS-REVIEW-context-quality-paper-2026-12-17) |
| [`docs/ops/OPUS-REVIEW-production-readiness-2026-12-18.md`](ops/OPUS-REVIEW-production-readiness-2026-12-18.md) | Review report (OPUS-REVIEW-production-readiness-2026-12-18) |
| [`ops/PAPER-PROTOCOLS-2026-12-17.md`](ops/PAPER-PROTOCOLS-2026-12-17.md) | Paper protocols P1 (deployed push-memory A/B) and P2 (order-balanced judged gates) — pre-registered designs (OPS-028/OPS-029) |
| [`ops/DEF-054b-TABLE-STATS-2026-12-18.md`](ops/DEF-054b-TABLE-STATS-2026-12-18.md) | DEF-054b per-table measurement: code graph is 84.2 % of stored bytes; rebuild projection | measurement |
