//! Subscriber installation + the startup identity line for the `amem`
//! binary (spec-01 Phase 2, R13a).
//!
//! The bare `tracing_subscriber::fmt::init()` this replaces installed a
//! filter that — with no `RUST_LOG` — enables NOTHING: measured 2026-09-20,
//! the merged binary emitted 0 bytes on stdout and stderr while the
//! identity line existed in source, so in normal operation the service was
//! completely silent about what it is serving. This module installs an
//! explicit default filter (`info`) that `RUST_LOG` still overrides, so
//! the identity line emits with no operator action (R13a) and an unusable
//! `RUST_LOG` can no longer leave the service silent.

use agent_memory_core::{Result, StoreStats};

/// Default directive installed when `RUST_LOG` is unset (or unusable):
/// the identity line must emit with no logger env set (R13a).
///
/// **Scoped deliberately to our own crates.** A bare `info` also switches on
/// INFO for every third-party dependency, and measured 2026-09-20 that made
/// the startup log **11 lines of `hnsw_rs`/`tantivy` internals for 1 line of
/// ours** — with `tantivy` emitting ~6 lines per index commit, i.e. on every
/// write. The point of R13 is that the identity is *visible*; burying it in
/// dependency chatter defeats that, and it grows a log on a volume that is
/// already 78% full. Unlisted targets therefore default to `warn`, and an
/// operator who wants the firehose still gets it via `RUST_LOG=info`.
// `amem=info` is the BINARY target (crates/server/src/main.rs): without it every `tracing::info!` in
// main.rs was silently suppressed by the default filter — including the F06 shutdown lines
// (`shutdown: signal received` / `flush done`), so a graceful stop left no trace in the journal.
const DEFAULT_FILTER: &str = "agent_memory_server=info,agent_memory_core=info,amem=info,warn";

/// The filter installed when `RUST_LOG` is unset or unusable (R13a).
pub fn default_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::new(DEFAULT_FILTER)
}

/// The filter the binary installs (R13a): `RUST_LOG` when the operator
/// sets it (the override), otherwise [`default_filter`]. An invalid
/// `RUST_LOG` falls back to the default rather than silently enabling
/// nothing — the pre-R13a failure mode was exactly "present but
/// suppressed", which no amount of grepping the source can detect.
pub fn identity_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| default_filter())
}

/// Install the global tracing subscriber: [`identity_filter`] under the
/// default `fmt` formatter. Replaces the bare
/// `tracing_subscriber::fmt::init()` whose default filter suppressed INFO.
pub fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(identity_filter())
        .init();
}

/// Emit the startup identity line (R13a): the bind address/port, that both
/// `/v1/*` (REST) and `/mcp` (MCP) are served by this one listener, and the
/// store identity — **derived from the live store** (R13d): the resolved
/// absolute data directory of the open `redb` handle and its live item
/// count. An unusable store snapshot is logged at `warn` as data; it must
/// never fail startup (the store was just opened; this is the SKIP branch
/// of pidag doctor's shape).
pub fn log_identity(addr: &str, stats: &Result<StoreStats>) {
    match stats {
        Ok(stats) => {
            let data_dir = stats
                .data_dir
                .clone()
                .unwrap_or_else(|| "<unresolved>".to_string());
            let items = stats.live_items;
            // Announce WHICH BUILD is listening, not only where.
            // "Is it up?" and "is this the build I think it is?" are different
            // questions (pidag doctor's premise, pidag spec-120); a stale
            // binary used to be invisible here.
            let build = crate::identity::BUILD_ID;
            tracing::info!(
                addr = %addr,
                data_dir = %data_dir,
                live_items = items,
                rest = "/v1/*",
                mcp = "/mcp",
                build = %build,
                built = crate::identity::BUILD_TIME,
                // NOTE: keep the "amem listening" prefix stable — the R13a
                // tests assert it as the marker that the identity line
                // emitted at all. The build is appended, not prefixed.
                "amem listening (one listener: REST /v1/* + MCP /mcp over one store) at {data_dir} ({items} live items) [build {build}]"
            );
        }
        Err(error) => {
            tracing::warn!(
                addr = %addr,
                error = %error,
                rest = "/v1/*",
                mcp = "/mcp",
                "amem listening (one listener: REST /v1/* + MCP /mcp); store identity unavailable"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;
    use std::sync::Mutex;

    /// `io::Write` sink appending into a shared buffer — lets a test
    /// subscriber capture what the identity line would render.
    #[derive(Clone)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Run `emit` under a `fmt` subscriber with `filter` capturing into a
    /// buffer; returns the captured output.
    fn captured(filter: tracing_subscriber::EnvFilter, emit: impl FnOnce()) -> String {
        let buffer: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(move || SharedSink(sink.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, emit);
        String::from_utf8(buffer.lock().unwrap().clone()).expect("captured log is UTF-8")
    }

    fn sample_stats() -> StoreStats {
        StoreStats {
            data_dir: Some("/abs/resolved/data".to_string()),
            db_file: Some("/abs/resolved/data/agent-memory.redb".to_string()),
            live_items: 444,
            was_healed: false,
        }
    }

    /// R13a acceptance test (spec-01 TDD contract): the filter the binary
    /// installs with NO logger env set enables INFO, so the identity line
    /// emits without the operator setting anything. Skips (loudly) when
    /// `RUST_LOG` is already set in the ambient environment — that is the
    /// override path, not the default this test asserts; the no-env default
    /// is additionally asserted unconditionally by
    /// [`default_filter_enables_info_identity_line`].
    #[test]
    fn startup_log_identity_emits_without_rust_log() {
        if std::env::var("RUST_LOG").is_ok() {
            eprintln!(
                "skipping: RUST_LOG is set in the ambient environment; \
                 the no-env default is asserted by \
                 default_filter_enables_info_identity_line"
            );
            return;
        }
        let out = captured(identity_filter(), || {
            log_identity("0.0.0.0:7420", &Ok(sample_stats()));
        });
        assert!(
            out.contains("amem listening"),
            "identity line missing: {out}"
        );
        assert!(
            out.contains("data_dir=/abs/resolved/data"),
            "resolved data dir missing from the identity line: {out}"
        );
        assert!(
            out.contains("live_items=444"),
            "live item count missing from the identity line: {out}"
        );
    }

    /// The default branch of [`identity_filter`] — the filter installed
    /// when `RUST_LOG` is unset — enables INFO, unconditionally (no
    /// ambient-env dependency).
    #[test]
    fn default_filter_enables_info_identity_line() {
        let out = captured(default_filter(), || {
            log_identity("0.0.0.0:7420", &Ok(sample_stats()));
        });
        assert!(
            out.contains("amem listening"),
            "identity line missing: {out}"
        );
        assert!(
            out.contains("data_dir=/abs/resolved/data"),
            "resolved data dir missing from the identity line: {out}"
        );
    }

    /// The default filter must not be error-only (the R13a defect was
    /// "present but suppressed"): a plain `info!` event gets through.
    #[test]
    fn default_filter_is_not_error_only() {
        let out = captured(default_filter(), || {
            tracing::info!("r13a probe-level-check");
        });
        assert!(
            out.contains("r13a probe-level-check"),
            "INFO suppressed by the default filter: {out}"
        );
    }
}
