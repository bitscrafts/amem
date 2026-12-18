// spec-39: ConsolidationReport kept in its own include file so `part01.rs` stays under the
// 450-line rule while the report gains the per-step timing and skip counters.

/// Summary of a single [`consolidate`] run, returned to callers (and, via
/// `agent-memory-server`, serialized as the `/v1/memory/consolidate`
/// response body per `PLAN.md`'s "REST API" section).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ConsolidationReport {
    /// Number of near-duplicate item pairs merged via Layer 1 (lexical
    /// Jaccard >= `merge_similarity_threshold`).
    pub duplicates_merged: usize,
    /// Number of near-duplicate item pairs merged via Layer 2 (cosine
    /// similarity >= `cosine_merge_threshold`) using stored ONNX embeddings.
    /// Zero when the `fastembed-onnx` feature is inactive or no stored
    /// embeddings are available.
    pub semantic_duplicates_merged: usize,
    /// Number of contradicting item pairs detected by the lexical
    /// [`crate::conflict::ConflictDetector`] — reported, not auto-resolved.
    pub conflicts_detected: usize,
    /// Number of lexical-conflict candidate pairs evaluated this run,
    /// i.e. pairs returned by [`crate::conflict::ConflictDetector::scan`]
    /// after the shared-concept / Jaccard / negation-window gates (at
    /// most [`crate::conflict::MAX_CANDIDATES`] per scan call).
    pub conflict_candidates_evaluated: usize,
    /// Whether any [`crate::conflict::ConflictDetector::scan`] call this
    /// run stopped at [`crate::conflict::MAX_CANDIDATES`] — when `true`,
    /// more candidates existed than were evaluated.
    pub conflict_candidates_capped: bool,
    /// Number of items whose importance was raised by the re-scoring
    /// pass. Always zero when
    /// [`ConsolidateOptions::rescore_importance`] is `false` (R6).
    pub memories_rescored: usize,
    /// Number of lexical-conflict candidates judged as false positives by
    /// the LLM validator.  Zero when `llm` feature is absent or no LLM
    /// config is provided.
    pub conflicts_false_positive: usize,
    /// Number of conflict candidates where the LLM returned a
    /// [`ConflictResolutionPlan`].
    pub conflicts_validated: usize,
    /// Number of candidate pairs submitted to the Layer 3 LLM validator this
    /// run (register C22). Zero means there was nothing to validate — a
    /// legitimate quiet night. Compare against `conflicts_validated`: when
    /// this is non-zero and `conflicts_validated` is zero, the validator
    /// failed and the run returns
    /// [`crate::error::Error::ValidationFailed`] instead of a report.
    pub validation_pairs_sent: usize,
    /// Candidate pairs whose LLM call failed outright — network error,
    /// timeout, non-2xx, or retries exhausted (register C22).
    pub validation_call_failures: usize,
    /// Candidate pairs whose LLM response could not be parsed into a plan —
    /// including the empty-body case from a truncated reasoning model
    /// (register C31).
    pub validation_unparseable: usize,
    /// Ambiguous cosine-lane pairs that exceeded the candidate cap and were
    /// NOT validated this run (register C37). Zero when the lane stayed
    /// within `MAX_CANDIDATES` — nonzero means more candidates existed than
    /// were evaluated; combine with `conflict_candidates_capped`.
    pub conflict_candidates_overflow: usize,
    /// Full resolution plans for each LLM-validated conflict pair.
    pub conflict_plans: Vec<ConflictResolutionPlan>,
    /// Number of Ollama API calls made during this consolidation run.
    pub llm_calls_made: usize,
    /// DEF-052: LLM-eligible steps skipped because the call budget or the deadline ran out.
    #[serde(default)]
    pub llm_budget_skipped: usize,
    /// DEF-052: true when the wall-clock deadline stopped at least one LLM call.
    #[serde(default)]
    pub llm_deadline_hit: bool,
    /// Number of items moved from `ITEMS` into `ARCHIVE` this run (due to
    /// decayed importance falling below `decay_floor`, or as a result of a
    /// merge).
    pub memories_archived: usize,
    /// Number of items pinned (tagged with `pinned`) that were spared from
    /// archival despite meeting the decay condition. Incremented once per
    /// archive candidate skipped because it is pinned.
    pub memories_pinned_skipped: usize,
    /// Number of items permanently removed from `ARCHIVE` this run (past
    /// `archive_grace_days`).
    pub memories_hard_deleted: usize,
    /// Whether the quantization codebook was refit this run (always
    /// `false` if `ConsolidateOptions::recalibrate_quantizer` was `false`,
    /// or if a `QdrantBackend` is active).
    pub quantizer_recalibrated: bool,

    /// Whether the vector index was rebuilt to compact soft-deleted
    /// (tombstone) entries. The `HnswBackend` rebuilds when deleted
    /// entries exceed 20% of the live set; other backends return `false`.
    pub tombstone_rebuild_triggered: bool,

    // ------------------------------------------------------------------
    // plan-application counters (populated by apply_plans — llm feature)
    // ------------------------------------------------------------------
    /// Number of conflict pairs where a "merge" plan was successfully
    /// executed (LLM synthesised merged content, canonical key written,
    /// absorbed key archived).  Zero when the `llm` feature is absent.
    pub plans_merged: usize,
    /// Number of items archived as a direct result of applying conflict
    /// resolution plans (archive_a / archive_b / deprecate_a / deprecate_b
    /// actions, plus the absorbed item from each merge).  Zero when the
    /// `llm` feature is absent.
    pub plans_archived: usize,
    /// Number of items that had the `#conflict` tag added because their
    /// plan's `recommended_action` was `tag_conflict`.  Zero when the `llm`
    /// feature is absent.
    pub plans_tagged: usize,
    /// Number of plans whose `recommended_action` was not recognisable as any
    /// known action, even after normalising prose answers (register C23).
    /// A non-zero value means the model answered outside the vocabulary.
    pub plans_unrecognized: usize,
    /// Number of plans that were **not** applied automatically: either the
    /// model marked them `auto_resolvable: false`, or their action is outside
    /// [`AUTO_APPLICABLE_ACTIONS`] (the destructive one-sided archives).
    /// Counted so a withheld plan is visible rather than silent (C23).
    pub plans_not_auto_applicable: usize,
    /// Withheld plans persisted to the review inbox (topic `amem-hold`,
    /// tag `#conflict-hold`) during this run (register C38). One item per
    /// refused plan; keys are pair-derived so re-runs overwrite, not
    /// duplicate. Review with the normal retrieval surface
    /// (`/v1/memory/amem-hold/catalog`).
    pub plans_held_inbox: usize,
    /// Number of `merge` plans that reached synthesis but could not be
    /// executed — the LLM call failed, or its reply carried no parseable
    /// `merged_content`. Previously this path incremented nothing at all, so
    /// `plans_merged = 0` was indistinguishable from "nothing to merge" (C23).
    pub plans_merge_synthesis_failed: usize,
    /// Register C67: writes the consolidation attempted and LOST.
    ///
    /// Every other counter in this struct is incremented only when its write
    /// succeeded, so a failed write used to move nothing at all: work that was
    /// attempted and lost was indistinguishable from work that was never
    /// proposed. Non-zero means the run did NOT do everything it reported
    /// attempting.
    ///
    /// Reachable via the `tag_conflict` path and the withheld-plan inbox
    /// (`plans_held_inbox`). The `archive_*` arms also count now, but note they
    /// are UNREACHABLE by construction: [`AUTO_APPLICABLE_ACTIONS`] does not
    /// contain them (a deliberate safety decision, asserted by
    /// `destructive_actions_are_never_auto_applied`), so `plans_archived` is
    /// always zero. The counting there is defensive, not a live path — do not
    /// cite `plans_archived` as a production risk.
    pub write_failures: usize,

    // ------------------------------------------------------------------
    // lint pass results (populated by run_lint_pass)
    // ------------------------------------------------------------------
    /// List of lint issues detected during this consolidation pass.
    /// Includes orphaned items, stale high-importance items, and
    /// unclassified (missing type tag) items. Read-only; items are never
    /// modified or archived based on lint results.
    pub lint_issues: Vec<LintIssue>,

    /// Number of live items that had an inferred `type:*` tag appended by
    /// the type-inference backfill pass (research #2 S1). Zero when
    /// [`ConsolidateOptions::infer_types`] is `false`. Items left
    /// untyped by the conservative rules remain visible as `MissingType`
    /// lint issues — the pass undercounts, never mislabels.
    pub memories_typed: usize,

    // ------------------------------------------------------------------
    // spec-07 (register C39 stage 6): memory synthesis.
    // ------------------------------------------------------------------
    /// Full counters from the synthesis pass (`AgentMemory::run_synthesis`),
    /// zero-valued when `ConsolidateOptions::synthesise` is `false` (N3).
    #[serde(default)]
    pub synthesis: crate::synthesis::SynthesisReport,
    /// Candidate merge pairs skipped at Layer 1, Layer 2, or the LLM
    /// `"merge"` plan arm because they were a synthesis/source citation
    /// pair (spec-07 R12) — never counted as `merge_synthesis_failed`.
    #[serde(default)]
    pub synthesis_merge_guarded: usize,

    // ------------------------------------------------------------------
    // register C68: LLM `merge` plans rewrite the canonical key's content
    // via the free `apply_merge` fn, which has no embedder and so cannot
    // re-index vector/fulltext/graph state. `AgentMemory::consolidate`
    // re-indexes each key below (via `store_insight`) after this report
    // comes back from the free `consolidate` function.
    // ------------------------------------------------------------------
    /// Canonical keys rewritten by a successful LLM `merge` plan this run
    /// (populated by `apply_plans`). Zero when the `llm` feature is absent
    /// or no merge plans were applied.
    #[serde(default)]
    pub merged_keys: Vec<String>,
    /// Number of `merged_keys` successfully re-indexed (vector + fulltext +
    /// graph) by `AgentMemory::consolidate`.
    #[serde(default)]
    pub merges_reindexed: usize,
    /// Number of `merged_keys` whose re-index attempt failed. Never
    /// swallowed — each failure also logs a `tracing::warn!`.
    #[serde(default)]
    pub merges_reindex_failed: usize,

    // ------------------------------------------------------------------
    // register C71: C68 fixed the ONE instance (the LLM merge path) of a
    // whole CLASS of bug. `tag_conflict_pair`, `persist_inferred_types`, and
    // the Layer 1/2 duplicate-merge blocks all rewrite an item's content
    // and/or tag set via `RedbStore::store_item` directly — no embedder is
    // reachable at those call sites — so the fulltext `key_terms` field
    // (which indexes tags: `FulltextIndex::identity_terms_text`, C53c) goes
    // stale. `retrieve_by_tag` still finds the item via `TAG_INDEX`, but a
    // fulltext/`search`/`search_with_type` query built from the new tag
    // text does not. Layer 1/2 merges reuse `merged_keys` above (they are
    // genuine merges, same shape as the LLM merge path); a tag-only rewrite
    // is NOT a merge, so it gets its own counters here rather than
    // overloading `merged_keys` — folding a retag into `merges_reindexed`
    // would make that counter lie about how many merges actually happened
    // (R2).
    // ------------------------------------------------------------------
    /// Keys whose tag set changed via a tag-only rewrite this run (conflict
    /// tagging in `tag_conflict_pair`, or the type-inference backfill in
    /// `persist_inferred_types`). Re-indexed by `AgentMemory::consolidate`
    /// via `store_insight`, the same way as `merged_keys`.
    #[serde(default)]
    pub stale_tag_keys: Vec<String>,
    /// Number of `stale_tag_keys` successfully re-indexed (vector + fulltext
    /// + graph).
    #[serde(default)]
    pub stale_tag_reindexed: usize,
    /// Number of `stale_tag_keys` whose re-index attempt failed. Never
    /// swallowed — each failure also logs a `tracing::warn!`.
    #[serde(default)]
    pub stale_tag_reindex_failed: usize,

    // ------------------------------------------------------------------
    // spec-08: condense-before-evict.
    // ------------------------------------------------------------------
    /// Full counters from the eviction pass (`AgentMemory::run_eviction`),
    /// zero-valued when `ConsolidateOptions::evict_archived` is `false`
    /// (N3) — the only switch that permits permanent deletion.
    #[serde(default)]
    pub eviction: crate::condense::EvictionReport,
    /// Live items excluded from this run's corpus snapshot because they are
    /// condensations (`crate::condense::is_condensation`) — never linted,
    /// merged, conflict-scanned, re-scored, typed, or decay-archived (R12).
    #[serde(default)]
    pub condensations_excluded: usize,

    // ------------------------------------------------------------------
    // register C77: archive-overwrite observability.
    // ------------------------------------------------------------------
    /// Number of times THIS run's `archive_item` calls replaced a body
    /// already sitting in `ARCHIVE` for the same key (the archive -> restore
    /// -> archive sequence). A raw count for this run only — derived as the
    /// delta of `RedbStore::archive_overwrite_count()` across the run, not a
    /// running sum or a rate. Represents a *would-be data loss the run
    /// caused*, not a merge/re-index/deletion it performed, so it is never
    /// folded into `memories_archived` or any other total. Non-zero means
    /// this run silently replaced at least one earlier archived body.
    #[serde(default)]
    pub archive_overwrites: usize,

    /// DEF-032e: number of snapshot-based rewrites (merge, rescore, type inference,
    /// conflict tag, decay archive) REFUSED by the timestamp compare-and-swap because the
    /// live item changed since the snapshot was taken. A refused rewrite leaves the live
    /// item untouched; it is not counted as a merge/archive/rescored either.
    #[serde(default)]
    pub skipped_stale_snapshot: usize,
    /// spec-39: telemetry items skipped by the pair lanes (counted once per lane pass: lexical,
    /// cosine, conflict grouping), so all three lanes running gives 3x the telemetry population.
    pub pair_lanes_skipped_telemetry: usize,
    /// spec-39: elapsed seconds per executed step (`lint`, `lexical`, `cosine`, `conflict`,
    /// `validate`, `synthesis`, `decay`, `evict`).
    pub step_elapsed_s: std::collections::BTreeMap<String, f64>,
    /// spec-39: wall time of the whole pass in seconds.
    pub total_elapsed_s: f64,
    /// spec-39: true when the pass stopped early because it was cancelled (client dropped/shutdown).
    pub cancelled: bool,
}
