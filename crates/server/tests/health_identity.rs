//! Health-identity tests for `GET /v1/health` (spec-01 Phase 2, R13b–R13d).
//!
//! The health body must announce WHICH STORE the service is serving —
//! resolved absolute data dir + live item count (derived from the live
//! store, never echoed config) + the served route mounts — and must be
//! able to tell one store from two (the pre-R13 defect: `{"status":"ok"}`
//! was byte-identical for a correct one-store deployment and the two-store
//! misconfiguration).

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use agent_memory_core::{
    AgentMemory, MemoryService,
    config::{MemoryConfig, VectorBackendKind},
    embedder::MockEmbedder,
};
use agent_memory_server::routes::build_router;
use agent_memory_server::state::AppState;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

/// `_tmp/` subdirectory under the workspace root (test artefacts under
/// `_tmp/`, never system `/tmp` — G5; `_tmp/` is gitignored).
fn workspace_tmp(subdir: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..") // crates/
        .join("..") // workspace root
        .join("_tmp")
        .join(subdir)
}

/// Build an `AppState` backed by a real `AgentMemory` (`MockEmbedder`,
/// HNSW) at `data_dir`; the directory is cleaned and recreated first so
/// tests are hermetic.
async fn make_state_at(data_dir: PathBuf) -> AppState {
    if data_dir.exists() {
        let _ = std::fs::remove_dir_all(&data_dir);
    }
    std::fs::create_dir_all(&data_dir).expect("failed to create _tmp data dir");
    let config = MemoryConfig {
        data_dir,
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new failed"),
    );
    AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: false,
    }
}

/// Store one insight through the REST route (the real surface).
async fn store_via_rest(router: &axum::Router, topic: &str, key: &str, content: &str) {
    let body = serde_json::json!({
        "key": key,
        "content": content,
        "scope": {"type": "topic", "topic": topic},
        "tags": [],
        "importance": 0.5
    });
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/memory/{topic}/insights"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        status.is_success(),
        "POST insight failed: {status}, body: {}",
        String::from_utf8_lossy(&bytes)
    );
}

/// GET /v1/health, parsed as JSON (the endpoint must always answer 200
/// JSON — its structural contract).
async fn get_health(router: &axum::Router) -> (axum::http::StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "health must stay a 200 JSON object, body: {}",
        String::from_utf8_lossy(&bytes)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("health body is not JSON ({e})"));
    (status, json)
}

/// A capability is reported as what the binary HAS, not as what the configuration asked for.
///
/// Measured cost of the defect this replaces: for 40 days `AGENT_MEMORY_ENTITY_GRAPH=true` was echoed by this endpoint
/// while the binary had been built without the `entity-graph` feature — `/v1/memory/:topic/graph-context` answered 404
/// and 4 667 hook firings carried `graph_chars=0`. So the body must always carry both halves (`enabled` and
/// `available`), `serving` must be their conjunction, and a request the build cannot honour must name the mismatch and
/// the remedy. The near-miss that must still pass: a build WITH the feature reports `available: true` and no mismatch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_reports_capability_not_configuration() {
    let dir = workspace_tmp("r13-capability");
    let state = make_state_at(dir).await;
    let router = build_router(state);

    let (status, body) = get_health(&router).await;
    assert_eq!(status, StatusCode::OK);

    let flags = body
        .get("flags")
        .expect("health must carry a `flags` object");
    let available = flags
        .get("entity_graph_available")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_else(|| panic!("flags.entity_graph_available must be a bool; got: {body}"));
    let enabled = flags
        .get("entity_graph_enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_else(|| panic!("flags.entity_graph_enabled must be a bool; got: {body}"));
    let serving = flags
        .get("entity_graph_serving")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_else(|| panic!("flags.entity_graph_serving must be a bool; got: {body}"));

    // The capability half is a compile-time fact, so the test asserts the exact value for THIS build: a binary built
    // with the feature must never report `available: false`, and one built without it must never claim `true`.
    assert_eq!(
        available,
        cfg!(feature = "entity-graph"),
        "flags.entity_graph_available must equal what this build actually compiled in; got: {body}"
    );
    assert_eq!(
        serving,
        enabled && available,
        "serving must be the conjunction of enabled and available, never an echo of `enabled` alone; got: {body}"
    );

    // The mismatch is stated only when it is real, and it carries an action — a flag without an effect is a trap, not
    // information.
    match (enabled, available) {
        (true, false) => {
            let m = flags
                .get("entity_graph_mismatch")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| {
                    panic!("a configured-but-absent graph must be named; got: {body}")
                });
            assert!(
                m.contains("--features entity-graph"),
                "the mismatch must name the exact remedy; got: {m}"
            );
        }
        _ => assert!(
            flags.get("entity_graph_mismatch").is_none(),
            "no mismatch may be reported when the configuration is satisfiable; got: {body}"
        ),
    }
}

