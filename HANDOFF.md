# HANDOFF — agent-memory (`amem`)

**Current state (2026-12-18 night, commit `f216404`, gate #177 green, deployed `0.1.0+f216404`).**
The service is live: 43 5xx live items (1 890 knowledge, 39 4xx telemetry, 2 157 review-inbox rows
excluded from the knowledge population), entity graph 31 233 entities / 76 156 relations over 4 code
repos (pi-improved, amem, orki-ng, laya-rs), refreshed by commit hooks + a 2-min timer; graph
coverage 46.1 % of the true knowledge population (871 of 1 890; denominator fixed in spec-46).
Search 40–55 ms on `_all` (k=10). 76 test binaries / 686 tests with `--all-features`. Every source
file under `crates/` is ≤450 lines. `/v1/health` status is `degraded` RIGHT NOW because the
scheduled jobs report honestly: consolidation 05:30 ERROR (B1 still open), consolidate-health 07:00
ERROR (cascade), backup 17:29 manually verified but its log entry is 12-17 (unit now sets
AMEM_BACKUP_LOG; 05:30 will log).

The host runs the unit from `~/.config/amem/amem.json` (`--config`; secrets inline, 0600); all
scheduled jobs are binary subcommands: consolidate 05:00, backup --verify 05:30, no-loss-gate
05:45, consolidate-health 07:00, metrics-append 08:05 (UTC), plus `amem job canary`. The Hermes
pre/ledger hooks (live + `deploy/hermes/agent-memory-pre.sh`) do task-anchored queries on topic
`_all`, exclude `workspace/activity/*` telemetry, take relations from the lane call, inject the
post-edit code-impact note once, and log `qclass`/`tel_slots`/`keys`.

## What landed 2026-12-17 → 2026-12-18

- `amem.json` + `amem config show|check` (NEED-019) and the host migrated to the config file.
- `amem job consolidate|consolidate-health|no-loss-gate|canary|backup` — the whole scheduled set
  is now in the binary (DEF-038, OPS-024); scripts archived in `scripts/archive/`.
- Opus review `docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md` (full report + next
  actions in amem `amem/review/context-quality-paper-2026-12-17/`): measured what is injected
  (vacuous queries 47.5 %, telemetry 60.8 % of slots, recency dominance, hook 1.3–1.9 s, 16 live
  MCP tools, code graph empty). Queue rows DEF-043..050, NEED-021, OPS-026..030.
- Fixes deployed from it: task-anchored query + low-content skip/reuse (DEF-043); telemetry
  exclusion k=10→3 (DEF-044); honest graph header + one lane call (DEF-045); 3 MCP tools
  registered + `instructions` = 19 → later 22 (DEF-046); `_all` topic = cross-topic search
  (DEF-047); `X-Amem-No-Track` eval scope + hook M0 log fields (OPS-026); knowledge-only no-loss
  rate (OPS-027); gold set 40 → 80 questions, 56 traffic-drawn (OPS-027/029).
- NEED-021 (product slice): `code_symbols`, `code_callers`, `code_impact` MCP tools + core
  `code_impact.rs`; `GET /v1/code/:repo/impact?file=`; ledger hook writes a post-edit impact
  note, pre hook injects it once. Code graph populated for amem (317 files), orki-ng (321),
  laya-rs (62), pi-improved (3 575) after DEF-050 batching (4 MiB / 100 files per POST).
- Paper protocols authored: `docs/ops/PAPER-PROTOCOLS-2026-12-17.md` (P1 deployed push-memory
  A/B; P2 order-balanced judged gates).


## Production-ready batch 2026-12-18 evening (specs 39-50)

- **spec-39/40 (B1/B2)**: consolidation lanes/timing/cancel + honest summary; no-loss probe
  telemetry path. Consolidation pass without LLM measured 213 s on a copy (a clean 05:00 run is
  still to be observed).
- **spec-41 (DEF-058 prep)**: sparse copy + space guard + per-table digests + `backup --verify`.
- **spec-42 (DEF-054b)**: `amem store rebuild` engine (copy live rows/vectors into a fresh redb,
  count + digest gate) — ready; the cutover is a scheduled stop window (operator decision).
- **spec-43 (DEF-063)**: indexer respects `.gitignore` + `--exclude` (ignore crate); pi-improved
  869 files (was 3 644 from `_repos/`), graph 30 951/75 557 at the time.
- **spec-45 (DEF-067A)**: `amem job code-refresh` (HTTP ingest), `code.repos` config, post-commit/
  merge/checkout hooks (`scripts/install-code-hooks.sh`), systemd timer 2 min.
- **spec-44/46/47**: deploy-history retention; **DEF-066 fixed** — knowledge population excludes the
  2 157 `amem-hold/*` review-inbox rows (no vector/fulltext/graph by spec-02 R5) and coverage
  denominator follows; **backup now takes a consistent online snapshot** via
  `POST /v1/store/export` (one read transaction inside the service; `AMEM_EXPORT_DIR` policy; the
  job refuses on export failure, manifest `live_items` = snapshot's own count, `snapshot=service-
  export`). Live 17:29Z: backup 540.5M items=43513; verify ok restored+served 43513==manifest,
  16/16 digests, 17 s. The export is compact vs the 3.2 GB live file — the rebuild will shrink it.
- **spec-48/49 (DEF-066 part 2/3)**: wider candidate window when telemetry excluded (no effect on
  the metric; kept for starvation) and **identity-term evidence beats recency decay**
  (`query_term_evidence` over key+tags only; `effective_decay = decay.max(evidence)`; spec-06
  used>5x-unused still holds). Live 18:00Z: no-loss gate **PASSED** — rate=0.004420
  knowledge_rate=0.046561 threshold=0.17 total=41399 knowledge_total=1890 unreachable=88.
- **spec-50 (B3)**: `/v1/health` `maintenance` block from the job state logs (`AMEM_STATE_DIR`),
  `status: degraded` when a job failed/stale; `amem-alert.service` + `OnFailure=` on 5 job units
  (host installed, `.bak-20261218T1818Z`); `amem-backup.service` now sets `AMEM_BACKUP_LOG`.
- **spec-51 (DEF-067B, 2026-12-18 night)**: the code graph moved into its own **`code.redb`**
  opened alongside the main store (`CodeRedbStore` + `CodeGraphStore` seam; one-time migration
  copies byte-exact, verifies, then deletes from main; `mentions` stay in main; ONE merged
  snapshot). Live: 22 734 code entities / 60 812 relations / 1 614 code_files moved; graph totals
  unchanged 31 361 / 76 388; backup exports both files and verify passes 16+16 digests
  (`code_digest.entity=22734`, main `digest.entity=8627`).
- Open gaps are itemised in `docs/ops/PRODUCTION-GAPS-2026-12-18.md` (checklist + acceptance + operator decisions). Open after this batch: clean nightly consolidation run (needs the 05:00 run; B1), rebuild cutover
  stop window (operator; main export 515M + code 258M already compact), A7 minors (compact behind
  a flag, DEF-048 hook latency, flakes DEF-064/065), off-device backup copy + retention policy
  decision.

## Production-ready batch 2026-12-18 (specs 35-38, all landed, gates #140-#147)

- **spec-35 (DEF-052)**: nightly consolidate LLM pass is bounded — `llm_max_calls` (job default
  150) and `llm_deadline_secs` (job default 1200) on ConsolidateOptions; enhancer skips calls
  (never counts them made or as call_failures), report fields `llm_budget_skipped` /
  `llm_deadline_hit` on REST + MCP, `consolidate-health` knows them. Watch the 05:00 run.
- **spec-36 (DEF-053)**: retrieval excludes telemetry (`workspace/activity/*`) by default
  (`retrieve_semantic_with` / `search_with_type_with` false; REST `include_telemetry=1|true|yes`);
  `retrieve_for_topic`, `retrieve_by_tag`, `get_item` unchanged. Verified live (default excludes,
  `=1` returns ledger rows). The 05:45 no-loss gate will show the new knowledge_rate.
- **spec-37 (DEF-051)**: coverage_split counts only live knowledge keys (was ratio 1.357; live
  now 0.2777 = 1120/4033); no-loss summary and failure headline report both rates and name the
  rate that failed.
- **spec-38 (DEF-054)**: health `store.redb_bytes` (live 4.295 GB) and `redb_bytes_per_item`;
  backup manifest `redb_bytes=`; `POST /v1/store/compact` + `amem job compact`. Measured: redb
  2.6.3 compact() returns true but does NOT shrink this store (closed file 4.7 → 8.9 MB on the
  integration workload; repeat compact false). Do NOT run compact on production; reclaiming
  space is **DEF-054b** (rebuild path) in QUEUE-MASTER.

## Opus production-readiness review 2026-12-18 — verdict: NOT production ready

`docs/ops/OPUS-REVIEW-production-readiness-2026-12-18.md` (+ amem `amem/review/prodready-2026-12-18/`).
New facts that change the picture: consolidation has failed **49 consecutive nights** (last ok
2026-10-30) because Steps 1-1b scan O(n^2) pairs over `workspace` (39,966 items, 38,913 telemetry) with
no await until Step 2 — the LLM budget of spec-35 is beside the point; spec-36 makes the no-loss gate's
GLOBAL rate fail by construction (~0.89-0.95) because its probe now excludes telemetry while the global
population keeps 38.9k telemetry rows; 49 red mornings never alerted anyone; the redb growth is allocator
doubling coincident with code-graph indexing (entities 159,548 / relations 483,700 — the numbers in the
old section below are stale), and the live file is sparse (2.3 GB allocated vs 4.29 GB apparent); backups
copy a hot file at full size each night against 43 GB free. Ranked blockers B1-B6 and the ordered actions
A1-A7 (spec-39/40 = DEF-055/056; alerting DEF-057; backups DEF-058; rebuild DEF-054b; residual DEF-059..062)
are in `docs/ops/QUEUE-MASTER.md`. Predictions for the 2026-12-19 night are recorded there (A1).

## N1-N3 executed 2026-12-18 (after the second Opus analysis)

- **N1 done**: moved 3.8 GB of September backup copies (pre-move, pre-native, quiescent, predeploy)
  from /podman backups to `/var/tmp/amem-backups-archive-20261218` on the root LV.
- **N2 done (dry-run)**: pi-improved index scope measured — 6,200 `.rs` under the indexer's rules:
  5,324 `_repos/` (third-party clones), 822 `crates/`, 37 `xtask/`, 54 scratch/benchmarks; the
  3,644 stored files are ALL `_repos/` (0 own crates) and were a truncated index (300 s timeout).
  `.gitignore` ignores `_repos/` and `scratch/`; the walker ignores `.gitignore` (DEF-063/spec-43).
- **N3 done (spec-41, DEF-058)**: deployed `0.1.0+bd6129b` — sparse-aware backup copy, free-space
  guard (max(3x allocated, 10% volume)), per-table digests in manifest + verify, no-loss scratch
  copy same, traits `FileCopier`/`SpaceProbe`/`TableDigester` injected (`Deps`/`run_with`).
  Live: guard refused (free 31.2 GB vs required 67.3 GB on /podman, exit 2, no generation);
  verify-only on the 12-17 legacy generation ok (0 digests compared).
- **Disk resolved 2026-12-18**: shared target stale variants pruned (187 GB), `~/.local/bin` tidied
  (116 archives / 5.79 GB moved to `/var/tmp/lnx-local-bin-retired-20261218` with MANIFEST.tsv),
  `_trash` >15 d emptied via safe-remove. `/podman` 96 % -> 67 % (201 GB free); the backup guard
  now passes and the 05:30 timer can run again. Deploy tracking/retention: spec-44.
- **Disk emergency (history)**: `/podman` free fell 40 -> 31 GB in ~40 min (non-amem
  consumers: pi-improved 61 GB, cargo target). While free stays below 67.3 GB the nightly 05:30
  backup REFUSES by design (fail-safe). Existing backups remain; a decision is needed — free
  space on /podman or change the reserve policy.

## N5 done 2026-12-18 (spec-43, deploy `0.1.0+ee3d86d`)

- Walker honours `.gitignore` (ignore crate) + `--exclude`; `amem index pi-improved --purge` stored 869 own
  files (crates 827, xtask 37, benchmarks 5, `_repos/` 0), 11,941 defs, 34,866 edges.
- Graph after purge: 30,951 entities / 75,557 relations (was 159,548 / 483,700). code_impact returns
  matched own symbols.

## N4 progress 2026-12-18

- **A2 measurement**: no-LLM consolidation on the 12-18 copy has been running > 41 min (single core,
  no per-step logs) — the LLM is not the bottleneck; the synchronous pair lanes are (B1 confirmed).
- **spec-40 (DEF-056) landed + deployed `0.1.0+d3c9f2d`**: knowledge probed on the default path,
  telemetry via `include_telemetry=true`, cache keyed by (query, flag). Live gate: global
  `unreachable_rate=0.0609` (was predicted 0.89–0.95), but `knowledge_rate=0.5908` → REGRESSION,
  now the informative number. Tracked **DEF-066** (real knowledge retrieval defect and/or HNSW
  rebuild race before probing); threshold unchanged.
- **spec-39 live 15:31Z (deploy `0.1.0+2ca5adc`)**: same copy pass now 213.4 s total
  (lint 0.02, lexical 8.2, cosine 0.02, conflict 180.6, decay 20.9, evict 0.09),
  pair_lanes_skipped_telemetry=119,787 (3 x 39,929), merged 3, archived 134, 0 LLM calls;
  old binary >66 min. Conflict scan still 180 s on 4,043 knowledge rows.
- **spec-39 (DEF-055) implemented in tree**: telemetry excluded from lexical/cosine/conflict pair
  lanes (`pair_lanes_skipped_telemetry`), per-step `elapsed_s` logs + `step_elapsed_s` /
  `total_elapsed_s` in the report/DTO, cancellation flag + dropped-client/error logging,
  budget-skip no longer counted as failure/decline (`MergeSynthesis`, `SynthesisAttempt::Skipped`),
  deadline re-checked inside validation tasks, consolidate-health parses real booleans and prints
  both budget counters, `TimeoutStartSec=1900`. Tests: integration_consolidate_telemetry_lanes 1,
  job::no_loss_gate 12, consolidate_health 8, consolidation wire/parity green.

## spec-45 (dynamic code graph) in tree 2026-12-18

- Operator: «o code.redb tem de ter dinamismo. tem de ser adaptado a cada commit!» /
  «o agente nao pode trabalhar com um grafo desatualizado!» / «com a possibilidade de passar um
  path para refazer apenas um projeto».
- `amem job code-refresh [--path <dir>]... [--repo <name>]` (incremental remote index per repo;
  no `--path` = every repo in `code.repos` of amem.json); git hooks post-commit/post-merge/
  post-checkout (fail-open, detached, flock) via `scripts/install-code-hooks.sh`; host timer
  every 2 minutes as backstop; token resolution arg/env/AGENT_MEMORY_BEARER_TOKEN/config/beared
  file. Host install (timer + code.repos + hooks) happens after this commit deploys.

## spec-45 live 2026-12-18T16:29Z (deploy `0.1.0+b59a147`)

- `amem job code-refresh --path <dir>` works from host and container (rc=0, ~170 ms/repo,
  remote-digest-hit when nothing changed); `code.repos` in amem.json (backup kept);
  `amem-code-refresh.timer` every 2 min — first tick refreshed all four repos (amem 1080ms,
  orki-ng 143ms, laya-rs 54ms, pi-improved 175ms); hooks post-commit/post-merge/post-checkout
  installed in pi-improved, amem, orki-ng, laya-rs and verified in both environments.
- Next for the graph: spec-46 (DEF-067 part B) — move the code tables to their own `code.redb`
  opened alongside the main store; the refresh job stays unchanged.

## Open work (ranked; register: `docs/ops/QUEUE-MASTER.md`)

1. **Nightly verification (second night)**: the 2026-12-19 05:00-08:05 UTC run is the first with
   the spec-35 LLM budget and spec-36 telemetry-excluding retrieval: consolidate must exit 0,
   no-loss-gate `knowledge_rate` must fall below 0.17 (criterion unchanged) and consolidate-health
   must see the counters. If missed: `consolidation-summary.log`, `consolidate-health.log`,
   `no-loss-gate-summary.log`, `amem job backup --list`, `journalctl --user -u amem --since '05:00'`.
2. **NEED-021 remaining**: repo-pack experiment; harness vs rust-analyzer is blocked on a
   reliable oracle (`callHierarchy/incomingCalls` returned [] at 1.95.0; WIP script in
   `/projects/_tmp/amem-context-quality-review-20261217/`).
3. **OPS-028 / OPS-029**: run P1 (needs per-request token export from Hermes — `hermes-agent`
   is not editable, measure from session transcripts instead) and P2 (80-question gold ready).
4. **DEF-004 / NEED-003**: extraction freshness ≈2.7 % — operator decides the denominator, then
   finish the entity-graph drain.
5. **DEF-037 / DEF-030 / DEF-036**: flakes under parallel load (DEF-037 root cause fixed in the
   test with a shared seed timestamp; the others open).
6. **DEF-048**: hook latency on real firings still ~0.9–1.2 s on the skip path; attribute before
   cutting.
7. **Low priority**: DEF-039..042, OPS-020, NEED-010, DEF-035, concept-graph footprint
   (NEED-014).

## Commands

```bash
cargo xtask gate              # usage-check, lint, fmt, lint-files, deps-check, doc-drift-check,
                              # features, dead-code, falsify, test, canary
cargo xtask ci                # repo-side aggregate, no live service
cargo xtask falsify           # every gate must refuse a planted defect naming the file
cargo xtask lint-files        # 450-line ratchet (baseline empty)
cargo test --workspace --all-features --no-fail-fast
```

Commits require `cargo xtask gate` on the exact tree, then
`bash ~/.config/git/hooks/gate-pass.sh` before `git commit`. Commit identity:
`Marcelo Correa <mvcorrea@gmail.com>`. Deploy: `scripts/deploy-amem.sh`. Index a repo:
`amem index <path> --base-url http://<host>:7420 --repo <name>`.

## Where things live

- Docs index: `docs/INDEX.md` · Architecture: `ARCHITECTURE.md`
- Opus context-quality review: `docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`
- Paper protocols: `docs/ops/PAPER-PROTOCOLS-2026-12-17.md` · measurement harness:
  `docs/ops/MEASUREMENT-HARNESS.md`
- Gate/xtask: `docs/ops/XTASK-AND-GATE.md`
- Install/systemd/timers: `docs/ops/INSTALL-AND-SYSTEMD.md` · hooks: `docs/ops/HOOKS.md` · MCP:
  `docs/ops/MCP.md` · config: `docs/ops/CONFIG.md` · agents: `docs/ops/AGENT-INTEGRATION.md` ·
  CI/CD: `docs/ops/CI-CD.md` · context optimisation gaps:
  `docs/ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md`
- Production readiness: `docs/ops/PRODUCTION-READINESS-2026-12-16.md` · roadmap:
  `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md` · crates analysis:
  `docs/04-development/2026-12-16-crates-architecture-analysis.md` · refactor plan:
  `docs/04-development/2026-12-16-functional-modules-refactor-plan.md`
- Previous handoff (history): `docs/ops/HANDOFF-ARCHIVE-2026-12-16.md`
