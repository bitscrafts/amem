# amem — spec-01: idle-time condensation v1
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: memory only ever decays — nothing re-ranks what normal tasks deposit, so task start gets worse over time, not better.
- **Status**: **DONE — both phases implemented, deployed and verified.** Phase 1 (`8f519c6`) · Phase 2 (`d9fe2d6`, `54b4d3c`, `dcd34e2`), host cutover executed 2026-09-20. All 36 Exit Criteria executed against the post-restructure tree: **34 PASS**, the remaining 2 being the G1 self-check that passes once this file is committed. Caveats and rollback: `docs/ops/single-process-deploy-caveats.md`. **Note (2026-09-20):** the Phase-1 re-scoring pass this spec implements was `false` by default and the nightly cron posted an empty body, so it had **never run in production** (measured: `memories_rescored` null in 75 consecutive runs). The cron now requests it — see `deploy/cron/amem-consolidate-cron.sh`.
- **Source**: audit 2026-09-19 + user directive ("improve memory when the agents were not working … a job condensing the memory with a better importance")
- **Depends-On**: none

---

## Verified Premises

Every claim below was checked by reading the code on 2026-09-19 before writing this spec.

- `agent-memory-core/src/conflict.rs:38-64` — `ConflictDetector::detect` returns true when the concept sets share **>= 1** element AND exactly one content string contains **anywhere** a cue from the 12-entry `NEGATION_CUES` list (XOR). There is no Jaccard gate, no negation window, and no candidate cap anywhere in the file.
- `agent-memory-core/src/consolidate.rs:814-830` — every lexical conflict pair from `detector.scan(items)` is pushed into `lexical_conflict_candidates`, which at `:832-843` is merged into `all_llm_candidates` and handed to `enh.validate_conflicts(...)` at `:855-869`. Confirmed: the loose detector's output goes straight to the LLM (1 call per pair). This is the token-burn path.
- `agent-memory-core/src/consolidate.rs:875-889` — decay is the **only** thing that happens to importance in a pass: `decayed_importance = importance * temporal_decay_multiplier(timestamp, half_life_days)`; below `decay_floor` the item is archived. Nothing raises importance.
- `agent-memory-core/src/consolidate.rs:613-614` and `:753-755` — the only two writes that can raise importance, both `winner.metadata.importance.max(loser.metadata.importance)` during a merge. Confirmed monotone-decreasing otherwise.
- `agent-memory-core/src/types.rs:168-192` — `Metadata` has exactly `topic`, `related_topics`, `tags`, `scope`, `timestamp`, `importance`. **No kind field, no access count, no last-used timestamp.** No retrieval-hit counter exists anywhere in the workspace (grepped).
- `agent-memory-core/src/search.rs:81` — `temporal_decay_multiplier` = `0.5_f64.powf(age_days / half_life_days)`. `metadata.timestamp` therefore directly drives decay, archival AND query-time ranking.
- `agent-memory-core/src/store/redb_store.rs:132-175` — `store_item_impl` serialises the `MemoryItem` **verbatim** (`bincode::serialize(item)`); it does **not** rewrite `metadata.timestamp`. Re-storing an item with a modified `importance` preserves its age. This is what makes the re-scoring pass safe.
- `agent-memory-core/src/consolidate.rs:486-499` — concepts are already precomputed once per item into `concepts_by_key: HashMap<String, HashSet<String>>` before the pair loops. The recurrence signal needs no new extraction pass.
- `agent-memory-core/src/graph.rs:498-527` — `extract_concepts(content, tags)` tokenises on non-alphanumeric, lowercases, drops tokens shorter than 4 chars and stopwords, then adds `a_b` bigrams. Note the consequences for R2: a negation cue **must be scanned on the raw token stream** (``"not"``/``"no"`` are too short to survive as concepts, and `"never"` is a stopword), and cues must be matched by **word equality**, not substring — the current `contains("not")` matches "nothing", "note", "cannot".
- `agent-memory-core/src/consolidate.rs:104-126` — `ConsolidationReport` carries `conflicts_detected`, `conflicts_false_positive`, `conflicts_validated`, `llm_calls_made`. There is **no** candidate-cap field and no memory re-scored field.
- `agent-memory-server/src/routes/consolidate.rs:73` — `POST /v1/memory/consolidate` is the **sole** trigger. Grepped the whole workspace: no scheduler, no interval, no cron. Two doc comments (`client.rs:16`, `client.rs:417`) refer to a "nightly consolidation cron" that was never built.
- **Pre-existing gate debt (measured 2026-09-19, load-bearing for the Exit Criteria below).** This workspace is **not clean at baseline**: `cargo clippy --workspace --all-targets` emits **29** `warning:` lines (20 of them promoted to errors under `-D warnings`, 16 of those `result_large_err` in `consolidate.rs`), and `cargo fmt --all -- --check` reports **166** `Diff in` hunks across 34 files. Per-file rustfmt debt on the two files this spec touches: `conflict.rs` = 1 hunk, `consolidate.rs` = 13 hunks. Therefore the Exit Criteria below measure clippy and fmt **against these baselines** and require no increase — they must not demand a clean tree, which is a separate backlog and would be unsatisfiable here.

---

## Overview

A memory service's job is to make the *next* task cheaper. Today amem's consolidation pass only ever subtracts: importance is decayed, low-scoring items are archived, near-duplicates are merged, and the single upward force is `max()` between two items being merged. So the store monotonically loses signal, and a fact that keeps proving useful across many tasks is treated no differently from one written once and never touched.

