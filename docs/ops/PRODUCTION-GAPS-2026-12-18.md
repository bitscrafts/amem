# amem — what is still missing for production (2026-12-18 night)

Status of the service after the 2026-12-18 batch (specs 39–51), written from measured facts.
This is the checklist the production certificate is judged against; it is deliberately short and
every line names how to close it.

Measured at authoring: live build `0.1.0+f216404`, service active since 19:06:09Z with 0 restarts
and 0 errors/panics in the journal; `/v1/health` `status: degraded` (honest — two scheduled jobs
still carry the old failures); no-loss gate PASS (`rate=0.004420 knowledge_rate=0.046561`,
threshold 0.17, `knowledge_total=1890`); backup generation `amem-20261218T190649Z` verified
(`live_items=43703 == manifest`, 16 + 16 digests, 19 s); graph 31 361 entities / 76 388 relations;
`code.redb` 258M beside `agent-memory.redb` 2.2G; `/podman` 82 % (111 GB free); gates #169–#178
green (76 test binaries / 686 tests).

## Answer: is the only thing left a green night?

No. A green night is the **gate for the scheduled chain**, and it is the one item that only the
clock can close — but the production certificate also requires the rebuild cutover, an off-device
copy, the retention policy and the A7 hardening below. Concretely, what is still open:

## 1. Scheduled chain — one clean night, then three in a row

Open because consolidation failed every night since 2026-10-30 (B1) and `consolidate-health`
failed in cascade at 07:00. The fixes landed today (spec-39 cancellation/lanes/timing, spec-40
probe, spec-46 knowledge population, spec-47 consistent export, spec-49 retrieval, spec-50
maintenance block) are measured, but the 05:00 run with the LLM enhancer active has not run yet.

Acceptance for the first night (2026-12-19 UTC):
- 05:00 `amem job consolidate` exit 0, finish ≤ 1900 s, summary line has recognizable counters
  (`llm_calls`, `rescored`, `archived`, `merged`, …) and `llm_budget_skipped`/`llm_deadline_hit`
  are inside the spec-35 budgets.
- 05:30 `amem job backup --verify` exit 0: `live_items` == manifest, `table_digests_matched=16`,
  `code_table_digests_matched=16`, `snapshot=service-export`, `code_snapshot=service-export`.
- 05:45 `amem job no-loss-gate` exit 0: both rates ≤ 0.17 (threshold unchanged).
- 07:00 `amem job consolidate-health` exit 0 (`ok: validated=…`).
- 08:05 `metrics --append` exit 0; `/v1/health` flips to `status: ok`, `maintenance.ok=true`.
Then: the same five green lines on three consecutive nights.

If a night is red: the defect goes to `QUEUE-MASTER.md` and the threshold/population is never
edited to pass. `maintenance.issues[]` already names the job; `OnFailure=amem-alert.service`
appends the failed-unit snapshot to `~/.local/state/amem/ALERTS.log`.

## 2. Rebuild cutover of the main store (needs a short stop window — operator decides when)

`agent-memory.redb` is 2.2G with free pages left by the deleted code rows and earlier growth;
the export of the same data is 515M (code 258M). The engine (`amem store rebuild`, spec-42) copies
every table under one read transaction into a fresh file and refuses to publish on a digest
mismatch. Not yet run against the live store.

Procedure (one window, service stopped, nothing deleted):
1. `systemctl --user stop amem.service`
2. `amem store rebuild --src ~/.local/share/amem/data/rest/agent-memory.redb --dst <new file>`
   (gate must pass). Optionally the same for `code.redb` (its table subset is accepted).
3. `mv` the old file to `agent-memory.redb.pre-rebuild-<ts>` (and keep it), `mv` the new one into
   place, `systemctl --user start amem.service`.
4. Verify: `/v1/graph/stats` = 31 361 / 76 388, `/v1/health` store counts and graph_coverage equal,
   `search`, code impact route, `amem job backup --verify` once (`code_table_digests_matched=16`).
5. Only after that, retire the `.pre-rebuild-<ts>` copy by the normal trash policy.

## 3. Off-device copy and retention policy

Backups live on the same `/podman` volume (`~/.local/share/amem/backups` → symlink). Retention is
the binary default (7 daily, 4 weekly) and was never decided explicitly. Missing:
- an off-device copy per verified generation (another host/disk), and its restore drill;
- the operator's retention numbers (how many daily/weekly, how long to keep the pre-rebuild copy);
- with 111 GB free on `/podman` the space guard accepts; still, a growing store must stay below
  the `max(3 × allocated, 10 % of volume)` reserve.