/// R13b: the health body carries store identity and content — the resolved
/// data dir and a live item count — not just `status`.
///
/// R13d (derived, not restated): the count comes from the live store. Two
/// items are stored through the live store and the body reports exactly 2
/// (no config field carries this number); then one item is archived
/// through the live store and the count FOLLOWS — an echoed value could
/// not track live content.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_reports_store_identity() {
    let dir = workspace_tmp("r13-identity");
    let state = make_state_at(dir.clone()).await;
    let router = build_router(state);

    for i in 0..2 {
        store_via_rest(
            &router,
            "r13-identity",
            &format!("r13-key-{i}"),
            &format!("r13 item {i}: health must report the store it serves"),
        )
        .await;
    }

    let (status, body) = get_health(&router).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok", "liveness field stays: {body}");
    assert_eq!(body["service"], "amem");
    assert_eq!(
        body["store"]["available"], true,
        "store reported as data: {body}"
    );

    // R13d: DERIVED item count — exactly what was written through the live
    // store, a number no config field carries.
    assert_eq!(
        body["store"]["live_items"], 2,
        "item count must be derived from the live store: {body}"
    );

    // R13d: DERIVED, canonicalised data dir — not the config string echoed.
    let reported = body["store"]["data_dir"]
        .as_str()
        .expect("data_dir present");
    assert!(
        Path::new(reported).is_absolute(),
        "data_dir must be absolute and canonical, got: {reported}"
    );
    let expected = std::fs::canonicalize(&dir).expect("test dir canonicalises");
    assert_eq!(
        Path::new(reported),
        expected.as_path(),
        "data_dir must be the live store's resolved directory: {reported}"
    );
    assert!(
        body["store"]["db_file"]
            .as_str()
            .is_some_and(|p| p.ends_with("agent-memory.redb")),
        "db_file must point at the live redb file: {body}"
    );

    // Served route mounts (R13b).
    assert_eq!(body["mounts"]["rest"], "/v1/*");
    assert_eq!(body["mounts"]["mcp"], "/mcp");

    // R13d mutation proof: archive one item through the live store and the
    // count follows live content.
    let del = Request::builder()
        .method("DELETE")
        .uri("/v1/memory/r13-identity/items/r13-key-0")
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(del).await.unwrap();
    assert!(
        resp.status().is_success(),
        "DELETE (archive) through the live store failed"
    );
    let (_, body) = get_health(&router).await;
    assert_eq!(
        body["store"]["live_items"], 1,
        "count must follow live store content (derived, not echoed): {body}"
    );
}

/// R13c: two services on two different stores must produce DIFFERENT
/// health bodies in store identity — the pre-R13 defect was two processes
/// on two stores both answering `{"status":"ok"}`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_distinguishes_one_store_from_two() {
    let dir_a = workspace_tmp("r13-two-stores-a");
    let dir_b = workspace_tmp("r13-two-stores-b");
    let router_a = build_router(make_state_at(dir_a).await);
    let router_b = build_router(make_state_at(dir_b).await);

    // Different content volume: store A holds 1 item, store B holds 3.
    store_via_rest(&router_a, "r13-two-stores", "a-key", "store A's only item").await;
    for i in 0..3 {
        store_via_rest(
            &router_b,
            "r13-two-stores",
            &format!("b-key-{i}"),
            &format!("store B item {i}"),
        )
        .await;
    }

    let (_, body_a) = get_health(&router_a).await;
    let (_, body_b) = get_health(&router_b).await;

    let dir_a = body_a["store"]["data_dir"].as_str().expect("data_dir A");
    let dir_b = body_b["store"]["data_dir"].as_str().expect("data_dir B");
    assert_ne!(dir_a, dir_b, "the two bodies must differ in store identity");
    assert_ne!(
        body_a["store"]["live_items"], body_b["store"]["live_items"],
        "the two bodies must differ in live item count (1 vs 3): {body_a} vs {body_b}"
    );
    assert_ne!(
        body_a["store"]["db_file"], body_b["store"]["db_file"],
        "the two bodies must differ in the live redb file"
    );
    // And the counts are exactly the live-store-derived values.
    assert_eq!(body_a["store"]["live_items"], 1);
    assert_eq!(body_b["store"]["live_items"], 3);
}

