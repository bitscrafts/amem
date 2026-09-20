# Single-process topology (spec-01 Phase 2)

**Date**: 2026-09-20 · **Spec**: `specs/01-idle-time-condensation-v1.md`, Phase 2
("one service, one store, one binary (`amem`)")

## What changed

amem is now **one process, one port, one store, one binary**:

```
BEFORE (two processes, two stores)        AFTER (one process, one store)
:7420 agent-memory-server                 :7420 amem
  └── Arc<dyn MemoryService>                └── Arc<dyn MemoryService>  (exactly one)
        └── data/rest/                            ├── /v1/*   REST routes
:7421 agent-memory-mcp                            └── /mcp    MCP tool surface
  └── own empty store (data/mcp)                  └── data/rest/
```

- The MCP tool surface is mounted by `agent-memory-server`'s router
  (`routes::build_router` merges `agent_memory_mcp::build_router`) over the
  **same** `Arc<dyn MemoryService>` the REST handlers use. There is no
  configuration that can point the MCP surface at a different store — the
  mode fork (the `AGENT_MEMORY_REST_URL` proxy/local branch of the old
  standalone binary) was deleted with `agent-memory-mcp/src/main.rs`.
- The workspace builds exactly one binary, named **`amem`**
  (`agent-memory-server/Cargo.toml [[bin]]`). `agent-memory-mcp` is
  library-only: its `[[bin]]` and `src/main.rs` were removed (G9 — a leftover
  binary is how a consumer silently returns to the local-mode fork).
- The MCP `consolidate_memory` tool now accepts the full `ConsolidateOptions`
  option set (R11), and both surfaces convert through one shared mapping
  (`ConsolidateMemoryInput::into_core_options`, R12).

## The retired store (`data/mcp`) — left in place, untouched

The second store `~/.local/share/amem/data/mcp/` was observed (2026-09-20,
spec P3) to hold **zero unique knowledge**: its catalog returned `[]` for
every topic, and its `agent-memory.redb` measured 1,589,248 bytes against the
REST store's 8,957,952. Per G8/N5, **it was NOT deleted, moved, or
truncated** — no process writes to it any more, and removing it is a
separate, deliberate step that must go through the knowledge-preservation
gate (`KNOWLEDGE-PRESERVATION.md`), not a code change.

## Deployment (host, orchestrator-owned)

```bash
# build the single binary
cargo build --release -p agent-memory-server     # produces target/release/amem

# install + one unit (see deploy/systemd/README.md for the full sequence)
scp deploy/systemd/amem.service mvcorrea@10.10.10.217:/tmp/
ssh mvcorrea@10.10.10.217 '
  systemctl --user stop agent-memory-rest.service agent-memory-mcp.service 2>/dev/null;
  systemctl --user disable agent-memory-rest.service agent-memory-mcp.service 2>/dev/null;
  rm -f ~/.local/share/systemd/user/agent-memory-rest.service
        ~/.local/share/systemd/user/agent-memory-mcp.service;
  systemctl --user daemon-reload;
  cp /tmp/amem.service ~/.local/share/systemd/user/;
  systemctl --user daemon-reload && systemctl --user enable --now amem.service'
```

## Verification

```bash
# both surfaces on the one port
curl -sf http://10.10.10.217:7420/v1/health
curl -s -X POST http://10.10.10.217:7420/mcp -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"probe","version":"0"}}}'
# exactly one listener; nothing on 7421
ssh mvcorrea@10.10.10.217 'ss -ltnp | grep -E "7420|7421"'
# expect: only 7420
```

## Rollback

Rolling back means rebuilding the removed second binary and restoring the old
unit from git history — deliberately hard (`deploy/systemd/README.md` §
Rollback). The single-store merge is a correctness fix (P1–P4): the
two-process topology silently lost every MCP write.