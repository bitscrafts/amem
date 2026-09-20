# Knowledge preservation — a hard rule, not a preference

**User directive (2026-09-20, verbatim):** *"its mandatory not to loose any
knowledge from the memory!"*

This is a **gate**, not guidance. Any operation that touches the amem data
directory — migration, deployment, cleanup, container change — must satisfy it
before and after.

---

## The rule

**No knowledge is lost. Ever. Any change to the data directory is preceded by a
verified backup and followed by a verified read-back.**

A backup only counts as a backup once its checksums have been compared against
the live data and matched. A copy that has not been verified is not a backup —
it is an untested hypothesis.

## What "knowledge" means here (the complete inventory)

Measured 2026-09-20. The store is **not** one file; copying the `.redb` alone
silently destroys most of it:

| artifact | bytes | what it is |
|---|---|---|
| `rest/concept-graph.json` | **1,129,649,404** | the concept graph — the largest single piece of knowledge |
| `rest/agent-memory.redb` | 8,957,952 | items + indices |
| `rest/fulltext/` | 28 files | tantivy search index |
| `mcp/agent-memory.redb` | 1,589,248 | the MCP store (separate from REST) |
| `mcp/fulltext/` | 3 files | MCP search index |
| `rest/llm-config.json`, `mcp/llm-config.json` | 258 each | model endpoints (config, not knowledge, but required to run) |
| `models/` | ~95 MB | ONNX embedding model cache (re-downloadable) |
| `consolidation.log` | 47,526,948 | **debug artifact — the one thing that may be dropped** |

**Whole data directory (excluding the log): 49 files, 1,232,206,627 bytes.**

Item-level baseline (the API view): **613 unique keys** across all topics.

## Verified backup — where it is

```
/home/mvcorrea/amem-backups/pre-native-20260920T110200Z
  ├─ <the full data directory, minus consolidation.log>
  └─ SHA256SUMS      (49 entries)
```

Verification performed 2026-09-20: **all 49 files OK**, and a direct live-vs-
backup checksum comparison **matched on all three knowledge artifacts**
(`rest/agent-memory.redb`, `rest/concept-graph.json`, `mcp/agent-memory.redb`).

## The checks that must pass

### Before any change

```bash
DATA=/home/mvcorrea/podman/PROJECTS/on-research/experiments/agent-memory/data
# 1. inventory — the number that must survive
ssh mvcorrea@10.10.10.217 "find $DATA -type f | wc -l; du -sb $DATA | cut -f1"
# 2. item count from the live API
curl -s http://10.10.10.217:7420/v1/memory/workspace/catalog | \
  python3 -c "import sys,json;print('items:',len(json.load(sys.stdin)['entries']))"
```

### After the backup (mandatory — this is what makes it a backup)

```bash
B=/home/mvcorrea/amem-backups/<the-backup-dir>
cd "$B" && sha256sum -c SHA256SUMS 2>&1 | grep -c ': OK$'      # expect 49
# and the direct comparison that matters most:
ssh mvcorrea@10.10.10.217 '
  D=.../data; B=/home/mvcorrea/amem-backups/<dir>
  for f in rest/agent-memory.redb rest/concept-graph.json mcp/agent-memory.redb; do
    [ "$(sha256sum $D/$f|cut -d" " -f1)" = "$(sha256sum $B/$f|cut -d" " -f1)" ] \
      && echo "MATCH $f" || echo "MISMATCH $f"
  done'
```

### After any change

- File count and byte total still match the pre-change inventory.
- Item count via the API still returns the same number.
- A spot-check search returns the same top result as before.

If any of the three fails, **stop and roll back** — do not "investigate forward"
on a store that may already be degraded.

## 2026-09-20 addendum — Phase 2 retires the MCP process, NOT the data

Spec-01 Phase 2 merged the MCP tool surface into the single REST process
(see `SINGLE-PROCESS-TOPOLOGY.md`). Consequences for this gate:

- **`mcp/` (the retired store) is NOT deleted, moved, or truncated.** It
  stays on disk exactly as inventoried above (1,589,248-byte
  `mcp/agent-memory.redb`, 3-file fulltext, 258-byte llm-config). No process
  writes to it any more, but the preservation rule still applies to it until
  a deliberate, gate-checked deletion is approved.
- The live data directory used by the (single) amem process is unchanged:
  `rest/` keeps its role; the inventory numbers above remain the
  before/after baseline for any future operation.
- No migration was performed by Phase 2 (N5): the redb schema, both stores,
  and the concept graph are byte-identical to their Phase-1 state.

## Note on the one excludable file

`consolidation.log` (47.5 MB per run) is a debug artifact, not knowledge, and is
the only file deliberately excluded from the backup. Everything else is
included, including config, because a restore that cannot start is not a
restore.

## Why this file exists

The migration plan (`lnx-native-migration-caveats.md`) removes the container.
The riskiest moment in that plan is the backup step, because a partial copy
**fails silently**: retrieval quality drops with no error, and the loss is only
noticed later. Writing the rule down, with the verification commands, is what
keeps a silent, irreversible loss from happening during a routine-looking step.