The gap is concrete and measurable. `Metadata` carries no usage signal at all (no access count, no last-used time, no kind), so nothing *can* re-rank. Meanwhile the one place amem does try to add value — conflict detection — burns tokens: the detector flags any pair sharing one concept with a negation cue anywhere in one side, producing **3800 detected conflicts and 0 validated** on a measured dry run (2026-08-19), each pair costing one LLM call.

This spec fixes both, in the order that keeps cost at zero for as long as possible: **first make the detector trustworthy and bounded** (a fixed, cheap number of LLM calls), **then add an importance re-scoring pass that makes no LLM calls at all**.

---

## Requirements

### Functional

- **R1 (negation is a window, not a substring)**: `ConflictDetector::detect` returns false unless a negation cue occurs **as a whole token within 8 tokens of a shared concept**. Cue matching is word equality on the raw (pre-stoplist) token stream. Substring matching is removed.
- **R2 (candidates are gated and capped)**: a pair is a candidate only if it shares **>= 2** concepts AND concept **Jaccard >= 0.15**. `ConflictDetector::scan` returns at most `MAX_CANDIDATES = 200` pairs and reports whether it stopped at the cap.
- **R3 (cap and gating are visible)**: `ConsolidationReport` gains `conflict_candidates_evaluated: usize` and `conflict_candidates_capped: bool`, populated from the scan. Both are exposed in the REST consolidate response.
- **R4 (re-scoring pass)**: a new pure function raises — never lowers — `metadata.importance` for items whose concepts recur across other live items, and re-stores them **without modifying `metadata.timestamp`**.
- **R5 (bounded and idempotent)**: the re-scoring pass raises an item's importance to `max(current, 0.85 * score)` clamped to `[0.0, 1.0]`, and a second consecutive pass over an unchanged corpus changes no item's importance.
- **R6 (report)**: `ConsolidationReport` gains `memories_rescored: usize`. Zero when the pass is disabled.
- **R7 (opt-in)**: re-scoring is controlled by a `ConsolidateOptions::rescore_importance: bool` defaulting to `false`, so existing manual consolidation behaviour is unchanged unless asked for.

### Non-Functional

- **N1**: existing behaviour must not change when `rescore_importance` is `false` — this guards the whole spec.
- **N2**: the re-scoring pass makes **zero** LLM calls and adds no runtime dependency.
- **N3**: `cargo test --workspace` stays green and the clippy/fmt debt does not increase beyond the measured baselines (29 clippy warnings; see Verified Premises). Test count may only go up. The pre-existing clippy/fmt backlog is explicitly **not** this spec's job.
- **N4**: **amem only.** No file outside `/projects/amem` is read or written. Another project's memory implementation was consulted as an *example* of prior art for the constants; nothing is imported, depended upon, or copied as code.

---

## Architecture

```mermaid
flowchart TD
    A["corpus snapshot (existing)"] --> B["concepts_by_key (existing, :486-499)"]
    B --> C["recurrence index: concept -> keys (NEW, O(n))"]
    C --> D["score(ref, fresh_ref, orphan)"]
    D --> E["importance := max(old, 0.85*score)"]
    E --> F["store_item, timestamp UNTOUCHED (verified :132-175)"]
    B --> G["detect(): >=2 concepts + Jaccard>=0.15 + 8-token window"]
    G --> H["scan(): stop at 200, report capped"]
    H --> I["LLM validation (bounded)"]
```

**Key decision — the recurrence signal is computed, not stored.** `Metadata` has no usage field and adding one means a schema migration plus a write on every retrieval. Instead the pass derives evidence from data already present: how many *other live items* share at least one concept (the inverted index is O(n) to build). Rejected: (a) adding an `access_count` column — a migration, a write path on every read, and it would only start paying off weeks later; (b) using graph edge weights — attractive and free, but they are directed co-occurrence between concepts, not per-item recurrence, and mixing them in v1 makes the score harder to reason about. Revisit once the plain version is measured.

**Key decision — re-scoring raises but never lowers, and is capped below 1.0.** Decay already owns subtraction; a pass that could also lower importance would fight it and make the store's state depend on pass ordering. The `0.85` ceiling exists so machine-derived evidence can never outrank a human- or orchestrator-set high importance. Rejected: allowing the pass to demote — it duplicates decay with a worse signal.

**Key decision — the negation fix is a window, and cues are matched as whole tokens.** The 3800/0 measurement is explained almost entirely by `contains()`. A cue within a window of the *shared concept* is the smallest change that keeps the heuristic's original intent ("one side asserts not-X about the same X") while eliminating the false positives. Rejected: deleting the lexical detector and relying only on cosine — it would remove the cheapest conflict signal and change behaviour beyond this spec's scope.

**What this spec is not**: no scheduler, no cron, no summarising/condensation prompt, no per-kind decay ladder, no schema change, no LLM re-scoring. Those are explicitly deferred (v2). The trigger stays the manual `POST /v1/memory/consolidate`.

---

## TDD Contract

