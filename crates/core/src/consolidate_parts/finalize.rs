/// Step 5/6 bookkeeping and the archive-overwrite delta (extracted from `consolidate` so the
/// caller stays under the 450-line limit).
fn finalize_consolidate(
    vector: &dyn VectorBackend,
    store: &RedbStore,
    report: &mut ConsolidationReport,
    archive_overwrites_before: usize,
) -> Result<()> {
// Step 5: Tombstone-triggered index rebuild.
// If soft-deleted entries exceed 20% of live set, rebuild the index. F05b: the rebuild uses
// the RAW stored vectors, and the journal opens BEFORE the snapshot is taken.
vector.begin_rebuild();
let raw_vectors = tokio::task::block_in_place(|| store.all_vectors())?;
if let Ok(true) = vector.maybe_rebuild_from(&raw_vectors) {
    report.tombstone_rebuild_triggered = true;
}

// Step 6: Quantizer recalibration is handled by AgentMemory::consolidate,
// not here (this free function has no access to the concrete backend type).
report.quantizer_recalibrated = false;

// Register C77: this run's share of the process-lifetime counter — see
// `archive_overwrites_before` above. `AgentMemory::consolidate` does not
// call `archive_item` itself after this function returns (eviction is a
// hard delete, never another archive), so no further delta is needed.
report.archive_overwrites = store.archive_overwrite_count() - archive_overwrites_before;

    Ok(())
}
