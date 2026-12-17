//! Request-scoped suppression of usage tracking (evaluation measurements).
//!
//! `note_surfaced` (search results returned) and `note_read` (direct item GET) feed the
//! per-item usage counters that move the decay clock. A measurement that calls the same
//! endpoints it is measuring therefore perturbs the ranking it observes (Opus review
//! 2026-12-17, D3). A caller that must measure without perturbing sends the
//! `X-Amem-No-Track: 1` header; the server wraps the request in [`scope_no_track`] and the
//! two note functions become no-ops for that task only. Nothing else changes: the item is
//! still returned, its `usage` record still reads the stored value, no counter is written.

use std::future::Future;

tokio::task_local! {
    static NO_TRACK: ();
}

/// Run `fut` with usage tracking suppressed for this task (and its children).
pub async fn scope_no_track<F: Future>(fut: F) -> F::Output {
    NO_TRACK.scope((), fut).await
}

/// True when the current task was scoped by [`scope_no_track`].
pub fn suppressed() -> bool {
    NO_TRACK.try_with(|_| ()).is_ok()
}
