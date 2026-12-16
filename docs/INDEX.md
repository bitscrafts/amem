# amem documentation

SSOT index for this project's docs. Each fact lives in exactly one place —
link, don't duplicate.

## Where to start

| If you want to… | Read |
|---|---|
| **install or operate** the service | [`ops/USING-AMEM.md`](ops/USING-AMEM.md) |
| **call it from a new container** | [`ops/USING-AMEM-FROM-A-NEW-CONTAINER.md`](ops/USING-AMEM-FROM-A-NEW-CONTAINER.md) |
| know **what is running now** | [`ops/SINGLE-PROCESS-TOPOLOGY.md`](ops/SINGLE-PROCESS-TOPOLOGY.md) |
| know **what the entity-graph lane deploy changed** (shipped disabled, then ENABLED in production the same day — §6) | [`ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`](ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md) |
| know **what the LLM costs / what is metered** | [`ops/OLLAMA-CLOUD-COST-AND-LIMITS.md`](ops/OLLAMA-CLOUD-COST-AND-LIMITS.md) |
| avoid the **known traps** when deploying | [`ops/single-process-deploy-caveats.md`](ops/single-process-deploy-caveats.md) |
| **know what happened on 2026-09-27/28** (the whole-repo review, the specs it produced, the standardised spec runner, the re-review verdict) | [`ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md`](ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md) |
| understand **what was retired and why** | [`ops/RETIRED-two-process-topology.md`](ops/RETIRED-two-process-topology.md) |
| touch the **data** safely | [`ops/KNOWLEDGE-PRESERVATION.md`](ops/KNOWLEDGE-PRESERVATION.md) |
| see **how it behaves over time** (trends, thresholds) | [`ops/OBSERVABILITY.md`](ops/OBSERVABILITY.md) |
| **know where the graph work stands** (what is proved, what failed, what is broken on the way) | [`04-development/2026-10-03-graphrag-intervention-ledger.md`](04-development/2026-10-03-graphrag-intervention-ledger.md) |
| know what the **archive** holds and where it can be lost | [`../ARCHITECTURE.md`](../ARCHITECTURE.md) §11 / §11b |

Top-level, one level up: [`../README.md`](../README.md) (what this is, crates,
config), [`../ARCHITECTURE.md`](../ARCHITECTURE.md) (topology, module graph,
write/read/consolidation flows, redb schema), [`../HANDOFF.md`](../HANDOFF.md)
(current state, what needs attention).

## ops/ — operating the service

| Doc | Covers |
|---|---|
| [`ops/USING-AMEM.md`](ops/USING-AMEM.md) | Install, configure, the REST + MCP surface, pitfalls, verify-by-identity, operations, rollback |
| [`ops/USING-AMEM-FROM-A-NEW-CONTAINER.md`](ops/USING-AMEM-FROM-A-NEW-CONTAINER.md) | Reaching amem from a fresh container: hostnames, smoke test, client wiring, what not to do |
| [`ops/SINGLE-PROCESS-TOPOLOGY.md`](ops/SINGLE-PROCESS-TOPOLOGY.md) | The current one-process/one-port/one-store shape, before vs after |
| [`ops/single-process-deploy-caveats.md`](ops/single-process-deploy-caveats.md) | Caveats **K1–K12** for the cutover: hook unit names, ordering, lock, verification method, rollback |
| [`ops/RETIRED-two-process-topology.md`](ops/RETIRED-two-process-topology.md) | The retired design, the exact causal chain, why repair was rejected, what was given up, lessons |
| [`ops/lnx-native-migration-caveats.md`](ops/lnx-native-migration-caveats.md) | Caveats **C1–C14** for container → native: glibc, unit search precedence, store layout |
| [`ops/LNX-NATIVE-CUTOVER.md`](ops/LNX-NATIVE-CUTOVER.md) | The container→native cutover sequence (historical; superseded by `USING-AMEM.md` for day-to-day) |
| [`ops/KNOWLEDGE-PRESERVATION.md`](ops/KNOWLEDGE-PRESERVATION.md) | The pre/post gate for any operation that touches stored knowledge |
| [`ops/DISASTER-RECOVERY.md`](ops/DISASTER-RECOVERY.md) | The VERIFIED restore procedure — how to bring a backup back |
| [`ops/OBSERVABILITY.md`](ops/OBSERVABILITY.md) | The metrics series (append/backfill/report), its honesty rules, and the systemd-timer schedule that replaced a cron which silently ignored `CRON_TZ` |
| [`ops/MEASUREMENT-HARNESS.md`](ops/MEASUREMENT-HARNESS.md) | The no-loss probe, the importance-shuffle control, and their honest limits |
| [`ops/MEMORY-SYNTHESIS.md`](ops/MEMORY-SYNTHESIS.md) | Items that generalise other items: why a synthesis is an ordinary tagged item, the one permitted write path, and the division of labour between code and the model |
| [`ops/CONCEPT-GRAPH.md`](ops/CONCEPT-GRAPH.md) | The concept graph and the measured verdict that it earns no retrieval lane |
| [`ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md`](ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md) | Shipping the entity-graph lane **disabled**: what changed (build, +243 KB), what was verified (routes, flags, RSS, startup, data safety on a production snapshot, the no-loss gate), what is NOT proven, and the exact enablement steps |
| [`ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md`](ops/SESSION-2026-09-28-review-to-specs-and-spec-runner-standard.md) | The session record: the review's findings and the ten corrected premises, specs 14–19 and their state, what landed and what was re-reviewed, the six-phase spec runner with the nine defects its gate caught, production state, open items C120–C123, and the evidence index |
| [`ops/HERMES-GRAPH-CONTEXT-HOOK.md`](ops/HERMES-GRAPH-CONTEXT-HOOK.md) | The Hermes `pre_llm_call` hook that injects graph context into every model call: what it injects (with the verdict in the block), measured cost, the kill switch and fail-open behaviour, the allowlist trap (an edited hook is skipped in running sessions), and the firing ledger that proves it fires |
| [`ops/OLLAMA-CLOUD-COST-AND-LIMITS.md`](ops/OLLAMA-CLOUD-COST-AND-LIMITS.md) | **Cost vs quota vs per-model metering** — how to tell whether a model counts against the allowance (`limits.*.models`), why the `-cloud` suffix is not the criterion, and how `think` can silently return empty verdicts |

