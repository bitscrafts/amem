# HANDOFF — agent-memory (`amem`)

**Current state (2026-12-18, commit `6222f58`, gate green, deployed `0.1.0+6222f58` or later).**
The service is live and healthy: ≈43 900 live items, entity graph serving (13 347 entities /
27 554 relations / 170 topics), knowledge coverage 35.7 % (1 446 of 4 047; telemetry excluded by
design), search 5–8 ms, graph-context 6–10 ms, graph-lane 11–18 ms. 66 test binaries / 624 tests
with `--all-features`. Every source file under `crates/` is ≤450 lines
(`docs/ops/LINE-LIMIT-BASELINE.tsv` is empty).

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

## Open work (ranked; register: `docs/ops/QUEUE-MASTER.md`)

1. **First unattended night**: cron `db84b8ecc1f4` verifies it 2026-12-18 08:26 UTC; if it was
   missed check `consolidation-summary.log`, `consolidate-health.log`, `no-loss-gate-summary.log`,
   `amem job backup --list`, `journalctl --user -u amem --since '05:00'`.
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
