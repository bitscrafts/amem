/// spec-04: one item's pending usage increments, accumulated in memory between
/// flushes. A small counter pair rather than a full `UsageRecord` because the
/// read path must not load the stored record on every query — the record is
/// only read when the batch is flushed.
#[derive(Debug, Clone, Copy, Default)]
struct UsageDelta {
    surfaced: u32,
    read: u32,
    /// Unix seconds of the most recent observed event of either kind.
    last: Option<i64>,
}

/// M4 (Opus full-codebase review 2026-12-16): per-stage timings of one `store_insight` write, in
/// microseconds. `fulltext_us` and `graph_us` INCLUDE the wait for their internal write locks (the
/// writer mutex / the graph's RwLock);
/// a stage whose p95 crosses 5 ms is the cost M4 exists to name.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct WriteTimings {
    pub embed_us: u64,
    pub redb_us: u64,
    pub hnsw_us: u64,
    pub fulltext_us: u64,
    pub graph_us: u64,
    pub total_us: u64,
    /// True for a telemetry row (`workspace/activity/...`), so a table can split the two classes.
    pub telemetry: bool,
}

/// Ring capacity for [`AgentMemory::write_timings`].
pub const WRITE_TIMINGS_CAP: usize = 2048;
