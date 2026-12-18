# MCP — the tool surface at `/mcp` (and the stdio bridge)

`amem` serves MCP over **streamable HTTP at `/mcp`** on the same port as REST (7420), mounted in
the `agent-memory-server` process over the same `Arc<dyn MemoryService>` and the same store. The
`agent-memory-mcp` crate is the library that builds that router; it has no binary of its own (the
retired two-process design is history: [`RETIRED-two-process-topology.md`](RETIRED-two-process-topology.md)).

## 1. Connecting

HTTP (recommended; one process, one port):

```jsonc
// MCP client config (shape: URL + optional headers)
{
  "url": "http://<host>:7420/mcp",
  "headers": { "Authorization": "Bearer <token>" }
}
```

`<token>` is the service bearer (`AGENT_MEMORY_BEARER_TOKEN` / `~/.config/amem/bearer.env`).
Without it every MCP request is 401. `initialize` returns `instructions` summarising the surface
(search first, knowledge vs telemetry, graph and code tools, the no-track header).

Evaluation reads: send `X-Amem-No-Track: 1` on REST or MCP requests to suppress the usage
counters (`note_surfaced` / `note_read`) that feed the decay clock. Without it a measurement
perturbs the ranking it observes (Opus context-quality review 2026-12-17, D3). Protocol: JSON-RPC 2.0 (MCP streamable HTTP, stateless —
no session to time out).

Raw probe of the surface:

```bash
TOKEN=$(...)
curl -s -X POST http://127.0.0.1:7420/mcp -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}'
curl -s -X POST http://127.0.0.1:7420/mcp -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
```

## 2. The 22 tools

Tools are grouped in `crates/mcp/src/tools.rs` into three feature-gated routers: `core_tools`
(always), `graph_tools` (`entity-graph`), `code_tools` (`code-index` — implies `entity-graph`).
The server's default features are `entity-graph` + `code-index`, so the deployed binary exposes
all 22. 16 were live before 2026-12-17; `get_item`/`delete_item`/`related_memory` (DEF-046) and
`code_symbols`/`code_callers`/`code_impact` (NEED-021) completed the surface. With both features off the surface has only the core set.

