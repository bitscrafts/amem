# Configuration — `amem.json`, environment variables, precedence

One file configures `amem`: `amem.json`. Environment variables keep working and win over the file,
so a systemd unit, a shell or a one-off run can override any key without editing the file.

**Precedence for every setting:** CLI flag → environment variable → `amem.json` → built-in default.

## 1. Where the file is found

1. `--config <path>` on the command line (serve mode; global flag).
2. `AMEM_CONFIG` environment variable.
3. `$XDG_CONFIG_HOME/amem/amem.json`, else `~/.config/amem/amem.json` — applied only when it exists.

A missing default file is not an error (env flags only). A file that exists but is invalid is
refused: the process exits 2 with a `config	BLOCKED	<reason>` line before opening a store.

## 2. Schema

```json
{
  "bind": {"addr": "0.0.0.0", "port": 7420},
  "data_dir": "/absolute/path/to/store",
  "auth": {"bearer_token": "***", "insecure_no_auth": false},
  "allowed_hosts": ["localhost", "127.0.0.1", "::1"],
  "features": {"entity_graph": true, "concept_graph": true, "telemetry": true},
  "llm": {"api_key": "***"}
}
```

| `amem.json` key | environment variable | default | meaning |
|---|---|---|---|
| `bind.addr` | `AGENT_MEMORY_BIND_ADDR` | `0.0.0.0` | listener address (REST `/v1/*` and MCP `/mcp` share it) |
| `bind.port` | `AGENT_MEMORY_BIND_PORT` | `7420` | listener port |
| `data_dir` | `AGENT_MEMORY_DATA_DIR` | required, **absolute** | store directory (redb, fulltext, concept graph, caches) |
| `auth.bearer_token` | `AGENT_MEMORY_BEARER_TOKEN` | unset | bearer token for every route except `/v1/health` |
| `auth.insecure_no_auth` | `AGENT_MEMORY_INSECURE_NO_AUTH` | `false` | explicit opt-out of the non-loopback-without-token refusal (local dev only) |
| `allowed_hosts` | `AGENT_MEMORY_ALLOWED_HOSTS` (comma separated) | loopback only | extra hosts accepted in the MCP `Host` header (DNS-rebinding guard) |
| `features.entity_graph` | `AGENT_MEMORY_ENTITY_GRAPH` | `false` in code, unit sets `true` | entity/code graph surfaces (`entity-graph` feature must be compiled in; default build has it) |
| `features.concept_graph` | `AGENT_MEMORY_CONCEPT_GRAPH` | `true` | lexical concept graph (derived from items) |
| `features.telemetry` | `AGENT_MEMORY_TELEMETRY` | `true` | `false` accepts `workspace/activity/*` writes without storing them |
| `llm.api_key` | `AGENT_MEMORY_LLM_API_KEY` | unset | key for optional LLM features; overrides `llm-config.json`'s key (env still wins) |

The LLM endpoint and model stay in `<data_dir>/llm-config.json` (`base_url`, `model`, `api`,
`timeout_secs`, `max_retries`, `max_concurrent`, `num_predict`, `think`); `amem.json` carries only
the secret that an operator may want to keep in one place.

## 3. Validation rules

- Unknown keys, wrong types, non-object JSON → refused with the key named (`deny_unknown_fields`).
- `data_dir` must be absolute (a relative path is refused before any store is opened).
- `allowed_hosts` must not contain empty entries.
- `features.telemetry: false` only takes effect when `AGENT_MEMORY_TELEMETRY` is unset (env wins).
- `llm.api_key` applies only when `AGENT_MEMORY_LLM_API_KEY` is unset.

## 4. Secrets

Secrets may live inline in `amem.json` (`auth.bearer_token`, `llm.api_key`) or in the environment
— the operator's call on a single-operator host. `amem config show` always prints them as `***`
and never logs them. Keep the file mode `0600` if it holds secrets.

## 5. `amem config show` and `amem config check`

```bash
amem config check                      # exit 0 OK / 2 BLOCKED (names the bad key)
amem config show                       # tab-separated: key<TAB>value<TAB>source
amem config show --json                # {"config_file": ..., "settings": {key: {value, source}}}
```

`show` reports the **effective** value and its origin (`env`, `file`, `default`) for all ten keys
above; CLI flags are not visible to it (it is a subcommand). Both commands need no `--data-dir` and
never open the store.

## 6. systemd unit

The deployed unit may either keep the existing `Environment=` lines (today's
`deploy/systemd/amem.service`) or switch to the file:

```ini
ExecStart=%h/.local/bin/amem --config %h/.config/amem/amem.json
```

`deploy/amem.json.example` is a starting point. Migrate by copying the unit's `Environment=`
values into `amem.json`, running `amem config check`, then `systemctl --user daemon-reload` and
restart; keep `Environment=AGENT_MEMORY_DATA_DIR=...` only if you prefer it to win over the file.

## 7. Other agents

Serving several agents (any MCP HTTP client or REST caller, not only one host agent) is described
in [`AGENT-INTEGRATION.md`](AGENT-INTEGRATION.md).
