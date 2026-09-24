# Disaster recovery — restore from backup

Companion to [`../ARCHITECTURE.md`](../../ARCHITECTURE.md) §11 (the archive, and the
deletion paths) and [`KNOWLEDGE-PRESERVATION.md`](KNOWLEDGE-PRESERVATION.md).

**This procedure was unverified until 2026-09-24.** Ten backup generations existed and
the restore path had never been exercised — a backup nobody has restored is a hope,
not a plan. It has now been run end to end on a clean copy (register C83).

## What the backup contains

`~/.local/share/amem/backups/<generation>/` — newest first, `KEEP_DAILY=7`,
`KEEP_WEEKLY=4`:

```
MANIFEST.sha256    header (generation, taken_at_utc, live_items, build_id,
                   source_data_dir), an explicit NOT-included list, then one
                   sha256 per file
agent-memory.redb  the store
fulltext/          the tantivy index — REQUIRED; restoring the .redb alone gives
                   an empty keyword index and an invalid, silently-degraded read
llm-config.json    the LLM configuration (no key — the key lives in
                   ~/.config/amem/llm-key.env, mode 600)
```

**Not included, deliberately:** `concept-graph.json` (1.3 GB, derived, stale per C44).
It is rebuilt by replaying `index_item` over the live items, so a restore is complete
but the graph is **regenerated, not restored**.

## The procedure

```bash
B=~/.local/share/amem/backups/<generation>

# 1. VERIFY the generation before trusting it. Expect N/N OK.
cd "$B" && sha256sum -c MANIFEST.sha256

# 2. Copy the generation to the target — INCLUDING fulltext/.
#    Never restore over a store that a process holds: redb is single-writer.
cp -a "$B/." /path/to/target/

# 3. Start and confirm the count matches the manifest's live_items.
amem --data-dir /path/to/target --bind-port 7432
curl -s localhost:7432/v1/health          # compare store.live_items to the manifest

# 4. Prove retrieval, not just startup.
curl -s 'localhost:7432/v1/memory/workspace/search?q=<known-term>&k=3'

# 5. Run the no-loss gate against the restored store.
AMEM_DATA_DIR=/path/to/target \
  AMEM_NO_LOSS_PROBE_BIN=target/release/examples/no_loss_gate \
  AMEM_GATE_LOG= AMEM_GATE_SUMMARY= bash deploy/no-loss-gate.sh
```

**Verify against the PRISTINE generation, or copy and compare counts.** Do not
`sha256sum -c` a copy you have already served: `redb::Database::create` rewrites the
database metadata on open (register C73), so `agent-memory.redb` legitimately diverges
the moment anything opens it. That is what a first run of this procedure looked like —
one FAILED line that turned out to be the copy, not the backup.

## Verified 2026-09-24 — the numbers

| step | result |
|---|---|
| manifest check on the pristine generation | **25/25 OK**, 0 failed |
| files covered by the manifest | 25 of 25 real files (the 5 "improperly formatted" lines are its own comments) |
| restored copy opens | yes — `items=1140`, **exactly the manifest's `live_items`** |
| retrieval on the restored copy | 3 results for a known term |
| no-loss gate on the restored copy | `unreachable_rate 0.146491 <= 0.17` — **PASS** |

## The one thing that makes this urgent rather than theoretical

`POST /v1/memory/consolidate` is **destructive and does not announce it**: an empty `{}`
body triggers a full consolidation with merge and archiving, there is no dry-run and no
confirmation, and at the socket level the response is indistinguishable from an auth
rejection. This was discovered the hard way on 2026-09-24 (register C82): three probes
"just for the status code" fired five consolidations against the live store, moving
`live_items 1181 -> 1161` and `ARCHIVE 956 -> 980`. **Nothing was permanently lost**
(`hard_deleted = 0`, the archived bodies are intact in their envelopes, the grace period
is 365 days) — but the recovery plan is exactly this document, and it should not have
needed to exist for a read-intent check.

**Rule:** probe any write-capable endpoint (`consolidate`, `upsert`, `delete`, `insights`)
only against a **copy on a spare port**. Never "just for the status code" against live.
