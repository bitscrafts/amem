
// spec-39 R3/R4: the pass budget lives behind an Arc so a spawned validation task can re-check
// the deadline after it acquires its semaphore permit, and a refused call is counted as skipped
// exactly once (never as a failure).

/// Budget + deadline of one consolidation pass, shared with the spawned tasks.
pub(crate) struct CallBudget {
    max_calls: std::sync::atomic::AtomicUsize,
    deadline_secs: std::sync::atomic::AtomicU64,
    started: Instant,
    skipped: std::sync::atomic::AtomicUsize,
    deadline_hit: std::sync::atomic::AtomicBool,
}

impl CallBudget {
    pub(crate) fn new() -> Self {
        Self {
            max_calls: std::sync::atomic::AtomicUsize::new(usize::MAX),
            deadline_secs: std::sync::atomic::AtomicU64::new(u64::MAX),
            started: Instant::now(),
            skipped: std::sync::atomic::AtomicUsize::new(0),
            deadline_hit: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn set(&self, max_calls: Option<usize>, deadline_secs: Option<u64>) {
        self.max_calls.store(max_calls.unwrap_or(usize::MAX), Ordering::Relaxed);
        self.deadline_secs.store(deadline_secs.unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn maxed(&self, calls: usize) -> bool {
        calls >= self.max_calls.load(Ordering::Relaxed)
    }

    fn late(&self) -> bool {
        let secs = self.deadline_secs.load(Ordering::Relaxed);
        secs != u64::MAX && self.started.elapsed().as_secs() >= secs
    }

    /// Spawn-time budget check (against the call counter `calls`): records the skip/deadline.
    fn try_consume(&self, calls: usize) -> bool {
        if self.maxed(calls) || self.late() {
            if self.late() {
                self.deadline_hit.store(true, Ordering::Relaxed);
            }
            self.skipped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// In-task re-check after the semaphore permit: the deadline may have passed while waiting.
    /// Returns false and records the skip when the call must not be made.
    pub(crate) fn deadline_allows(&self) -> bool {
        if self.late() {
            self.deadline_hit.store(true, Ordering::Relaxed);
            self.skipped.fetch_add(1, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    pub(crate) fn skipped(&self) -> usize {
        self.skipped.load(Ordering::Relaxed)
    }

    pub(crate) fn deadline_hit(&self) -> bool {
        self.deadline_hit.load(Ordering::Relaxed)
    }
}

/// spec-39 R4: outcome of one merge-synthesis call, so a budget refusal is not counted as a
/// model failure.
pub enum MergeSynthesis {
    Merged(MergedContent),
    /// Budget/deadline refused the call before it started (already counted in the skip counters).
    Skipped,
    Failed,
}

/// Result of one spawned validation task.
enum TaskValidation {
    Validated(Result<ConflictResolutionPlan, PairFailure>),
    /// Deadline passed while waiting for a permit — counted as skipped, not as a failure.
    Skipped,
    /// The semaphore was closed or the task never produced a result.
    Lost,
}
