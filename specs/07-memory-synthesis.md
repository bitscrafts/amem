# amem — spec-07: memory synthesis (register C39 stage 6)
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: consolidation merges, re-scores and archives, but **nothing ever writes an item that says more than its sources** — "a fact saves a lookup; a synthesis saves a decision", and the store saves none.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: register C39 stage 6; orchestrator brief 2026-09-23
- **Depends-On**: spec-06 (`decay_inputs`, `read_usage_batch` — already on HEAD); C55 lenient parser (`227a5a7`).
- **Split**: two parts, dispatched **in order**, each leaves a green tree. **Part A** = core mechanism, no LLM, no deploy. **Part B** = LLM synthesiser, option wiring, cron, evidence on a store copy. Each part has its own Exit Criteria block.

---

## Verified Premises (read at HEAD `58407b7`, 2026-09-23)

### Confirmed
- `grep -rln proposal crates/core/src` → no files. No synthesis writer exists anywhere.
- `search.rs:109` — the ladder **already registers** `"synthesis" | "summary" => 180.0` (Global doubles to 360, `search.rs:122-127`); tests at `search.rs:392,508`. **No ladder edit is needed** (see "Brief premises corrected" #1).
- `types.rs:167-208` — `Metadata { topic, related_topics, tags, scope, timestamp, importance }`, `MemoryItem { key, content, metadata }`. `TYPE_TAG_PREFIX = "type:"` (`types.rs:148`).
- **`MemoryItem` is bincode-serialised too** (`redb_store.rs:210` `bincode::serialize(item)`, `:196/:255/:279` deserialise). A new field on `Metadata`/`MemoryItem` breaks every ITEMS row exactly as a new `UsageRecord` field breaks USAGE (`redb_store.rs:535,552`; `UsageKind` has two variants, `types.rs:520-525`). ⇒ citations and depth MUST live in `tags`.
- `consolidate::consolidate` (`consolidate.rs:972-984`) receives `store`, `vector`, `opts`, `graph`, `enhancer` — **no embedder**. Every item it writes goes through `store.store_item` (`:486`, `:1168`, `:1320`, `:1518`), which writes redb only (`redb_store.rs:161-163`): **no embedding, no fulltext doc, no graph entry**. `consolidate.rs:1005-1008` says so explicitly for hold items.
- `AgentMemory::store_insight` (`memory.rs:461-508`) embeds, writes item+vector in one txn, indexes fulltext **with tags** (`:492`), updates the graph when enabled (`:497-499`). It is the only write path that makes an item reachable by `retrieve_semantic`.
- `AgentMemory::consolidate` (`memory.rs:1131-1243`) builds `enhancer_opt: Option<LlmEnhancer>` (`:1145-1177`, `llm` feature), flushes usage (`:1183`), delegates to the free fn (`:1186-1202`), then does post-steps and `self.flush()` (`:1240`). This is where synthesis attaches.
- Fulltext `identity_terms_text` (`fulltext.rs:289-311`) puts **every tag ≥ 2 chars** into `key_terms`; the default tokenizer splits on non-alphanumerics, so a tag `cites:a/b-c` yields tokens `cites a b c`.
- Probe: `eval::candidate_terms` (`eval.rs:208-243`) takes non-`type:` tags whole (lowercased) and key segments; `rarest_terms` sorts by df (`:254`); `no_loss_probe(items, k, terms_per_query, retrieve)` (`:305`) computes df over the items passed in.
- Gate: `deploy/no-loss-gate.sh` — `THRESHOLD` default `0.17` (`:127`), `K=10`, `TERMS_PER_QUERY=2` (`:129-130`), size guard `17379328` bytes (`:116`), copies `.redb` + `fulltext/` + `llm-config.json`; calibration comment `:121` records `unreachable_rate = 0.129771 (total=1179 hit=947 sibling=79 unreachable=153)`. Probe binary = `crates/core/examples/no_loss_gate.rs` built with `--features fastembed-onnx`.
- C22 precedent: `Error::ValidationFailed { pairs_sent, detail }` (`error.rs:136-145`), raised at `consolidate.rs:1435-1440` when a non-empty set yields zero verdicts. Server maps unlisted core errors to 500, `InvalidConfig` to 400 (`crates/server/src/error.rs:41-44`). Cron: non-200 → `ERROR` line, exit 2 (`amem-consolidate-cron.sh:107-116`); curl timeout `-m 1800`.
- LLM client: `OllamaClient::complete_json(system, user) -> Result<Option<Value>>` (`llm/mod.rs:587-591`): `Err` = call failed, `Ok(None)` = unparseable. `MergeSynthesiser::synthesise` (`validator.rs:185-200`) erases that distinction with `.ok()??` — do not copy it. `LlmEnhancer { validator, synthesiser, semaphore, calls }` (`validator.rs:256-262`), `calls_made()` (`:339`). `report.llm_calls_made` is set once inside the free fn (`consolidate.rs:1425`).
- `extract_concepts(content, tags)` (`graph.rs:1070`): lowercase unigrams (len ≥ 4, stopword + shape filtered) and `_`-joined bigrams (`graph.rs:1020-1050`).
- Hold inbox exclusion: `HOLD_TOPIC = "amem-hold"` (`consolidate.rs:29`), excluded at snapshot build (`:1013-1021`).
- Options DTO: `ConsolidateMemoryInput` (`crates/mcp/src/tools.rs:185-229`, all `Option<_>` + `#[serde(default)]`), mapped at `:331`; re-exported as the REST DTO (`crates/server/src/routes/consolidate.rs:22`). Report DTO `ConsolidationReportDto` (`routes/consolidate.rs:27`, `From` at `:99-121`).
- `async-trait` is a non-optional core dep (`crates/core/Cargo.toml:19`); `llm` module is `#[cfg(feature = "llm")]` (`lib.rs:81-82`); `llm` is not a default feature; the server enables `fastembed-onnx`,`llm` (`crates/server/Cargo.toml:10`); binary is `[[bin]] name = "amem"` (`:30-34`).
- LLM test pattern: in-process HTTP stub answering every call with one canned body (`crates/core/tests/integration_inbox.rs:93-174`).
- Baselines measured at HEAD: `cargo clippy --workspace --all-targets` → **29** `^warning|^error` lines; `cargo fmt --all -- --check` → **166** `Diff in` hunks.

### Brief premises corrected
1. **"A new `type:` tag must be registered in `half_life_for` or it falls to the default"** — true as a rule, but `type:synthesis` **is already registered** at 180 d (`search.rs:109`). This spec adds **no** ladder entry and **forbids** editing it (G5).
2. **"Free/local tier"** — `nemotron-3-nano:30b-cloud` is **hosted** (Ollama Cloud), not local. It is free *by measurement*: 30 calls moved its `request_count` +30 and the usage bar 0.0 (`docs/ops/OLLAMA-CLOUD-COST-AND-LIMITS.md:11-53`). That is an observed provider behaviour, not a contract; R14 re-checks it. `llm-config.json` lives in the host data dir and **could not be read from this host** — its model is asserted by the brief, not verified here.
3. **"The `plans_held` pattern"** — `plans_held` is the cron summary's name for `plans_not_auto_applicable`; the persisted inbox counter is `plans_held_inbox`, and its writer **drops a failed write silently**: `if store.store_item(&item).is_ok() { plans_held_inbox += 1 }` (`consolidate.rs:1518-1520`). The pattern cited as the model for "nothing silently dropped" is itself a silent drop. This spec does not copy it (R10 counts write failures) and does not fix it (out of scope — recommend a register entry).
4. **"Every item is a single fact or a ledger row"** — not quite: LLM `merge` plans write items whose content is the union of two sources (`apply_merge`, `consolidate.rs:448-492`). They combine, they do not generalise, so the capability is still absent. Worse, `apply_merge` writes via `store.store_item` (`:486`), so **the merged content is never re-embedded or re-indexed** — BM25 and the vector lane keep serving the canonical item's *old* text. Out of scope here; recommend a register entry.
5. The first brief put the gate cron at `45 3 * * *`, the resume brief at `45 5 * * *`. The crontab is on host and was not readable from here; neither value is load-bearing for this spec.
6. **Measurement trap the brief did not name:** a synthesis carries unique tags (`cites:<key>`), which `candidate_terms` takes whole as the item's rarest terms ⇒ each synthesis is a near-guaranteed HIT for its own probe. Adding N syntheses **lowers the gate's `unreachable_rate` by construction**. Any before/after claim must hold the probed population fixed (R15).

---

## Overview

```
                HEAD                                   spec-07
item kinds      facts, ledger rows, 2-item merges      + type:synthesis items citing ≥ 3 sources
writer          —                                      AgentMemory::run_synthesis (after Steps 1–5)
provenance      —                                      tags: cites:<key> ×N, synthesis-depth:<d>
retention       ladder                                 same ladder (180 d, already present)
reach           —                                      store_insight ⇒ vector + BM25 + graph
```

Deterministic code picks **clusters** (≥ 3 live items in one topic sharing a content concept). The LLM gets one call per cluster and either names the generalisation the members jointly support, citing them, or declines. Code — never the model — validates citations and depth, then writes through `store_insight`. Every outcome of every call lands in exactly one counter.

The dangerous implementations are (a) writing via `store.store_item` like every other consolidation writer — the synthesis then exists but is **unreachable**, (b) trusting the model's citations — it invents keys, and (c) a pass that attempts ten calls, writes nothing, and returns 200.

---

## Requirements

### Part A — mechanism (no LLM, no feature gate)

New module `crates/core/src/synthesis.rs` (`pub mod synthesis;` in `lib.rs`, always compiled).

- **R1 (constants)** — `pub const`:
  `MIN_CLUSTER_SIZE = 3`, `MAX_CLUSTER_SIZE = 16`, `MIN_CITATIONS = 3`, `MAX_SYNTHESIS_DEPTH: u8 = 2`, `MAX_SYNTHESIS_CALLS_PER_RUN = 10`, `SYNTHESIS_DEADLINE_SECS = 600`, `MAX_MEMBER_CHARS = 600`, `MIN_SYNTHESIS_CHARS = 80`, `MAX_SYNTHESIS_CHARS = 2000`, `CLUSTER_OVERLAP_JACCARD = 0.8`, `SYNTHESIS_IMPORTANCE: f32 = 0.6`, tag prefixes `CITES_TAG_PREFIX = "cites:"`, `DEPTH_TAG_PREFIX = "synthesis-depth:"`, `CONCEPT_TAG_PREFIX = "synthesis-concept:"`. These values are **unmeasured choices**; Part B's dry run is their first evidence. Do not tune them in this spec.
- **R2 (depth)** — `pub fn synthesis_depth(item: &MemoryItem) -> Option<u8>`: no `type:synthesis` tag → `Some(0)`; `type:synthesis` with **exactly one** `synthesis-depth:N` tag, N ∈ 1..=MAX_SYNTHESIS_DEPTH → `Some(N)`; anything else (missing, malformed, duplicated, out of range) → `None`. `None` items are never cluster members and never valid citations (fail closed).
- **R3 (the depth rule — exact)** — a synthesis of depth `d` has `1 ≤ d ≤ MAX_SYNTHESIS_DEPTH` and cites **only** items of depth exactly `d − 1`. Levels never mix: a depth-1 synthesis cites only facts; a depth-2 synthesis cites only depth-1 syntheses; nothing is ever synthesised from a depth-2 item. Enforced **twice**: at cluster selection (R4) and at write validation (R7), so a selection bug cannot reach the store.
- **R4 (cluster selection — pure, deterministic)** — `pub fn select_clusters(corpus: &[MemoryItem], depth: u8) -> ClusterSelection`, `depth ∈ 1..=MAX_SYNTHESIS_DEPTH`. Eligible member: topic ≠ `HOLD_TOPIC`; no `conflict-hold` tag; `synthesis_depth == Some(depth − 1)`; for `depth == 1` additionally no `type:activity` / `type:note` tag (ledger rows). Group eligible items by `metadata.topic`; within a topic map each concept of `extract_concepts(&item.content, &[])` (**content only** — tags would cluster on `type`, `cites`, `pinned`) to its members. A concept with `< MIN_CLUSTER_SIZE` members is ignored; `> MAX_CLUSTER_SIZE` is counted in `too_common` and skipped. Order candidates: bigrams (`contains('_')`) before unigrams, then member count desc, then `(topic, concept)` asc. Walk in order; skip (count `overlapping`) a candidate whose member-key set has Jaccard ≥ `CLUSTER_OVERLAP_JACCARD` with an already-selected cluster. Members sorted by key. Returns `ClusterSelection { clusters: Vec<Cluster>, too_common: usize, overlapping: usize, malformed_depth: usize }` where `Cluster { topic, concept, depth, members: Vec<MemoryItem> }`.
- **R5 (key)** — `pub fn synthesis_key(c: &Cluster) -> String` = `"synthesis/{topic}/d{depth}/{concept}"`. If a **live** item already has that key the cluster is skipped and counted `synthesis_skipped_existing` — a synthesis is written once; revising it is the supersession stage's job, not this spec's (overwriting would erase what was believed before).
- **R6 (synthesiser seam)** — in `synthesis.rs`, always compiled:
  ```rust
  #[async_trait::async_trait]
  pub trait ClusterSynthesiser: Send + Sync {
      async fn synthesise_cluster(&self, cluster: &Cluster) -> SynthesisAttempt;
  }
  pub enum SynthesisAttempt { Draft(SynthesisDraft), Declined, CallFailed(String), Unparseable }
  pub struct SynthesisDraft { pub content: String, pub cites: Vec<String> }
  ```
  `ConsolidationEnhancer` is **not** modified.
- **R7 (write-time validation — pure)** — `pub fn validate_draft(draft: &SynthesisDraft, cluster: &Cluster) -> Result<MemoryItem, RejectReason>`. `RejectReason ∈ { TooFewCitations, CitationOutsideCluster, DepthExceeded, ContentLength }`. Rules, in order: dedupe `cites`; any cite not a member key of `cluster` → `CitationOutsideCluster` (whole draft rejected — the model invents keys); `< MIN_CITATIONS` distinct cites → `TooFewCitations` (**covers zero citations and a single item**); `cluster.depth > MAX_SYNTHESIS_DEPTH` or any cited member with `synthesis_depth != Some(cluster.depth − 1)` → `DepthExceeded`; trimmed content length outside `[MIN_SYNTHESIS_CHARS, MAX_SYNTHESIS_CHARS]` → `ContentLength`. On success builds the item: key R5; content = draft content trimmed; tags = `type:synthesis`, `synthesis-depth:{d}`, `synthesis-concept:{concept}`, `cites:{key}` per citation (sorted); `scope = Topic(topic)`, `topic = cluster.topic`, `related_topics = []`, `timestamp = now`, `importance = SYNTHESIS_IMPORTANCE`.
- **R8 (the runner)** — `pub async fn run_synthesis(&self, synth: &dyn ClusterSynthesiser) -> Result<SynthesisReport>` on `AgentMemory` (inherent, **not** on `MemoryService`). Reads the live corpus fresh (`list_all_keys` + `get_items_batch`). For `d` in `1..=MAX_SYNTHESIS_DEPTH` (depth 2 sees depth-1 syntheses written earlier **in this run**; re-read the corpus between levels): select clusters, skip existing keys, then call `synth` **sequentially** for at most `MAX_SYNTHESIS_CALLS_PER_RUN` clusters **in total across both levels**; clusters beyond the cap, or not started before `SYNTHESIS_DEADLINE_SECS` elapsed since the runner began, are counted `synthesis_clusters_deferred` (they are candidates again tomorrow). Each `Draft` → `validate_draft` → **`self.store_insight(key, content, metadata)`** (never `store.store_item`); then `self.flush()` once at the end.
- **R9 (counters)** — `pub struct SynthesisReport` (`Debug, Clone, Default, Serialize, Deserialize`) with `usize` fields: `clusters_found`, `attempted`, `written`, `declined`, `call_failures`, `unparseable`, `rejected_citations` (TooFew + Outside), `rejected_depth`, `rejected_content`, `write_failures`, `skipped_existing`, `clusters_deferred`, `concepts_too_common`, `clusters_overlapping`, `malformed_depth`, and `written_keys: Vec<String>`. **Invariant**: `attempted == written + declined + call_failures + unparseable + rejected_citations + rejected_depth + rejected_content + write_failures`. Each rejection and each write failure is logged at `warn` with `(topic, concept, depth, reason)`.
- **R10 (nothing silently dropped)** — a `store_insight` error increments `write_failures` and the loop continues; it is never `let _ =`, never `.is_ok()`-gated counting. `attempted` increments **before** the call.
- **R11 (nothing-to-do vs produced-nothing)** — `run_synthesis` returns `Err(Error::SynthesisFailed { attempted, detail })` iff `attempted > 0 && written == 0`, where `detail` is every R9 counter as `name=value` pairs. `attempted == 0` (no clusters, all existing, all deferred-by-cap-0) → `Ok` with zeros. New variant in `error.rs`, **not** feature-gated, doc-commented with the C22 rationale. Declines count toward "produced nothing": a night on which the model declines every cluster is an error a human looks at — the opposite mistake has already cost this project a silent pass.
- **R12 (a synthesis is never merged into its own source)** — `pub fn is_citation_pair(a: &MemoryItem, b: &MemoryItem) -> bool` (either carries `cites:{other.key}`). Layer 1 and Layer 2 skip such a pair before merging (the merge writes are `consolidate.rs:1168` and `:1320`), and the `"merge"` arm of `apply_plans` (`consolidate.rs:584-619`) skips such a plan without calling the LLM. Every skip, in all three places, increments a new `ConsolidationReport.synthesis_merge_guarded` (`#[serde(default)]`); it is not counted as `merge_synthesis_failed`. Without this, the Jaccard lane can absorb a synthesis into a source (or archive the source) and union away the citations.

### Part B — LLM, wiring, deploy

- **R13 (LLM synthesiser)** — `llm` feature: `impl ClusterSynthesiser for LlmEnhancer` (`validator.rs`). One `complete_json(SYNTHESIS_SYSTEM, &render_synthesis_prompt(cluster))` call per cluster via the enhancer's existing client (add a `synthesise_cluster` method on `MergeSynthesiser`, which owns `client`, and delegate); increment `calls`. Mapping: `Err(e)` → `CallFailed(e.to_string())`; `Ok(None)` → `Unparseable`; `Ok(Some(v))` with `"pattern": false` → `Declined`; with `"pattern": true` + string `"synthesis"` + string-array `"cites"` → `Draft`; any other shape → `Unparseable`. Prompt in `llm/prompts.rs`: members as `key` + content truncated to `MAX_MEMBER_CHARS` chars (char boundary); instruct: state the ONE generalisation the items jointly support that none states alone; cite only keys listed; add no fact absent from the items; if there is none reply `{"pattern": false}`. Reply schema `{"pattern": bool, "synthesis": string, "cites": [string]}`.
- **R14 (budget)** — per night: ≤ `MAX_SYNTHESIS_CALLS_PER_RUN = 10` calls to the model in `llm-config.json` (brief: `nemotron-3-nano:30b-cloud`, free by measurement); ≤ 70/week against a measured weekly `request_count` of 2563 on that model (cost doc `:31`). Wall clock: the runner stops *starting* calls at 600 s; one in-flight call is bounded by `timeout_secs × (1 + max_retries)` (defaults 60 × 4 = 240 s), so synthesis adds ≤ 840 s inside the cron's `curl -m 1800`. No new model, no paid model, no call outside consolidation.
- **R15 (options + wiring)** — `ConsolidateOptions.synthesise: bool`, default `false`. `ConsolidateMemoryInput.synthesise: Option<bool>` (`#[serde(default)]`), mapped like `rescore_importance` (`tools.rs:331`). In `AgentMemory::consolidate`: if `opts.synthesise` and no enhancer is available (none configured, init failed, or `disable_llm`) → return `Err(Error::InvalidConfig(..))` **before any step runs** (HTTP 400, cron exit 2). Otherwise, after the free fn returns and before recalibration, run `run_synthesis(&enhancer)`; store its report in `ConsolidationReport.synthesis: SynthesisReport` (`#[serde(default)]`) and set `report.llm_calls_made = enhancer.calls_made()` afterwards. On `SynthesisFailed`, `tracing::warn!` the full `ConsolidationReport` (Steps 1–5 already committed) and return the error.
- **R16 (surfaces)** — `ConsolidationReportDto` gains `synthesis` (and `synthesis_merge_guarded`), `#[serde(default)]`. `amem-consolidate-cron.sh`: default `OPTS` adds `"synthesise":true`; the summary line adds `synth_written`, `synth_attempted`, `synth_declined`, `synth_call_failures`, `synth_unparseable`, `synth_rejected` (sum of the three reject fields — the only sum permitted, it is a display field and the parts stay in the JSONL), `synth_write_failures`, `synth_deferred`, `synth_existing`.
- **R17 (probe example)** — `crates/core/examples/synthesis_probe.rs <data_dir_copy> [--dry-run]`, features `fastembed-onnx,llm`. Opens `AgentMemory` over the **copy** with `FastEmbedEmbedder` (same construction as `no_loss_gate.rs`). `--dry-run`: print both levels' `ClusterSelection` — every cluster as `topic \t concept \t depth \t n \t member keys` — plus `too_common`, `overlapping`, `malformed_depth`, existing-key skips; **no LLM call, no write**. Full run: (1) `P0 = no_loss_probe(pre, 10, 2, retrieve_semantic)` over the pre-existing item list `pre`; (2) `run_synthesis` with `LlmEnhancer` from the copy's `llm-config.json`; (3) `P1 = no_loss_probe(pre, 10, 2, …)` over **the same `pre` list** (df identical by construction) and `P2` over the full post-run corpus. Print raw: item counts, all `SynthesisReport` fields, every written synthesis (key, cites, content), `P0/P1/P2` hit/sibling/unreachable/skipped/rate, and every `pre` item whose outcome changed between P0 and P1 with its query and returned keys.

### Non-Functional
- **N1** no field added to `UsageRecord`, `Metadata`, `MemoryItem`, `ConflictResolutionPlan`, or any other bincode-stored type; no new table, no second store, no `sqlite`.
- **N2** no new dependency.
- **N3** with `synthesise: false` (the default) consolidation behaves exactly as HEAD: same archived set, same report values for every pre-existing field, zero LLM calls added.
- **N4** suite green; clippy `--workspace --all-targets` ≤ **29**; fmt hunks ≤ **166**.
- **N5** probe/evidence runs on a COPY only (redb single-writer).

---

## Architecture

```mermaid
flowchart TD
    C["AgentMemory::consolidate"] --> F["free fn Steps 1–5<br/>(merge guard R12)"]
    F --> S{"opts.synthesise"}
    S -- no --> Q["recalibrate, flush"]
    S -- yes --> R["run_synthesis"]
    R --> SEL["select_clusters(d)<br/>pure, deterministic"]
    SEL --> LLM["ClusterSynthesiser<br/>≤10 calls, 600 s"]
    LLM --> V["validate_draft<br/>code checks cites + depth"]
    V -- ok --> W["store_insight<br/>vector + BM25 + graph"]
    V -- reject --> CNT["counter + warn"]
    W --> Q
```

- **Syntheses are items with tags, not a table.** Ladder (`search.rs:109`), decay/archival (`decay_inputs`), no-loss probe, TAG_INDEX and graph all apply unchanged. `retrieve_by_tag("cites:<key>")` is the reverse index "which syntheses rest on this fact" — free, and the hook the supersession stage needs. Rejected: a `SYNTHESES` table or a `citations` field — the field is a bincode break (N1), the table is second machinery with no measured reason.
- **Written by `AgentMemory`, after Steps 1–5.** The free fn has no embedder; writing there means `store.store_item` ⇒ an unreachable synthesis. Running last means it sees the post-archival corpus and a synthesis failure cannot abort archival.
- **Code picks clusters; the model only words and cites them.** Deterministic selection makes the dry run reproducible and the budget honest; the model never chooses what to read. Rejected: embedding-cosine neighbourhoods (needs the real embedder, untestable under `MockEmbedder`), LLM-chosen clusters (unbounded calls).
- **Citations are validated against the cluster, not trusted.** A cite outside the members rejects the whole draft rather than being dropped, because a model that invents one key has not read the others either.
- **Levels never mix (R3).** Simpler to test than "max depth of any cited item", and it blocks a depth-2 item that re-cites the facts under its own depth-1 source.
- **Write once, never overwrite (R5).** Overwriting a synthesis nightly would recreate the project's stated weakness: nothing records what was believed before.
- **Declines are failure when nothing is written (R11).** Chosen over C22's "a verdict is success" because a broken prompt that makes the model decline everything is indistinguishable from a clean night otherwise.
- **The measurement is population-fixed (R17).** Syntheses are trivially reachable by their own unique tags; probing only `pre` in both runs isolates the one real risk — syntheses displacing their sources from the top 10 (their `cites:` tokens match exactly the sources' key vocabulary, `fulltext.rs:289-311`).
- **Rejected**: a graph retrieval lane (C48 closed: 6.9%, does not beat raw BM25); refreshing syntheses when sources change (supersession); cross-topic clusters (v1 is topic-scoped, like the merge lanes).

---

## TDD Contract

Pure rows: `synthesis.rs` `mod tests`. Integration rows: new `crates/core/tests/integration_synthesis.rs` (no `llm` feature; `MockEmbedder(8)`, `concept_graph_enabled: true`, `_tmp/` via `test_support.rs`, an in-test `ClusterSynthesiser` mock that records calls and returns scripted attempts). Part B rows: new `crates/core/tests/integration_synthesis_llm.rs` (`#![cfg(feature = "llm")]`, HTTP stub per `integration_inbox.rs:93-174`, corpus with **no** conflict candidates so the stub never answers a validation call).

| id | test | given | expects |
|----|------|-------|---------|
| **R7-C** | `a_draft_with_no_citations_is_rejected` | valid cluster of 3, draft `cites: []` | `Err(TooFewCitations)` |
| **R7-C** | `a_draft_citing_one_item_is_rejected` | cites 1 member | `Err(TooFewCitations)` |
| **R7-C** | `a_draft_citing_two_items_is_rejected` | cites 2 members | `Err(TooFewCitations)` (MIN_CITATIONS = 3) |
| R7 | `a_duplicated_citation_counts_once` | cites `[a,a,a]` | `Err(TooFewCitations)` |
| R7 | `a_citation_outside_the_cluster_rejects_the_draft` | 3 real + 1 invented key | `Err(CitationOutsideCluster)` |
| R7 | `a_valid_draft_builds_a_tagged_item` | 3 members cited | item has exactly one `type:synthesis`, `synthesis-depth:1`, 3 `cites:` tags, key per R5, importance 0.6 |
| **R3-C** | `a_depth_three_draft_is_rejected` | cluster with `depth = 3`, members depth 2 | `Err(DepthExceeded)` — validator rejects even if selection were wrong |
| R3 | `a_depth_two_draft_citing_a_fact_is_rejected` | depth-2 cluster whose member list includes a depth-0 item | `Err(DepthExceeded)` |
| R2 | `a_synthesis_without_a_depth_tag_has_no_depth` | `type:synthesis`, no depth tag; and one with two depth tags; and `synthesis-depth:9` | all `None` |
| **R4-C** | `a_concept_shared_by_two_items_forms_no_cluster` | topic with exactly 2 items sharing a concept | 0 clusters |
| **R4-C** | `depth_two_items_never_form_a_cluster` | 5 depth-2 syntheses sharing a concept | `select_clusters(_, 1)` and `(_, 2)` both 0 clusters (and no depth-3 call is possible) |
| R4 | `ledger_rows_and_hold_items_are_not_members` | 3 `type:activity` + 3 `amem-hold` items sharing a concept | 0 clusters |
| R4 | `a_concept_in_too_many_items_is_counted_not_clustered` | 17 items share one concept | 0 clusters for it, `too_common == 1` |
| R4 | `cluster_selection_is_deterministic` | same corpus, shuffled input order | identical `clusters` (topic, concept, member keys) |
| R4 | `tags_do_not_form_clusters` | 3 items sharing only tags (`type:fix`, `pinned`), unrelated content | 0 clusters |
| **R8** | `a_synthesis_is_reachable_through_retrieve_semantic` | 3 facts sharing concept `quantizer_drift`; mock returns a valid draft whose content contains token `zqxsynthterm` | after `run_synthesis` (flushed) `retrieve_semantic(None, "zqxsynthterm", 5)` returns the synthesis key. **Fails if written via `store.store_item`** |
| R8 | `a_synthesis_is_findable_from_each_source` | as above | `retrieve_by_tag("cites:<k>")` returns the synthesis for each of the 3 sources |
| R8 | `the_call_budget_is_enforced_and_the_rest_deferred` | 13 independent clusters, mock always declines-then-drafts valid | `attempted == 10`, `clusters_deferred == 3`, mock call count == 10 |
| R5 | `an_existing_synthesis_is_not_rewritten` | run twice on the same corpus | second run: `attempted == 0`, `skipped_existing == 1`, content unchanged, returns `Ok` |
| R3 | `a_second_level_uses_only_first_level_syntheses` | 3 depth-1 syntheses in one topic sharing a concept + facts | mock sees a depth-2 cluster whose members are exactly the 3 syntheses |
| **R9** | `every_attempt_lands_in_exactly_one_counter` | 8 clusters; mock scripted: draft-ok, declined, call-failed, unparseable, no-cites, outside-cite, too-short, draft-ok | each counter as scripted, `written == 2`, invariant holds, `written_keys.len() == 2` |
| **R11** | `attempted_but_nothing_written_is_an_error` | 3 clusters, mock always `CallFailed` | `Err(SynthesisFailed { attempted: 3, .. })`; `detail` contains `call_failures=3` |
| **R11-C** | `nothing_to_do_is_not_an_error` | corpus with no cluster | `Ok`, all counters 0, mock never called |
| R11 | `all_declined_is_an_error` | mock always `Declined` | `Err(SynthesisFailed ..)` |
| R12 | `a_synthesis_is_never_merged_into_its_source` | a source and a synthesis citing it with identical content, `consolidate` default opts | both still live after consolidation, citations intact |
| **R12-C** | `two_ordinary_duplicates_still_merge` | two untagged identical items | one archived, exactly as HEAD (guard does not over-apply) |
| **N3** | `synthesise_off_changes_nothing` | mixed 6-item corpus, `ConsolidateOptions::default()` | `report.synthesis` all zero; archived set == literal expected set |
| R13 | `the_llm_reply_maps_to_an_attempt` (Part B, unit, `llm`) | JSON: pattern false / valid / missing `cites` / `cites` not array | Declined / Draft / Unparseable / Unparseable |
| R15 | `synthesis_without_an_llm_is_a_config_error` (Part B) | `synthesise: true`, `disable_llm: true` | `Err(InvalidConfig)`; store unchanged (item count, archived count identical) |
| R15 | `consolidate_writes_a_synthesis_through_the_llm` (Part B) | stub returns a valid synthesis citing the 3 fact keys | `report.synthesis.written == 1`, stub call count == 1, `llm_calls_made ≥ 1` |
| R15 | `a_stub_returning_garbage_fails_the_run` (Part B) | stub returns `{"x":1}` | `Err(SynthesisFailed)` (unparseable) |
| R15 | `consolidate_tool_accepts_synthesise` (Part B, `crates/mcp/tests/consolidate_parity.rs`) | `synthesise: Some(true)` | reaches `ConsolidateOptions.synthesise == true` |

**Acceptance tests:** `a_synthesis_is_reachable_through_retrieve_semantic` (a plausible implementation copies the `store.store_item` idiom used by every other writer in `consolidate.rs` and passes every counter test while writing unreachable items), `every_attempt_lands_in_exactly_one_counter`, and `attempted_but_nothing_written_is_an_error`. The **controls** (`-C` rows) guard over-application: no single-item/two-item/uncited synthesis, no depth 3, no cluster below size 3, merge guard does not block ordinary merges, nothing-to-do stays `Ok`.

### Falsification (each mutation must compile; paste diff, FAILING output, reverted PASSING output)
1. In `run_synthesis` replace `self.store_insight(..)` with `self.store.store_item(&item)` → `a_synthesis_is_reachable_through_retrieve_semantic` FAILS.
2. In `validate_draft` change `MIN_CITATIONS` check to `< 1` → `a_draft_citing_one_item_is_rejected` and `a_draft_citing_two_items_is_rejected` FAIL; `a_draft_with_no_citations_is_rejected` still passes (shows the controls are distinct).
3. Remove the depth check from `validate_draft` only → `a_depth_three_draft_is_rejected` FAILS while `depth_two_items_never_form_a_cluster` passes (the two enforcement points are independent).
4. Make R11 return `Ok` → `attempted_but_nothing_written_is_an_error` FAILS, `nothing_to_do_is_not_an_error` passes.
5. Delete the `rejected_content += 1` increment → `every_attempt_lands_in_exactly_one_counter` FAILS on the invariant. (Write failures cannot be forced cleanly through `store_insight` in-process; if you find a clean way, add a scripted write failure to that test and falsify `write_failures` too — otherwise say so.)

---

## Evidence (Part B; raw output only)

**Copy (mandatory):** from host, `~/.local/share/amem/data/rest` — refuse unless `agent-memory.redb` ≥ 17,379,328 bytes (C62; the retired container path holds an 8,957,952-byte **different** corpus). Copy `.redb` + `fulltext/` + `llm-config.json` together (gate script header). `sha256sum` the `.redb` before and after. Never open the live dir. **If no copy is obtainable, STOP and report — do not substitute a synthetic corpus.**

- **E0 — instrument check (C63):** on the copy, run `no_loss_gate` (existing example) and `synthesis_probe` P0. Their `unreachable_rate` and counts must be **identical** (same code path, embedder, k=10, terms=2). Report beside the gate's calibration `0.129771 / 1179`, explaining any difference by corpus date only. If E0 disagrees, STOP: the new instrument is not the gate.
- **E1 — dry run:** `synthesis_probe <copy> --dry-run`. Paste the full cluster list and counters. No LLM call (confirm the model's `request_count` unchanged or state that it could not be read).
- **E2 — full run on a fresh copy:** paste all counters, every written synthesis, `P0/P1/P2`, every changed `pre` item. Required: `written ≥ 1`; P1 `unreachable` count ≤ P0 `unreachable` + 6 (≈0.5 pp of 1179), with every flip listed; P2 rate reported but **never** presented as an improvement (it is biased low by construction). Reachability ≠ usefulness: the orchestrator judges the synthesis texts; the implementer reports them without grading.
- **E3 — gates:** as Exit Criteria.
- **Post-deploy (not an exit criterion — cannot pass before deploy):** first cron night's summary line with `synth_*` fields; next `no-loss-gate.sh` run ≤ 0.17; nemotron `request_count` delta ≤ 10 and usage bar unchanged.

---

## Exit Criteria — Part A (from `/projects/amem`)

- [ ] `cargo test --quiet -p agent-memory-core --lib synthesis:: 2>&1 | grep -qE "^test result: ok\. [1-9]"` — pure rows exist and pass (R1–R7)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis 2>&1 | grep -qE "^test result: ok\. [1-9][0-9]"` — ≥ 10 integration rows pass
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis a_synthesis_is_reachable_through_retrieve_semantic 2>&1 | grep -qE "^test result: ok\. 1 passed"` — acceptance (R8)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis every_attempt_lands_in_exactly_one_counter 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R9/R10)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis attempted_but_nothing_written_is_an_error 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R11)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis nothing_to_do_is_not_an_error 2>&1 | grep -qE "^test result: ok\. 1 passed"` — control (R11-C)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis two_ordinary_duplicates_still_merge 2>&1 | grep -qE "^test result: ok\. 1 passed"` — control (R12-C)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_synthesis synthesise_off_changes_nothing 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (N3)
- [ ] `grep -q "pub trait ClusterSynthesiser" crates/core/src/synthesis.rs && grep -q "pub fn validate_draft" crates/core/src/synthesis.rs && grep -q "pub fn select_clusters" crates/core/src/synthesis.rs`
- [ ] `grep -q "SynthesisFailed" crates/core/src/error.rs`
- [ ] `grep -q "store_insight" crates/core/src/synthesis.rs || grep -A80 "pub async fn run_synthesis" crates/core/src/memory.rs | grep -q "store_insight"` — the runner (wherever it lives) calls `store_insight`
- [ ] `! grep -n "store_item" crates/core/src/synthesis.rs` — never the unreachable write path
- [ ] `! grep -A80 "pub async fn run_synthesis" crates/core/src/memory.rs | grep -q "store\.store_item"`
- [ ] `git diff --quiet HEAD -- crates/core/src/search.rs` — ladder not edited (G5)
- [ ] `git diff --quiet HEAD -- crates/core/src/types.rs` — no field on bincode types (N1)
- [ ] `cargo test --workspace --quiet 2>&1 | awk '/^test result: FAILED/{f++} /^test result: ok/{o++} END{exit !(f==0 && o>=29)}'` — no failing binary, and the suite actually ran (a compile error prints no `FAILED` line)
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 29 {exit 0} {exit 1}'` — (N4)
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 166 {exit 0} {exit 1}'` — (N4)
- [ ] `git diff --quiet HEAD -- specs/ && [ -z "$(git status --short specs/ | grep -v '^?? specs/07-')" ]` — no existing spec edited
- [ ] `! git diff --name-only HEAD | grep -qE "^crates/demo-repo/"`

## Exit Criteria — Part B

- [ ] `cargo test --quiet -p agent-memory-core --features llm --test integration_synthesis_llm 2>&1 | grep -qE "^test result: ok\. [3-9]"` — ≥ 3 LLM-wiring rows pass (R13, R15)
- [ ] `cargo test --quiet -p agent-memory-core --features llm --lib the_llm_reply_maps_to_an_attempt 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R13)
- [ ] `cargo test --quiet -p agent-memory-mcp --test consolidate_parity consolidate_tool_accepts_synthesise 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R15)
- [ ] `grep -q "impl ClusterSynthesiser for LlmEnhancer" crates/core/src/llm/validator.rs`
- [ ] `grep -q "SYNTHESIS_SYSTEM" crates/core/src/llm/prompts.rs`
- [ ] `grep -q '\\"synthesise\\":true' deploy/cron/amem-consolidate-cron.sh && grep -q 'synth_written' deploy/cron/amem-consolidate-cron.sh` — (R16)
- [ ] `bash -n deploy/cron/amem-consolidate-cron.sh`
- [ ] `grep -q "synthesis" crates/server/src/routes/consolidate.rs` — DTO carries the report (R16)
- [ ] `cargo build --release -p agent-memory-core --features fastembed-onnx,llm --example synthesis_probe` — (R17)
- [ ] all Part A criteria still pass
- [ ] `cargo test --workspace --quiet 2>&1 | awk '/^test result: FAILED/{f++} /^test result: ok/{o++} END{exit !(f==0 && o>=29)}'`
- [ ] clippy ≤ 29 and fmt ≤ 166 (same commands as Part A)

