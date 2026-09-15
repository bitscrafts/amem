# Handoff: agent-memory — LLM Wiki Enhancements (pending implementation)

Date: 2026-07-13
Status: PLAN READY — implementation pending, no code written yet.
Plan file: /Users/mvcorrea/.claude/plans/calm-questing-grove.md

## What This Is

Five additive enhancements to agent-memory derived from:
- Karpathy LLM Wiki pattern (gist.github.com/karpathy/442a6bf555914893e9891c11519de94f)
- OKF v0.1 spec (github.com/GoogleCloudPlatform/knowledge-catalog/blob/main/okf/SPEC.md)
- Understory implementation (github.com/thecodacus/understory)

All enhancements are backward-compatible. No existing schema changes.
No new Cargo features needed. Builds on the existing trait seam (MemoryService,
`agent-memory-core/src/memory.rs:68`, implemented by `AgentMemory` at :784).

## Critical Constraint (read before touching types.rs)

MemoryItem/Metadata are bincode-serialized (field-order-dependent, no field
names — see `store/redb_store.rs:163,208`). DO NOT add fields to these structs
directly — it breaks deserialization of existing items on lnx. Type
classification uses the TAG_INDEX multimap (`store/schema.rs:70`) via the
canonical prefix "type:{value}" (zero schema change, zero migration).

## Enhancement 1 — Type field (tag-based, zero schema change)

Add TYPE_TAG_PREFIX constant + type_tag() helper to types.rs.
Add insight_type: Option<String> to StoreInsightRequest (REST) and
StoreInsightInput (MCP). On store: inject type_tag(value) into tags (dedup).
Add type_filter: Option<String> to search (REST + MCP): post-filter
results whose tags contain type_tag(value).

DESIGN GAP (from plan review, address during implementation): post-filtering
after top-k truncation can return far fewer than k results — over-fetch
(e.g. k*4) from the fusion layer before applying the type filter.

Files: types.rs, routes/insights.rs, routes/search.rs, tools.rs (MCP)

## Enhancement 2 — Catalog endpoint (GET /v1/memory/{topic}/catalog)

New struct CatalogEntry { key, title (first non-empty line of content),
insight_type (extracted from type:* tag), tags (excluding type:* tags),
importance, timestamp }.

New MemoryService trait method: catalog(&self, topic) -> Result<Vec<CatalogEntry>>.
RedbStore impl: scan TOPIC_INDEX[topic] + GLOBAL_KEYS + SHARED_INDEX[topic],
fetch items, extract first line + type tag, sort by importance desc.
New route: catalog.rs (GET handler). Register in routes/mod.rs.
New MCP tool: catalog_memory(topic) -> JSON array.

Files: types.rs, memory.rs, store/redb_store.rs, routes/catalog.rs (NEW),
routes/mod.rs, tools.rs (MCP)

## Enhancement 3 — Upsert-or-enrich (POST /v1/memory/{topic}/upsert)

New enum UpsertOutcome { Created(String), Enriched(String) }.
New MemoryService trait method: upsert_insight(item) -> Result<UpsertOutcome>.
RedbStore impl: check ITEMS for key; if exists: merge content (append new
sentences not already present), union tags, update timestamp, keep higher
importance — atomic write; if absent: call existing store_insight path.
New route: upsert.rs (POST handler). Response: { key, outcome }.
New MCP tool: upsert_insight(...) -> { key, outcome }.

DESIGN GAP (from plan review): this matches exact keys only — it does NOT
catch semantic duplicates stored under different keys (the stated anti-drift
goal). Either scope the docs honestly to key-level enrichment, or add a
vector-similarity probe (threshold ~0.9) before Created; decide at
implementation time.

Files: types.rs, memory.rs, store/redb_store.rs, routes/upsert.rs (NEW),
routes/mod.rs, tools.rs (MCP)

## Enhancement 4 — Lint pass in consolidation (extends existing endpoint)

New types in types.rs: LintIssueKind { Orphan, HighImportanceStale, MissingType },
LintIssue { key, kind, description }.
Add lint_issues: Vec<LintIssue> to ConsolidationReport.
Add run_lint_pass() private fn in consolidate.rs: iterate ITEMS, check
3 rules (Orphan = no tags + no related_topics + Topic scope;
HighImportanceStale = importance > 0.8 + age > 90 days;
MissingType = no "type:*" tag). READ-ONLY — flags only, never auto-modifies.
Run as pass 0 before decay/merge. MCP consolidate_memory output includes
lint_issues automatically (report serializes to JSON).

