//! R12: single source of truth for the consolidate option set.
//!
//! Chosen option: the **shared mapping**. The REST `POST /v1/memory/consolidate`
//! request-body DTO is a re-export of the MCP `consolidate_memory` tool's
//! input type (`agent_memory_mcp::tools::ConsolidateMemoryInput`), and both
//! surfaces convert to `agent_memory_core::ConsolidateOptions` through the
//! single `into_core_options` mapping. Adding a field to `ConsolidateOptions`
//! cannot land on one surface only: the exhaustive struct literal inside
//! `into_core_options` stops compiling until the shared input type gains the
//! field — which both surfaces then accept at once. A shared mapping was
//! achievable without touching `ConsolidateOptions`'s derives, so the
//! divergence-test fallback was not needed.
//!
//! This test documents and enforces that construction: it enumerates the
//! wire field set of the shared input type and proves the mapping carries
//! every option into `ConsolidateOptions`.

use agent_memory_core::ConsolidateOptions;
use agent_memory_mcp::tools::{ConsolidateMemoryInput, LlmConfigInput};
use agent_memory_server::routes::consolidate::ConsolidateOptionsDto;

#[test]
fn mcp_and_rest_option_sets_match() {
    // The REST surface's DTO type IS the MCP surface's input type: the alias
    // only compiles when the two are the same struct (shared mapping).
    let alias_check: ConsolidateOptionsDto = ConsolidateMemoryInput::default();
    let _identity: ConsolidateMemoryInput = alias_check;

    // Every field of the shared input, populated with sentinels.
    let input = ConsolidateMemoryInput {
        half_life_days: Some(1.5),
        decay_floor: Some(0.1),
        max_decay_archive_fraction: Some(0.03),
        archive_grace_days: Some(2.5),
        merge_similarity_threshold: Some(0.9),
        recalibrate_quantizer: Some(true),
        cosine_merge_threshold: Some(0.81),
        cosine_llm_threshold: Some(0.71),
        rescore_importance: Some(true),
        infer_types: Some(true),
        synthesise: Some(true),
        llm_max_calls: Some(42),
        llm_deadline_secs: Some(90),
        llm_config: Some(LlmConfigInput {
            base_url: "http://ollama.test:11434".into(),
            model: "test-model".into(),
            api_key: Some("key".into()),
            api: Some(agent_memory_core::llm::LlmApi::Openai),
            timeout_secs: Some(7),
            max_retries: Some(1),
            max_concurrent: Some(3),
            num_predict: Some(64),
            think: Some(false),
        }),
        disable_llm: Some(true),
        evict_archived: Some(true),
    };

    // Enumerate the wire field set (what `tools/list` advertises to MCP
    // clients and what the REST body accepts — the same type, so the same
    // set) and require the full option list R11 names.
    let wire = serde_json::to_value(&input).expect("input must serialize");
    let field_names = wire
        .as_object()
        .map(|o| o.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let expected = [
        "half_life_days",
        "decay_floor",
        "max_decay_archive_fraction",
        "archive_grace_days",
        "merge_similarity_threshold",
        "recalibrate_quantizer",
        "cosine_merge_threshold",
        "cosine_llm_threshold",
        "rescore_importance",
        "infer_types",
        "synthesise",
        "llm_config",
        "disable_llm",
        "evict_archived",
        "llm_max_calls",
        "llm_deadline_secs",
    ];
    for field in expected {
        assert!(
            field_names.iter().any(|f| f == field),
            "shared option set must expose {field}; got {field_names:?}"
        );
    }
    assert_eq!(
        field_names.len(),
        expected.len(),
        "the option set must be exactly the ConsolidateOptions fields; got {field_names:?}"
    );

    // The REST wire contract accepts the same JSON object it always did.
    let rest_dto: ConsolidateOptionsDto =
        serde_json::from_value(wire.clone()).expect("REST body must deserialize");
    assert_eq!(
        rest_dto.half_life_days,
        Some(1.5),
        "REST wire contract: fields deserialize unchanged"
    );
    assert_eq!(rest_dto.llm_max_calls, Some(42));
    assert_eq!(rest_dto.llm_deadline_secs, Some(90));

    // The shared mapping carries every option into ConsolidateOptions.
    let opts: ConsolidateOptions = input.into_core_options();
    assert_eq!(opts.half_life_days, 1.5);
    assert_eq!(opts.llm_max_calls, Some(42));
    assert_eq!(opts.llm_deadline_secs, Some(90));
    assert_eq!(opts.decay_floor, 0.1);
    assert_eq!(opts.max_decay_archive_fraction, 0.03);
    assert_eq!(opts.archive_grace_days, 2.5);
    assert_eq!(opts.merge_similarity_threshold, 0.9);
    assert!(opts.recalibrate_quantizer);
    assert_eq!(opts.cosine_merge_threshold, 0.81);
    assert_eq!(opts.cosine_llm_threshold, 0.71);
    assert!(opts.rescore_importance);
    assert!(opts.infer_types);
    assert!(opts.synthesise);
    // agent-memory-server enables agent-memory-mcp/llm (R11), so the gated
    // fields always exist here.
    assert!(opts.disable_llm);
    assert!(opts.evict_archived);
    let llm = opts.llm_config.expect("llm_config must be carried");
    assert_eq!(llm.base_url, "http://ollama.test:11434");
    assert_eq!(llm.model, "test-model");
    assert_eq!(llm.api_key.as_deref(), Some("key"));
    assert_eq!(
        llm.api,
        agent_memory_core::llm::LlmApi::Openai,
        "the dialect must be carried through the shared mapping"
    );
    assert_eq!(llm.timeout_secs, 7);
    assert_eq!(llm.max_retries, 1);
    assert_eq!(llm.max_concurrent, 3);
    assert_eq!(llm.num_predict, 64);
    assert_eq!(llm.think, Some(false));
}