## 4. `code.redb` — running, with honest limits

What is already in the production path (live since 2026-12-18T19:06Z):
- `code.redb` owns `entity`, `relation`, `entity_by_item`, `relation_by_entity`, `code_files`,
  `meta`; `CodeGraphStore` is the seam (real `CodeRedbStore`, legacy `RedbStore` for tests); code
  indexing, purge, repo files/digest all go through it; code refresh (hooks + 2-min timer) writes
  it.
- One-time migration verified byte-exact before deleting from the main store: moved 22 734 code
  entities, 60 812 relations, 1 614 `code_files`, 4 digests; the boot snapshot afterwards was the
  same 31 361 / 76 388 as before the split; `code.redb` never existed before, nothing deleted on
  disk.
- Reads answer from ONE merged in-memory snapshot (main corpus graph + code graph); `/v1/graph/
  stats` and the impact route are unchanged; `mentions` edges (corpus entity → code symbol) stay
  in the main store because the memory graph lane reads them.
- Backup exports both stores (`store: "main"|"code"`), the manifest records `code_digest.*`, and
  `--verify` restores `code.redb` beside the main file and passes 16 + 16 digests.
- Recovery path if `code.redb` is lost: `amem job code-refresh --path <repo>` re-walks and resends
  everything (GET /v1/code/:repo/files answers empty for an empty store), rebuilding the repo
  graph; `amem index --purge` repairs ownership.

What is still missing to call it "professional grade" beyond doubt:
- **Rebuild of `code.redb` never exercised live** (only the schema subset argument + unit paths);
  include it in the same cutover window as item 2.
- **Restore drill from a backup generation**: `--verify` serves the restored copy on a spare port
  and compares digests/items, but no one has restored a generation into a *real* data dir and
  exercised `amem job consolidate`/`code-refresh` against it; do that once off-device after item 3.
- **No per-store metrics in `/v1/health`**: health shows the merged graph totals; `code.redb` size,
  row counts (`entity`, `relation`, `code_files`) and last code-refresh age are only visible in the
  maintenance block for the refresh job. Add a `code_store` block (size, counts, age) when the
  health contract is next touched.
- **Two writes, two transactions**: a code apply writes `code.redb` and then rebuilds `mentions` in
  the main store; a crash between them leaves `mentions` stale until the next refresh (self-heals
  on the next apply; no data loss). Documented here as a known limitation, not a correctness
  guarantee across stores.
- **Hook/timer timing with the split**: measured code refresh ~30–200 ms per repo and search
  40–55 ms after the change; re-measure once after the cutover (item 2) since the file layout
  changes.

## 5. A7 minor hardening (no clock dependency)

- `compact` route: currently reachable without a flag and contains `.expect()`; put it behind an
  operator flag and remove the panic path. (`compact()` was disqualified as a shrink tool — it grew
  the file 4.7 → 8.9 MB measured; rebuild is the supported path.)
- DEF-048: hook latency measured 707–1543 ms live vs 237–286 ms synthetic — find where outside the
  amem call the time goes and record it.
- DEF-064 / DEF-065: two gate flakes under parallel load (`test_related_route_answers_with_graph_
  expanded_results`, `test_search_survives_restart`) — root-cause them instead of relying on
  reruns.

## 6. Decisions that are the operator's

1. When the rebuild cutover window runs (item 2).
2. Retention numbers (daily/weekly) and where the off-device copy goes (item 3).
3. Whether the `metrics` baseline age and `knowledge_rate` go into `/v1/health` (they are in the
   state logs / metrics.jsonl today) and whether the P1 token measurement is scheduled.

## Certificate checklist

- [ ] First clean night (all five jobs exit 0; maintenance.ok true; status ok)
- [ ] Three consecutive clean nights
- [ ] Rebuild cutover done, verified (graph totals, search, code impact, backup --verify), old
      file kept as `.pre-rebuild-<ts>`
- [ ] `code.redb` rebuilt in that window and verified
- [ ] Off-device copy written and restored once into a real data dir
- [ ] Retention policy chosen and applied
- [ ] A7 items closed (compact guarded; DEF-048; DEF-064/065 root-caused)
- [ ] Final `cargo xtask gate` green and deployed build recorded in `HANDOFF.md`