| id | test | given | expects |
|----|------|-------|---------|
| R1 | `detect_ignores_negation_far_from_shared_concept` | two items sharing concept `pooling`; the cue `never` is >8 tokens away from it | `false` |
| R1 | `detect_matches_negation_within_window_of_shared_concept` | same concept set; the cue sits immediately before the shared concept | `true` |
| R1 | `detect_does_not_match_cue_as_substring` | one item contains the word `nothing` and no real cue | `false` (today's `contains("not")` makes this `true`) |
| R2 | `detect_requires_two_shared_concepts` | exactly one shared concept, negation in window | `false` |
| R2 | `detect_requires_minimum_jaccard` | two shared concepts but Jaccard below `0.15` | `false` |
| R2 | `scan_stops_at_candidate_cap` | a corpus engineered to produce far more than 200 candidates | `<= 200` returned and capped reported `true` |
| R4 | `rescore_raises_importance_for_recurring_item` | three live items sharing a concept; one of them untouched for a long time with low importance | its `importance` increases |
| R4 | `rescore_does_not_lower_importance` | a recurring item already at `0.9` | unchanged |
| R4 | `rescore_preserves_timestamp` | any item eligible for raising | `metadata.timestamp` byte-identical afterwards |
| R5 | `rescore_is_idempotent` | run the pass twice on an unchanged corpus | second run reports no importance change |
| R7 | `rescore_disabled_by_default` | `ConsolidateOptions::default()`-style call with the flag untouched | `memories_rescored == 0` and no item's importance changes |

**R1 is the acceptance test.** It is the requirement a plausible implementation satisfies in appearance only: the naive fix is to keep `contains()` and merely *count tokens* between the cue and the concept, which still fires on `nothing`/`cannot`/`notebook` because the substring match happens before any token reasoning. **Write that naive version first, watch `detect_does_not_match_cue_as_substring` fail, paste both outputs, then fix it.** Also note `"never"` is a `STOPWORDS` entry and `"not"`/`"no"` are shorter than 4 chars, so a test that extracts the negation word via `extract_concepts` will never see it — the raw token stream is mandatory.

**R5 is the second acceptance test.** Idempotence is the requirement an implementation gets wrong by adding the score to the existing value (`importance += delta`) instead of taking the maximum, which compounds on every pass. The `max` is what makes a nightly schedule safe.

---

## Exit Criteria

- [x] `cargo test -p agent-memory-core --quiet detect_ignores_negation_far 2>&1 | grep -qE "^test result: ok\. [1-9]"` — R1 window behaviour, non-vacuous (R1)
- [x] `cargo test -p agent-memory-core --quiet detect_does_not_match_cue_as_substring 2>&1 | grep -qE "^test result: ok\. [1-9]"` — substring match removed (R1)
- [x] `cargo test -p agent-memory-core --quiet detect_requires_two_shared_concepts 2>&1 | grep -qE "^test result: ok\. [1-9]"` — shared-concept gate (R2)
- [x] `cargo test -p agent-memory-core --quiet scan_stops_at_candidate_cap 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the cap actually stops generation (R2)
- [x] `cargo test -p agent-memory-core --quiet rescore_preserves_timestamp 2>&1 | grep -qE "^test result: ok\. [1-9]"` — age is not falsified (R4)
- [x] `cargo test -p agent-memory-core --quiet rescore_is_idempotent 2>&1 | grep -qE "^test result: ok\. [1-9]"` — compounding ruled out (R5)
- [x] `cargo test --workspace` — the whole suite, raw one line per binary, unsummed (N3)
- [x] `test "$(cargo clippy --workspace --all-targets 2>&1 | grep -cE '^warning:')" -le 29` — clippy must not get WORSE than the measured baseline of 29 (N3)
- [x] `rustfmt --edition 2024 --check crates/core/src/conflict.rs 2>&1 | grep -c '^Diff in' | grep -qx 1` — this file keeps exactly its 1 pre-existing fmt hunk, no more (N3)
- [x] `test "$(rustfmt --edition 2024 --check crates/core/src/consolidate.rs 2>&1 | grep -c '^Diff in')" -le 13` — no new fmt debt in the main file (N3)
- [x] `! grep -rn "access_count\|last_used\|last_accessed" crates/core/src/` — no schema field was smuggled in (N1)
- [x] `git diff --quiet -- specs/01-idle-time-condensation-v1.md` — this spec is untouched (G1)
- [x] `! git status --porcelain | grep -q "_tmp/"` — no test artefact left behind (G5)

**Prose criteria**:

1. The re-scoring pass makes zero LLM calls: state how this was confirmed (the pass function must not receive, construct, or call the LLM enhancer).
2. Test counts pasted raw, one line per binary, **unsummed**.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.** Leave work in the working tree.
- **G3 — do NOT weaken, skip or delete an existing test.** In particular the three consolidation integration tests must keep passing unchanged.
- **G4 — do NOT regenerate a pinned fixture.**
- **G5 — no hardcoded absolute paths.** Test artefacts under `agent-memory-core/_tmp/tests/` via `test_support::tmp_workspace`, never system `/tmp`.
- **G6 — report raw output, never summed totals.**
- **G7 — amem only.** Do NOT read, import, depend on, or copy code from any other project. `crates/orki/` is never imported, referenced, or edited. Do NOT revert the `Cargo.toml` feature choices (`rustls-tls`, `hf-hub-rustls-tls`, `ort-download-binaries`) — the build breaks without them.

### Error handling expectations

- The re-scoring pass must **fail loudly** on a store write error rather than skipping an item silently; a partially-applied pass must be visible in the returned `Result`, not swallowed.
- `conflict_candidates_capped: true` must be surfaced, never silently dropped — a capped scan that looks uncapped is exactly how the next token-burn goes unnoticed.
- Do **not** treat "no concepts extracted" as "no recurrence"; an item with an empty concept set simply scores 0 and keeps its importance. It must not be archived by this pass.

---

## Files to Modify

| File | Change |
|------|--------|
| `agent-memory-core/src/conflict.rs` | window-based `negated()` on raw tokens; `MIN_SHARED_CONCEPTS`, `MIN_CONCEPT_JACCARD`, `NEGATION_WINDOW`, `MAX_CANDIDATES`; gated + capped `scan` returning the capped flag; unit tests (R1, R2) |
| `agent-memory-core/src/consolidate.rs` | `rescore_importance` option; the O(n) recurrence index + scoring pass; `memories_rescored`, `conflict_candidates_evaluated`, `conflict_candidates_capped` in `ConsolidationReport` (R3, R4, R5, R6, R7) |
| `agent-memory-core/tests/integration_consolidate.rs` | integration test for the re-scoring pass end-to-end (R4, R5) |
| `agent-memory-server/src/routes/consolidate.rs` | expose the three new report fields (R3, R6) |
| `agent-memory-mcp/src/tools.rs` | include the new fields in the consolidate tool's summary if it enumerates report fields (R3) |

**Not modified**: `tokenize`/`extract_concepts` semantics, the decay formula, `store_item_impl`, any redb schema/table, `crates/orki/`, `Cargo.toml` features, `specs/`.

---

# Phase 2 — one service, one store, one binary (`amem`)

- **Status**: **DONE — implemented, deployed and verified.** Code: `d9fe2d6` (R8–R12) · `54b4d3c` (R13) · `dcd34e2` (filter scoping). Host cutover executed 2026-09-20 and verified live. **All 23 Exit Criteria PASS** — now recorded by executing them (`_tmp/run-spec-criteria.sh`) rather than asserted: criterion #20 (deployed service) passed once the deploy landed, and the crate-path criteria were repointed for the `crates/{core,mcp,server}` restructure, which had left them failing for the wrong reason and one passing vacuously. Caveats and rollback: `docs/ops/single-process-deploy-caveats.md`.
- **Depends-On**: Phase 1 (implemented, committed `8f519c6`) — R3/R6 report fields and `rescore_importance` must already exist on `ConsolidateOptions`.
- **Source**: user directive 2026-09-20 — *"lets plan on the mcp! add to spec1 then proceed"* · *"ones single service is good enough! could be a nice option? what do you think?"* · *"on the next compile change the binary name to amem"*. A live defect found while planning (P1–P4 below) upgraded this from tidiness to a correctness fix.

## Verified Premises (Phase 2)

Observed on 2026-09-20 against the deployed host and the source; not inferred.

- **P1 — the MCP server has two modes, chosen by one env var.** `agent-memory-mcp/src/main.rs:42` reads `AGENT_MEMORY_REST_URL`: when **set** it constructs `AgentMemoryClient` (**proxy mode** — every tool call is forwarded to REST over HTTP, so both processes share the single REST-owned redb); when **unset** it opens **its own** redb at `AGENT_MEMORY_DATA_DIR` (**local mode**).
- **P2 — the deployed unit selects local mode.** `deploy/systemd/agent-memory-mcp.service:27` sets `AGENT_MEMORY_DATA_DIR` and does **not** set `AGENT_MEMORY_REST_URL`. Live process env confirms only `AGENT_MEMORY_DATA_DIR=/home/mvcorrea/.local/share/amem/data/mcp`.
- **P3 — the two stores are separate and the MCP one is empty.** `data/mcp/agent-memory.redb` = 1,589,248 bytes; `data/rest/agent-memory.redb` = 8,957,952 bytes. Live: `tools/call catalog_memory` returns `[]` for **every** topic tried (`workspace`, `agent-memory`, `hermes`, `pii`, `pidag`, `research`, `insights`, `infrastructure`). A probe written through `store_insight` returned `{"stored":true}` and then appeared in that store's catalog — and a REST `DELETE` of the same key returned **404**. So an MCP client on `:7421` reads zero of the ~437 REST items and its writes are invisible to every other consumer.
- **P4 — nothing consumes `:7421` today**, which is why the harm is latent rather than active: no config anywhere references port 7421; `pi` uses `AGENT_MEMORY_URL=http://10.10.10.217:7420` (REST); the Hermes agent-memory integration is a separate Python bridge (`/root/.hermes/hooks/agent-memory-mcp.py`) that also speaks REST on 7420.
- **P5 — the MCP tool silently drops options REST accepts.** Live `tools/list` shows `consolidate_memory` advertising only `archive_grace_days, decay_floor, half_life_days, merge_similarity_threshold, recalibrate_quantizer`. It omits `rescore_importance`, `cosine_merge_threshold`, `cosine_llm_threshold`, `llm_config`, `disable_llm` — all of which `agent-memory-server/src/routes/consolidate.rs` **does** accept. The input struct (`agent-memory-mcp/src/tools.rs:175-195`) has no `deny_unknown_fields`, so a caller passing `rescore_importance` is silently ignored rather than rejected — the two surfaces would disagree silently even once they shared a store.
- **P6 — the merge seam already exists and needs no new abstraction.** `agent-memory-mcp/src/lib.rs:44` is `pub fn build_router(memory: Arc<dyn MemoryService>, bearer_token: Option<String>) -> axum::Router`, returning `Router::new().nest_service("/mcp", service)` (`:65`). `agent-memory-server/src/state.rs:20-33` already holds `pub memory: Arc<dyn MemoryService>` on a `#[derive(Clone)]` `AppState`, and `agent-memory-server/src/main.rs:24-32` already coerces to exactly that type before building its router. **Both crates already depend on `axum` 0.7** (workspace `Cargo.toml:44`). So mounting the MCP router onto the REST router over the *same* `Arc` requires no new trait, no new state type, and no new dependency.
- **P7 — feature gating is the one real trap.** `ConsolidateOptions` gates `llm_config` and `disable_llm` behind `#[cfg(feature = "llm")]` (`agent-memory-core/src/consolidate.rs`). `agent-memory-server/Cargo.toml:10` enables `["fastembed-onnx", "llm"]`; `agent-memory-mcp/Cargo.toml:10` enables `["fastembed-onnx", "client"]` — **no `llm`**. An implementer who mirrors the REST DTO field-for-field in `tools.rs` without also enabling the feature gets a compile error on the two gated fields and may "fix" it by dropping them, silently re-creating P5.
- **P8 — baselines for the Exit Criteria** (measured 2026-09-20). `cargo clippy --workspace --all-targets` = **29** `^warning:` lines (unchanged from Phase 1). Per-file `rustfmt --edition 2024 --check` hunks: `agent-memory-mcp/src/lib.rs` **23**, `agent-memory-mcp/src/tools.rs` **22**, `agent-memory-mcp/src/main.rs` **0**, `agent-memory-server/src/main.rs` **0**, `agent-memory-server/src/lib.rs` **15**, `agent-memory-server/src/routes/mod.rs` **14**. Criteria below measure against these; demanding a clean tree is unsatisfiable and out of scope.

## Requirements (Phase 2)

### Functional

- **R8 (one process, one port)**: the REST server mounts the MCP router at `/mcp` on the **same** `axum::Router` and the **same** `Arc<dyn MemoryService>` it already owns. `agent-memory-server` serves both surfaces from one listener on port 7420. There is exactly **one** binary and exactly **one** listening port; the second service unit is retired.
- **R9 (one store, structurally)**: a write made through an MCP tool is immediately visible to a REST read on the same process, and vice versa. It must be impossible to configure the MCP surface onto a different store via an environment variable — the proxy/local mode fork is removed, not merely defaulted.
- **R10 (the binary is named `amem`)**: the workspace builds exactly one `[[bin]]`, named `amem`, from `agent-memory-server`. `agent-memory-mcp` becomes a library-only crate (its `src/main.rs` bin target is removed; `build_router` is already a library function).
- **R11 (MCP tool parity with REST)**: `consolidate_memory`'s input accepts **every** non-gated field of `ConsolidateOptions` — including `rescore_importance`, `cosine_merge_threshold`, `cosine_llm_threshold`, `llm_config` and `disable_llm`. An option accepted by REST and not by MCP is a defect, not a default. `agent-memory-mcp` gains an `llm` feature forwarding to `agent-memory-core/llm`, and `agent-memory-server` enables it.
- **R12 (single source of truth for the option set)**: the MCP input struct and the REST DTO both convert to `ConsolidateOptions` from a **shared mapping**, so adding a field to `ConsolidateOptions` cannot land on one surface only. If a shared mapping is not achievable without touching `ConsolidateOptions`'s derives, the implementer must instead add a test that fails when the two field sets diverge, and report which choice was made.
- **R13 (observability — the service must announce its identity, not just its liveness)**: *user directive 2026-09-20: "observbility is a must!"*, to be modelled on **`pidag doctor` (pidag spec-120)**, the workspace's existing precedent. That precedent is the right one because it reports **identity**, not liveness: it embeds a build-time hash (`PIDAG_SOURCE_HASH` from `build.rs`) and at runtime re-derives the current hash and compares — so "is this binary the one I think it is?" is answerable, and a mismatch exits non-zero. The amem defect this phase fixes was the same *class* of failure: nothing ever said *which store* a service was bound to, so two processes served two divergent knowledge sets while both answered "healthy".
  - **R13a**: at startup the service logs, at info level, the **resolved absolute data directory**, the bind address/port, and that both `/v1/*` and `/mcp` are mounted over that one store. "Resolved absolute" matters: a relative or unexpanded path is how a service ends up somewhere other than the operator believes. *(Mirrors pidag's `cargo:warning=PIDAG_SOURCE_HASH=…` move — make the value independently visible/greppable, not buried.)*
  - **R13b**: `GET /v1/health` reports **store identity and content**, not just liveness — at minimum the resolved data dir, the live item count, and the served route mounts. It must remain structurally unable to *fail* when storage is unavailable (its existing contract), so a store that cannot be queried reports that **as data** rather than by failing the endpoint.
  - **R13c**: a health response that cannot distinguish "one store" from "two stores" is the defect; two separate processes must not be able to report the same body while serving different stores. Follow pidag's shape: identity plus a **staleness/mismatch signal**, so a wrong configuration is *detected* rather than merely *described* — and the mismatch case carries a copy-pasteable remedy, as pidag's `STALE` line carries the rebuild command.
  - **R13d**: the identity reported must be **derived, not restated**. pidag's doctor re-computes the hash at runtime rather than trusting a stored copy (`core/source_hash.rs` is `#[path]`-included by both `build.rs` and the doctor so the two can never drift). Applied here: the health body's store identity and item count are read from the live store, never from config echoed back — an echoed config would have reported the *wrong* store as confidently as the right one.

  **Why this is in scope and not gold-plating**: R8–R12 prevent the two-store state; R13 makes it *visible* if it ever recurs. A merged service can still be misconfigured (wrong `AGENT_MEMORY_DATA_DIR`, a stale unit, an old binary), and today none of those would announce themselves. The same discipline the register already applies to stale `Verified` dates and stale spec `Status` fields.

  **R13 — MEASURED STATE (2026-09-20, on the merged binary, so the work is scoped exactly).**
  - **R13a is WORSE than "missing text": the startup log emits NOTHING by default.** Running the merged binary with no logger env produces **0 bytes on both stdout and stderr**, even though `main.rs` contains the identity `tracing::info!` line ("amem listening (one listener: REST /v1/* + MCP /mcp over one store)"). With `RUST_LOG=info` the line appears correctly, timestamps and all. So `tracing_subscriber::fmt::init()` is installing a filter whose default level suppresses INFO — meaning that **in normal operation the service is completely silent about what it is serving**. Any fix must make the identity line emit *without* requiring an operator to know about `RUST_LOG` (set a default directive in code or in the unit), or the logging exists only for people already looking for it.
  - **R13b confirmed absent**: `GET /v1/health` on the merged binary returns exactly `{"status":"ok"}` — byte-identical to the old two-process service's body. That is the R13c defect in its purest form: **the old (two-store) and new (one-store) services are indistinguishable from their health output.** Worth stating plainly, because it cuts against the value of the merge: correctness improved, observability did not move at all.
  - **R13d**: the item count is available to derive (the catalog reports 444 live items in production, 446 in the e2e copy after two writes) — so a derived count is achievable without new plumbing.

### Non-Functional

- **N5**: no redb schema change, no migration, and **no data directory is deleted or moved** by this phase. The retired `data/mcp/` store is left on disk (it holds no unique knowledge per P3, but preserving it is cheaper than proving deletion is safe).
- **N6**: `cargo test --workspace` stays green; clippy ≤ 29 warnings; per-file fmt hunks must not exceed the P8 baselines. Test count may only go up.
- **N7**: **amem only.** No file outside `/projects/amem` is read or written. Do not revert the `Cargo.toml` TLS feature choices (`rustls-tls`, `hf-hub-rustls-tls`, `ort-download-binaries`).

## Architecture (Phase 2)

```
BEFORE                                  AFTER
:7420 agent-memory-server               :7420 amem
  └── Arc<dyn MemoryService>              └── Arc<dyn MemoryService>   (exactly one)
        └── data/rest/  (437 items)             ├── /v1/memory/*   REST routes
:7421 agent-memory-mcp                          └── /mcp           MCP router
  └── Arc<dyn MemoryService>  (P1 fork)         └── data/rest/
        └── data/mcp/  (EMPTY)   ← P3
        (REST_URL unset → local mode)
```

**Key decision — merge the process, not just the store.** Setting `AGENT_MEMORY_REST_URL` on the MCP unit would fix today's symptom in one line (proxy mode is implemented: `impl MemoryService for AgentMemoryClient`, `client.rs:419`). Rejected as the *primary* fix because it keeps two processes, two units, two ports and a mode fork whose failure mode is **silent** — P1's `unset` branch is the default, so the unsafe configuration is the one you get by forgetting a variable. Mounting the router over one owned `Arc` makes a second store unrepresentable rather than merely unlikely. The env-var fix remains the documented interim if the merge must be deferred.

**Key decision — rename to `amem`, and drop the second bin target.** `agent-memory-mcp`'s `[[bin]]` is removed rather than kept "just in case": a leftover binary is how a stale consumer silently returns to the local-mode fork. The crate keeps its library and its tests. Verified no name collision: nothing on PATH or on the host is called `amem`, and the Hermes hooks already use `amem` as the vocabulary.

**Key decision — parity is enforced by construction, not by list.** P5 shows the tool already lags REST by five options with no error, because the naive conversion lists fields it remembers. R12 requires either a shared mapping or a divergence test, so the two surfaces cannot drift again.

**What this phase is not**: not a scheduler, not the condensation prompt, not a decay ladder, not a multi-tenant auth model. The `/mcp` route inherits the existing bearer-token middleware behaviour and the health route stays unauthenticated.

## TDD Contract (Phase 2)

| id | test | given | expects |
|----|------|-------|---------|
| R8 | `merged_router_serves_rest_and_mcp` | the server's own router built in-process | `/v1/health` → 200 **and** `POST /mcp` `initialize` → 200, from one router |
| R8 | `mcp_initialize_needs_no_second_listener` | the same in-process router | MCP handshake succeeds with no socket bound for MCP |
| R9 | `mcp_write_is_visible_to_rest_read` | store an item via the MCP tool on the shared router, then `GET` it through the REST item route | the REST read returns the item (`404` before the fix) |
| R9 | `rest_write_is_visible_to_mcp_catalog` | store via a REST route, then `catalog_memory` | the item appears in the MCP catalog |
| R9 | `no_env_var_selects_a_second_store` | `AGENT_MEMORY_REST_URL` set to a bogus URL at router build | build still uses the shared store; no second redb is opened |
| R10 | `workspace_builds_exactly_one_bin_named_amem` | `cargo metadata --no-deps` | exactly one `bin` target, named `amem` |
| R11 | `consolidate_tool_accepts_rescore_importance` | MCP `consolidate_memory` with `rescore_importance: true` | the option reaches `ConsolidateOptions` as `true` |
| R11 | `consolidate_tool_accepts_disable_llm` | MCP `consolidate_memory` with `disable_llm: true` | accepted, not silently dropped |
| R12 | `mcp_and_rest_option_sets_match` | enumerate both input surfaces | the MCP field set is a superset of REST's for every non-defaulted option |
| R13 | `health_reports_store_identity` | `GET /v1/health` on the merged service | body carries the resolved data dir and an item count, not just `status` |
| R13 | `health_distinguishes_one_store_from_two` | two services on two different data dirs | the two health bodies **differ** in store identity (before: identical) |
| R13 | `startup_log_identity_emits_without_rust_log` | the default subscriber filter the binary installs, with no logger env set | INFO is enabled, so the identity line emits without the operator setting anything |
| R13 | `health_reports_data_dir_that_is_absolute_and_resolved` | a relative `AGENT_MEMORY_DATA_DIR` | the reported dir is absolute and canonical, not the relative string as typed |

**R9 is the acceptance test.** It is the requirement a plausible implementation satisfies in appearance only: mounting `/mcp` and leaving each surface on its own `AgentMemory` instance compiles, passes a handshake test, and still loses every MCP write. **Write the merge that constructs a second `AgentMemory` for the MCP router first, watch `mcp_write_is_visible_to_rest_read` fail with 404, paste both outputs, then fix it by passing the server's existing `Arc`.** Note the test cannot pass by using two routers that happen to share a path on disk: opening the same redb twice fails the single-writer lock, so the failure surfaces as an error, not a false green.

**R11 is the second acceptance test.** The naive fix is to add `rescore_importance` alone and call parity done; the test set names `disable_llm` as well because it is `#[cfg(feature = "llm")]`-gated (P7) and is therefore the field an implementer will drop to make the build compile.

## Exit Criteria (Phase 2)

- [x] `cargo test -p agent-memory-server --quiet merged_router_serves_rest_and_mcp 2>&1 | grep -qE "^test result: ok\. [1-9]"` — one router serves both surfaces (R8)
- [x] `cargo test -p agent-memory-server --quiet mcp_write_is_visible_to_rest_read 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the acceptance test: one store (R9)
- [x] `cargo test -p agent-memory-server --quiet rest_write_is_visible_to_mcp_catalog 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the reverse direction (R9)
- [x] `cargo test -p agent-memory-server --quiet no_env_var_selects_a_second_store 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the mode fork is gone (R9)
- [x] `cargo test -p agent-memory-mcp --quiet consolidate_tool_accepts_rescore_importance 2>&1 | grep -qE "^test result: ok\. [1-9]"` — MCP reaches the Phase-1 pass (R11)
- [x] `cargo test -p agent-memory-mcp --quiet consolidate_tool_accepts_disable_llm 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the cfg-gated field is not dropped (R11)
- [x] `cargo metadata --no-deps --format-version 1 2>/dev/null | python3 -c 'import sys,json;d=json.load(sys.stdin);sys.exit(0 if sum(1 for p in d["packages"] for t in p["targets"] if "bin" in t["kind"])==1 else 1)'` — exactly one binary in the workspace (R10)
- [x] `cargo metadata --no-deps --format-version 1 2>/dev/null | python3 -c 'import sys,json;d=json.load(sys.stdin);sys.exit(0 if [t["name"] for p in d["packages"] for t in p["targets"] if "bin" in t["kind"]]==["amem"] else 1)'` — and it is named `amem` (R10). *(Python single-quoted so the shell does not interpolate `"` — a double-quoted form silently loses the key names and yields an integer-expression error, i.e. a FAIL on a passing project.)*
- [x] `! test -f crates/mcp/src/main.rs` — the second binary's source is gone, so it cannot be rebuilt by accident (R10)
- [x] `test "$(cargo clippy --workspace --all-targets 2>&1 | grep -cE '^warning:')" -le 29` — no new clippy debt vs the P8 baseline (N6)
- [x] `test "$(rustfmt --edition 2024 --check crates/mcp/src/lib.rs 2>&1 | grep -c '^Diff in')" -le 23` — fmt debt held at its baseline (N6)
- [x] `test "$(rustfmt --edition 2024 --check crates/mcp/src/tools.rs 2>&1 | grep -c '^Diff in')" -le 22` — fmt debt held at its baseline (N6)
- [x] `test "$(rustfmt --edition 2024 --check crates/server/src/lib.rs 2>&1 | grep -c '^Diff in')" -le 15` — fmt debt held at its baseline (N6)
- [x] `! grep -rn "AGENT_MEMORY_REST_URL" crates/mcp/src/` — no env var can select a second store (R9, N5)
- [x] `cargo test -p agent-memory-server --quiet health_reports_store_identity 2>&1 | grep -qE "^test result: ok\. [1-9]"` — health announces which store it serves (R13b)
- [x] `cargo test -p agent-memory-server --quiet health_distinguishes_one_store_from_two 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the body can tell one store from two (R13c)
- [x] `cargo test -p agent-memory-server --quiet startup_log_identity_emits_without_rust_log 2>&1 | grep -qE "^test result: ok\. [1-9]"` — the identity line emits with NO logger env set (R13a). *This is the acceptance test for R13: the line already exists in source and is invisible in production, so the failure is "present but suppressed", which no amount of grepping the source can detect.*
- [x] `cargo test -p agent-memory-server --quiet health_reports_data_dir_that_is_absolute_and_resolved 2>&1 | grep -qE "^test result: ok\. [1-9]"` — identity is resolved, not echoed as typed (R13a/R13d)
- [x] `! grep -q 'tracing_subscriber::fmt::init()' crates/server/src/main.rs` — the bare `fmt::init()` (whose default filter suppresses INFO, so the identity line never emits) is gone, replaced by an explicit filter (R13a). *(Written as a single literal-match `! grep -q`, not `! grep | grep -qv`: in the pipeline form the exit status is the LAST command's, so when the first grep matches nothing the second grep sees no input and exits 1, which `!` then inverts to success — a vacuous pass on exactly the broken state. This was caught by running it against the unimplemented tree, where it wrongly reported PASS.)*
- [x] `curl -s http://127.0.0.1:7420/v1/health | grep -q "data_dir"` — *run against the deployed service after restart; the live body carries the resolved data dir* (R13b)
- [x] `test "$(grep -rn 'remove_dir_all' crates/server/src/ crates/mcp/src/ | wc -l)" -le 1` — no *new* data-directory deletion. Baseline is **1**, and it is a legitimate `_tmp/` TEST helper at `crates/mcp/src/tools.rs:650`, not production code; the criterion is anchored to that baseline because a bare `! grep` would fail on a correct project (N5)
- [x] `git diff --quiet -- specs/01-idle-time-condensation-v1.md` — this spec is untouched (G1)
- [x] `! git status --porcelain | grep -q "_tmp/"` — no test artefact left behind (G5)

**Prose criteria**:

3. State which of R12's two options was implemented (shared mapping or divergence test) and why, and paste the command showing the two option sets agree.
4. Paste `cargo metadata` bin-target enumeration raw, showing exactly one target named `amem`.
5. State what happened to the retired `data/mcp/` directory on the host — confirm it was **left in place**, with its on-disk size before and after.

## Guardrails (Phase 2, additive)

All Phase-1 guardrails G1–G7 apply unchanged, plus:

- **G8 — do NOT delete, move, or truncate any data directory.** `data/mcp/` and `data/rest/` both stay on disk. Retiring a *service* is not retiring *data*, and the mcp store's emptiness (P3) is an observation, not a licence to remove it.
- **G9 — do NOT keep a second bin target "for compatibility".** A leftover binary is how a consumer silently returns to the local-mode fork. Remove it and say so.
- **G10 — do NOT satisfy R11 by dropping a gated field.** If `llm_config`/`disable_llm` do not compile, enable the `llm` feature (P7); do not remove the field from the tool.
- **G11 — do NOT weaken or delete the existing MCP smoke tests.** `agent-memory-mcp/tests/mcp_smoke.rs` drives the tool handlers directly and the stateless transport in-process; both layers must keep passing, adapted only where the router's construction changed.

### Error handling expectations (Phase 2)

- If the router merge cannot be built without a signature change to `build_router`, make the smallest change that keeps MCP tests driving the same handler — and report it, rather than duplicating the handler.
- A tool call that receives an option REST would accept and MCP cannot must **fail loudly**; silent dropping is the P5 defect and must not be reintroduced.
- If the single-writer redb lock rejects the merged build at startup, that is a **correct** loud failure, not something to retry or work around.

## Files to Modify (Phase 2)

| File | Change |
|------|--------|
| `agent-memory-server/src/routes/mod.rs` | mount the MCP router at `/mcp` over the state's existing `Arc<dyn MemoryService>` (R8) |
| `agent-memory-server/src/main.rs` | build the single merged router; report the one listener (R8) |
| `agent-memory-server/Cargo.toml` | depend on `agent-memory-mcp` as a library; rename `[[bin]]` to `amem`; enable the MCP `llm` feature (R10, R11) |
| `agent-memory-mcp/Cargo.toml` | remove the `[[bin]]` target; add an `llm` feature forwarding to `agent-memory-core/llm` (R10, R11) |
| `agent-memory-mcp/src/main.rs` | **DELETE** — the standalone binary, and with it the proxy/local mode fork (R9, R10, G9) |
| `agent-memory-mcp/src/tools.rs` | `ConsolidateMemoryInput` gains the missing options; convert via the shared mapping (R11, R12) |
| `agent-memory-mcp/src/lib.rs` | keep `build_router` as the single construction seam (R8) |
| `agent-memory-server/src/routes/consolidate.rs` | share the option mapping with the MCP surface (R12) |
| `agent-memory-server/tests/` | new merged-router tests — cross-surface visibility, one binary (R8, R9) |
| `agent-memory-mcp/tests/mcp_smoke.rs` | adapt to the merged construction; keep both existing layers passing (G11) |
| `deploy/systemd/*.service` | one unit for `amem`; retire the mcp unit (deployment step, orchestrator-owned) |
| `deploy/systemd/README.md`, `docs/ops/*` | document the single-process topology and the retired store |

**Not modified (Phase 2)**: any redb schema/table, the `data/mcp/` and `data/rest/` directories on disk, `ConsolidateOptions`'s derives, `tokenize`/`extract_concepts`, the decay formula, the bearer-token middleware semantics, `crates/orki/`, the `Cargo.toml` TLS features, `specs/`.
