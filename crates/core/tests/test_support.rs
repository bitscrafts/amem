//! Shared test support for `agent-memory-core`'s integration tests.
//!
//! Per this workspace's testing standard (see the project root `CLAUDE.md`
//! "Testing Standards" section and this crate's `../CLAUDE.md` "Testing
//! Rules"), every test that touches the filesystem must use a workspace
//! path under this crate's `_tmp/` directory — never system `/tmp`.
//!
//! ## C64 — the test-workspace leak
//!
//! `tmp_workspace` used to create a directory and never remove it, so every
//! `cargo test` run left another set behind (`crates/core/_tmp/tests/`
//! reached 7.3 GB / 4,558 directories before this was noticed). The fix
//! below is a **process-exit sweep**, not a per-call `Drop` guard.
//!
//! A `Drop` guard was the first design considered, but it does not compose
//! with how this crate's tests are actually written: several files have a
//! `make_memory(name) -> AgentMemory` (or `-> MemoryConfig`) helper that
//! calls `tmp_workspace` internally and returns only the constructed value,
//! not the path. A guard owned by that helper's local variable would be
//! dropped — and the directory removed — the instant the helper returns,
//! while the caller still has the whole rest of the test to run against it.
//! Making that safe would mean changing every such helper's return type to
//! also hand back the guard, and updating every call site that destructures
//! it — for what the brief calls "honest and minimal" churn, that is neither.
//!
//! Instead, every directory `tmp_workspace` creates is pushed onto a
//! process-global registry, and an `atexit` hook (registered once, via raw
//! libc — this crate does not otherwise depend on `libc`, and pulling in a
//! dedicated ctor/dtor crate for one hook felt like more dependency than the
//! problem warrants) sweeps and removes everything still registered when the
//! test binary's process exits normally.
//!
//! Why this is safe for the two failure modes that actually matter:
//! - **A test panics**: `cargo test`'s harness runs each test under
//!   `catch_unwind`, so a panicking test does not abort the process — the
//!   binary keeps running the remaining tests and then exits normally,
//!   which still fires the `atexit` hook. This is precisely the case that
//!   caused the 7.3 GB leak (failing tests re-run over and over), so it is
//!   the case this fix is judged on.
//! - **Parallel tests**: the sweep only runs once, after the test harness
//!   has already joined every test thread in the binary (that happens
//!   before `main` returns, which is what triggers `atexit`). No directory
//!   is ever removed while another test in the same process could still be
//!   using it. Different test *binaries* (one per integration-test file)
//!   never interfere since each only ever registers and sweeps its own
//!   uniquely-named (UUID-suffixed) directories.
//!
//! What this does **not** cover, honestly: `std::process::abort`, a raw
//! `SIGKILL`, or a segfault skip `atexit` entirely, same as any Drop-based
//! guard would be skipped by `mem::forget` or those same signals. Given the
//! actual failure mode observed (ordinary panics, not process kills), that
//! gap is acceptable.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

// The C runtime's exit-handler registration. `agent-memory-core` does not
// otherwise depend on `libc`; this one binding is narrower than adding the
// whole crate (or a ctor/dtor crate) just to hook process exit once.
unsafe extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}

extern "C" fn sweep_at_exit() {
    sweep_registered_workspaces();
}

fn registry() -> &'static Mutex<Vec<PathBuf>> {
    static REGISTRY: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        // SAFETY: `sweep_at_exit` takes no arguments, returns nothing, and
        // only locks + drains the `Mutex` this closure returns, so it is
        // sound to invoke from the C runtime's exit sequence. `atexit`
        // itself just appends the function pointer to that sequence.
        unsafe {
            atexit(sweep_at_exit);
        }
        Mutex::new(Vec::new())
    })
}

/// Remove every directory registered by [`tmp_workspace`] so far and empty
/// the registry. Installed as this process's `atexit` hook on first use, so
/// production code never needs to call this directly — it is `pub` only so
/// tests can invoke the sweep synchronously instead of waiting for process
/// exit (see `test_support_cleanup.rs`).
pub fn sweep_registered_workspaces() {
    let mut dirs = registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for dir in dirs.drain(..) {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Create (and return) a fresh, uniquely-named directory under
/// `crates/core/_tmp/tests/<name>-<uuid>/` for a single test's
/// isolated workspace (redb file, tantivy index dir, concept graph
/// snapshot, etc).
///
/// `name` should be a short, descriptive slug (e.g. the test function
/// name) — a random UUID is appended so parallel `cargo test` runs and
/// repeated local runs never collide. The directory is removed
/// automatically when the process exits — see the module docs above for
/// why that is done via a process-exit sweep rather than a `Drop` guard.
pub fn tmp_workspace(name: &str) -> PathBuf {
    let unique = uuid::Uuid::new_v4();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("_tmp")
        .join("tests")
        .join(format!("{name}-{unique}"));
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("failed to create test workspace {}: {e}", dir.display()));
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(dir.clone());
    dir
}
