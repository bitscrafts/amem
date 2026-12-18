# amem — spec-36: 36-telemetry-does-not-bury-knowledge-in-retrieval
#: depends=- status=ready block=-

- **Project**: `/projects/amem`
- **Title**: telemetry must not bury knowledge in retrieval (DEF-053)
- **Authored**: 2026-12-18, from the first unattended-night verification (cron db84b8ecc1f4) and the
  Opus context-quality review (`docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`).

## Verified premises (2026-12-18)

- `no-loss-gate` on the real store (43 940 items): global `unreachable_rate=0.068298` (3001 unreachable)
  but the knowledge-only rate (new criterion, OPS-027) is **`0.712339` = 2875 of 4036 knowledge items
  unreachable by their own rarest terms** (`no-loss-gate-summary.log` 2026-12-18T05:49:30Z).
- Cause: `AgentMemory::retrieve_semantic` (`crates/core/src/memory_parts/part04.rs:18-135`) ranks the whole
  live store; the 38 703 `workspace/activity/*` telemetry rows are the freshest (written on every tool
  call) and the decay factor is 10x spread (Opus D3). Knowledge items are old, so they fall out of the
  top-k. The Hermes hook filters telemetry client-side (`agent-memory-pre.sh`), every other caller (REST
  `search`, MCP `search_memory`, the no-loss probe) does not.
- Opus context-quality review 2026-12-17 §2.2 D2/D3 and §7.2/§7.3: exclude telemetry at the source and
  keep the knowledge-only criterion (no loosening).

## Requirements

- **R1** `AgentMemory::retrieve_semantic` excludes keys where `is_telemetry_key(key)` from results by
  default (and `retrieve_related`, which fuses through the same pool). Telemetry stays in the store,
  count in `/v1/health`, and remains reachable by exact key (`get_item`) and by `retrieve_for_topic` /
  `retrieve_by_tag` (no behaviour change there).
- **R2** Opt-in escape hatch: `retrieve_semantic_with(topic, query, k, include_telemetry: bool)` and the
  existing `retrieve_semantic` delegates with `false`. REST `GET /v1/memory/:topic/search` accepts
  `include_telemetry=1` (default false) and `POST /mcp` `search_memory` keeps default (false) — no new MCP
  tool arg required by this spec. Type filter (`search_with_type`) uses the same default.
- **R3** The no-loss gate population rule is unchanged (whole corpus + knowledge-only, both <= threshold);
  after this change the knowledge-only rate is measured on a retrieval that no longer competes with
  telemetry. No threshold or denominator change is allowed.
- **R4** `/v1/health` `store.live_items` and `graph_coverage` untouched. Hook's client-side telemetry
  filter stays (defence in depth) and its `tel_slots` log keeps meaning "telemetry rows the hook dropped".

## TDD Contract

| test (must fail before the change) | input | expected |
|---|---|---|
| `telemetry_items_do_not_displace_knowledge_in_search` (`crates/core/tests/integration_retrieval_telemetry_exclusion.rs`) | 1 knowledge item (key `amem/x`, old timestamp) + 20 fresh `workspace/activity/ledger/...` items sharing its terms; `retrieve_semantic(None, terms, 3)` | the knowledge key is in the 3 results; control: `retrieve_semantic_with(..., true)` returns telemetry rows too |
| `search_with_type_applies_the_same_telemetry_default` | same store + `type` filter none/some | telemetry absent by default; present with `include_telemetry=true` through `search_with_type_with` |
| `retrieve_for_topic_and_by_tag_still_see_telemetry` (control, must hold before and after) | same store | `retrieve_for_topic` / `retrieve_by_tag` unchanged |
| `search_route_accepts_include_telemetry_flag` (`crates/server/src/routes/...` unit or existing route test harness) | GET search with and without `include_telemetry=1` | default excludes; flag includes |

## Exit criteria

- [ ] `cargo test -p agent-memory-core --test integration_retrieval_telemetry_exclusion 2>&1 | grep -q 'test result: ok. 3 passed'`
- [ ] `cargo test -p agent-memory-core --lib` (no regression; gate)
- [ ] `grep -n 'include_telemetry' crates/server/src/routes/search.rs | grep -q 'include_telemetry'`
- [ ] `cargo xtask gate` rc 0 on the exact committed tree

## Guardrails

- Do NOT lower `AMEM_GATE_THRESHOLD` or change the knowledge denominator to make the gate pass.
- Do NOT delete or archive telemetry rows to pass; exclusion is at query time only.
- Do NOT change `retrieve_for_topic` / `retrieve_by_tag` / `get_item` visibility.
- Files <=450 lines: filter lives in the resolution loop where the topic visibility filter already runs
  (`part04.rs`); if `part04.rs` would pass 450, move the filter helper into a `part04_parts` include.

## Files to Modify

- `crates/core/src/memory_parts/part04.rs` (default exclusion + `retrieve_semantic_with`)
- `crates/core/src/memory_parts/part01.rs` / `part09.rs` (trait signature/default impl as needed)
- `crates/core/src/memory_parts/part07.rs` (`search_with_type` delegation)
- `crates/server/src/routes/search.rs` (`include_telemetry` query flag, default false)
- `crates/core/tests/integration_retrieval_telemetry_exclusion.rs` (new)
- `docs/ops/HOOKS.md` / `docs/ops/MCP.md` / `README.md` (behaviour note)
