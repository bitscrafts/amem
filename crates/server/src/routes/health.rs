//! `GET /v1/health` — liveness plus store identity (spec-01 Phase 2, R13b).

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use crate::state::AppState;

/// Handler for `GET /v1/health`.
///
/// Reports **store identity and content, not just liveness** (spec-01
/// Phase 2, R13b/R13d): the resolved absolute data directory and the live
/// item count are read from the live store via
/// [`agent_memory_core::MemoryService::store_stats`] — never echoed back
/// from configuration (an echoed config would report the wrong store as
/// confidently as the right one) — together with the served route mounts.
///
/// Still **structurally unable to fail** when storage is unavailable (its
/// existing documented contract: see `PLAN.md`'s "REST API" section and
/// the auth note in [`crate::routes::build_router`] keeping `/v1/health`
/// out of the bearer-auth middleware): a store that cannot be queried is
/// reported **as data** (`store.available == false` plus a remedy), never
/// by failing the endpoint — this handler has no error path and returns a
/// 200 JSON object unconditionally.
///
/// A store reporting **0 live items** is flagged with `store.note` (R13c's
/// mismatch signal): an empty store while production memory was expected is
/// exactly how the two-store defect (spec-01 P3 — an MCP-local store
/// answering `[]` for every topic while REST held the real data)
/// presented, so a wrong configuration is *detected*, not merely described.
pub async fn health(State(state): State<AppState>) -> Json<Value> {
    let store = match state.memory.store_stats().await {
        Ok(stats) => {
            let empty = stats.live_items == 0;
            let mut store = json!({
                "available": true,
                "data_dir": stats.data_dir,
                "db_file": stats.db_file,
                "live_items": stats.live_items,
                "empty": empty,
            });
            // DEF-054: the redb file size (observable so growth is visible without du).
            let redb_bytes = state.memory.store_redb_bytes();
            store["redb_bytes"] = json!(redb_bytes);
            store["redb_bytes_per_item"] = json!(if stats.live_items > 0 {
                redb_bytes as f64 / stats.live_items as f64
            } else {
                0.0
            });
            // Register A25: a healed store (handle re-opened mid-process after
            // a storage error) is surfaced here so the degradation never
            // passes unnoticed — including when the heal silently succeeded.
            if stats.was_healed {
                store["was_healed"] = json!(true);
                store["heal_note"] = json!(
                    "the redb handle was re-opened after a storage I/O error; \
                     writes recovered. check disk space (df -h) and the amem journal \
                     for the original error."
                );
            }
            // Pointed note (same contract as `build.hint`): name the field to
            // check and the action, so a model reading this does not have to
            // infer what "0 items" implies.
            if empty {
                store["note"] = json!(
                    "0 live items. check `store.data_dir` against the directory you \
                     expect; if it differs, this process is serving a different \
                     store than intended (the two-store symptom). action: verify \
                     AGENT_MEMORY_DATA_DIR, then restart the amem service so it \
                     opens the intended store."
                );
            } else {
                store["note"] = json!(
                    "store is populated. compare `store.data_dir` across services to \
                     confirm they share one store."
                );
            }
            store
        }
        Err(error) => json!({
            "available": false,
            "error": error.to_string(),
            "remedy": "the live store could not be queried; verify \
                       AGENT_MEMORY_DATA_DIR and filesystem permissions, \
                       then restart the amem service",
        }),
    };

    // Served route mounts — must stay in sync with
    // [`crate::routes::build_router`] (REST /v1/*, MCP /mcp). axum exposes
    // no route inventory, so the merged-router tests assert that both
    // mounts are actually served by this router.
    //
    // `build` answers the second question an operator has, after "is it up?":
    // **"is this the build I think it is?"** A stale binary and a current one
    // used to be indistinguishable here — the same defect class as the two
    // stores that both reported healthy (R13). Values are embedded at compile
    // time by `build.rs`, and `identity` is the same single string
    // `amem --version` prints, so a script can compare one field.
    // CAPABILITY vs CONFIGURATION (2026-12-13). This endpoint used to report `entity_graph_enabled` — the value of
    // `AGENT_MEMORY_ENTITY_GRAPH` — with a comment that a "config flag with no effect is still worth showing". It is
    // not: for 40 days the unit asked for the graph, this endpoint echoed `true`, and the binary had been built without
    // the `entity-graph` feature, so `/v1/memory/:topic/graph-context` answered 404 and 4 667 hook firings carried
    // `graph_chars=0`. The value was an echo of an intention, not a measurement of a capability. Now the build reports
    // what the binary *has*, and a request it cannot honour is stated as a mismatch with the remedy.
    let graph_available = cfg!(feature = "entity-graph");
    let graph_enabled = state.entity_graph_enabled;
    let mut flags = json!({
        "entity_graph_enabled": graph_enabled,
        "entity_graph_available": graph_available,
        "entity_graph_serving": graph_enabled && graph_available,
        // Operator switch (2026-12-16): AGENT_MEMORY_TELEMETRY=0 stops storing telemetry rows.
        "telemetry_enabled": agent_memory_core::telemetry::telemetry_enabled(),
    });
    if graph_enabled && !graph_available {
        flags["entity_graph_mismatch"] = json!(
            "AGENT_MEMORY_ENTITY_GRAPH is true but this binary was built WITHOUT the `entity-graph` feature, so \
             /v1/memory/:topic/graph-context returns 404 and the graph lane contributes nothing. action: rebuild with \
             `cargo build -p agent-memory-server --features entity-graph` (and make it a default feature so no build \
             can drop it again), then restart the service."
        );
    }

    // WP-3 / NEED-003: extraction coverage in health so a dormant graph drain is visible without
    // reading /v1/graph/stats (knowledge items with entities / knowledge items; telemetry excluded
    // by DEF-004). Only measured when the graph is actually serving; cheap (in-memory snapshot +
    // one key listing).
    let graph_coverage = if graph_enabled && graph_available {
        match state.memory.graph_stats().await {
            Ok(s) => json!({
                "available": true,
                "knowledge_items": s.knowledge_items,
                "covered_knowledge_items": s.covered_knowledge_items,
                "ratio": s.knowledge_coverage,
                "telemetry_items": s.telemetry_items,
            }),
            Err(error) => json!({ "available": false, "error": error.to_string() }),
        }
    } else {
        json!({ "available": false, "reason": "entity graph not serving" })
    };

    // OPS-039 (B3): scheduled-job health right beside store health — a red job names itself here.
    let maintenance = crate::routes::health_maintenance::maintenance_report();
    let maintenance_json = json!(maintenance);
    let status = if maintenance.available && !maintenance.ok {
        "degraded"
    } else {
        "ok"
    };

    Json(json!({
        "status": status,
        "service": "amem",
        "maintenance": maintenance_json,
        "mounts": { "rest": "/v1/*", "mcp": "/mcp" },
        "build": crate::identity::identity_json(),
        "store": store,
        // spec-29 R1.2: "up" and "useful" are different questions. `building` means BM25 is answering and semantic
        // search is not ready yet — a caller that cannot tell the two apart will read a correct-but-degraded answer as
        // a complete one.
        "vector_index": { "phase": state.memory.index_phase().as_str() },
        "flags": flags,
        "graph_coverage": graph_coverage,
    }))
}