Files: types.rs, consolidate.rs

## Enhancement 5 — Content format convention (documentation only)

New file: docs/agent-memory/content-format.md
Recommended insight structure:
  ## Finding\n<one sentence>\n\n## Evidence\n|metric|value|\n...\n\n## Related\n- key: ...
Type vocabulary: finding | benchmark | paper | pattern | decision | reference.
When to use each type, full example.
Note that insight_type in API auto-tags with "type:{value}".
Add link from docs/agent-memory/README.md.
Add doc comment on Metadata in types.rs pointing to this file.
NO CODE CHANGES — documentation and comment only.

Files: docs/agent-memory/content-format.md (NEW), docs/agent-memory/README.md,
agent-memory-core/src/types.rs (doc comment only)

## Implementation Order

1. types.rs — all new types (TYPE_TAG_PREFIX, CatalogEntry, LintIssue*, UpsertOutcome)
2. store/redb_store.rs — catalog() + upsert_insight()
3. consolidate.rs — run_lint_pass() + lint_issues in report
4. memory.rs — trait + delegation
5. routes/insights.rs + routes/search.rs — type field + type_filter
6. routes/catalog.rs + routes/upsert.rs — new handlers (NEW files)
7. routes/mod.rs — register routes
8. tools.rs (MCP) — catalog_memory + upsert_insight + extended inputs
9. docs/agent-memory/content-format.md (NEW) + README link + types.rs doc comment
10. Tests: cargo test --workspace (must pass before any commit)

## Verification Gates (run in crates/agent-memory/)

cargo check --workspace
cargo clippy --workspace -- -D warnings
cargo test --workspace

Smoke against lnx after deploy (full curl sequence in the plan file):
- POST /v1/memory/test-topic/insights with insight_type:"finding"
- GET /v1/memory/test-topic/catalog -> CatalogEntry array
- GET /v1/memory/test-topic/search?q=...&type=finding -> filtered results
- POST /v1/memory/test-topic/upsert -> {"key":"...","outcome":"enriched"}
- POST /v1/memory/consolidate -> lint_issues in response

## Context: Why These Enhancements (hermes)

hermes-lnx-optimization research (2026-07-13) established that:
- agent-memory MCP at lnx:7421/mcp is the hermes integration path (no Understory needed)
- nemotron-3-nano:30b hits a 2-step autonomy limit; pre-synthesized findings reduce tool calls
- catalog endpoint collapses orientation from N searches to 1 call (fits the 2-step limit)
- type field + structured content lets local LLMs parse results in one pass

Insights stored in agent-memory (verified present 2026-07-13):
- agent-memory/architecture/llm-wiki-enhancement-roadmap (importance 0.92)
- hermes-lnx-optimization/architecture/understory-mcp-memory-path (importance 0.85)
- karpathy/llm-wiki-pattern (global), okf/open-knowledge-format-spec-v01 (global),
  understory/okf-mcp-agent-memory-system

---

# Handoff: agent-memory → pi agent integration (pi-mcp-adapter)

Date: 2026-07-12
Workspace: `/Users/mvcorrea/Private/PROJECTS/20260601-on-research`
Blocker: LLM provider weekly quotas exhausted (ollama-cloud rate-limited, nvidia
worker limit `72/48`, openai rejected by user preference). Resume when quotas reset.

## Context Summary

Goal: give the pi agent (`/Users/mvcorrea/.local/bin/pi`, which is **pi_agent_rust**
0.1.15, a QuickJS-based Rust port — NOT the official Node pi) access to the
`agent-memory` MCP server at `http://lnx:7421/mcp` via the npm `pi-mcp-adapter`
package. Prior work (agent-memory optimization campaign) is committed as `9c3a1dd`
and documented in `docs/agent-memory/` — do not re-summarize it here.

Progress this session: adapter installed and made to load under pi_agent_rust after
three compat patches (see below). Last observed state: the `mcp` tool registers and
responds — `MCP: 0/0 servers, 0 tools` — meaning `~/.pi/agent/mcp.json` is not
being read by the adapter (config load debugging was in progress when quota died).

## Key Decisions

- User chose "Install npm adapter first" (npm pi-mcp-adapter now; Rust port of the
  adapter as a parallel research topic; skill+prompt port regardless).
