# amem — spec-29: the boot is seconds, not an hour: serve while building, persist, then parallelise
#: depends=28-the-service-states-its-phase-and-cannot-take-the-fleet-down status=ready block=-

- **Project**: `/projects/amem`
- **Priority**: **the service must not be down for the length of its own index build.** Measured 2026-12-13 on a single
  restart: **22 236 of 39 645 vectors at 30 minutes**, rate decaying 90 → 9.7 vectors/s, projected **≈62 minutes** for
  that one boot; fitted growth ≈ **n^1.81**, i.e. **≈7 hours at 100 k vectors**. Every restart, every deploy and every
  crash pays it, and until today it was invisible: no line in the journal, no phase, no progress.
- **Status**: READY TO DISPATCH (authored 2026-12-13, from the Opus review
  `/projects/_tmp/amem-opus-20261213/run3/opus-review-plan-20261213T203718Z.md`)
- **Source**: that review's F1–F6, plus the measured boot in `docs/ops/AMEM-OUTAGE-2026-12-13.md`.

## The finding this spec is built on

The rebuild **already** builds the new graph outside the write lock and swaps it in at the end
(`crates/core/src/vector/hnsw_backend.rs:359-398`), and search on an empty backend already returns `Ok(vec![])`
(`:290-299`) fused with BM25 (`crates/core/src/memory.rs:781-803`). Everything needed to serve during a build exists.
The only thing that turns the build into an outage is the **ordering**: `AgentMemory::new` runs the rebuild inline
through `block_in_place` (`memory.rs:387-409`) before `main` binds the listener (`crates/server/src/main.rs:154-181`).

## Requirements

### Item 1 — serve while building (the stoppage ends; the build time does not change)

- **R1.1** The listener binds after the embedder loads and redb opens, **before** the vector rebuild. Target: `/health`
  answers within **20 s** of process start, on the real 458 MB store.
- **R1.2** The rebuild runs on a background thread; `/v1/health` reports `{"vector_index":"building"|"ready", …}` and a
  consumer can tell *degraded* from *broken*: `building` means searches are served from BM25 and return results; `ready`
  means hybrid. A request during the build must **not** fail and must **not** silently claim hybrid.
- **R1.3** Fix the two races the review found, because they stop being latent the moment serving and building overlap
  (they are already reachable today through `consolidate.rs:1927` and `memory.rs:1844`):
  - **Lost writes on swap** (`hnsw_backend.rs:398`): a write that lands during the build is discarded. **The window is
    not "while the rebuild runs" — it is "from the moment the snapshot is read until the new index is installed"**, and
    a write landing in the caller's own gap (after `all_vectors()`, before `rebuild`) is lost for the same reason.
    `HnswBackend::begin_rebuild()` opens the write journal; the **caller must call it before taking the snapshot**, and
    `rebuild` replays the journal against the new index after the swap. This is already implemented and tested on the
    backend side (`crates/core/tests/rebuild_races.rs`); what R1 still owes is the call in `memory.rs` before
    `store.all_vectors()`.
  - **Codebook published before its data** (`:352`): the new codebook is installed at the start while the old side map,
    encoded with the old codebook, stays live until `:398`, so `get_embedding` dequantises with the wrong codebook for
    the whole build. Make the codebook a field of `Inner` so the two swap together.
