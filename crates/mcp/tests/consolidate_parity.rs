//! MCP consolidate-tool option-parity tests (spec-01 Phase 2, R11/R12).
//!
//! The tool handler is driven directly (same layer as `mcp_smoke.rs`'s
//! tool-handler tests) against a recording `MemoryService` mock that
//! captures the exact `ConsolidateOptions` the tool hands to the service —
//! asserting what the CONSUMER received (directive 5), i.e. that an option
//! passed to the tool reaches `ConsolidateOptions` and is not silently
//! dropped (the P5 defect).

use std::sync::{Arc, Mutex};

use agent_memory_core::{
    ConsolidateOptions, ConsolidationReport, Error, MemoryService, Result,
    types::{CatalogEntry, MemoryItem, Metadata, UpsertOutcome},
};
use agent_memory_mcp::tools::{AgentMemoryTools, ConsolidateMemoryInput};
use rmcp::handler::server::wrapper::Parameters;

/// MemoryService double that records the `ConsolidateOptions` a caller
/// passed to `consolidate`. Every other method is out of scope for these
/// tests and returns an inert value/error.
#[derive(Default)]
struct RecordingService {
    last_options: Mutex<Option<ConsolidateOptions>>,
}

#[async_trait::async_trait]
impl MemoryService for RecordingService {
    /// spec-04: not wired in this test double — the parity test only compares
    /// `ConsolidateOptions`, and a fabricated record would be a lying double.
    async fn usage_for(&self, _key: &str) -> Result<Option<agent_memory_core::UsageRecord>> {
        Ok(None)
    }

    async fn store_insight(&self, _key: &str, _content: &str, _metadata: Metadata) -> Result<()> {
        Err(Error::NotFound(
            "RecordingService::store_insight is not wired in this test".into(),
        ))
    }

    async fn retrieve_for_topic(&self, _topic: &str, _limit: usize) -> Result<Vec<MemoryItem>> {
        Ok(vec![])
    }

    async fn retrieve_by_tag(&self, _tag: &str, _limit: usize) -> Result<Vec<MemoryItem>> {
        Ok(vec![])
    }

    async fn retrieve_semantic(
        &self,
        _topic: Option<&str>,
        _query: &str,
        _k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        Ok(vec![])
    }

    async fn retrieve_related(
        &self,
        _topic: &str,
        _query: &str,
        _k: usize,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        Ok(vec![])
    }

    async fn get_item(&self, _key: &str) -> Result<Option<MemoryItem>> {
        Ok(None)
    }

    async fn archive_item(&self, _key: &str) -> Result<()> {
        Ok(())
    }

    async fn consolidate(&self, opts: ConsolidateOptions) -> Result<ConsolidationReport> {
        *self
            .last_options
            .lock()
            .expect("last_options mutex poisoned") = Some(opts);
        Ok(ConsolidationReport::default())
    }

    async fn catalog(&self, _topic: &str) -> Result<Vec<CatalogEntry>> {
        Ok(vec![])
    }

    async fn upsert_insight(&self, _item: MemoryItem) -> Result<UpsertOutcome> {
        Err(Error::NotFound(
            "RecordingService::upsert_insight is not wired in this test".into(),
        ))
    }

    async fn search_with_type(
        &self,
        _query: &str,
        _topic: &str,
        _k: usize,
        _type_filter: Option<String>,
    ) -> Result<Vec<(MemoryItem, f64)>> {
        Ok(vec![])
    }
}

/// Drive `consolidate_memory` on the tool handler and return the
/// `ConsolidateOptions` the recording service received.
async fn captured_options(input: ConsolidateMemoryInput) -> ConsolidateOptions {
    let service = Arc::new(RecordingService::default());
    let tools = AgentMemoryTools::new(service.clone() as Arc<dyn MemoryService>, None);
    let out = tools
        .consolidate_memory(Parameters(input), rmcp::model::Extensions::new())
        .await;
    let json: serde_json::Value =
        serde_json::from_str(&out).expect("consolidate_memory returned invalid JSON");
    assert!(
        json.get("error").is_none(),
        "consolidate_memory returned an error: {json}"
    );
    service
        .last_options
        .lock()
        .expect("last_options mutex poisoned")
        .clone()
        .expect("consolidate options must have been captured from the tool call")
}