- Testing must use providers from `~/.pi/agent/models.json` — user directed nvidia
  (`z-ai/glm-5.2` worked once; `deepseek-ai/deepseek-v4-flash` OK until worker limit;
  `moonshotai/kimi-k2.6` returns HTTP 404 function-not-found on nvidia).
- Root incompatibility discovered: pi-mcp-adapter targets official pi's Node runtime;
  pi_agent_rust runs extensions in QuickJS with Pattern-4 proxy stubs for unbundlable
  npm deps and a partial zod shim. Every failure so far stems from this.

## Compat Patches Applied (must survive/reapply after `pi install`)

1. **Stub named-export patching** — QuickJS validates ESM named imports statically;
   Pattern-4 stubs only export a fixed list. A Python one-liner scans
   `~/.pi/agent/cache/modules/*/*.js`, collects named imports targeting stubbed
   packages, appends `export const <name> = __stub;`. Already applied (idempotent;
   re-run after reinstall). Patched: `@modelcontextprotocol/sdk/client/auth.js`
   (+auth), `sdk/types.js` x2 (+5 each), `ext-apps/app-bridge` (+2).
2. **zod `.passthrough()` removal** — pi's zod shim lacks it. One line:
   `~/.npm-global/lib/node_modules/pi-mcp-adapter/ui-stream-types.ts:49`
   (`}).passthrough();` → `});`). REVERTED BY EVERY `pi install` — reapply.
3. **Functional typebox shim** — bundler stubbed `typebox`, so
   `registerTool({parameters: Type.Object(...)})` serialized to nothing
   (`missing field 'parameters'`). Replaced stub file
   `~/.pi/agent/cache/modules/fc/fc9a7adbc8ef7e5919e2f93571337856a3d040a531f69f6e25bf4da1fb0cd6ab.js`
   with a mini JSON-Schema factory (Object/Optional/String/Boolean/Number/Integer/
   Array/Unknown/Any/Unsafe). May be regenerated on reinstall — reapply if the file
   again contains "Auto-generated npm proxy stub".

Adapter version: 2.11.0 (2.7.0 has identical issues; do not bother downgrading).
Stale-lock recovery: if `pi install` fails with `provenance_mismatch`, reset
`~/.pi/agent/packages.lock.json` entries to `[]` (backup exists:
`packages.lock.json.bk-20260712`).

## Current Debugging Position (ephemeral)

- `~/.pi/agent/mcp.json` now contains `agent-memory` entry:
  `{"url": "http://lnx:7421/mcp", "lifecycle": "lazy", "idleTimeout": 10, "requestTimeoutMs": 30000}`
  plus pre-existing `sqlite-explorer` stdio entry.
- Endpoint verified reachable: raw JSON-RPC initialize against `lnx:7421/mcp`
  returns rmcp 2.2.0 (curl test passed).
- Adapter resolves config via `agent-dir.ts` → `~/.pi/agent/mcp.json` (or
  `PI_CODING_AGENT_DIR` env). Reads with `node:fs` `readFileSync`/`existsSync`
  (`config.ts:317,325,328`). `node:fs`/`node:os` are NOT in the stub list, but
  `0/0 servers` suggests `homedir()` or fs may misbehave in QuickJS, or
  `validateConfig` (config.ts) silently drops entries.
- Next probe (was killed by quota): run
  `pi -p --provider nvidia --model z-ai/glm-5.2 '<mcp list prompt>'` capturing FULL
  output and grep for `[MCP-UI]`/`[MCP-UI:ERROR]` logger lines (logger.ts writes to
  console). Also try `PI_CODING_AGENT_DIR=~/.pi/agent` explicitly, and a minimal
  QuickJS check of `homedir()`/`readFileSync` behavior.

## Next Steps

1. Wait for provider quota reset, then resume the `0/0 servers` config-load debug
   (see probe above). Gate for task #8: `mcp` tool lists agent-memory server and its
   5 tools (store_insight, search_memory, retrieve_by_tag, consolidate_memory,
   health_check).
2. Task #9 (independent of quotas for authoring, needs one pi run to verify): port
   `~/.claude/skills/memory/` → `~/.pi/agent/skills/memory/` with pi frontmatter
   (`name`, `description`, `disable-model-invocation`; drop version/author/tags/
   userInvocable), copy scripts verbatim; append ~15-line "## Memory Protocol"
   section to `~/.pi/agent/AGENTS.md` (REST curl to lnx:7420; SSOT, no duplication).
   This delivers agent-memory access even if the MCP adapter stays broken.