## 04-development/ — analysis and developer notes

| Doc | Covers |
|---|---|
| [`04-development/2026-10-03-graphrag-intervention-ledger.md`](04-development/2026-10-03-graphrag-intervention-ledger.md) | **THE Ledger for the GraphRAG arc (2026-09-29 → 10-03).** The goal in the user's words; a proved/not-proved table for every claim; the finding that the graph had **zero production readers**; what was built and deployed; **C139** (fix #4 silently dropped every relation — 43% → 0 of 407 — and broke the counter that would have shown it); the confound-free G5 result (**+0.375 vs a +0.50 bar**, and why that matches the published literature); the hop cost table; spec-26's incomplete judging; honest limits; and exact resume commands |
| [`04-development/analysis-dreaming-and-pii-comparison.md`](04-development/analysis-dreaming-and-pii-comparison.md) | Idle-time condensation design, "dreaming" benchmark, comparison against the pii-memory implementation (analysis only) |
| [`04-development/research-memory-synthesis-self-improvement-and-automation.md`](04-development/research-memory-synthesis-self-improvement-and-automation.md) | What "better memory synthesis" concretely means, what self-improvement requires, and how to automate the pipeline. Grounded in **75 real nightly runs** (the recovered legacy consolidation log) plus five external sources; separates tooling-for-our-work (Part A) from native product feature (Part B); 12 ranked recommendations; every decision fork logged with the options **not** taken |

## Rules for this tree

- **One fact, one place.** Link to it rather than restating it; a restated fact
  is a future stale fact.
- **Say what is true now, and mark dated material as dated.** This project has
  already been bitten by docs asserting a retired topology as current (a
  two-process architecture, a dead port, a "no code written yet" handoff). When
  something is superseded, either update it or label it — never leave it reading
  as current.
- **Retired designs are kept, not deleted.** `RETIRED-two-process-topology.md`
  is the standing example: chosen vs discarded, with the reason and the
  evidence. Deleting the discarded option loses the answer to "was this ever
  tried?".
- **New ops doc** → `ops/`; **new analysis** → `04-development/`; then add a row
  to the tables above.

| [`04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md`](04-development/2026-09-27-amem-whole-codebase-review-and-improvement-report.md) | Review report (2026-09-27): the whole-codebase review that produced specs 14–19, with its ten corrected premises |

| [`docs/ops/OPUS-REVIEW-rereview-2026-12-16.md`](docs/ops/OPUS-REVIEW-rereview-2026-12-16.md) | Review report (OPUS-REVIEW-rereview-2026-12-16) |