- **R1.4** Consolidation refuses to run while the index is building (the review's F4): one line, one log, no overlap.
- **R1.5** **The background build must not starve the requests it exists to keep serving.** `parallel_insert` runs on
  Rayon's global pool; uncapped it takes every core and request latency spikes — measured 2026-12-13: a `/graph-context`
  call exceeded an **8 s** client timeout at the peak of a 32-thread build, while the same call answered in **0.89 s**
  minutes later. With `RAYON_NUM_THREADS=24` the same call answered in **2.8–3.2 s throughout the build, zero failures**,
  at a cost of ~30 s of rebuild time. The setting is versioned as `deploy/amem-index-threads.conf`, not left as a
  hand-made drop-in on one host.

### Item 2 — persist and reconcile (semantic search ready in seconds)

- **R2.1** `file_dump`/`load_hnsw` (`hnsw_rs` 0.3.4) persist the graph; a boot with a valid dump reaches
  `vector_index: ready` in **under 30 s** on the real store, measured.
- **R2.2** The dump is bound to **this** store: redb path plus an id in `META`. A dump whose identity does not match, or
  whose hash of the 40 k vector keys does not reconcile, is discarded and the background build runs instead — never a
  silent wrong index.
- **R2.3** The four obstacles the review listed are handled explicitly: the `load_hnsw` lifetime, its `assert_eq!` panic
  on bad input (become an error, not a panic), the key/id map that the dump does not carry, and store identity.
- **R2.4** Dump cadence: after a completed build and after a consolidation that changed more than N vectors (N
  measured, not guessed). A dump is written to a temp name and renamed, so a crash never leaves a half index discoverable.

### Item 3 — parallel insert (shorter degraded window, never the whole fix)

- **R3.1** Replace the sequential loop with `parallel_insert` in batches sized per the crate's own guidance
  (*"typically 1000 × the number of threads"*), from `hnsw_rs` 0.3.4 (`src/hnsw.rs:1212`).
- **R3.2** The gain is **measured, not assumed**: the same store, serial against parallel, on a quiet host. The review
  expects 5–8×; if the measured gain is under 2×, keep serial and record the number.

### Item 0 — the cheap experiment that may beat all three (do first, it costs a copy)

- **R0.1** On a **copy** of the store (never the live one): count exact-duplicate vectors and pairs with cosine > 0.995,
  check the norm distribution, then time the serial build in redb key order against a **seeded shuffle**. The review's
  hypothesis: near-duplicates defeat HNSW pruning (`DistCosine` clamps to 0, so ties never prune, `hnsw.rs:966`), and
  redb key order builds the graph one topic at a time (`redb_store.rs:846`).
- **R0.2** If the shuffled build is more than 2× faster, shuffling the insertion order is a two-line change that halves
  every build; record the number either way.

## Exit criteria

- [ ] `cargo test -p agent-memory-server --lib health` — `vector_index: building` then `ready`, and a search during `building` returns BM25 results.
- [ ] `cargo test -p agent-memory-core --lib` — a test per race: a write during a build is present after the swap; `get_embedding` never dequantises with a codebook other than the one that encoded it.
- [ ] `deploy/boot-time.sh` — starts the service against the real store, prints seconds to `/health` and seconds to `vector_index: ready`, and **fails** if the first is over 20 s.
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo fmt --all --check`
- [ ] A recorded measurement: boot before (62 min projected, 30 min measured mid-build) and after, same store, same host.

## Guardrails

- Do **not** lower `efConstruction` to make the build faster: that trades recall for time in a way no measurement in this
  project would notice. If it is ever considered, it needs its own recall gate.
- Do **not** build the index in the request path. The build must never be triggered by a query.
- Do **not** delete the rebuild. It stays as the recovery path for a missing, corrupt or mismatched dump — that is
  Item 2's whole point.
- Do **not** touch the live store for the R0.1 experiment: copy it first, per `docs/ops/KNOWLEDGE-PRESERVATION.md`.
- Do **not** declare Item 1 done while consolidation can still run during a build (R1.4) — the review showed the
  overlap is already reachable today.

## Order of work, and what each one buys

| # | item | what it buys | cost |
|---|---|---|---|
| 0 | shuffle experiment (on a copy) | possibly 2× off every build, for two lines | hours, no production risk |
| 1 | serve while building | **the outage ends**; build time unchanged | ~150 lines + tests |
| 2 | persist + reconcile | semantic search in seconds, ~75 MB dump | the four obstacles + a consistency protocol |
| 3 | parallel insert | 8–12 min instead of 60 on a cold build | small code, real contention risk |
