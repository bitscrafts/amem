# Memory synthesis — items that generalise other items

Companion to [`ARCHITECTURE.md`](../../ARCHITECTURE.md) §6 (consolidation) and
[`MEASUREMENT-HARNESS.md`](MEASUREMENT-HARNESS.md). Spec: `specs/07-memory-synthesis.md`.

## The problem this solved

Before spec-07, the store held **one fact per item and nothing that generalised
them**. 1,155 items meant 1,155 facts; nothing held "these 40 fixes share one
root cause". Retrieval could find a fact but never a *pattern*, and the retention
ladder treated a hard-won generalisation exactly like the trivia that fed it.

## The design decision: a synthesis is an ordinary item with tags

The tempting implementation is a new table, a new type, a new write path. That
was rejected: **every existing mechanism would then need a parallel version.**

Instead a synthesis is a normal `MemoryItem` carrying three tags:

| tag | meaning |
|---|---|
| `type:synthesis` | routes it down the 180-day rung of the retention ladder (`search.rs`), so a generalisation outlives the facts it came from |
| `synthesis-depth:N` | `N=1` generalises facts; `N=2` generalises depth-1 syntheses. **Levels never mix**, enforced twice (cluster selection and write validation) |
| `cites:<key>` | one per source. Provenance is data, not prose |

Because it is an ordinary item, the retention ladder, temporal decay, the concept
graph, and the no-loss probe all apply with **no new machinery**. Adding a
synthesis is adding an item — there is no second lifecycle to keep consistent.

## The seam that matters: it may only be written through `store_insight`

`run_synthesis` writes through **exactly one** call, `.store_insight(...)`, and
its doc comment says so. This is not style — it is the difference between a
synthesis that exists and a synthesis that is **findable**.

`store.store_item` writes the `redb` record and stops. `store_insight` also
embeds, inserts into the vector index, indexes into tantivy, and updates the
graph. A synthesis written with the raw path is a row that retrieval can never
return — register C68 found precisely this in `apply_merge`, and C71 found three
more instances of the class.

The acceptance test is written to fail on the plausible implementation:
`a_synthesis_is_reachable_through_retrieve_semantic` **fails** when
`store_insight` is swapped for `store.store_item` (verified by mutation, four
attempts to make the mutation compile — a mutation that does not compile proves
nothing).

## Division of labour: code decides, the model only writes prose

The model is **never** trusted for citations or depth:

1. **Code** picks the clusters — concept-sharing, min/max size, bigrams before
   unigrams, Jaccard overlap ≥ 0.8 skipped.
2. **Code** validates the draft — `MIN_CITATIONS = 3`, no citation outside the
   cluster, depth not exceeded, content length bounded.
3. The **model** writes the prose and names its sources. Its citations are
   checked against the cluster and rejected wholesale if any is outside it.

The model cannot invent a source that survives.

## Counters land in exactly one place

`SynthesisReport`'s invariant, asserted by test:

```
attempted == written + declined + call_failures + unparseable
           + rejected_citations + rejected_depth + rejected_content
           + write_failures
```

Every attempt lands in exactly one counter. An attempt that wrote nothing is
`Err(SynthesisError)`, not a quiet `Ok` — the `validated=0 with calls made`
failure mode (register C37) is not available here.

## The switch is real, and that had to be proven

Part A shipped the mechanism. Part B shipped the wiring, and the state in
between was register **C74**: `ConsolidateOptions.synthesise` was declared,
defaulted, exposed through MCP, asserted by a parity test, documented in the DTO
— and **read by nothing**. `synthesise: true` returned `Ok` and did nothing, so a
caller could not tell "no cluster qualified" from "the feature does not exist".

Falsified both ways: removing the R15 read fails
`synthesis_without_an_llm_is_a_config_error`; removing the `run_synthesis` call
fails two of the three R15 tests. The second is the C74 defect itself, now
caught. With no usable enhancer the call returns `Err(InvalidConfig)` **before
any step runs**, so the store is untouched rather than partially consolidated.

## The measurement trap, named

A synthesis carries unique `cites:<key>` tags, which the probe's
`candidate_terms` takes whole — so **each synthesis is a near-certain hit for its
own probe query**. Adding N syntheses therefore *lowers* the measured
`unreachable_rate` **by construction**. Any before/after claim must hold the
probed population fixed, and must never present a lower rate as an improvement
when the population changed. The same shape recurred in spec-08 (C78).

## Honest limits

- The model writes the prose; nothing validates its **faithfulness**, only its
  citations. A synthesis can cite correctly and still misstate.
- `synthesise` defaults to `false`; the pass runs only when a caller asks.
- The N3 contract test (`synthesise_off_changes_nothing`) is **weak by
  construction** (register C76): its fixture builds an `AgentMemory` with no LLM
  configured, so the pass could never run there regardless of the flag. Closing
  it needs a fixture with an enhancer present and the flag off.
- Depth is capped at 2. Deeper generalisation is unbuilt, not forbidden.

## Related

- `specs/07-memory-synthesis.md` — the requirements (R1–R17) and falsification list
- `ARCHITECTURE.md` §6 — where this sits in the consolidation lifecycle
- `MEASUREMENT-HARNESS.md` — the instrument that certifies reachability
- Register C67, C68, C71, C74, C76 — the defects this work surfaced
