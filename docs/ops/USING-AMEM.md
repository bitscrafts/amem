# Using amem — install and operation

**Audience**: whoever installs, runs, or calls `amem`.
**Companion**: `single-process-deploy-caveats.md` (K1–K12) is the *why*; this
file is the *how*. `SINGLE-PROCESS-TOPOLOGY.md` has the before/after picture.

---

## 1. What you are installing

One process that serves two surfaces over **one** store:

```
:7420   /v1/*   REST      (curl, hooks, scripts)
        /mcp    MCP       (rmcp 2.2.0, stateless Streamable HTTP)
        store: AGENT_MEMORY_DATA_DIR   (one redb + tantivy index + concept graph)
```

There is **no second port**. Older material that says `:7421/mcp` is stale —
the MCP surface moved to `:7420/mcp`.

## 2. Install

```bash
# on the host, with the built binary already copied there
./deploy/install.sh --binary /path/to/amem
```

The script: stops the retired two-service pair, moves their unit files aside
(never deletes), installs the binary to `~/.local/bin/amem`, installs the unit
to `~/.local/share/systemd/user/amem.service`, enables it, starts it, then
prints the health body.

Flags: `--no-start` (install only), `--rollback` (restore the retired pair),
`--help`.

**Preflight the script checks for you:** `Linger=yes` (without it the service
will not start at boot until you log in) and whether `:7420` is already bound.

### Manual install (if you are not using the script)

```bash
install -m 0755 amem ~/.local/bin/amem
install -m 0644 deploy/systemd/amem.service ~/.local/share/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now amem.service
```

### Why the unit lives in `~/.local/share/systemd/user`

Not the conventional `~/.config/systemd/user`. That path sits **below** the
quadlet generator in systemd's search order, so a unit here cannot silently
shadow a container unit — the cutover stays explicit. See caveat C12.

## 3. Configuration

Every option has an `AGENT_MEMORY_*` environment variable; the unit sets these:

| Variable | Meaning | Deployed value |
|---|---|---|
| `AGENT_MEMORY_BIND_ADDR` | listen address | `0.0.0.0` |
| `AGENT_MEMORY_BIND_PORT` | listen port | `7420` |
| `AGENT_MEMORY_DATA_DIR` | **the store** | `~/.local/share/amem/data/rest` |
| `FASTEMBED_CACHE_DIR` | ONNX model cache | `~/.local/share/amem/data/models` |
| `AGENT_MEMORY_BEARER_TOKEN` | optional auth | unset (no auth on `:7420`) |

```bash
amem --help          # full list, with defaults
amem --version       # which build is installed
```

### 3b. The consolidation LLM (`<data-dir>/llm-config.json`)

Layer 3 conflict validation is optional and driven by a file in the **data
directory**. Absent ⇒ no LLM, and consolidation still runs (Layers 1–2 are
LLM-free).

```json
{
  "base_url": "https://ollama.com",
  "model": "nemotron-3-nano:30b-cloud",
  "api": "ollama",
  "num_predict": 256,
  "think": false
}
```

Two dialects are supported, selected by `api` (default `"ollama"`, so every
pre-existing file is read unchanged):

| `api` | Endpoint | JSON output | Token cap |
|---|---|---|---|
| `"ollama"` | `POST /api/generate` | top-level `"format":"json"` | `options.num_predict` |
| `"openai"` | `POST /v1/chat/completions` | `response_format:{"type":"json_object"}` | `max_tokens` |

**Why `api` exists.** llama.cpp's server implements only the OpenAI surface —
it answers `/api/generate` with **404** — so a local llama.cpp model could not
be used for consolidation at all while `/api/generate` was the only endpoint
called. Setting `"api": "openai"` points amem at a local `llama-server`
(e.g. the `llamacpp-laguna` container on `:8082`, model `laguna-xs-2.1`), and
consolidation then costs no quota.

