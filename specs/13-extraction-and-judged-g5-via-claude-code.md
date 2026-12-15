# amem — spec-13: complete the extraction and run the judged G5 — through Claude Code
#: depends=- status=pending block=-

- **Project**: `/projects/amem`
- **Priority**: the entity graph covers 905 of 1187 corpus items (76.2%). The remaining 282 have no
  entities because their extraction died on ollama-cloud HTTP 429, and ollama-cloud is at **100% of
  its weekly quota** (measured, `https://ollama.com/api/usage`). The graded-answer gate (G5) has never
  been run with a judge at all. Both must happen without ollama-cloud, without nvidia, and without
  copilot: the only model in play is Claude Code + sonnet.
- **Status**: SPECIFIED — awaiting the user's go-ahead to dispatch
- **Source**: the 2026-09-26 review (register C104–C107) and the user's direction of 2026-09-26.
- **Depends-On**: `spec-12` (the reader's surface + the CLEAN denominator). Land it first.

---

## Verified Premises (checked 2026-09-26)

- `crates/core/examples/entity_extract_corpus.rs` reads a store copy, reads the JSONL cache, extracts
  with `graphrag_core::entity::prompts::PromptBuilder::build_extraction_prompt`, and appends one
  `Rec { key, entities, relationships, truncated, error }` line per item. Its system message is the
  literal `"You are a precise information extraction engine. Return ONLY valid JSON matching the requested schema."`,
  `ENTITY_TYPES` is `[CONCEPT, TOOL, PROJECT, TECHNOLOGY, PERSON, ORGANIZATION, FILE, METRIC]`, and the
  prompt body is the item's content truncated to `MAX_CHARS = 6000`.
- Its skip rule (the 2026-09-26 resumability fix) skips only records **without** an `error`, so a
  re-run retries exactly the failures.
- Cache state, measured: **1187 records**; **282** carry an `error` (279 HTTP 429, 3 "no JSON after
  repair+retry"); the 905 successful ones hold 12,787 entity mentions and 12,537 relationships.
- `crates/core/examples/entity_grade.rs` builds both arms from the **same** retrieved items, swaps
  A/B on alternate questions, and (after spec-12) reports the population table, the CLEAN gate and a
  CONFOUNDED all-judged number. Its judge path calls `OllamaClient` against `SPIKE_BASE_URL`
  (default `https://ollama.com`) — i.e. it is **unusable today**, which is what this spec fixes.
- `crates/core/src/llm/mod.rs` exposes `LlmConfig { base_url, model, api, api_key, … }` and
  `api_key_env = "AGENT_MEMORY_LLM_API_KEY"`; `OllamaClient::complete_json` is the JSON entry point.
- The Claude Code CLI is installed and authenticated (`claude --version` → 2.1.280; login method
  "Claude API account"), and `--resume <session_id>` continues a named session. Sessions are launched
  today by `/projects/_tmp/run-amem-spec12.sh` (start / `--resume` / `--list`), which sets PATH and
  keeps the session id in a file.

---

## Overview

Two jobs, one constraint: the LLM work must run on Claude Code + sonnet, because the pipeline's usual
provider is out of quota.

1. **Finish the extraction.** 282 items have no entities. Re-running the existing extractor against
   ollama-cloud is impossible today; re-running it later (Monday 00:00 UTC) is free but not now, and
   the user asked for Claude Code. So the extraction is performed **by a sonnet session**: the
   harness writes the exact prompts it would have sent (a `dump` mode — no LLM call), a driver feeds
   them to a resumable sonnet session in small batches, and a validator merges the produced JSONL into
   the same cache file the loader already reads.
2. **Run the judged G5.** The gate ("does adding graph context improve an answer? `mean(graph) −
   mean(base) ≥ +0.5` on 0–10, judged blind") needs answering and judging calls. The harness gains an
   `--dump-inputs` mode (writes the exact materials each arm would receive — no LLM call) and an
   `--ingest-scores` mode (reads the judged scores back and computes the gate on CLEAN). The LLM calls
   in between are made by the sonnet session through the CLI.

**Why this shape**: it keeps every LLM call on the one provider that works, keeps the gate arithmetic
inside the tested Rust harness (one source of truth), keeps the blind mapping in the driver (the model
never learns which arm it is scoring), and stays resumable at file granularity — if the session dies,
the batches already written are kept and the next run continues.

**What this is not**: not a new extraction prompt, not a change to the reader, not production
enablement, not a re-run of items that already have entities.

---

## Requirements

### Functional

**R1 — `dump` mode in `entity_extract_corpus` (no LLM call).**
```
entity_extract_corpus <data_dir> <cache.jsonl> dump <out.jsonl> [limit]
```
One line per **pending** item (same skip rule as the run mode):
```json
{"key": "...", "system": "<the system message>", "prompt": "<build_extraction_prompt(body)>", "truncated": true|false}
```
Zero LLM calls, no API key required, exit 0, prints `pending`, `dumped` and the path. The run mode's
behaviour is unchanged.

**R2 — the extraction driver, `specs/checks/13-extract-via-claude.sh` (checked in).**
- Splits `pending-prompts.jsonl` into batch files of **5** items (`/projects/_tmp/eg/batches/batch-NNN.jsonl`).
- For every batch **without** an output file, dispatches a sonnet session (`claude -p`, `--model sonnet`,
  `--effort high`, named session, resumable via `--resume`) whose brief is a checked-in file
  (`specs/checks/13-extract-brief.md`): read the batch, follow each line's `system`+`prompt`, write
  `/projects/_tmp/eg/out/batch-NNN.jsonl` with **exactly one** JSON object per input line, in order:
  `{"key", "entities":[{"name","type","description"}], "relationships":[{"source","target","description","strength"}], "truncated"}`.
- `type` must be one of the 8 `ENTITY_TYPES`; descriptions must be non-empty and at least 15 chars.
- After each dispatch: verify line count equals the input's and every line parses as JSON. A batch that
  fails is retried once with the failure text in the prompt; if it fails twice it is recorded in
  `/projects/_tmp/eg/failed.txt` and the run continues.
- The script is idempotent and resumable: re-running processes exactly the batches still missing.
- It MUST NOT call any endpoint other than the Claude Code CLI: no `ollama.com`, no
  `integrate.api.nvidia.com`, no copilot, no direct Anthropic HTTP calls.

**R3 — the merge, `specs/checks/13-merge-extraction.py` (checked in, `uv run`).**
Validates each produced record against the same schema the Rust loader accepts and appends only valid
records to the cache; writes an **error record with a reason** for anything malformed, unknown-keyed,
duplicated, or missing. Prints: produced, accepted, rejected (with reasons), unresolved, entities and
relations written, and the new cache record count. It must refuse to run if any batch output file is
still being written (no partial file is read as complete: a batch whose last line does not parse is
reported as truncated, not silently dropped).

**R4 — `--dump-inputs` and `--ingest-scores` in `entity_grade` (no LLM call in either).**
- `--dump-inputs <out.jsonl>`: one line per question (first `n`, default 40):
  `{"id", "question", "gold_key", "covered", "gold_rank", "gold", "base_material", "graph_material"}`
  where the two materials are built **exactly** as the judged path builds them (so the dumped inputs
  are what the real run would have used). Zero judge calls, no key required.
- `--ingest-scores <scores.jsonl>`: reads `{"id", "base", "graph", "swap"}` lines (scores 0–10; `swap`
  records whether the driver presented the graph arm as "A"), maps them back through `swap`, then
  prints the same summary the judged path prints — population table, the CONFOUNDED all-judged block,
  and the **CLEAN** gate with the verdict — and exits non-zero if fewer than half the CLEAN questions
  were judged. The gate arithmetic lives here, in one tested place.
- A unit test pins the ingest arithmetic: a fixture with a known delta (e.g. all base 5, all graph 6)
  must report `GAIN +1.00` → PASS, and the reverse must report FAIL; a fixture where the swap mapping
  is wrong must be caught (the test fails if `swap` is ignored).

**R5 — the judging driver, `specs/checks/13-grade-via-claude.sh` (checked in).**
For each question in the dumped inputs:
1. ask the model to answer from `base_material` **only**;
2. ask it to answer from `graph_material` **only**;
3. ask a fresh call to score both answers 0–10 against the gold, with the two answers presented as
   `ANSWER A` / `ANSWER B` in an order the **driver** chooses (alternating per question id) and
   recorded in `swap` — the model is never told which arm is which, and the two arm materials are
   never both in the same call;
4. append `{"id","base","graph","swap"}` to `/projects/_tmp/eg/scores.jsonl` (append-only → resumable).
Then run `entity_grade --ingest-scores`. The script exits non-zero if any question is unjudged after
its retries, and prints the raw scores table.

**R6 — coverage, reported by the tools that already exist.**
After R3, the cache holds a record for **every** corpus item with **no** `error`. This must be visible
from the shipped binary: `amem entity-graph load <cache>` then `amem entity-graph status --data-dir
<store>` reports `covered/items` at **100.0%** (or the exact measured ratio, with the un-covered items
counted, if any remain — never rounded up, never omitted).

### Non-Functional

- **N1** — no new runtime dependency; the default build is unchanged; `cargo xtask lint`/`fmt` stay 0.
- **N2** — determinism where it is claimed: the dump modes are pure (same input → byte-identical
  output); the gate arithmetic is deterministic given the scores.
- **N3** — no test may be weakened; no `#[allow(...)]`.
- **N4** — every artifact is written under `/projects/_tmp/eg/` (never into the repo, except the
  checked-in scripts and the brief); the repo tree gains **only** `specs/checks/13-*` files.
- **N5** — English only.

---

## Architecture

```mermaid
flowchart TD
    A["cache (905 extracted, 282 missing)"] --> B["entity_extract_corpus dump -> pending-prompts.jsonl"]
    B --> C["13-extract-via-claude.sh: batches of 5"]
    C --> D["sonnet session (Claude Code CLI, resumable)"]
    D --> E["out/batch-NNN.jsonl"]
    E --> F["13-merge-extraction.py: validate + append"]
    F --> A
    A --> G["amem entity-graph load -> status (coverage)"]
    Q["40 frozen questions"] --> H["entity_grade --dump-inputs"]
    H --> I["13-grade-via-claude.sh: 2 answers + 1 blind score per question"]
    I --> J["scores.jsonl"]
    J --> K["entity_grade --ingest-scores: population + CLEAN gate + VERDICT"]
```

**Key decision — the gate stays in Rust.** The ingest mode is not a convenience: it keeps the
pre-registered bar, the CLEAN population rule and the swap mapping in one tested place. A python
re-implementation of the gate would be a second source of truth for the one number this work exists
to produce.

**Key decision — batches of 5, not 1.** The user's direction was "one item at a time"; five per call
is the smallest size at which the CLI's per-call overhead (system prompt + scaffolding, measured at
~12–25k tokens) does not dominate the extraction itself, and each item is still produced
independently (one JSON object per line, in order, validated per line). The batch size is a named
constant in the driver so it can be set to 1 without touching anything else.

**Key decision — the blind mapping lives in the driver.** The model that scores must not know which
arm it is scoring, so `swap` is chosen and recorded outside the model, exactly as the harness's own
judged path does for the API client.

**What this is not**: it does not re-extract the 905 items that already succeeded, does not change the
extraction prompt or `MAX_CHARS`, does not touch ranking, the reader's matching rules, or `deploy/`.

---

## TDD Contract

| # | Test | Given | Expects | Catches |
|---|---|---|---|---|
| T1.1 | `dump_writes_pending_prompts_and_calls_no_llm` | a cache with 2 successful + 1 errored item | dump has exactly 1 line (the errored one), with `system`/`prompt`/`truncated`, exit 0, and works with `AGENT_MEMORY_LLM_API_KEY` unset | a dump that calls the API, or that dumps the wrong set |
| **T4.1** | **`ingest_applies_the_swap_mapping`** | **a fixture where `swap=true` for every question and the graph arm was presented as "A"** | **the gate is computed from `graph=A`, `base=B` — a fixture with A=9/B=1 must report a graph gain, not a base gain** | **the naive ingest: ignoring `swap`, which silently inverts every result** |
| T4.2 | `ingest_reports_clean_population_and_verdict` | 40 questions, only the CLEAN ones scored | the CLEAN gate is printed with the verdict; fewer than half judged → non-zero exit | a gate computed over a mixed population |
| T4.3 | `ingest_dry_modes_spend_nothing` | `--dump-inputs` with no API key | exit 0, 40 lines, no key needed | a dump mode that still needs a client |
| T2.1 | `a_batch_with_the_wrong_line_count_is_retried_not_accepted` | a batch whose output has 4 lines for 5 inputs | the batch is not merged, is retried, and is recorded as failed after the second attempt | a merge that accepts partial output |
| T3.1 | `merge_rejects_malformed_records_with_a_reason` | records missing a key, with an unknown entity type, with an empty description, and with a duplicate | each is counted with its reason; none is appended; the valid one is appended | a merge that writes first and validates later |
| T5.1 | `the_judge_never_sees_both_arms_in_one_call` | the driver's prompt files | each scoring prompt contains exactly one `ANSWER A` and one `ANSWER B`, both drawn from different arms; no prompt contains a material labelled as graph/base | an unblinded judge |
| **T6.1** | **`coverage_is_reported_not_rounded`** | **a store whose graph covers 905 of 1187 items** | **`amem entity-graph status` prints `905/1187 (76.2%)`, not `100%` and not a bare count** | **a status that flatters the number** |

---

## Exit Criteria

- [ ] `cargo xtask lint` and `cargo xtask fmt` — both exit 0 (unchanged zero gate)
- [ ] `cargo test --workspace` — exit 0, pass count not regressed
- [ ] `cargo build --release --example entity_extract_corpus --example entity_grade --features entity-graph,llm` — exit 0
- [ ] `./target/release/examples/entity_extract_corpus /projects/_tmp/c48-corpus /projects/_tmp/entity-cache.jsonl dump /projects/_tmp/eg/pending-prompts.jsonl` — prints `dumped 282` (or the exact pending count) **with no API key set**
- [ ] `bash specs/checks/13-extract-via-claude.sh` — exits 0 with every batch verified; `wc -l /projects/_tmp/eg/out/*.jsonl` sums to the pending count
- [ ] `uv run specs/checks/13-merge-extraction.py` — prints `unresolved 0` and `truncated_batches 0`, and
      every rejection is the benign `key already has a successful record in the cache` (a re-run); the cache
      then holds **1187 successful records** and nothing pending. NOTE the merge's `cache_record_count` counts
      LINES, including the historical `error` records (measured 2026-09-27: 1538 = 1187 successful + 351 error
      lines), so it is NOT the number to assert — `pending 0` is.
- [ ] `./target/release/amem entity-graph load --data-dir /projects/_tmp/c48-corpus /projects/_tmp/entity-cache.jsonl`
      then `./target/release/amem entity-graph status --data-dir /projects/_tmp/c48-corpus` — prints the load's
      `verified true` and coverage **`1184/1187 (99.7%)`**, the measured maximum. ARG ORDER: `load` takes
      `--data-dir <DIR> <CACHE>`; passing the dir positionally fails with `unexpected argument ... found` and
      leaves you reading the STALE store (this happened, and looked like a loader bug). AMENDED 2026-09-27 from a
      literal `1187/1187 (100.0%)`, which is unreachable: exactly three items have a SUCCESSFUL extraction record
      whose entity list is empty — `t-dongle-c5/ops/script-cli-test`, `workspace/secret/secret-value`,
      `workspace/skills/session-explorer-howto` — so 1184 is the honest ceiling, and no item is missing because of
      a failure (all 351 historical `error` lines are keys that now have a successful record).
- [ ] `./target/release/examples/entity_grade /projects/_tmp/c48-corpus /projects/_tmp/eval-questions.jsonl 40 --dump-inputs /projects/_tmp/eg/g5-inputs.jsonl` — 40 lines, **no judge call**
- [ ] `bash specs/checks/13-grade-via-claude.sh` — 40/40 questions scored, raw table printed, and the harness prints the population table + the CLEAN gate with its **VERDICT** (pass or fail — both are acceptable outcomes; what is not acceptable is no verdict)
- [ ] `grep -c "ollama\|nvidia\|copilot" specs/checks/13-extract-via-claude.sh specs/checks/13-grade-via-claude.sh` — prints `0` for each (the drivers use the Claude Code CLI only)

## Guardrails

- Do **NOT** edit `specs/12-*` or its hash file; the orchestrator owns those.
- Do **NOT** edit the extraction prompt, `ENTITY_TYPES`, or `MAX_CHARS` — a changed prompt would make
  the new items incomparable with the existing 905.
- Do **NOT** re-extract items that already have entities; do **NOT** delete or rewrite cache records.
- Do **NOT** call ollama-cloud, nvidia or copilot — the Claude Code CLI only, and no direct
  `api.anthropic.com` HTTP calls from the scripts.
- Do **NOT** commit; leave the tree dirty. Do **NOT** weaken or delete a test; no `#[allow(...)]`.
- Do **NOT** run anything against `/home/*/.local/share/amem` (production). The store copy under
  `/projects/_tmp/` is the only target.
- Report raw output, never a summary, and never a number you did not see printed. If a premise here
  does not reproduce, say so instead of working around it.
