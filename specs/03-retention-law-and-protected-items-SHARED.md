# amem — spec-03 SHARED: conventions binding every part
#: depends=- status=- block=-

Every part of spec-03 references this file instead of restating it. If a part
needs to deviate, it says so explicitly and gives the reason.

- **Project**: `/projects/amem`
- **Master spec**: this file + `03-retention-law-and-protected-items-part{1,2,3}.md`
- **Source**: opus memory-design review C39 + re-review of spec-02 (2026-09-21)
- **Dispatched to**: pi on `ollama-cloud` / `nemotron-3-nano:30b-cloud` — a WEAK
  model. Parts are deliberately small; the dispatch prompt is short and
  imperative and points at the spec rather than pasting it.

---

## §1 — Baselines (measured 2026-09-21 at HEAD `3466eb1`)

This workspace is **not clean at baseline**. Do not attempt to clean it.

- `cargo clippy --workspace --all-targets` → **29** lines matching `^warning|^error`
  (16 of them pre-existing `result_large_err`). A part must not increase it.
- `cargo fmt --all -- --check` → **169** `Diff in` hunks. A part must not
  increase it.
- The suite has **≥ 20** `test result:` lines. Use `--test-threads=1` when a
  failure looks like a race; the fulltext index has a known visibility race.

Standard gate commands (used verbatim in every part's criteria):

```
cargo test --quiet --all-features 2>&1 | grep -cE "^test result: (ok|FAILED)"
cargo clippy --workspace --all-targets 2>&1 | grep -cE "^warning|^error"
cargo fmt --all -- --check 2>&1 | grep -c "^Diff in"
```

---

## §2 — Guardrails binding every part

- **G1 — do NOT edit any spec under `specs/`.** If a premise is wrong, STOP and
  report it. Report a wrong premise, never code around it.
- **G2 — do NOT commit.** Leave work in the working tree; the orchestrator commits.
- **G3 — do NOT weaken, skip or delete an existing test.**
- **G4 — do NOT regenerate a pinned fixture.**
- **G5 — report raw output, never summed totals.**
- **G6 — no hardcoded absolute paths in tests.** Use the existing helpers; test
  artefacts go under `crates/core/_tmp/`.
- **G7 — do NOT add a field to `Metadata`.** Items are bincode-serialised
  (`crates/core/src/store/redb_store.rs`), so a new field makes every existing
  row undeserialisable — a full-store migration. New per-item state rides in
  `tags` (already serialised) or in a new redb table.
- **G8 — no new dependency** without saying so in the part.
- **G9 — if a `write`/`edit` tool refuses a repo path** (the allowed-roots
  boundary), fall back to writing via `bash` heredoc rather than stalling.

---

## §3 — How to write the exit criteria (learned the hard way)

- The **first backticked span on the line is the command**; put it first.
- The command must **exit 0 when the criterion is SATISFIED**. A check that
  should find nothing is `! grep -q pattern path` — never a bare `grep -q`
  (which exits 1 when it finds nothing and reports a false FAIL).
- A **test-filter criterion must require a non-zero count**, or it passes
  vacuously before the test exists:
  `cargo test --quiet --all-features <filter> 2>&1 | grep -qE "^test result: ok\. [1-9]"`
- **Never negate a pipeline** to express a negative check; the negation applies
  to the last command, not the match. Use a single literal `! grep -q`.
- A source-grep criterion **cannot** detect a requirement about behaviour that
  exists in source but does not work. Give such a requirement a criterion that
  exercises the behaviour.

---

## §4 — Falsification is required in every part

For each part's acceptance test, the worker must:

1. run it and paste the passing output;
2. **revert the fix at the site the test actually exercises**, re-run, paste the
   failing output, and restore.

Revert at the site the test's path goes through — a defect reintroduced in a
branch the test never reaches produces a false "the test is weak" reading.
A panic message that prints the bad value is the required evidence; paste the
raw output, not a summary.

---

## §5 — What spec-03 is for (one paragraph, shared)

An item is archived when
`importance × 0.5^(age_since_WRITE / 29.5d) < 0.05`
(`crates/core/src/consolidate.rs:1505-1515`, `crates/core/src/search.rs:77-82`).
So a fact that is true and never re-stated is archived at ~98 days at importance
0.5, while churn — anything constantly re-written, because every write refreshes
`timestamp` — lives forever. The **same** multiplier is applied to query-time
ranking (`crates/core/src/memory.rs:578`), so an old-but-true item is ranked near
zero long before it is archived. spec-03 fixes the clock, adds a per-kind ladder
and a protection escape hatch, and makes the retention decision observable.