| group | tool | purpose |
|---|---|---|
| core | `store_insight` | store or overwrite a memory item (topic, key, content, tags, scope, importance) — embeds and indexes |
| core | `search_memory` | hybrid search (BM25 + vector + RRF, temporal decay) in a topic |
| core | `retrieve_by_tag` | items by tag |
| core | `catalog_memory` | topic catalogue |
| core | `upsert_insight` | upsert by key |
| core | `consolidate_memory` | trigger a consolidation pass (options mirror REST) |
| core | `graph_lane` | graph lane retrieval (query + hops/limits) |
| core | `health_check` | service health summary |
| graph | `related_memory` | related items for a query |
| graph | `graph_context` | typed entities + relations context for a query (the hook's lane) |
| graph | `graph_node` | entity node details and neighbours |
| graph | `graph_path` | shortest relation path between two concepts |
| graph | `graph_topics` | topics present in the knowledge graph |
| graph | `graph_stats` | graph counters |
| core/graph | `get_item` | read one item by key |
| core/graph | `delete_item` | archive/delete an item |
| code | `code_files` | indexed files for a repo (with state) |
| code | `code_facts` | get/post file facts for a repo (remote indexing; tree-digest short-circuit) |
| code | `code_purge` | remove one repo's code graph data |
| code | `code_symbols` | search `CODE_SYMBOL` entities by name substring (optional repo, bounded) |
| code | `code_callers` | direct + transitive incoming `calls` edges of a symbol, depth/limit bounded |
| code | `code_impact` | same closure with depth 3 default + `affected_files` (impact radius) |

(REST equivalents exist for each: see the endpoints table in `README.md` and
`crates/server/README.md`; the MCP mirror was closed in NEED-015.)

## 3. Stdio bridge for Hermes (the pull-on-demand path)

Beyond the push injection of the `pre_llm_call` hook (see [`HOOKS.md`](HOOKS.md)), Hermes can
call amem as ordinary tools through a small stdio MCP server registered in its config
(`mcp_servers:`):

```yaml
mcp_servers:
  agent-memory:
    command: /root/.hermes/hermes-agent/venv/bin/python
    args: ["/root/.hermes/hooks/agent-memory-mcp.py"]
```

The bridge (`~/.hermes/hooks/agent-memory-mcp.py`, stdlib only, HTTP to the REST backend at
`AGENT_MEMORY_URL`) exposes four tools to Hermes — `health`, `search`, `store`, `store-global` —
and reads the bearer token the same way the shell hooks do. It is the in-task counterpart to the
hook injection: the agent asks for a specific fact or writes its own insight mid-task.

## 4. Behaviour notes

- **Auth**: one bearer layer covers REST and `/mcp` (DEF-027/F01); `/v1/health` is the only
  unauthenticated route.
- **Errors**: MCP returns MCP-level errors; some legacy paths return HTTP 200 with an error
  string in the payload — the structured-error proposal is tracked as I-16.
- **Unknown tool**: clients that call a tool the build does not expose get a JSON-RPC
  `-32602 tool not found` error (logged as a `rmcp::service` warning). Check the deployed
  feature set (`GET /v1/health` → `entity_graph_serving`) before suspecting the server.
- **Topic visibility**: MCP `retrieve_by_tag` and `graph_lane` flag mapping are not identical to
  REST in every option (review tracking F23, partial) — prefer REST for the full option matrix
  until that is closed.
- **Telemetry switch** applies to MCP writes the same as REST: `AGENT_MEMORY_TELEMETRY=0` accepts
  `workspace/activity/*` writes without storing them.

`amem index <path> --base-url ...` sends updates in bounded batches (4 MiB / 100 files per POST;
DEF-050: a first index of a large repo exceeded the 64 MiB body limit in one POST); deletions
ride the first batch, the tree digest the last, and the printed report sums the per-pass counters.

REST mirror for the post-edit note: `GET /v1/code/<repo>/impact?file=<repo-relative path>&depth=&limit=`
returns `{repo, file, report}` where `report` is the `code_impact` shape over every code symbol
defined in that file (`null` when the file has no indexed symbols).

Telemetry rows (`workspace/activity/*`, the agent's own ledger) are excluded from the retrieval
ranking by default (DEF-053): `search_memory`, REST `search` and `retrieve_related` no longer let
fresh telemetry displace older knowledge. REST `GET /v1/memory/<topic>/search` accepts
`include_telemetry=1` to bring them back; exact-key reads and `retrieve_for_topic` /
`retrieve_by_tag` are unchanged.

`amem index <path> --base-url … --repo <name> [--purge] [--exclude <dir>]...` walks only the
repo's own source: `.gitignore` (and `.git/info/exclude`) is honoured, and each `--exclude` skips a
directory name or repo-relative prefix. Use `--purge` to drop every row of the repo before indexing.

**Offline store rebuild (spec-42):** `amem store rebuild --src <ABS store file> --dst <ABS new file>
[--batch-rows N] [--json]` copies every table of a stopped store into a fresh file in key order and
proves equality with the per-table digest gate (table set, row counts, sha256). It refuses a locked
source, an existing `--dst`, and any unknown table (named in the error). It never swaps files: stop the
service, take a backup, `mv` the old file to `agent-memory.redb.pre-rebuild-<ts>`, `mv` the new one into
place, start the service, then check `live_items`, `/v1/graph/stats`, code file counts and `amem job canary`.

**Keeping the code graph fresh (spec-45):** `amem job code-refresh [--path <repo dir>]... [--repo <name>]`
refreshes the code graph incrementally (hash the tree, parse/POST only changed files, propagate
deletions). With no `--path` it refreshes every repo listed in `code.repos` of `amem.json`
(`[{"name": "pi-improved", "path": "/podman/_projects/pi-improved"}, …]`). The host timer
`amem-code-refresh.timer` runs it every 2 minutes, and per-repo git hooks (`post-commit`, `post-merge`,
`post-checkout`, installed by `scripts/install-code-hooks.sh <repo>…`) call it right after each commit.

**Consistent backup export (spec-47):** `POST /v1/store/export {"dst":"<abs new file>"}` (bearer)
writes a point-in-time snapshot of the live store under one read transaction into `dst`, allowed only
inside `AMEM_EXPORT_DIR` (service env; 503 when unset). `amem job backup` uses it for every generation
(manifest `snapshot=service-export`, `live_items` = the snapshot's own items rows); a failed export
refuses the backup (exit 2) — there is no hot-file fallback.

**Health and maintenance (spec-50):** `/v1/health` carries a `maintenance` block
(`available`, `ok`, `issues[]`, per-job `checks[]` with `ok`/`stale`/`age_seconds`) read from the
job state logs in `AMEM_STATE_DIR` (default `$HOME/.local/state/amem`); `status` is `degraded` when
a scheduled job failed or is stale. Job units declare `OnFailure=amem-alert.service`, which appends
the failed-unit snapshot to `ALERTS.log` in the same state dir.

**Code store split (spec-51):** the code graph lives in `code.redb` beside `agent-memory.redb`
(one in-memory snapshot; `mentions` edges stay in the main store). `POST /v1/store/export` takes
`"store": "main"|"code"`; `amem job backup` exports both (`code.redb` in each generation,
`code_digest.*` manifest lines, verified by `--verify`).