Three hard-won details, all measured:

* **`think` must be top-level, and only in the `ollama` dialect.** Nested
  inside `options` it is *silently ignored* — the server neither rejects nor
  honours it — so a thinking model burns its whole `num_predict` budget on
  reasoning and returns JSON truncated mid-object (measured: `eval=220`,
  `thinking=969` chars, vs `eval=2`, `thinking=0` at top level). The `openai`
  dialect has no such field and none is sent — `llama-server` rejects unknown
  keys.
* **`base_url` has no path.** Use `http://localhost:8082`, not
  `http://localhost:8082/v1` — amem appends the endpoint itself.
* **A mis-typed `api` value is a parse error**, never a silent fallback: it
  will not quietly select the wrong dialect.

Secrets: keep `api_key` **out** of this file and inject
`AGENT_MEMORY_LLM_API_KEY` instead (env wins; see §9).

## 4. `--data-dir` is REQUIRED and must be ABSOLUTE

There is **no default**. Omitting it is refused:

```
$ amem
error: the following required arguments were not provided:
  --data-dir <DATA_DIR>
```

This is deliberate, and it replaced a real defect. `--data-dir` used to default
to the **relative** `./data`, so running the binary by hand from a home
directory created and served an **empty store** there while reporting
`{"status":"ok"}`. Observed live on 2026-09-20: a bare `amem` from `~` made
`~/data` (0 items, 1.6 MB) and announced "ok" — the two-store failure mode,
reproduced by one keystroke. A startup **warning** was tried first and was not
enough: the junk store still got created and the service still looked healthy.

A **relative** path is now refused too, before any store is opened — so a
rejected run leaves nothing behind:

```
$ amem --data-dir ./data
Error: AGENT_MEMORY_DATA_DIR / --data-dir must be an ABSOLUTE path, got "./data".
A relative path resolves against the current directory, so it silently creates
and serves an EMPTY store — and reports healthy while doing it. ...
```

Every legitimate caller already passes it: the systemd unit sets
`AGENT_MEMORY_DATA_DIR`, `deploy/cron/amem-consolidate-cron.sh` and
`deploy/install.sh` export it.

**Rule: pass an absolute `--data-dir` (or set `AGENT_MEMORY_DATA_DIR`) whenever
you run this by hand.**

## 5. Verify — assert identity, never just "it replied"

Liveness alone was insufficient: a service on a *wrong, empty* store answers
`{"status":"ok"}` exactly like a correct one. So:

```bash
curl -s http://127.0.0.1:7420/v1/health | python3 -m json.tool
```

```json
{
  "status": "ok",
  "service": "amem",
  "mounts": { "rest": "/v1/*", "mcp": "/mcp" },
  "store": {
    "available": true,
    "data_dir": "/home/mvcorrea/.local/share/amem/data/rest",
    "db_file": ".../agent-memory.redb",
    "empty": false,
    "live_items": 934
  }
}
```

**Compare `store.data_dir` against what you expected.** If it differs, you are
on the wrong store and nothing else in the output will tell you.

If the store cannot be queried, `store.available` is `false` with an `error` and
a `remedy` — reported **as data**, because `/v1/health` is contractually unable
to fail due to storage.

### `live_items` is not the catalog count

`store.live_items` is the store's live row count. A **topic catalog** is
*topic-visible* (topic-scoped + global + shared), so global entries appear under
every topic: summing the topic catalogs gives a larger number than `live_items`
(measured: 2771 vs 934). Both are correct — different measures. See caveat K1b.

## 6. Calling it

### REST

