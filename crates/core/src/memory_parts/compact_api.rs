/// DEF-054: outcome of an explicit in-place redb compaction (`POST /v1/store/compact`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompactOutcome {
    pub before_bytes: u64,
    pub after_bytes: u64,
    /// `true` when redb actually rewrote the file; `false` when it was already compact.
    pub compacted: bool,
}
