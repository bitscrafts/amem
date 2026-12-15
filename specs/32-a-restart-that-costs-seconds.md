# amem — spec-32: a restart that costs seconds, because the index was written down
#: depends=29-boot-is-seconds-not-an-hour status=ready block=-

- **Project**: `/projects/amem` · **Queue row**: NEED-004
- **Why now**: spec-29 made the boot *serve* in 23 s while the index builds behind it (measured), and `parallel_insert`
  cut the build from ~56 min to **326 s** (measured: 39 645 vectors, ~121 vectors/s). Both are real, and both leave the
  same hole: **every restart pays the 326 s again**, because nothing about the index survives the process. A service
  that must rebuild 40 k vectors to start is a service that cannot be restarted casually — and that constraint has
  already shaped how it is operated (restarts batched, timed, feared).

## What exists today, measured

```
hnsw_backend.rs  rebuild(items) ................ 39 645 vectors in 326 s, then swapped in atomically
                 begin_rebuild() ................ opens the write journal BEFORE the snapshot is read
                 Inner ......................... hnsw: Option<Hnsw>, key_to_id, id_to_key, deleted, next_id,
                                                  pending: Vec<(String, Vec<f32>)>, quantized: key -> Vec<i8>, codebook
grep file_dump|load_hnsw crates/core/src  ...... 0 hits. Nothing is persisted.
```

## Requirements

- **R1 — write it down when it is ready.** When a rebuild completes and the new index is installed, write, atomically
  (temp name + `rename`), under `<data_dir>/index/`:
  - the HNSW graph itself (`hnsw_rs` `file_dump`),
  - a sidecar with what the crate does not know: `id_to_key`, `deleted`, `next_id`, the quantization `codebook`, and
    the quantized vectors (`key -> Vec<i8>`), because after calibration the quantized form is the only copy of an
    item's embedding — the f32 embeddings are dropped on insert.
  - a **manifest**: format version, `embedding_dim`, item count, the dump's own hash, and a hash of the key set.
- **R2 — load it, but only when it is provably the right one.** At boot, if the manifest parses, its version and
  `embedding_dim` match, the dump hash matches the file, and the stored key-set hash equals the hash of the keys the
  store currently holds, then load and go straight to `IndexPhase::Ready`. **Any mismatch falls back to the background
  rebuild — never to a partially loaded index**, and the reason is logged with the numbers that failed.
- **R3 — a mismatch is not a crash.** A truncated dump, a zero-byte file, a manifest from another store, a codebook
  whose width differs: each is a *fallback*, logged once, with a single line saying which check failed.
- **R4 — writes during the load are not lost.** A write that arrives while the dump is being read is journaled exactly
  as it is during a rebuild (`begin_rebuild`), and replayed after the load. The test from `rebuild_races.rs` applies:
  the window starts at the snapshot, not at the swap.
- **R5 — the boot is measurable.** `/v1/health` reports `vector_index.source`: `dump` or `rebuild`, and `load_ms` /
  `rebuild_s`. A number a caller cannot see is a number that will regress silently.

## Exit criteria

- [ ] `cargo test -p agent-memory-core --features entity-graph --lib vector::persist` — round-trip of the sidecar,
      and the four fallbacks (bad version, dim mismatch, dump hash mismatch, key-set mismatch) each returning
      "rebuild", not an error.
- [ ] `cargo test -p agent-memory-core --features entity-graph --test index_persistence` — **the measured one**:
      build 500 vectors, drop the process (drop `AgentMemory`), reopen, assert `index_phase() == Ready` **without** a
      rebuild, and assert a search returns the same top-3 as before the drop.
- [ ] `cargo test … --test rebuild_races` still green — the journal path is shared, so the round-trip must not bypass it.
- [ ] `cargo xtask canary` green, and `vector_index.source` present in `/v1/health`.
- [ ] The number, recorded in this file: boot-to-ready with a valid dump must be **under 30 s for 40 k vectors**, and
      the measurement written beside the claim.

## Guardrails

- **Never load a dump that fails a check.** A partially loaded index answers queries with missing items and looks
  healthy; the rebuild is slower and honest.
- **Do not persist the f32 embeddings as well** — that doubles the dump (≈60 MB) to save nothing: the quantized form is
  what search uses.
- **Do not make the dump a second source of truth.** The store's key set decides validity (R2); the dump describes the
  index, never the corpus.
- **Do not change the profile while doing this.** The live binary is a debug build (295 672 512 bytes, measured
  2026-12-14) and every number here was measured on it; a release switch is its own change with its own measurement.
