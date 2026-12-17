# amem — idle-time condensation, pii-memory comparison, and a dreaming benchmark

> **Status: analysis (dated record).** Kept for provenance; it describes the state at its own date, not the current system — see `docs/INDEX.md` for the catalogue and `HANDOFF.md` for current state.

Analysis-only note. Sources: `crates/core/src/{consolidate,conflict}.rs`, `crates/core/src/llm/mod.rs`, and `/projects/pi-improved/crates/pii-memory/src/{lib,decay,consolidate,rrf,doc}.rs`. Verified facts from `_PI-BRIEF.md` are taken as given.

---

## Q1 — What should the idle-time condensation pass do?

**Decision: (c) both, staged — re-scoring first (0 LLM calls), topic summarising second (≤10 LLM calls).** The smallest version worth building is the re-scoring pass plus a cron trigger; summarising is gated on it.

**Why re-scoring must come first.** `Metadata` (types.rs:168–192) carries only `topic`, `related_topics`, `tags`, `scope`, `timestamp`, `importance` — there is **no kind field, no access count, no last-used timestamp**, and nothing in the store or search path records a retrieval hit. Importance is monotone-decreasing: decayed at archival time (consolidate.rs:879–889), and the only raise is `max(winner, loser)` on merge (consolidate.rs:613–614, :754–755). So the pass must *manufacture* its own evidence. All of it is computable locally in one inverted-index pass — the concept sets are already precomputed per item in consolidation (consolidate.rs:492–499):

1. **Cross-task recurrence** (`ref`): number of *other live items* sharing ≥1 concept — an inverted index `concept → keys` makes this O(n) per pass. Items that keep being re-touched by independently written memories are load-bearing; this is exactly the user's "as memory is added in normal tasks" signal.
2. **Fresh recurrence** (`fresh_ref`): the same count restricted to items written in the last ~7 days. Recurrence weighted by recency is the strongest cheap proxy for "this fact keeps coming up in new work".
3. **Structural non-orphan** (free): the lint pass already computes the inverse (Rule 1 Orphan, consolidate.rs:418–429).

Proposal: `score = 0.5·min(1, ln(1+ref)/ln(21)) + 0.3·min(1, ln(1+fresh_ref)/ln(11)) + 0.2·(1−orphan)`; then `importance := max(importance, 0.85·score)`, clamped to [0,1]. Never lower importance in this pass (decay owns subtraction), never exceed 0.85 (machine evidence must not outrank human-tagged critical items), and **re-store without touching `timestamp`** — it drives decay at query time (search.rs:68–77) and archival; re-stamping would falsify age.

**Summarising, second and gated.** amem already groups by topic everywhere (consolidate.rs:527–533, 678–684, 806–812), so the natural unit is the topic, not the pair: pick the K topics whose items the re-scoring pass marked as recurring, batch their items into one prompt per topic (a new `render_condense_prompt` — llm/prompts.rs today has exactly two, conflict and merge), and store the result as a higher-order item with `more_permissive_scope` of constituents and a `type:summary` tag. Cost: **K calls per pass, K capped at ~10 — bounded by topic count, not by n² pairs.** Items below the recurrence threshold never enter a batch.

**Cost and blow-up avoidance.** Re-scoring: 0 LLM calls, one O(n) CPU pass. Summarising: ≤10. Any remaining conflict validation: bounded by pii-style caps (Q2). Nothing scans 3800 pairs to feed the LLM.

