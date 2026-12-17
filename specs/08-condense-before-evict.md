# amem — spec-08: condense before evict (S5)
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: an archived body is unreachable, and the only thing standing between it and permanent deletion is **one string in one cron script** — every caller that omits `archive_grace_days` (MCP `consolidate_memory`, REST `{}`) hard-deletes with the 14-day code default, and nothing is condensed first.
- **Status**: SPECIFIED — not yet dispatched · *(lifecycle: SPECIFIED → IN PROGRESS on dispatch → IMPLEMENTED — awaiting review → DONE after the orchestrator commits and updates HANDOFF.md)*
- **Source**: register C75 + S5 brief (2026-09-24)
- **Depends-On**: spec-07 (`synthesis.rs`, `select_clusters` — on HEAD `2d2ae71`).
- **Split**: two parts, dispatched **in order**, each leaves a green tree. **Part A** = mechanism, protection, wiring, tests (no deploy, no evidence). **Part B** = DTO/cron surfaces, `evict_probe` example, evidence on a store copy. Each part has its own Exit Criteria block.

### What this spec turns on, builds-but-leaves-off, and does not build

| Half | State after this spec | Why |
|---|---|---|
| **Protection** — no hard delete without a proven condensation, on every call path | **ON, unconditionally** | Closes the 14-day-default path (premise corrected #3) the day it lands. Costs nothing: production has hard-deleted 0 items ever. |
| **The sweep** (condense → prove → evict) | **BUILT, OFF** — `evict_archived` defaults `false`; the cron is not changed | Condensation is lossy past `CONDENSED_MAX_CHARS`, and `docs/ops/KNOWLEDGE-PRESERVATION.md` is a hard rule. Enabling is a separate human decision made on E2's per-item `chars_discarded` listing. |
| **Reach the archive** (a retrieval mode that reads `ARCHIVE`) | **NOT BUILT** | Argued in Architecture: the archive is measured to be merge losers; surfacing them re-introduces the duplicates consolidation removed. |

---

## Verified Premises (read at HEAD `2d2ae71`, 2026-09-24)

### Confirmed
- `redb_store.rs:41-44` — `ArchiveEnvelope { item: MemoryItem, archived_at }` is **private**; no method returns an archived body. The only `ARCHIVE` readers are `list_archived_older_than` (`:611`, keys only) and the two writers. A condenser needs a new read method (R6).
- `archive_item` (`redb_store.rs:331-377`): one txn removes `ITEMS`, `VECTORS`, `PENDING_VECTORS`, all index rows, then `archive_table.insert(key, …)` (`:373`).
- `hard_delete_item` (`redb_store.rs:384-398`): removes `ARCHIVE[key]` **and, unconditionally, `VECTORS[key]` / `PENDING_VECTORS[key]`** — no check that `key` is not live again in `ITEMS`.
- `get_items_batch` (`redb_store.rs:303-321`) reads `ITEMS` only ⇒ archived keys resolve to `None` in `retrieve_semantic` (`memory.rs:731`).
- Step 3 decay archival `consolidate.rs:1805-1861`; Step 4 eviction `:1864-1873` = `list_archived_older_than(cutoff)` → `hard_delete_item` per key, `?` loud, `memories_hard_deleted += 1`. The free fn has **no embedder and no fulltext handle** (signature `:1163-1175`).
- `ConsolidateOptions::default().archive_grace_days == 14.0` (`consolidate.rs:150`), pinned by `the_default_grace_stays_short` (`integration_consolidate.rs:812-818`, spec-03 part 3 R3: *"production opts in explicitly"*). MCP maps `None` → that default (`crates/mcp/src/tools.rs:193,324`); the REST DTO is the same type. Cron sets 365 (`deploy/cron/amem-consolidate-cron.sh:50`).
- `FulltextIndex::remove_item` (`fulltext.rs:266-272`) has **no production caller** (only `tests/integration_fulltext_key_terms.rs:212`); `index_item` is delete-then-add (`:245-263`); `search` parses over `content` + `key_terms` (`:342-351`); `commit` reloads the reader (`:373-382`).
- `store_insight` (`memory.rs:461-509`): commits redb (`store_item_with_vector`, `:483`) **before** taking the fulltext writer lock (`index_item`, `:492`) — never nested. `RedbStore` holds no fulltext handle, so no redb write txn can ever wait on the fulltext lock. ⇒ lock order *fulltext writer → redb write txn* is deadlock-free (R7).
- `retrieve_semantic` calls `note_surfaced` on every returned item (`memory.rs:~794`) — it **writes usage**, so it cannot be used as an in-run proof (it would change what Step 3 archives, spec-06).
- `AgentMemory::consolidate` order (`memory.rs:1136-1370`): free fn → C68 merge re-index → C71 stale-tag re-index → synthesis (`if opts.synthesise`) → recalibrate → `flush`.
- Snapshot exclusion choke point: `consolidate.rs:1204-1212` (`HOLD_TOPIC`). Synthesis eligibility: `synthesis.rs:143-180`.
- Gate: `no_loss_gate.rs` probes `graph_lane::load_corpus` (`graph_lane.rs:324-333`) = **`ITEMS` only**. `deploy/no-loss-gate.sh` copies the store to its own scratch (`:163-174`), size guard `17379328` (`:116`), `THRESHOLD=0.17` (`:127`); env `AMEM_DATA_DIR`, `AMEM_NO_LOSS_PROBE_BIN`, `AMEM_GATE_LOG`, `AMEM_GATE_SUMMARY`.
- `eval::no_loss_probe` returns per-key `results` (`eval.rs:305-350`); `candidate_terms` = non-`type:` tags whole + key segments (`:208-243`).
- `Embedder` is a public trait (`embedder.rs:14`) ⇒ a test can inject a switchable failing embedder. `MemoryItem` does **not** derive `PartialEq` (`types.rs:199`).
- `[[example]] no_loss_gate` declares `required-features = ["fastembed-onnx"]` (`crates/core/Cargo.toml:72-78`).
- **Measured on host, read-only, 2026-09-24** (`~/.local/state/amem/consolidation-summary.log*`): live `agent-memory.redb` = 17,379,328 B. Per-night counters:

  | night (UTC) | archived | merged | sem_merged | hard_deleted |
  |---|---|---|---|---|
  | 2026-09-21T20:47 | 4 | 0 | 4 | 0 |
  | 2026-09-21T23:24 | 51 | 1 | 50 | 0 |
  | 2026-09-22T02:07 | 18 | 0 | 18 | 0 |
  | 2026-09-23T02:03 | 61 | 48 | 13 | 0 |
  | 2026-09-24T04:07 | 107 | 88 | 19 | 0 |
- Baselines at HEAD: `cargo clippy --workspace --all-targets` → **27** `^warning|^error` lines; `cargo fmt --all -- --check` → **147** `Diff in` hunks; `cargo test --workspace --quiet` → **38** `test result: ok` lines, 0 FAILED.

### Brief premises corrected
1. **"107 items sit in the ARCHIVE table"** — 107 is last night's `memories_archived`, a **per-run delta**. `ARCHIVE` is cumulative: the five logged nights alone counted 4, 51, 18, 61, 107, and LLM-merge absorptions are archived **without** touching `memories_archived` (`consolidate.rs:791-793` → `plans_archived`, `:1666`). Rows from before the logs rotated (KEEP=4) are unknown. The table's size and age distribution are **unmeasured**; E0 measures them.
2. **"Decay destroys reachability"** — in every logged night `archived == merged + sem_merged` exactly: **Step 3 decay archived zero items**. The archive is merge losers. Layer 1/2 keep the **winner's** content and union the loser's tags (`consolidate.rs:1334-1358`, `:1509-1532`); LLM merges write the model's union content (`:596`). What a sweep would destroy is mostly (a) the loser's **key identity** and (b) any loser text the winner lacks — not whole facts. This is why the condensation carries original tags and key (R3) and why "reach the archive" is not built.
3. **"Not lost only because the 365-day grace has never been swept — a policy"** — sharper than stated: the policy is **one cron string**. The code default is 14 d and the MCP tool / REST route fall back to it, so any `consolidate` call that omits the field hard-deletes every body archived > 14 d ago, uncondensed. First crossing for *logged* rows: 2026-10-05; older rows may already qualify. R10 closes this regardless of whether the sweep is ever enabled.
4. **Not in the brief — a second deletion path.** `archive_item` writes `ARCHIVE[key]` with `insert` (`redb_store.rs:373`): archive `k`, re-store `k` live, archive `k` again ⇒ the first archived body is **overwritten** — no counter, no Step 4. Out of scope (G12); recommend a register entry. E0 measures the lower bound (keys present in both `ITEMS` and `ARCHIVE`).
5. **Not in the brief — the worse failure side has a crash-free trigger.** If `k` is live again (same scenario as #4), `hard_delete_item(k)` strips the live item's `VECTORS` row, and a naive C75 fix (`fulltext.remove_item(k)`) strips its BM25 doc — *a live item with no index entry*, deterministically. And REST writes are served **during** consolidation, so any check-then-delete across the two systems races with `store_insight`. R6 + R7 close both.
6. **"Show `unreachable_rate` did not rise"** — necessary but **blind**: the gate's population is `ITEMS`; archived items are never probed, so a sweep that destroyed every archived body would leave the gate unchanged. And condensations carry a unique `condensed-from:` tag ⇒ near-certain self-hits ⇒ adding them **lowers** the gate's rate by construction (spec-07 corrected #6, again). The acceptance measure must be population-fixed **and include the swept items** (R15).
7. **"Tombstone"** collides with HNSW soft-delete tombstones (`tombstone_rebuild_triggered`, `consolidate.rs:1875-1879`). This spec calls the item a **condensation**.
8. **"Prove reachable before the body goes"** cannot use `retrieve_semantic` in-run (usage side effect, above). The in-run proof is durability + indexed-ness (R5); ranking reachability is proven on a copy (R15/E2).

---

## Overview

```
                 HEAD                                        spec-08
hard delete      free fn Step 4, any caller, grace 14 d      only AgentMemory::run_eviction, only if evict_archived
precondition     none                                        a condensation written via store_insight AND proven durable+indexed
condensation     —                                           item `condensed/<k>`: excerpt ≤ 400 chars, original tags,
                                                             `type:condensed`, `condensed-from:<k>`, original timestamp/importance
redb ↔ fulltext  fulltext never cleaned (C75)                conditional redb delete runs INSIDE the fulltext writer lock
failure side     —                                           crash ⇒ dangling ghost doc; never a live item without an index entry
consolidation    —                                           condensations excluded from the snapshot and from synthesis clusters
```

The dangerous implementations are (a) writing the condensation with `store.store_item` like every other consolidation writer — it exists and is unreachable, and the body is then deleted; (b) reusing the original key — eviction's own deletes then destroy the condensation's index rows; (c) checking "is `k` live?" in one call and deleting in another — the race in corrected #5; (d) a protection test that cannot fail because no archived item is past the cutoff (C76).

---

## Requirements

### Part A — mechanism, protection, wiring (no LLM, no feature gate)

New module `crates/core/src/condense.rs` (`pub mod condense;` in `lib.rs`, always compiled). It is **pure**: no store, no fulltext, no async.

- **R1 (constants)** — `pub const CONDENSED_KEY_PREFIX: &str = "condensed/"`, `CONDENSED_TYPE_TAG: &str = "type:condensed"`, `CONDENSED_FROM_TAG_PREFIX: &str = "condensed-from:"`, `CONDENSED_MAX_CHARS: usize = 400`, `MAX_EVICTIONS_PER_RUN: usize = 200`. Unmeasured choices; E2 is their first evidence. Do not tune them in this spec.
- **R2 (identity — fail closed)** — `pub fn condensed_key(original: &str) -> String` = prefix + original. `pub fn condensation_source(item: &MemoryItem) -> Option<&str>` returns `Some(k)` **iff** all hold: the item carries `CONDENSED_TYPE_TAG`; it carries **exactly one** tag starting with `CONDENSED_FROM_TAG_PREFIX`, with non-empty remainder `k`; and `item.key == condensed_key(k)`. Anything else → `None`. `pub fn is_condensation(item: &MemoryItem) -> bool`. A tag alone can never claim the exemptions in R12.
- **R3 (build — pure)** — `pub fn build_condensation(archived: &MemoryItem) -> MemoryItem`:
  - key `condensed_key(&archived.key)`;
  - content: `archived.content.trim()`; if its **char** count ≤ `CONDENSED_MAX_CHARS` keep it whole, else its first `CONDENSED_MAX_CHARS` chars + `"…"` (U+2026) — char-boundary safe; if the trimmed content is empty, use `archived.key`;
  - tags: the archived item's tags **minus** any `condensed-from:*` tag, plus `CONDENSED_TYPE_TAG` and `condensed-from:{archived.key}`; sorted, deduped;
  - `topic`, `related_topics`, `scope`, `timestamp`, `importance`: copied verbatim from the archived item.
- **R4 (classification — pure)** —
  ```rust
  pub enum CandidateAction { Condense, SkipArchivedCondensation, SkipLiveKey, SkipCondensationArchived, SkipKeySquatted }
  pub fn classify_candidate(archived: &MemoryItem, live_same_key: bool,
                            live_condensation: Option<&MemoryItem>, condensation_archived: bool) -> CandidateAction
  ```
  First match wins: (1) `is_condensation(archived)` → `SkipArchivedCondensation` (a condensation a human archived is the terminal form — never evicted); (2) `live_same_key` → `SkipLiveKey` (corrected #5); (3) `condensation_archived` → `SkipCondensationArchived` (a human archived this item's condensation — do not silently re-create it; keep the body); (4) `live_condensation` is `Some(c)` with `condensation_source(c) != Some(archived.key.as_str())` → `SkipKeySquatted`; (5) else `Condense` (covers "no condensation yet" and "condensation already live" = resume).
- **R5 (proof — pure)** — `pub fn condensation_proven(expected: &MemoryItem, stored: Option<&MemoryItem>, fulltext_has_committed_doc: bool) -> bool` = `stored` is `Some(s)` with `s.key`, `s.content`, `s.metadata.tags` equal to `expected`'s, **and** `condensation_source(s) == condensation_source(expected)`, **and** `fulltext_has_committed_doc`. BOTH systems are required: a redb row without a BM25 doc is the C68/C71 shape; a BM25 doc without a redb row is the C75 ghost shape.
- **R6 (store — no new table)** — in `redb_store.rs`:
  - `pub fn get_archived(&self, key: &str) -> Result<Option<(MemoryItem, DateTime<Utc>)>>` — one read txn on `ARCHIVE`. `ArchiveEnvelope` stays private and unchanged.
  - `pub enum ConditionalDelete { Deleted, LiveKeyPresent, NotArchived }` and `pub fn hard_delete_archived_unless_live(&self, key: &str) -> Result<ConditionalDelete>` — **one** write txn: if `ITEMS` contains `key` → return `LiveKeyPresent` **without writing anything**; else if `ARCHIVE` lacks `key` → `NotArchived`; else remove `ARCHIVE[key]`, `VECTORS[key]`, `PENDING_VECTORS[key]`, commit, `Deleted`. The liveness check and the delete are in the **same** txn — redb's single writer serialises it against `store_insight`'s txn.
  - `hard_delete_item` is left as is and, after this spec, has **no production caller**.
- **R7 (fulltext)** — in `fulltext.rs`:
  - `pub fn contains_key(&self, key: &str) -> Result<bool>` — `true` iff a **committed** document whose `key_field` equals `key` exactly is visible to the current reader (exact term on `key_field`, not the query parser).
  - `pub fn remove_item_if<F: FnOnce() -> Result<bool>>(&self, key: &str, gate: F) -> Result<bool>` — acquires the writer mutex, **calls `gate` while holding it**, issues `delete_term(key)` only if `gate` returned `Ok(true)`; returns the gate's bool; a gate `Err` is propagated with no delete. Doc comment states the lock order (fulltext writer → redb write txn) and why the reverse cannot occur (premises). Why: `store_insight` commits redb **then** waits for this lock, so a concurrent write of `k` either commits before our txn (the gate sees it live → no delete) or indexes after our `delete_term` (its add wins). No interleaving deletes a live item's doc.
- **R8 (the runner)** — `pub async fn run_eviction(&self, grace_days: f64) -> Result<crate::condense::EvictionReport>` on `AgentMemory` in `memory.rs` (inherent, **not** on `MemoryService`), plus `pub async fn get_archived(&self, key: &str) -> Result<Option<MemoryItem>>` (read-only, inherent). Phases, exactly:
  1. `cutoff = now − grace_days`; `candidates = store.list_archived_older_than(cutoff)?`, **sorted ascending**; `report.candidates = len`. The first `MAX_EVICTIONS_PER_RUN` proceed; the rest → `deferred`.
  2. Per candidate `k`: `store.get_archived(k)?` → `None` ⇒ `vanished`. Else read `get_item(k)?`, `get_item(condensed_key(k))?`, `get_archived(condensed_key(k))?` and `classify_candidate`. A `Skip*` → its counter, `debug!`. `Condense` → `attempted += 1` **before** the write; `self.store_insight(&c.key, &c.content, c.metadata.clone())` with `c = build_condensation(&archived)` — **never** `store.store_item`. `Err` → `condense_failures += 1`, `warn!`, continue. `Ok` → `condensations_written += 1`, or `condensations_rewritten += 1` if the condensation was already live (resume after a crash; the rewrite re-indexes a BM25 doc a crash may have lost).
  3. `self.flush().await?` **once** (commits every condensation's BM25 doc).
  4. Per written `k`: `condensation_proven(&c, store.get_item(&c.key)?.as_ref(), fulltext.contains_key(&c.key)?)`. `false` → `unproven += 1`, `warn!`; the body stays archived, the condensation stays live.
  5. Per proven `k`: `self.fulltext.remove_item_if(k, || /* store.hard_delete_archived_unless_live(k) */ …)` — the conditional redb delete **runs inside the gate closure**; the gate returns `true` only for `Deleted`. Outcomes: `Deleted` → `evicted += 1`, push `evicted_keys`; `LiveKeyPresent` → `evict_live_raced += 1`; `NotArchived` → `evict_not_archived += 1`; `Err` → `evict_failures += 1`, `warn!`, continue.
  6. `self.flush().await?` once (commits the ghost-doc deletions).
  7. R11.
- **R9 (counters)** — `pub struct EvictionReport` in `condense.rs` (`Debug, Clone, Default, PartialEq, Serialize, Deserialize`), `usize` fields: `candidates`, `deferred`, `vanished`, `skipped_archived_condensation`, `skipped_live_key`, `skipped_condensation_archived`, `skipped_key_squatted`, `attempted`, `condensations_written`, `condensations_rewritten`, `condense_failures`, `unproven`, `evicted`, `evict_live_raced`, `evict_not_archived`, `evict_failures`, and `evicted_keys: Vec<String>`. **Invariants**:
  - **I1** `candidates == deferred + vanished + skipped_archived_condensation + skipped_live_key + skipped_condensation_archived + skipped_key_squatted + attempted`
  - **I2** `attempted == condense_failures + unproven + evicted + evict_live_raced + evict_not_archived + evict_failures`
  - **I3** `condensations_written + condensations_rewritten == attempted − condense_failures`
  - **I4** `evicted_keys.len() == evicted`

  Never `let _ =`, never `.is_ok()`-gated counting (spec-07 corrected #3).
- **R10 (wiring — the protection)** —
  - `ConsolidateOptions.evict_archived: bool`, default `false`; doc: *the only switch that permits permanent deletion*. `archive_grace_days` keeps its 14.0 default (G5); its doc gains "consulted only when `evict_archived`".
  - The free fn's Step 4 **body is removed**: it never calls `list_archived_older_than` or `hard_delete_item`; a comment points to `AgentMemory::run_eviction` and says why (no embedder ⇒ cannot condense).
  - `AgentMemory::consolidate`: after the C71 stale-tag re-index and **before** synthesis, `if opts.evict_archived { run_eviction(opts.archive_grace_days) }`; store the result in `ConsolidationReport.eviction: EvictionReport` (`#[serde(default)]`) and set `report.memories_hard_deleted = eviction.evicted`. On `Err(EvictionFailed)`: `tracing::warn!` the full report (Steps 1–5 already committed) and return the error. With `evict_archived == false`, `eviction` is `Default` and `memories_hard_deleted == 0`.
  - `ConsolidateMemoryInput.evict_archived: Option<bool>` (`#[serde(default)]`), mapped like `synthesise` (`tools.rs:~337`). `client.rs` mirrors it if its options struct mirrors every field (the parity tests decide).
- **R11 (nothing-to-do vs produced-nothing)** — `run_eviction` returns `Err(Error::EvictionFailed { attempted, detail })` iff `attempted > 0 && evicted == 0`; `detail` is every R9 counter as `name=value`. `candidates == 0`, or every candidate skipped/deferred → `Ok`. New variant in `error.rs`, **not** feature-gated, doc-commented with the C22 / spec-07 R11 rationale.
- **R12 (condensations are not consolidation inputs)** — in the snapshot loop (`consolidate.rs:1204-1212`) an item with `is_condensation` is skipped exactly like `HOLD_TOPIC` and counted in a new `ConsolidationReport.condensations_excluded: usize` (`#[serde(default)]`): it is never linted, merged (either lane), conflict-scanned, validated, re-scored, typed or decay-archived. `select_clusters` eligibility (`synthesis.rs:143-180`) adds `!is_condensation(item)`. Condensations stay fully retrievable. Why: a condensation of a merge loser is near-identical to the winner by construction — the Jaccard/cosine lanes would merge them and archive one; decay would archive it and demand a condensation of a condensation.

### Part B — surfaces, probe, evidence

- **R13 (DTO)** — `ConsolidationReportDto` gains `eviction` and `condensations_excluded`, `#[serde(default)]`.
- **R14 (cron)** — `amem-consolidate-cron.sh` summary line adds `evict_candidates`, `evicted`, `evict_attempted`, `evict_unproven`, `evict_condense_failures`, `evict_skipped_live_key`, `evict_deferred`, `condensations_excluded` — raw fields, **no sums**. Default `OPTS` is **not** changed: the string `evict_archived` must not appear in the script.
- **R15 (probe example)** — `crates/core/examples/evict_probe.rs <source_data_dir> [--grace-days G]` (default G = 0), declared `[[example]] name = "evict_probe"`, `required-features = ["fastembed-onnx"]`. Embedder/config construction identical to `no_loss_gate.rs` (`concept_graph_enabled: false`).
  1. Exit 2 unless `<source>/agent-memory.redb` ≥ 17,379,328 B and `<source>/fulltext/` exists.
  2. **Never open `<source>`** (C73 — `Database::create` mutates what it opens). Copy `.redb` + `fulltext/` + `llm-config.json` (if present) into **four** fresh scratch dirs `S1`–`S4` under the workspace `_tmp/`; print all paths. Separate copies because `retrieve_semantic` writes usage: no probe may perturb the ranking another probe measures.
  3. **E0 on `S1`**: print `|L|` (`load_corpus`), total `ARCHIVE` rows (`list_archived_older_than(far future)`), archived-row counts per UTC `archived_at` date, number of keys present in **both** `ITEMS` and `ARCHIVE`, number of archived items that are condensations. Then `P_gate = no_loss_probe(L, 10, 2, retrieve over S1)` — first retrieval on `S1`, so it is the gate's measurement.
  4. `A` = archived items past the cutoff whose key is not live; `U = L ∪ A`. On `S2`: `P_pre = no_loss_probe(U, 10, 2, retrieve over S2)` with returned keys mapped `condensed/<k>` → `<k>`.
  5. On `S3`: `run_eviction(G)`; then `P_post = no_loss_probe(U, 10, 2, retrieve over S3, same mapping)`.
  6. On `S4` (**E1**): record the `ARCHIVE` row count, run `consolidate(ConsolidateOptions { archive_grace_days: 0.0, disable_llm: true, ..Default::default() })`, print `memories_hard_deleted` and the row count before/after.
  7. Print raw: the full `EvictionReport`; `P_gate`; `P_pre` and `P_post` each **split by population** — `L` and `S` (= `evicted_keys`) — as total/hit/sibling/unreachable/skipped/rate; every `L` item whose outcome changed pre→post with its query and returned keys; every `S` item's post outcome; per evicted key `original_chars`, `condensation_chars`, `chars_discarded`; `missing_condensations` = evicted keys whose `condensed/<k>` is not live on `S3`.

### Non-Functional
- **N1** no field on `UsageRecord`, `Metadata`, `MemoryItem`, `ArchiveEnvelope`, `ConflictResolutionPlan` or any bincode-stored type; no new table (`store/schema.rs` untouched); no `sqlite`.
- **N2** no new dependency (a `[[example]]` block is not a dependency).
- **N3** with `evict_archived: false` (the default) consolidation is HEAD's except: nothing is hard-deleted, and condensations (none exist in production today) are excluded. Same archived set, same values for every other pre-existing report field, zero LLM calls added.
- **N4** suite green; clippy `--workspace --all-targets` ≤ **27**; fmt hunks ≤ **147**.
- **N5** evidence on copies only (redb single-writer; C73).
- **N6** no LLM call anywhere in this spec's code.

---

## Architecture

```mermaid
flowchart TD
    C["AgentMemory::consolidate"] --> F["free fn Steps 1–3, 5<br/>(Step 4 removed; condensations excluded R12)"]
    F --> RI["C68/C71 re-index"]
    RI --> E{"opts.evict_archived<br/>(default false)"}
    E -- no --> SY["synthesis (spec-07)"]
    E -- yes --> P1["1–2: classify, build_condensation,<br/>store_insight (vector+BM25+graph)"]
    P1 --> FL1["3: flush"]
    FL1 --> PR["4: proof = redb row AND committed BM25 doc"]
    PR -- unproven --> KEEP["body stays archived"]
    PR -- proven --> LK["5: fulltext writer LOCK"]
    LK --> TX["redb txn: ITEMS has k? → abort<br/>else delete ARCHIVE/VECTORS/PENDING"]
    TX --> DT["delete_term(k) only if Deleted"]
    DT --> FL2["6: flush"]
    FL2 --> SY
```

### The failure direction — chosen, and why

**Chosen: a crash may leave a dangling BM25 document for an evicted key (a ghost). It may never leave a live item without its index entries, and never delete a body whose condensation is not durable in both systems.** Ghosts are measured harmless (C75: `get_items_batch` drops them; no crowding observed at 10/10 results); the opposite side is the C68/C71 failure — an item that exists and cannot be found — which this project has already paid for twice.

| crash point | state left | next run |
|---|---|---|
| during phase 2 (after `store_insight`'s redb commit, before the BM25 commit) | condensation row + vector, maybe no BM25 doc; body archived | R4 → `Condense` (resume); the rewrite re-indexes; proof; evict |
| after phase 3 or 4 | condensation durable; body archived | same — resume, idempotent |
| in phase 5, after the redb delete commits, before phase 6 commits `delete_term` | body gone; condensation live and proven; **ghost doc for `k`** | ghost is inert (resolves to `None`); accepted residue, same as C75 today |

Ordering rules that make this hold: the redb delete comes **after** the proof (no body goes before its condensation is durable in both systems), and the BM25 delete is issued **only** for a key the **same** redb txn just proved absent from `ITEMS`, **under the lock** `store_insight` must take to index. Rejected — BM25 delete first, redb second: a re-store of `k` between the two lands on the worse side (live `k`, no BM25 doc).

### Key decisions
- **A condensation is an item with tags, written only via `store_insight`** — spec-07's pattern. Ladder, graph, probe, `retrieve_by_tag("condensed-from:<k>")` all apply with no new machinery. Rejected: a table or a field (N1).
- **Distinct key `condensed/<k>`, never `k` itself.** At `k`, phase 5's `VECTORS[k]` delete and `delete_term(k)` would destroy the condensation's own index rows, and `ITEMS[k]` + `ARCHIVE[k]` coexisting is exactly the state R6 must refuse.
- **Deterministic excerpt, no LLM.** Observed inflow is 4–107 archivals/night against spec-07's 10-call nightly cap; a model summary's faithfulness cannot be checked by code (citations can, prose cannot); truncation cannot invent a fact; tests are reproducible under `MockEmbedder`. Cost: lossy past 400 chars — measured per item in E2, and the reason the sweep stays off.
- **Original tags + key carried; original timestamp and importance kept.** The probe's queries are built from tags and key segments, so the condensation answers the queries the original answered. Condensing does not make knowledge new: keeping the timestamp lets ranking decay treat it as old, which limits crowding of live items (measured by `P_post` on `L`).
- **Ladder: no entry, no edit (G5).** `type:condensed` is not on the ladder, so `half_life_for` falls through to the original `type:` tags (longest wins, `search.rs:97-119`) or the default. Archival half-life is moot — condensations never enter Step 3 (R12); only ranking decay applies.
- **Excluded at the snapshot, identified fail-closed (R2, R12).** Same choke point as `HOLD_TOPIC`; a forged `type:condensed` tag does not qualify.
- **Protection separated from the sweep (R10).** Removing Step 4 from the free fn makes permanent deletion reachable only through a runner that condenses first, behind a flag no current caller sets.
- **Reach the archive — not built.** (1) The archive is measured to be merge losers whose meaning a live winner carries; surfacing them re-introduces into top-k the duplicates consolidation removed. (2) `ARCHIVE` has no vector or BM25 index by design (`archive_item` deletes `VECTORS`); a lane would be either a per-query linear scan of bodies or resolving fulltext ghosts against `ARCHIVE` — precisely the C75 activation the register warns against. (3) C48 closed a third lane for not beating BM25; ranking is off-limits (G8). Chosen instead: bodies are **protected** (never deleted uncondensed) and become reachable at eviction via their condensation; an operator can still read any body with `get_archived`.

---

## TDD Contract

Pure rows: `condense.rs` `mod tests` (plus one in `synthesis.rs` `mod tests`). Integration rows: new `crates/core/tests/integration_evict.rs` — `MockEmbedder(8)`, `concept_graph_enabled: true`, `_tmp/` via `test_support.rs`; a `SwitchableEmbedder` (wraps `MockEmbedder`, returns `Err` for text containing `zqxfail` while an `Arc<AtomicBool>` is set) so condensation writes can be failed **after** setup. Items are archived with `AgentMemory::archive_item`; `run_eviction(0.0)` makes every archived row a candidate. Fulltext state is observed by dropping the `AgentMemory` (Drop commits) and opening `FulltextIndex::open_or_create` on the same dir.

| id | test | given | expects |
|----|------|-------|---------|
| **R2-C** | `a_forged_condensed_tag_is_not_a_condensation` | `type:condensed`+`condensed-from:x` on key `y`; missing type tag; two `condensed-from:` tags; one correct item | `None` ×3, `Some("x")` for the correct one |
| R3 | `a_condensation_carries_the_original_identity` | archived item with tags `[pinned, type:rule, zqxtag]` | key `condensed/<k>`; tags ⊇ originals + `type:condensed` + exactly one `condensed-from:<k>`; topic/scope/timestamp/importance equal |
| R3 | `a_long_body_is_cut_on_a_char_boundary` | 500 × `é` | 400 chars + `…`, no panic |
| R3 | `a_short_body_is_kept_whole` / `an_empty_body_condenses_to_its_key` | 50-char body / `"   "` | content unchanged / content == key |
| R3 | `a_stray_condensed_from_tag_is_replaced` | original carries `condensed-from:zzz` | exactly one `condensed-from:` tag, value = original key |
| R4 | `classify_*` (one per row + `classify_precedence`) | each R4 condition; archived-condensation **and** live key | the R4 action; precedence → `SkipArchivedCondensation` |
| **R5-C** | `a_redb_row_without_a_bm25_doc_is_not_proof` / `a_bm25_doc_without_a_redb_row_is_not_proof` / `different_content_is_not_proof` / `both_present_is_proof` | | `false` / `false` / `false` / `true` |
| R12 | `condensations_never_form_synthesis_clusters` (`synthesis.rs`) | 4 condensations in one topic sharing a bigram | `select_clusters(_, 1)` → 0 clusters |
| **R6-A** | `conditional_delete_refuses_a_live_key` | `RedbStore`: store `k`+vector, archive `k`, store `k`+vector v2 | `LiveKeyPresent`; `get_archived(k)` `Some`; `all_vectors()` still has `k` → v2 |
| R6 | `conditional_delete_removes_an_archived_body` / `conditional_delete_of_an_absent_key_is_not_archived` | archived `k` / nothing | `Deleted`, body and vector gone / `NotArchived` |
| **R7-A** | `a_write_during_guarded_removal_survives` | `FulltextIndex` with committed `k`; thread A `remove_item_if(k, gate)` where gate signals B, sleeps 300 ms, returns `Ok(true)`; thread B on signal calls `index_item(k, "fresh")`; join, commit | `contains_key(k) == true` — **fails if the gate runs outside the lock** |
| R7 | `a_false_gate_removes_nothing` / `a_true_gate_removes_the_doc` / `contains_key_sees_only_committed_docs` | | doc present / absent after commit / `false` before commit, `true` after |
| **R8-A** | `an_evicted_item_is_reachable_through_its_condensation` | `k` with `zqxcondensetoken` in its first 400 chars; archived | `evicted == 1`; `get_archived(k)` `None`; `retrieve_semantic(None,"zqxcondensetoken",5)` contains `condensed/<k>`; that item `is_condensation`. **Fails if written via `store.store_item`** |
| **R8-A** | `a_live_key_is_never_unindexed_by_eviction` | `k` "zqxold" archived, then `store_insight(k, "zqxlivetoken")` | `Ok`; `skipped_live_key == 1`, `evicted == 0`; `get_archived(k)` `Some`; `retrieve_semantic("zqxlivetoken")` returns `k`; reopened index `contains_key(k)` |
| R8 | `an_evicted_key_leaves_no_bm25_ghost` | as R8-A, then drop | reopened index: `contains_key(k) == false`, `contains_key(condensed/<k>) == true` |
| **R11** | `a_failed_condensation_keeps_the_body_and_fails_the_run` | 2 archived items containing `zqxfail`; switch ON | `Err(EvictionFailed { attempted: 2, .. })`, `detail` contains `condense_failures=2`; both `get_archived` `Some` |
| **R11-C** | `nothing_to_evict_is_not_an_error` | empty archive | `Ok`, `EvictionReport::default()` |
| R8 | `a_resumed_eviction_rewrites_and_completes` | archived `k` + its condensation already stored via `store_insight(build_condensation(..))` (crash after phase 2) | `condensations_rewritten == 1`, `condensations_written == 0`, `evicted == 1` |
| R8 | `the_eviction_budget_defers_the_rest` | 205 archived | run 1: `evicted == 200`, `deferred == 5`; run 2: `evicted == 5` |
| **R9** | `every_candidate_lands_in_exactly_one_counter` | archived: `a` plain; `b` live again; `m` + its condensation both archived (⇒ candidates `m` and `condensed/m`); `s` with a tag-less live item at `condensed/s`; `f` containing `zqxfail` (switch ON after setup) | `candidates == 6`; each skip counter 1; `attempted == 2`; `condense_failures == 1`; `evicted == 1`; I1–I4 hold; `Ok` |
| **R10-A** | `evict_off_by_default_even_with_zero_grace` | archived `k`; `consolidate({archive_grace_days: 0.0, disable_llm: true, ..Default})` | `memories_hard_deleted == 0`; `eviction == default`; `get_archived(k)` `Some`; `get_item(condensed/<k>)` `None`. The candidate **is** past the cutoff, so ignoring the flag is observable (C76) |
| R10 | `consolidate_with_evict_archived_condenses_then_deletes` | same + `evict_archived: true` | `memories_hard_deleted == 1 == eviction.evicted` |
| R12 | `a_condensation_is_never_archived_or_merged` | a condensation (importance 0.001, timestamp −300 d) + an ordinary item with identical content; `consolidate({decay_floor: 0.1, disable_llm: true})` | condensation live; `condensations_excluded ≥ 1` |
| **R12-C** | `a_forged_condensation_is_still_archived` | key `x` tagged `type:condensed`,`condensed-from:y`, importance 0.001, −300 d | archived by decay |
| R10 | `consolidate_tool_accepts_evict_archived` (`crates/mcp/tests/consolidate_parity.rs`) | `evict_archived: Some(true)` | reaches `ConsolidateOptions.evict_archived == true` |

**Existing tests edited (permitted, nothing weakened):** `test_consolidate_hard_deletes_archived_items_past_grace_period` (second pass) and `archive_grace_days_is_honoured` (the 365 d and 0 d calls) gain `evict_archived: true` — **only** that field; no assertion changes. They now prove hard delete happens *through condensation*. `the_default_grace_stays_short` is untouched. Parity tests that enumerate option names may gain `"evict_archived"`.

**Acceptance tests:** `an_evicted_item_is_reachable_through_its_condensation` (the plausible implementation copies `store.store_item` from its neighbours), `a_live_key_is_never_unindexed_by_eviction`, `a_write_during_guarded_removal_survives` (the plausible implementation checks, then deletes), `evict_off_by_default_even_with_zero_grace` (the protection). The **controls** (`-C`) guard over-application: forged tags confer nothing, one system alone is not proof, nothing-to-do stays `Ok`.

### Falsification (each mutation must compile; paste diff, FAILING output, reverted PASSING output)
1. In `run_eviction` replace `self.store_insight(..)` with `self.store.store_item(&c)` → `an_evicted_item_is_reachable_through_its_condensation` FAILS.
2. Make `condensation_proven` return `true` → the three negative `R5-C` rows FAIL; `both_present_is_proof` passes.
3. Remove the `ITEMS` check from `hard_delete_archived_unless_live` → `conditional_delete_refuses_a_live_key` FAILS while `a_live_key_is_never_unindexed_by_eviction` still passes (R4 catches it first — the two enforcement points are independent).
4. Remove the `SkipLiveKey` row from `classify_candidate` → `a_live_key_is_never_unindexed_by_eviction` FAILS on `skipped_live_key == 1` (the R6 guard still protects the item: `evict_live_raced == 1`).
5. In `remove_item_if`, call `gate()` before acquiring the writer lock → `a_write_during_guarded_removal_survives` FAILS. If it passes, the test is a dud: say so and fix the test, not the mutation.
6. In `AgentMemory::consolidate` drop the `opts.evict_archived` condition (always evict) → `evict_off_by_default_even_with_zero_grace` FAILS.
7. Delete the `condense_failures += 1` increment → `every_candidate_lands_in_exactly_one_counter` FAILS on I2.
8. Remove the R12 snapshot exclusion → `a_condensation_is_never_archived_or_merged` FAILS; `a_forged_condensation_is_still_archived` passes.
9. Make R11 return `Ok` → `a_failed_condensation_keeps_the_body_and_fails_the_run` FAILS; `nothing_to_evict_is_not_an_error` passes.

`unproven`, `evict_live_raced`, `evict_not_archived` and `evict_failures` cannot be forced cleanly in-process (no fault injection into tantivy or redb). Say so; do **not** add hooks to production code to reach them.

---

## Evidence (Part B; raw output only)

**Copy (mandatory):** a copy set of the live data dir `~/.local/share/amem/data/rest` on host, taken per `docs/ops/KNOWLEDGE-PRESERVATION.md` — `agent-memory.redb` ≥ **17,379,328** B (C62; the retired container path holds an 8,957,952-byte **different** corpus) + `fulltext/` + `llm-config.json`. `sha256sum` the source `.redb` before and after every run; it must not change (the probe and the gate both copy first — C73). Never open the live dir. **If no copy is obtainable, STOP and report — do not substitute a synthetic corpus.** host has no Rust toolchain: build and run here.

- **E0 — instrument + archive census.** (a) `AMEM_DATA_DIR=<copy> AMEM_NO_LOSS_PROBE_BIN=target/release/examples/no_loss_gate AMEM_GATE_LOG= AMEM_GATE_SUMMARY= bash deploy/no-loss-gate.sh` → `R0`. (b) `evict_probe <copy>` → `P_gate` must equal `R0` **exactly** (same code path, embedder, k, terms). If not, STOP: the instrument is not the gate. (c) Paste the census: `ARCHIVE` rows, per-date histogram, `ITEMS ∩ ARCHIVE` key count (corrected #4's lower bound), archived condensations (expect 0).
- **E1 — protection on real data** (probe step 6): `memories_hard_deleted == 0` and the `ARCHIVE` row count after ≥ before (merges may add rows; nothing may leave).
- **E2 — the sweep on a copy (`--grace-days 0`):** paste the whole probe output. Required: `evicted ≥ 1`; `missing_condensations 0`; on population `L`, `P_post.unreachable ≤ P_pre.unreachable + 6` (≈0.5 pp of ~1,200), every flip listed; on population `S`, `P_post` unreachable_rate **≤ 0.17** (a condensed item must be as findable as the gate demands of a live one) — if not, STOP and report; do not tune R1. `chars_discarded` for every evicted key, unsorted, unsummed. The orchestrator — not the implementer — judges whether that loss is acceptable.
- **E3 — through the gate after the sweep:** `AMEM_DATA_DIR=<S3 printed by the probe> AMEM_NO_LOSS_PROBE_BIN=target/release/examples/no_loss_gate AMEM_GATE_LOG= AMEM_GATE_SUMMARY= bash deploy/no-loss-gate.sh` → `R1`. Report beside `R0`; **never** present `R1 < R0` as an improvement (condensations are self-hits by construction, corrected #6).
- **Not an exit criterion:** enabling the sweep in production. That needs a human decision on E2 and a separate change to the cron `OPTS`.

---

## Exit Criteria — Part A (from `/projects/amem`)

- [ ] `cargo test --quiet -p agent-memory-core --lib condense:: 2>&1 | grep -qE "^test result: ok\. [1-9][0-9]"` — ≥ 10 pure rows pass (R2–R5)
- [ ] `cargo test --quiet -p agent-memory-core --lib condensations_never_form_synthesis_clusters 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R12)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict 2>&1 | grep -qE "^test result: ok\. [1-9][0-9]"` — ≥ 10 integration rows pass
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict an_evicted_item_is_reachable_through_its_condensation 2>&1 | grep -qE "^test result: ok\. 1 passed"` — acceptance (R8)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict a_live_key_is_never_unindexed_by_eviction 2>&1 | grep -qE "^test result: ok\. 1 passed"` — acceptance (R4/R6)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict conditional_delete_refuses_a_live_key 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R6)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict a_write_during_guarded_removal_survives 2>&1 | grep -qE "^test result: ok\. 1 passed"` — acceptance (R7)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict evict_off_by_default_even_with_zero_grace 2>&1 | grep -qE "^test result: ok\. 1 passed"` — acceptance (R10)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict every_candidate_lands_in_exactly_one_counter 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R9)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict a_failed_condensation_keeps_the_body_and_fails_the_run 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R11)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict nothing_to_evict_is_not_an_error 2>&1 | grep -qE "^test result: ok\. 1 passed"` — control (R11-C)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_evict a_forged_condensation_is_still_archived 2>&1 | grep -qE "^test result: ok\. 1 passed"` — control (R12-C)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_consolidate archive_grace_days_is_honoured 2>&1 | grep -qE "^test result: ok\. 1 passed"` — edited test still passes (R10)
- [ ] `cargo test --quiet -p agent-memory-core --test integration_consolidate the_default_grace_stays_short 2>&1 | grep -qE "^test result: ok\. 1 passed"` — default untouched (G5)
- [ ] `cargo test --quiet -p agent-memory-mcp --test consolidate_parity consolidate_tool_accepts_evict_archived 2>&1 | grep -qE "^test result: ok\. 1 passed"` — (R10)
- [ ] `grep -q "pub fn remove_item_if" crates/core/src/fulltext.rs && grep -q "pub fn contains_key" crates/core/src/fulltext.rs` — (R7)
- [ ] `grep -q "pub fn hard_delete_archived_unless_live" crates/core/src/store/redb_store.rs && grep -q "pub fn get_archived" crates/core/src/store/redb_store.rs` — (R6)
- [ ] `grep -q "EvictionFailed" crates/core/src/error.rs` — (R11)
- [ ] `grep -A200 "pub async fn run_eviction" crates/core/src/memory.rs | grep -q "store_insight"` — the runner writes through the indexed path (R8)
- [ ] `! grep -A200 "pub async fn run_eviction" crates/core/src/memory.rs | grep -q "store\.store_item"` — never the unreachable write (G6)
- [ ] `! grep -qE "^\s*use crate::(store|fulltext|memory)" crates/core/src/condense.rs` — `condense.rs` stays pure (R1–R5)
- [ ] `! grep -rnE "\.hard_delete_item\(" crates/core/src crates/server/src crates/mcp/src` — no production caller of the unconditional delete (R6/R10)
- [ ] `! grep -nE "\.list_archived_older_than\(" crates/core/src/consolidate.rs` — the free fn no longer sweeps (R10)
- [ ] `grep -q "archive_grace_days: 14.0" crates/core/src/consolidate.rs` — default unchanged (G5)
- [ ] `git diff --quiet HEAD -- crates/core/src/search.rs crates/core/src/types.rs crates/core/src/eval.rs crates/core/src/store/schema.rs crates/core/examples/no_loss_gate.rs deploy/no-loss-gate.sh` — ladder, bincode types, probe, tables, gate untouched (G4/G5/G10)
- [ ] `git diff --quiet HEAD -- Cargo.toml crates/core/Cargo.toml crates/server/Cargo.toml crates/mcp/Cargo.toml` — no manifest change in Part A (N2)
- [ ] `! grep -q "evict_archived" deploy/cron/amem-consolidate-cron.sh` — the sweep is not switched on (G9)
- [ ] `cargo test --workspace --quiet 2>&1 | awk '/^test result: FAILED/{f++} /^test result: ok/{o++} END{exit !(f==0 && o>=39)}'` — no failing binary, and all 38 existing result lines + `integration_evict` ran
- [ ] `cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error" | awk '$1 <= 27 {exit 0} {exit 1}'` — (N4)
- [ ] `cargo fmt --all -- --check 2>&1 | grep -c "^Diff in" | awk '$1 <= 147 {exit 0} {exit 1}'` — (N4)
- [ ] `git diff --quiet HEAD -- specs/ && [ -z "$(git status --short specs/ | grep -v '^?? specs/08-')" ]` — no spec edited
- [ ] `! git diff --name-only HEAD | grep -qE "^crates/demo-repo/"`

## Exit Criteria — Part B

- [ ] `cargo build --release -p agent-memory-core --features fastembed-onnx --example evict_probe` — (R15)
- [ ] `grep -A2 'name = "evict_probe"' crates/core/Cargo.toml | grep -q 'required-features = \["fastembed-onnx"\]'` — `clippy --all-targets` without features does not build it
- [ ] `! git diff -U0 HEAD -- Cargo.toml crates/core/Cargo.toml crates/server/Cargo.toml crates/mcp/Cargo.toml | grep -E '^\+' | grep -vE '^\+\+\+|^\+\[\[example\]\]|^\+name = "evict_probe"|^\+required-features = |^\+#|^\+$'` — the only manifest change is the example block (N2)
- [ ] `grep -q "eviction" crates/server/src/routes/consolidate.rs && grep -q "condensations_excluded" crates/server/src/routes/consolidate.rs` — (R13)
- [ ] `grep -q "evict_unproven" deploy/cron/amem-consolidate-cron.sh && grep -q "condensations_excluded" deploy/cron/amem-consolidate-cron.sh` — (R14)
- [ ] `! grep -q "evict_archived" deploy/cron/amem-consolidate-cron.sh` — (R14, G9)
- [ ] `bash -n deploy/cron/amem-consolidate-cron.sh`
- [ ] all Part A criteria still pass, except Part A's "no manifest change" line, which the Part B manifest criterion above supersedes
- [ ] `cargo test --workspace --quiet 2>&1 | awk '/^test result: FAILED/{f++} /^test result: ok/{o++} END{exit !(f==0 && o>=39)}'`
- [ ] clippy ≤ 27 and fmt ≤ 147 (same commands as Part A)

**Every criterion is decided by an EXIT CODE.** Run each and check `echo "exit: $?"` says what the sentence says. The `!` on negative greps is mandatory. A test filter matching zero tests prints `ok. 0 passed` — hence `[1-9]` / `1 passed`. Each literal grepped above is in the file where the implementation is required to put it; if you legitimately place it elsewhere, STOP and report rather than moving code to satisfy a grep (D5).

**Prose criteria**:
1. Test counts pasted raw, one line per binary, **unsummed**; clippy and fmt counts before and after.
2. The nine falsifications, each: diff, failing output, reverted passing output, confirmation it compiled. A mutation that fails no test is reported as a **dud**, and the test is fixed (not the mutation) — C76.
3. Existing tests changed and why (only the two named above, only `evict_archived: true`, plus parity name lists), or "none".
4. Part B: E0–E3 raw, with the source `.redb` sha256 before/after each run.

---

## Guardrails

- **G1 — do NOT edit this spec.** If it is wrong, STOP and report it.
- **G2 — do NOT commit.**
- **G3 — do NOT weaken, skip, `#[ignore]` or delete a test.** The two permitted edits add `evict_archived: true` and nothing else.
- **G4 — no field on `UsageRecord`, `Metadata`, `MemoryItem`, `ArchiveEnvelope`, `ConflictResolutionPlan` or any bincode-stored type; no new redb table; no `sqlite`.** Why: a new field makes every existing row undeserialisable.
- **G5 — do NOT edit `half_life_for`, `query_decay_floor`, `decay_inputs`, ladder values, `decay_floor`, or the `archive_grace_days` default (14.0).** `type:condensed` gets no ladder entry. The default is pinned by spec-03's test; the protection comes from `evict_archived`, not from moving the default.
- **G6 — never write a condensation with `store.store_item`, and never at the original key.** Why: the first is unreachable; the second is destroyed by its own eviction.
- **G7 — never delete a BM25 doc except inside `remove_item_if` with the conditional redb delete as its gate; never call `hard_delete_item` from new code.** Why: every other shape can unindex a live item.
- **G8 — no retrieval lane over `ARCHIVE`, no change to `retrieve_semantic` ranking; no LLM in condensation (N6).**
- **G9 — do NOT change the cron `OPTS`.** The sweep stays off in production; enabling it is a human decision on E2.
- **G10 — never open the live data dir, and never open the source path given to the probe;** evidence on copies. If no copy is obtainable, STOP.
- **G11 — never modify, import or reference `crates/demo-repo/`.**
- **G12 — do NOT fix** the `archive_item` overwrite (corrected #4), C75 at archive time (archival sites still leave ghosts — only eviction cleans them), the uncounted LLM-merge archivals in `memories_archived`, or the misplaced doc comment above `read_usage` (`redb_store.rs:554-557`, it belongs to `list_archived_older_than`). Report them.
- **G13 — raw output, never summed totals.**
- **G14 — test artefacts under `_tmp/`** via `test_support.rs`; no absolute paths.

### Error handling expectations
- `store_insight` failure → `condense_failures += 1`, `warn!`, continue. Never `let _ =`, never `.is_ok()`-gated counting.
- Any store/fulltext **read** in the runner (`list_archived_older_than`, `get_archived`, `get_item`, `contains_key`) → `?` (loud; a silent `None` would skip a proof or a liveness check).
- `hard_delete_archived_unless_live` / `remove_item_if` `Err` in phase 5 → `evict_failures += 1`, `warn!`, continue (the body is either still archived, or gone with its condensation already proven — both safe).
- `attempted > 0 && evicted == 0` → `Err(EvictionFailed)` with every counter in `detail`; the full `ConsolidationReport` is logged first.
- Char-boundary-safe truncation (no byte slicing of UTF-8).
- `flush` failure → `?`: without a committed BM25 doc no proof can pass, and nothing may be deleted.

---

## Deliberately not in this spec
Enabling the sweep in production; an LLM-written condensation (a later spec could replace the excerpt once code can validate faithfulness); a retrieval mode over `ARCHIVE`; recording the merge **winner** on the loser (would let a condensation point to it, but the envelope cannot gain a field — a tag on the winner at merge time is the candidate design, separate spec); cleaning BM25 ghosts at archive time (C75 remainder); the `archive_item` overwrite; counting LLM-merge archivals in `memories_archived`; tuning R1.

---

## Files to Modify

| File | Part | Change |
|------|------|--------|
| `crates/core/src/condense.rs` | A | new: constants, identity, build, classify, proof, `EvictionReport` (R1–R5, R9) |
| `crates/core/src/lib.rs` | A | `pub mod condense;` |
| `crates/core/src/store/redb_store.rs` | A | `get_archived`, `ConditionalDelete`, `hard_delete_archived_unless_live` (R6) |
| `crates/core/src/fulltext.rs` | A | `contains_key`, `remove_item_if` (R7) |
| `crates/core/src/memory.rs` | A | `run_eviction`, `get_archived`; wiring in `consolidate` (R8, R10) |
| `crates/core/src/consolidate.rs` | A | `evict_archived` option; Step 4 body removed; snapshot exclusion + `condensations_excluded`; `eviction` report field (R10, R12) |
| `crates/core/src/synthesis.rs` | A | eligibility excludes condensations + one test (R12) |
| `crates/core/src/error.rs` | A | `EvictionFailed` (R11) |
| `crates/mcp/src/tools.rs`, `crates/mcp/tests/consolidate_parity.rs`, `crates/server/tests/consolidate_parity.rs`, `crates/core/src/client.rs` | A | `evict_archived` option + parity (R10) |
| `crates/core/tests/integration_evict.rs` | A | new |
| `crates/core/tests/integration_consolidate.rs` | A | two tests gain `evict_archived: true` only |
| `crates/core/src/README.md`, `crates/core/src/store/README.md` | A | one paragraph each: condensations; conditional delete + lock order |
| `crates/server/src/routes/consolidate.rs`, `crates/server/src/routes/README.md` | B | DTO fields (R13) |
| `deploy/cron/amem-consolidate-cron.sh` | B | summary fields only (R14) |
| `crates/core/examples/evict_probe.rs`, `crates/core/Cargo.toml` | B | new example + `[[example]]` block (R15) |
| `docs/ops/MEASUREMENT-HARNESS.md` | B | record E0–E3 |

**Not modified**: `types.rs`, `search.rs`, `eval.rs`, `store/schema.rs`, `crates/core/examples/no_loss_gate.rs`, `deploy/no-loss-gate.sh`, the cron `OPTS` line, `ConsolidationEnhancer`, existing specs, `HANDOFF.md`, `crates/demo-repo/`.
