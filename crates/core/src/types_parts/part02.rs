// ---------------------------------------------------------------------------
// Lint pass types (returned from consolidation, not persisted)
// ---------------------------------------------------------------------------

/// Kind of issue detected by the lint pass in consolidation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintIssueKind {
    /// Item has no tags and no related_topics and is scoped to a single topic
    /// (orphaned, no connections to other topics or concepts).
    Orphan,

    /// Item has importance > 0.8 and is older than 90 days (old high-value
    /// items that may need review or archival).
    HighImportanceStale,

    /// Item has no tag starting with "type:" (unclassified insight).
    MissingType,
}

/// A single lint issue detected during the consolidation pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LintIssue {
    /// Key of the item that triggered this issue.
    pub key: String,

    /// Kind of issue (Orphan, HighImportanceStale, MissingType).
    pub kind: LintIssueKind,

    /// Human-readable description of the issue and suggested remediation.
    pub description: String,
}

// ---------------------------------------------------------------------------
// spec-04: read-side usage counters
// ---------------------------------------------------------------------------

/// Maximum usage increments recorded for one item in one calendar day (UTC).
///
/// Bounds the two ways a counter corrupts: an agent calling the same query in a
/// loop, and a genuinely hot query whose top-k never changes. A linear reward
/// would let either dominate the signal.
pub const USAGE_DAILY_INCREMENT_CAP: u8 = 3;

/// How one item has been used, as observed at the read path.
///
/// Stored in its own redb table ([`crate::store::schema::USAGE`]) rather than on
/// [`Metadata`] because items are bincode-serialised whole, so a new field on
/// `Metadata` would invalidate every existing row.
///
/// This type is **observational only** (spec-04): nothing in the ranking, decay,
/// archive or importance paths reads it yet. Consuming it is a separate change,
/// kept separate so its effect is measurable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    /// Times this item appeared in results actually returned to a caller
    /// (counted after the `k` cut, never for candidates ranked below it).
    pub surfaced: u32,
    /// Times this item was fetched directly by key.
    pub read: u32,
    /// Unix seconds (UTC) of the most recent surfacing.
    pub last_surfaced: Option<i64>,
    /// Unix seconds (UTC) of the most recent direct read.
    pub last_read: Option<i64>,
    /// Days since the Unix epoch for the day these increments belong to, used
    /// to enforce the per-day cap.
    pub day_bucket: u16,
    /// Increments recorded in `day_bucket`; reset when the day rolls over.
    pub day_increments: u8,
}

/// Which counter an increment targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// The item was returned to a caller (it survived the `k` cut).
    Surfaced,
    /// The item was fetched directly by key.
    Read,
}

impl UsageRecord {
    /// Record one increment of `kind` observed at `now` (Unix seconds, UTC).
    ///
    /// Returns `true` when the increment was applied, `false` when the
    /// per-day cap suppressed it. Callers use the return value only for
    /// counting suppressed events; nothing else depends on it.
    ///
    /// Cap semantics: at most [`USAGE_DAILY_INCREMENT_CAP`] increments per
    /// **calendar day (UTC)**, counted across both kinds together — the cap
    /// bounds how much one item can influence a day's signal, and mixing the
    /// kinds would let a caller double it by alternating.
    pub fn note(&mut self, kind: UsageKind, now: i64) -> bool {
        let day = day_bucket_for(now);
        // A different day (or a backwards clock) starts a fresh bucket; clock
        // skew must never panic, so `!=` rather than `<`.
        if day != self.day_bucket {
            self.day_bucket = day;
            self.day_increments = 0;
        }
        if self.day_increments >= USAGE_DAILY_INCREMENT_CAP {
            return false;
        }
        self.day_increments += 1;
        match kind {
            UsageKind::Surfaced => {
                self.surfaced = self.surfaced.saturating_add(1);
                self.last_surfaced = Some(now);
            }
            UsageKind::Read => {
                self.read = self.read.saturating_add(1);
                self.last_read = Some(now);
            }
        }
        true
    }
}

/// Days since the Unix epoch for the UTC calendar day containing `unix_secs`.
///
/// `u16` is ample: it overflows in the year 2180.
pub fn day_bucket_for(unix_secs: i64) -> u16 {
    // Floor division so pre-epoch instants bucket downwards, not towards zero.
    let days = unix_secs.div_euclid(86_400);
    days.clamp(0, u16::MAX as i64) as u16
}