**Model and trigger.** The model is a pure config swap: point a second `llm-config.json` (`LlmConfig`, llm/mod.rs:33–73, `load_from_dir` :94–107) at `nemotron-3-nano:30b` with `num_predict` 512 default. The sole trigger today is `POST /v1/memory/consolidate` (routes/mod.rs:73); the "nightly cron" exists only in doc comments (client.rs:16, :417; crates/mcp/src/README.md:33). Smallest trigger: an OS cron/systemd timer curl-POSTing with the bearer token at a fixed low-activity hour — zero new Rust code. ("Idle" detection beyond a fixed hour is server code; don't build it yet.)

**Do NOT do in v1:** LLM re-scoring of every item (the 3800 mistake with a different prompt), summarise-everything, or new delete paths beyond the existing decay floor (consolidate.rs:883–884).

---

## Q2 — What to take from pii-memory, what not, what's already done

pii's constraint ("Zero model calls; candidates capped; losers archived, never deleted", lib.rs:2–3) explains most of the divergence.

**TAKE:**
1. **The tightened candidate heuristics** (pii consolidate.rs:8–13): `MIN_SHARED_CONCEPTS = 2`, `MIN_CONCEPT_JACCARD = 0.15`, a negation **window** (a negation token within 8 tokens of a *shared concept*, checked pre-stoplist — the `negated()` fn), and `MAX_CANDIDATES = 200` with a `candidates_capped` flag. amem's detector needs only ≥1 shared concept plus an anywhere-in-text XOR negation cue (conflict.rs:65–86, cue list :32–45) — this is the measured 3800-detected/0-validated defect. The window fix is the important one; the cap is the seatbelt.
2. **A per-kind decay ladder** — but keyed on what amem actually has. amem items carry **no kind field**; the only type signal is the optional `type:` tag (`TYPE_TAG_PREFIX`, types.rs:148), and lint Rule 3 proves it is unenforced (consolidate.rs:447–454 flags `MissingType`). So: map `type:finding → λ_atom(0.02)`, `type:summary → λ_scene(0.005)`, `type:skill → λ_skill(0.001)`, with a default λ (≈0.02) for untyped items — a pure λ-lookup function, no schema change, replacing the single `half_life_days` (consolidate.rs:26–30, default 29.5). Decay is applied in two places (search.rs:77, consolidate.rs:880–882); both take the λ.
3. **Report honesty about caps**: `candidates_evaluated` / `candidates_capped` in `ConsolidateReport` (pii consolidate.rs:27–32), so a future token-burn shows up in the API response, not in a surprise bill.

**NOT take:**
1. **Zero-model-calls absolutism.** It fits pii's embedded, dependency-free niche; amem already has the LLM seam, a config-swappable model, retries, and `num_predict`/`think` knobs (llm/mod.rs:33–73, :135–207), and merge synthesis needs generation anyway (consolidate.rs:348–374). Take the caps, keep the LLM.
2. **The raw-byte codec and the pseudo-blake3/FNV id, i8 trigram quantiser** (pii doc.rs `encode`/`decode_*`, `blake3_text`). They exist for pii's zero-dep invariant; amem's typed redb schema and serde items are strictly better to keep.
3. **The flat insertion-order pair loop.** pii caps it at 200 but scans `doc_ids()` pairwise (pii consolidate.rs:38–54); amem's topic-grouped scans are the better shape — take only the cap.
4. **L1/L2/L3 layers** (doc.rs `Layer`) — a schema migration that amem's `Global/Shared/Topic` scopes + topic index already approximate; get value from the `type:`-tag ladder first.

**Already agreed — do not re-recommend:**
- **RRF fusion over BM25 + vector + graph-expanded vector, k=60**: amem search.rs:1–10, :42; pii rrf.rs (`RRF_K = 60`).
- **Archive, never delete**: amem archives with a 14-day grace before hard-delete (consolidate.rs:34–39, :896–901); pii never deletes. Compatible, no work needed.
- **Graph lane with accumulating co-occurrence edge weights**: amem graph.rs:225–257; pii graph_lane. Note: those edge weights are also a free reference-count signal for Q1's re-scoring.
- **Importance-max on merge**: both do it (consolidate.rs:613/:754; pii `importance_of` winner selection) — and in *both* systems importance otherwise only decays; the "nothing adds value" gap pii does not solve either.
- **Query-time decay multiplied onto fused scores**: amem search.rs:68–77; pii rrf.rs `decayed()`.

---

## Q3 — A concrete, cheap measurement of consolidation's effect

**Experiment: frozen-corpus A/B replay with a retrieval hit-rate primary metric.**

- **Inputs.** (1) One dump of the live store (export `ITEMS` via a small bin against `agent-memory-core` — no server changes). (2) A task suite of 30–50 queries whose *ground-truth answers are specific stored memories* (which endpoint/service/model/decision a past session recorded), each annotated with the key that should surface.
- **Control.** Same corpus, two memory states: **A** = decay-only pass (`disable_llm: true` in `ConsolidateOptions`, consolidate.rs:74–79 — decay/merge/evict, no LLM); **B** = decay + idle pass (re-scoring + capped topic condensation on the cheap model). Freeze both stores.
- **Protocol.** For each suite query, run the identical retrieval call (`search_memory` / topic search) against A and B, same k, same embedder. No agent loop needed for the primary metric.
- **Metric (primary): hit-rate@5** — fraction of queries where the ground-truth key ranks in the top 5. This is direct, deterministic, and costs zero LLM calls to grade. **Secondary:** judge-graded answer correctness and turns-to-answer on a 10-task subset run through a real agent (this is where any "6x"-style completion effect would show; expect a modest delta, and report it as a delta, not a multiple). Also log **conflict sanity**: the fixed detector should show `conflicts_detected` far below 3800 with `conflicts_validated > 0` (vs the measured 0) — proof the LLM budget moved to real work.
- **Negative control (cheap but decisive):** run the suite against a store that was *only* decayed to the floor — it should score clearly below both A and B, proving the pass adds value that decay alone removes.
- **Cost:** one dump, one condense pass (~≤10 LLM calls), zero grading calls for the primary metric, plus a one-off bin. Runs as a cargo test/bin; repeatable nightly as the cron lands.

---

### One-line summary

1. **Q1:** Build re-scoring first (recurrence + graph reference counts computed locally, 0 LLM calls, importance raised to `max(old, 0.85·score)`, timestamp untouched), then topic-batched condensation (≤10 calls/pass, gated on re-scoring) — never per-pair LLM work.
2. **Q2:** Take pii's candidate caps + negation window and a `type:`-tag-keyed decay ladder (amem has no kind field — only optional, unenforced type tags); reject its zero-LLM absolutism and raw-byte codec; RRF, archive-don't-delete, graph lane, and query-time decay are already in place.
3. **Q3:** Frozen-corpus A/B (decay-only vs decay+idle-pass) over a ground-truth-annotated query suite, primary metric hit-rate@5, plus a decayed-to-floor negative control — deterministic, zero grading cost.