3. Task #10: scaffold `docs/pi-mcp-adapter-rust/` research topic (README, background,
   references, experiments, findings, pipelines/evolve.json). This session's compat
   findings are prime background material: QuickJS stub architecture, zod shim gaps,
   typebox serialization failure — strong motivation for a native Rust adapter.
4. **PRIORITY RESEARCH — port pi-mcp-adapter to Rust** (user-directed). This
   session proved JS adapters are fragile under pi_agent_rust's QuickJS runtime;
   a native Rust adapter is the robust path. Research scope:
   - **Architecture (designed this session, refine in topic docs)**: thin JS shim
     in QuickJS that only registers the `mcp()` proxy tool and forwards calls via
     `pi.http` to localhost, backed by a Rust daemon (`mcp-adapter-rs`) that owns
     server registry, transport pool (rmcp client crate: stdio + Streamable HTTP +
     SSE), lazy connect/idle disconnect lifecycle, and tool-metadata cache.
     Alternative to evaluate: skip the shim entirely and contribute a native MCP
     client into pi_agent_rust itself (upstream at
     `/Users/mvcorrea/Private/PROJECTS/_upstream/pi_agent_rust/`, see
     `docs/planning/EXTENSIONS.md` for the extension tier model).
   - **Behavior contract**: replicate pi-mcp-adapter's proxy-tool pattern — single
     `mcp` tool (~200 tokens) with search/describe/call actions instead of loading
     all MCP tool schemas; config compatibility with `~/.pi/agent/mcp.json` and the
     adapter's config hierarchy (`~/.config/mcp/mcp.json`, `.mcp.json`, `.pi/mcp.json`).
   - **Reference implementation**: npm source at
     `~/.npm-global/lib/node_modules/pi-mcp-adapter/` (config.ts resolution order,
     index.ts tool registration, lifecycle.ts, transports).
   - **Reuse**: rmcp 2.2.0 client patterns already proven in
     `crates/agent-memory` (MCP server side); the adapter daemon is also reusable
     by orki as its MCP client module.
   - Deliverable: `docs/pi-mcp-adapter-rust/` topic (task #10) then a
     `crates/` implementation per the Rust-first policy.
5. Uncommitted in workspace: `.gitignore` change adding `*.gguf` (proposed message:
   `chore: gitignore model weight files (*.gguf)`).
6. QuickJS-compat findings already stored in agent-memory as
   `orki-orchestration/finding/pi-agent-rust-quickjs-extension-compat` (global).

## Suggested Skills

- `memory` — store findings; search before resuming (`http://lnx:7420` REST).
- `handoff` — regenerate at end of next session.

## Important Files

| Path | Role |
|---|---|
| `~/.pi/agent/mcp.json` | agent-memory server entry (edited this session) |
| `~/.pi/agent/models.json` | provider/model list (nvidia, ollama-cloud, openrouter, huggingface) |
| `~/.pi/agent/packages.lock.json` | package lock (was reset; backup `.bk-20260712`) |
| `~/.pi/agent/cache/modules/` | QuickJS bundle cache; contains patched stubs |
| `~/.npm-global/lib/node_modules/pi-mcp-adapter/` | adapter source (TS, loaded directly); `ui-stream-types.ts:49` patch site |
| `~/.pi/agent/skills/`, `~/.pi/agent/AGENTS.md` | targets for task #9 (untouched so far) |
| `docs/agent-memory/README.md` | agent-memory SSOT hub |
| `/tmp/pi-mcp-test.out` | (may exist) last aborted probe output |

Guardrails: never write `~/.pi/agent/auth.json`, `models.json`, `settings.json`
(pi install may touch settings itself); no bearer tokens in skills; AGENTS.md
addition under ~20 lines.

## Environment Notes

- `pi` = pi_agent_rust 0.1.15 at `/Users/mvcorrea/.local/bin/pi` (QuickJS extensions).
- agent-memory REST `http://lnx:7420` (health at `/v1/health`, NOT `/health`);
  MCP `http://lnx:7421/mcp` (rmcp 2.2.0, stateless Streamable HTTP, no auth).
- Provider status at handoff: ollama-cloud rate-limited; nvidia worker limit hit
  once then one success on `z-ai/glm-5.2`; weekly quota reportedly exhausted.
- Task list state: #8 in_progress, #9 pending, #10 pending.
- Do not run cargo builds on this Mac (20-40+ min); delegation protocol: haiku
  agents for routine edits.
