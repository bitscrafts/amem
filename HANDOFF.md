# HANDOFF — agent-memory (`amem`)

**Current state (2026-12-16, commit `14bbb99`, gate green, deployed `0.1.0+14bbb99`).**
The service is live and healthy: ≈43 500 live items, HNSW cache restored on boot in ≈1.3 s for
40 531 vectors, search 5–8 ms, graph-context 6–10 ms, graph-lane 11–18 ms. 579 tests in 63 binaries (default features; 607 in 65 with `--all-features`); `cargo xtask gate` has 13 tasks, all falsified where applicable. Every `.rs` file
under `crates/` is ≤450 lines (`docs/ops/LINE-LIMIT-BASELINE.tsv` is empty).

## What just landed (2026-12-16)

- Code index: tree-digest short-circuit (`O5`) and only-changed `CodeFileState` rows (`O6`).
- Test suite reorganised to descriptive names and folder modules; example `write_stage_timers`.
- xtask completed: `lint-files` (450-line ratchet), `deps-check` (core ← mcp ← server),
  `doc-drift-check` (HANDOFF paths + relative markdown links), falsify for every gate,
  `test` runs `--no-fail-fast`, anti-vacuity requires four landmark test binaries.
- 450-line compliance finished for every source, test and example file (inherent impl blocks
  split, inline tests moved to folder modules, `consolidate` and `entity_grade::main` phases
  extracted into helpers).

## Open work (ranked; plan: `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md`, analysis: `docs/ops/PRODUCTION-READINESS-2026-12-16.md`)

1. **DEF-032e** — compare-and-swap on `metadata.timestamp` for snapshot-based consolidation
   rewrites (lost-update window during a long consolidation).
2. **DEF-038 — nightly consolidation is failing** (`consolidate HTTP 000000` in the summary log,
   zero-byte error bodies since 2026-12-03, no `consolidation.log` since 2026-10-31; the timer
   fires 05:00 UTC).
3. **NEED-003 / DEF-004** — entity-extraction freshness (coverage ≈2.7 %); operator decides the
   coverage denominator (telemetry excluded), then finish the drain (`amem entity-graph drain`).
4. **DEF-019 / NEED-013** — HNSW rebuild overlap@10 measured 0.965 (min 0.90 vs brute force);
   documented limitation; or make the rebuild deterministic and restore the set assertion.
5. **NEED-014 (2b)** — concept graph RSS ≈1.1 GB / 6.3 M edges on 42 k items; lexical gates
   G1/G2/G3 unaddressed. Cap/monitor before enabling it in production.
6. **Flakes under parallel load** — DEF-030/033/036/037 (score bands); not loosened.

Register: `docs/ops/QUEUE-MASTER.md` · Reviews: `docs/ops/OPUS-REVIEW-codebase-2026-12-16.md`,
`docs/ops/OPUS-REVIEW-rereview-2026-12-16.md`.

## Commands

```bash
cargo xtask gate              # the authority: usage-check, lint, fmt, lint-files, deps-check,
                              # doc-drift-check, features, dead-code, falsify, test, canary
cargo xtask ci                # repo-side aggregate, no live service
cargo xtask falsify           # every gate must refuse a planted defect naming the file
cargo xtask lint-files        # 450-line ratchet (baseline empty)
cargo test --workspace --all-features --no-fail-fast
```

Commits require `cargo xtask gate` on the exact tree, then
`bash ~/.config/git/hooks/gate-pass.sh` before `git commit`. Commit identity:
`Marcelo Correa <mvcorrea@gmail.com>`. Deploy: `scripts/deploy-amem.sh`.

## Where things live

- Docs index: `docs/INDEX.md` · Architecture: `ARCHITECTURE.md`
- Gate/xtask: `docs/ops/XTASK-AND-GATE.md`
- Install/systemd/timers: `docs/ops/INSTALL-AND-SYSTEMD.md` · hooks: `docs/ops/HOOKS.md` · MCP: `docs/ops/MCP.md` · CI/CD: `docs/ops/CI-CD.md` · context optimisation gaps: `docs/ops/CONTEXT-OPTIMIZATION-GAPS-2026-12-17.md` · config: `docs/ops/CONFIG.md` · other agents: `docs/ops/AGENT-INTEGRATION.md`
- Production readiness: `docs/ops/PRODUCTION-READINESS-2026-12-16.md` · roadmap:
  `docs/ops/PRODUCTION-READY-ROADMAP-2026-12-16.md` · crates analysis:
  `docs/04-development/2026-12-16-crates-architecture-analysis.md` · refactor plan:
  `docs/04-development/2026-12-16-functional-modules-refactor-plan.md`
- Previous handoff (history): `docs/ops/HANDOFF-ARCHIVE-2026-12-16.md`