**Every criterion is decided by an EXIT CODE.** Run each against the tree and check `echo "exit: $?"` says what the sentence says. The `!` on negative greps is mandatory (a bare `grep -q` exits 0 when the forbidden thing is FOUND). A test filter matching zero tests prints `ok. 0 passed` — hence `[1-9]` / `1 passed`. Each literal grepped above is in the file where the implementation is required to put it; if you legitimately place it elsewhere, STOP and report rather than moving code to satisfy a grep (D5).

**Prose criteria**:
1. Test counts pasted raw, one line per binary, **unsummed**; clippy and fmt counts before and after.
2. The five falsifications (Part A), each: diff, failing output, reverted passing output, confirmation it compiled.
3. Existing tests changed and why, or "none". `consolidate_parity.rs` may gain a test; none may be weakened.
4. Part B: E0–E2 raw, with sha256 of the copy before/after each run.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.**
- **G3 — do NOT weaken, skip, `#[ignore]` or delete a test.**
- **G4 — no field on `UsageRecord`, `Metadata`, `MemoryItem` or any bincode-stored type**; no new redb table; no `sqlite`. Why: a new field makes every existing row undeserialisable.
- **G5 — do NOT edit `half_life_for`, `query_decay_floor`, `decay_inputs`, ladder values, `decay_floor`, `archive_grace_days`.** `type:synthesis` is already on the ladder.
- **G6 — never write a synthesis with `store.store_item`.** Why: it bypasses embedding and fulltext; the item would exist and be unreachable.
- **G7 — never trust model output for citations or depth.** Code validates every cite against the cluster.
- **G8 — no graph retrieval lane, no change to `retrieve_semantic` ranking.** C48 is closed.
- **G9 — no paid model, no call outside consolidation, no raise of `MAX_SYNTHESIS_CALLS_PER_RUN` via request options.**
- **G10 — never open the live data dir;** evidence on copies only. If no copy is obtainable, STOP.
- **G11 — never modify, import or reference `crates/demo-repo/`.**
- **G12 — do NOT fix the pre-existing silent drop at `consolidate.rs:1518` or the unindexed merge write at `:486`** — report them; they are separate register entries.
- **G13 — raw output, never summed totals** (the cron's `synth_rejected` display sum is the single exception, R16).
- **G14 — test artefacts under `_tmp/`** via `test_support.rs`; no absolute paths.

### Error handling expectations
- `store_insight` failure inside the runner → `write_failures += 1`, `warn!`, continue (R10). Never `let _ =`, never `.is_ok()`-gated counting.
- `list_all_keys` / `get_items_batch` failure in the runner → `?` (loud).
- `attempted > 0 && written == 0` → `Err(SynthesisFailed)` with every counter in `detail` (R11); the full report is logged before returning.
- `synthesise: true` without a usable LLM → `Err(InvalidConfig)` before any consolidation step (R15).
- A malformed depth tag → member excluded and counted `malformed_depth`, never treated as depth 0.
- Char-boundary-safe truncation for `MAX_MEMBER_CHARS` (no byte slicing of UTF-8).

---

## Deliberately not in this spec
Supersession / refreshing a synthesis when its sources change; archiving or flagging a synthesis whose citations were archived or hard-deleted (after `archive_grace_days` a `cites:` tag can dangle — recommend a lint kind in a later spec); cross-topic clusters; tuning the R1 constants; `acted` usage; the two pre-existing defects in G12.

---

## Files to Modify

| File | Part | Change |
|------|------|--------|
| `crates/core/src/synthesis.rs` | A | new: constants, depth, selection, validation, trait, `SynthesisReport` (R1–R7, R9) |
| `crates/core/src/lib.rs` | A | `pub mod synthesis;` |
| `crates/core/src/memory.rs` | A, B | `run_synthesis` (R8–R11); wiring in `consolidate` (R15) |
| `crates/core/src/error.rs` | A | `SynthesisFailed` (R11) |
| `crates/core/src/consolidate.rs` | A, B | `is_citation_pair` guard at Layer 1/2/merge plans + `synthesis_merge_guarded` (R12); `synthesise` option; `synthesis` report field (R15) |
| `crates/core/tests/integration_synthesis.rs` | A | new |
| `crates/core/src/README.md` | A | one paragraph: synthesis items, tags, depth rule |
| `crates/core/src/llm/validator.rs`, `llm/prompts.rs` | B | `ClusterSynthesiser for LlmEnhancer`, prompt (R13) |
| `crates/core/tests/integration_synthesis_llm.rs` | B | new |
| `crates/mcp/src/tools.rs`, `crates/mcp/tests/consolidate_parity.rs` | B | `synthesise` option + test (R15) |
| `crates/server/src/routes/consolidate.rs` | B | DTO fields (R16) |
| `deploy/cron/amem-consolidate-cron.sh` | B | opts + summary (R16) |
| `crates/core/examples/synthesis_probe.rs` | B | new (R17) |
| `docs/ops/MEASUREMENT-HARNESS.md` | B | record E0–E2 |

**Not modified**: `types.rs`, `search.rs`, `fulltext.rs`, `eval.rs`, `store/`, `ConsolidationEnhancer` trait, `deploy/no-loss-gate.sh`, `crates/core/examples/no_loss_gate.rs`, existing specs, `HANDOFF.md`, `crates/demo-repo/`.