/// R13a/R13d: the data dir is RESOLVED, not echoed as typed — a relative
/// `AGENT_MEMORY_DATA_DIR` must be reported as an absolute, canonical
/// path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_reports_data_dir_that_is_absolute_and_resolved() {
    // A RELATIVE data dir, exactly as an operator might type it
    // (`AGENT_MEMORY_DATA_DIR=./data` resolves against the process cwd;
    // integration tests run with cwd = the package dir).
    let relative = PathBuf::from("_tmp").join("r13-relative-data-dir");
    let absolute = std::env::current_dir().expect("cwd").join(&relative);
    if absolute.exists() {
        let _ = std::fs::remove_dir_all(&absolute);
    }
    std::fs::create_dir_all(&absolute).expect("create relative _tmp data dir");

    let config = MemoryConfig {
        data_dir: relative.clone(),
        embedding_dim: 8,
        calibration_sample_size: 4,
        vector_backend: VectorBackendKind::Hnsw,
        concept_graph_enabled: true,
    };
    let memory: Arc<dyn MemoryService> = Arc::new(
        AgentMemory::new(config, Box::new(MockEmbedder::new(8)))
            .await
            .expect("AgentMemory::new failed"),
    );
    let router = build_router(AppState {
        memory,
        bearer_token: None,
        entity_graph_enabled: false,
    });

    let (status, body) = get_health(&router).await;
    assert_eq!(status, StatusCode::OK);
    let reported = body["store"]["data_dir"]
        .as_str()
        .expect("data_dir present");
    assert!(
        Path::new(reported).is_absolute(),
        "R13a: the reported dir must be ABSOLUTE, got: {reported}"
    );
    assert_ne!(
        reported,
        relative.to_string_lossy(),
        "the reported dir must not be the relative string as typed: {reported}"
    );
    let canonical = std::fs::canonicalize(&absolute).expect("dir canonicalises");
    assert_eq!(
        reported,
        canonical.to_string_lossy(),
        "the reported dir must be the canonicalised path: {reported}"
    );
    // Resolved: no relative components survive canonicalisation.
    assert!(
        !reported.contains("/./") && !reported.contains("/../"),
        "the reported dir must be fully resolved: {reported}"
    );
}

/// R13 follow-up (user directive 2026-09-20: *"cant we return the binary hash
/// when ask for the health? … version? or both in a single string? date/time
/// build?"*).
///
/// The health body must answer **which build is serving**, not only whether
/// something is listening. Before this, a stale binary and the current one
/// were indistinguishable here — the exact defect class R13 exists to close,
/// one level up: first "which store?", now "which build?".
///
/// The acceptance check is that the build fingerprint is *present and
/// non-degenerate*: a version that is blank, a commit that is `unknown`, or an
/// `identity` string that does not actually concatenate the parts would all be
/// appearances of identity without the substance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_reports_the_build_identity() {
    let dir = workspace_tmp("r13-build-identity");
    let state = make_state_at(dir).await;
    let router = build_router(state);

    let (status, body) = get_health(&router).await;
    assert_eq!(status, StatusCode::OK);

    let build = &body["build"];
    assert!(
        build.is_object(),
        "health must carry a `build` object; got: {body}"
    );

    let version = build["version"]
        .as_str()
        .expect("build.version is a string");
    assert!(!version.is_empty(), "build.version must not be empty");

    let hash = build["git_hash"]
        .as_str()
        .expect("build.git_hash is a string");
    assert!(
        !hash.is_empty(),
        "build.git_hash must not be empty (got {hash:?})"
    );
    // A git hash is hex; `unknown` means build.rs could not read the repo, in
    // which case the value is honest but the criterion is not met.
    assert!(
        hash.chars().all(|c| c.is_ascii_hexdigit()),
        "build.git_hash should be a hex commit hash, got {hash:?}"
    );

    assert!(
        build["git_dirty"].is_boolean(),
        "build.git_dirty must be a real boolean for machine consumption"
    );

    let built = build["build_time"]
        .as_str()
        .expect("build.build_time is a string");
    assert!(
        built.ends_with('Z') && built.contains('T'),
        "build.build_time should be an RFC-3339 UTC stamp, got {built:?}"
    );

    // The single-string form the user asked for, and it must actually contain
    // the parts — not be a separate hardcoded literal that can drift.
    let identity = build["identity"]
        .as_str()
        .expect("build.identity is a single string");
    assert!(
        identity.contains(version),
        "identity {identity:?} must contain the version {version:?}"
    );
    assert!(
        identity.contains(hash),
        "identity {identity:?} must contain the commit {hash:?}"
    );
    assert!(
        identity.starts_with("amem "),
        "identity should be self-describing, got {identity:?}"
    );

    // And it must agree with the constant the binary's `--version` prints.
    assert_eq!(
        build["build_id"].as_str(),
        Some(agent_memory_server::identity::BUILD_ID),
        "health's build_id must match the compiled-in BUILD_ID"
    );

    // THE ANTI-DRIFT ASSERTION (user directive: "--version should return jsonl,
    // far simpler implementation"). `amem --version` prints exactly this
    // object as one JSON line; `/v1/health` embeds the same object under
    // `build`. If someone reintroduces a second formatting path, this fails.
    let from_cli: serde_json::Value =
        serde_json::from_str(&agent_memory_server::identity::identity_jsonl())
            .expect("--version output must be valid JSON");
    assert_eq!(
        *build, from_cli,
        "the /v1/health build object and the --version JSON line must be identical"
    );
}