/// R11: `consolidate_memory` accepts `rescore_importance: true` and the
/// option reaches `ConsolidateOptions` as `true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_tool_accepts_rescore_importance() {
    let opts = captured_options(ConsolidateMemoryInput {
        rescore_importance: Some(true),
        ..Default::default()
    })
    .await;
    assert!(
        opts.rescore_importance,
        "rescore_importance must reach ConsolidateOptions as true (R11), got: {opts:?}"
    );
}

/// R11: `consolidate_memory` accepts `disable_llm: true` — the
/// `#[cfg(feature = "llm")]`-gated field (P7) must be carried through, not
/// silently dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_tool_accepts_disable_llm() {
    let opts = captured_options(ConsolidateMemoryInput {
        disable_llm: Some(true),
        ..Default::default()
    })
    .await;
    assert!(
        opts.disable_llm,
        "disable_llm must reach ConsolidateOptions as true (R11, G10), got: {opts:?}"
    );
}

/// spec-07 R15: `consolidate_memory` accepts `synthesise: true` and the
/// option reaches `ConsolidateOptions` as `true` — the same option-parity
/// contract R11 established for `rescore_importance`/`disable_llm`, extended
/// to the new field so it cannot silently vanish on either surface (REST and
/// MCP share this same input type; see `ConsolidateMemoryInput`'s doc
/// comment).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_tool_accepts_synthesise() {
    let opts = captured_options(ConsolidateMemoryInput {
        synthesise: Some(true),
        ..Default::default()
    })
    .await;
    assert!(
        opts.synthesise,
        "synthesise must reach ConsolidateOptions as true (spec-07 R15), got: {opts:?}"
    );
}

/// spec-08 R10: `consolidate_memory` accepts `evict_archived: true` and the
/// option reaches `ConsolidateOptions` as `true` — same option-parity
/// contract as `synthesise` above, extended to the field that is the only
/// switch permitting permanent deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_tool_accepts_evict_archived() {
    let opts = captured_options(ConsolidateMemoryInput {
        evict_archived: Some(true),
        ..Default::default()
    })
    .await;
    assert!(
        opts.evict_archived,
        "evict_archived must reach ConsolidateOptions as true (spec-08 R10), got: {opts:?}"
    );
}

/// R11 (defaults): omitted options fall back to `ConsolidateOptions`
/// defaults — existing behaviour is unchanged by the parity work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consolidate_tool_omitted_options_fall_back_to_defaults() {
    let opts = captured_options(ConsolidateMemoryInput::default()).await;
    assert_eq!(
        opts,
        ConsolidateOptions::default(),
        "an empty input must produce default options, got: {opts:?}"
    );
}

/// R11: the tool schema (what `tools/list` advertises) must expose every
/// non-gated `ConsolidateOptions` field, so a caller can see the options
/// exist — P5's defect was options REST accepts that the tool neither
/// accepts nor advertises.
#[test]
fn consolidate_tool_schema_covers_all_options() {
    // schemars 1.x wraps the JSON schema in `Schema(Value)`; serialize it and
    // read the advertised property names off the resulting object.
    let schema_value = serde_json::to_value(rmcp::schemars::schema_for!(ConsolidateMemoryInput))
        .expect("consolidate_memory schema must serialize");
    let properties = schema_value["properties"]
        .as_object()
        .map(|o| o.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let required_non_gated = [
        "half_life_days",
        "decay_floor",
        "archive_grace_days",
        "merge_similarity_threshold",
        "recalibrate_quantizer",
        "cosine_merge_threshold",
        "cosine_llm_threshold",
        "rescore_importance",
    ];
    for field in required_non_gated {
        assert!(
            properties.iter().any(|p| p == field),
            "consolidate_memory schema must advertise {field} (R11); properties: {properties:?}"
        );
    }
    // Gated fields: present because agent-memory-mcp defaults to `llm`.
    assert!(
        properties.iter().any(|p| p == "llm_config"),
        "consolidate_memory schema must advertise llm_config (llm feature is default; R11)"
    );
    assert!(
        properties.iter().any(|p| p == "disable_llm"),
        "consolidate_memory schema must advertise disable_llm (llm feature is default; R11)"
    );
}