```bash
BASE=http://10.10.10.217:7420

# store (topic in the path; scope is an OBJECT, not a bare string)
curl -s -X POST "$BASE/v1/memory/workspace/insights" \
  -H 'Content-Type: application/json' \
  -d '{"key":"topic/kind/slug","content":"...","tags":["a"],
       "related_topics":[],"scope":{"type":"global"},"importance":0.6}'

# search (query errors are HTTP 500; a real outage is no response at all)
curl -s "$BASE/v1/memory/workspace/search" --get \
  --data-urlencode 'q=some words' --data-urlencode 'k=5'

# catalog (compact orientation: key, title, type, tags, importance)
curl -s "$BASE/v1/memory/workspace/catalog"

# read / delete one item (key may contain slashes)
curl -s "$BASE/v1/memory/workspace/items/topic/kind/slug"
curl -s -X DELETE "$BASE/v1/memory/workspace/items/topic/kind/slug"

# by tag
curl -s "$BASE/v1/memory/workspace/tag/deploy"

# consolidation (the only trigger — no scheduler)
curl -s -X POST "$BASE/v1/memory/consolidate" -H 'Content-Type: application/json' \
  -d '{"rescore_importance":true}'
```

**Pitfalls**: `scope` takes an object, e.g. `{"type":"global"}` — a bare string
is rejected. HTTP **500** means the query was rejected (punctuation is FTS
syntax), while **no response at all** is a real outage; do not conflate them.

### MCP

Same host, path `/mcp`. Seven tools: `store_insight`, `search_memory`,
`retrieve_by_tag`, `catalog_memory`, `upsert_insight`, `consolidate_memory`,
`health_check`.

```bash
curl -s -X POST "$BASE/mcp" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call",
       "params":{"name":"catalog_memory","arguments":{"topic":"workspace"}}}'
```

`consolidate_memory` now accepts the **same option set as REST** — including
`rescore_importance` — and both surfaces convert through one shared mapping, so
they cannot drift apart.

## 7. Operate

```bash
systemctl --user status  amem.service
systemctl --user restart amem.service
journalctl --user -u amem --since "-10 min"      # logs go to the JOURNAL, not a file
```

Expect one startup line, and it must appear **with no logger env set** (that was
a real defect — the line existed but was filtered out):

```
INFO agent_memory_server::logging: amem listening (one listener: REST /v1/* + MCP /mcp
     over one store) at <store> (N live items) addr=0.0.0.0:7420 ...
```

The default filter is **scoped to our crates** so that line is not buried: a
default run emits 1 line, 0 from dependencies. Set `RUST_LOG=info` for the
full firehose (dependency internals included).

### Boot-start

Requires `Linger=yes` **and** `enable`. Verify by test, not inspection:

```bash
systemctl --user stop amem.service
systemctl --user start default.target    # exactly what a lingering manager does at boot
systemctl --user is-active amem.service  # expect: active
```

## 8. Uninstall / rollback

```bash
./deploy/install.sh --rollback     # restores the retired two-service pair
```

Nothing was deleted, so rollback is a move-back. The retired units are at
`~/.local/share/systemd/user.retired/`; the retired store
(`~/.local/share/amem/data/mcp/`) and the frozen pre-move replica
(`~/podman/.../agent-memory/data`) are deliberately left on disk. Removing those
is a knowledge-preservation-gated decision, not an uninstall step.

## 9. Caveats that are easy to miss

- **One-writer store.** redb takes an exclusive lock: a second process on the
  same directory fails to open it. Correct, loud, not a bug to retry.
- **`agent-memory-server` / `agent-memory-mcp` binaries still exist** in
  `~/.local/bin` for rollback. Running `agent-memory-server` by mistake starts
  the *old* two-store-era binary; it fails to bind `:7420` (loudly) because
  `amem` holds it.
- **No auth on `:7420`** (no bearer token configured). Treat the port as trusted
  network only.
- **The consolidation pass is manual**: the only trigger is the REST/MCP call.
  The nightly cron on lnx POSTs `-d "{}"`, so `rescore_importance` stays `false`
  — the re-scoring pass is deployed but **dormant** until the cron opts in.
- **Log growth**: the cron appends a ~47 MB log per run into the data directory.
