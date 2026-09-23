//! Proves the C64 fix: `test_support::tmp_workspace` directories actually
//! get removed, including the case that caused the original 7.3 GB leak —
//! a test that panics after creating its workspace.
//!
//! See the design rationale in `test_support.rs`'s module docs (why a
//! process-exit sweep was chosen over a per-call `Drop` guard).

mod test_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

/// `sweep_registered_workspaces()` is intentionally global (it is exactly
/// what the real `atexit` hook calls at true process exit, when no test
/// could still be running). Calling it *mid-suite*, as every test in this
/// file does to make the sweep observable without waiting for process
/// exit, is only safe if no other test in this same binary is concurrently
/// holding a directory the sweep doesn't know is still in use. `cargo
/// test` runs `#[test]` fns in this file in parallel by default, so these
/// tests serialize against each other here — that is a property of these
/// tests exercising the sweep directly, not a constraint on
/// `tmp_workspace`/`sweep_registered_workspaces` themselves.
fn test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// The straightforward case: sweeping removes a directory created by
/// `tmp_workspace`. This is the "create → drop → assert absent" check the
/// brief asks for, adapted to this design's cleanup trigger (an explicit
/// sweep call, which is exactly what the registered `atexit` hook invokes
/// at real process exit) rather than a `Drop` impl.
#[test]
fn sweep_removes_a_registered_workspace() {
    let _guard = test_lock().lock().unwrap_or_else(|p| p.into_inner());
    let dir = test_support::tmp_workspace("c64-sweep-basic");
    assert!(
        dir.is_dir(),
        "tmp_workspace must create the directory it returns"
    );

    test_support::sweep_registered_workspaces();

    assert!(
        !dir.exists(),
        "sweep_registered_workspaces must remove the directory tmp_workspace created"
    );
}

/// The case that actually produced the 7.3 GB leak: a test panics
/// somewhere after calling `tmp_workspace`. `cargo test`'s harness runs
/// each `#[test]` under `catch_unwind`, so we reproduce that here directly
/// instead of adding a second, deliberately-failing `#[test]` function
/// (which would make the suite red). The registration happens before the
/// simulated panic; unwinding through the rest of the closure must not
/// prevent the later sweep from still finding and removing the directory.
#[test]
fn sweep_still_removes_the_workspace_after_a_panic() {
    let _guard = test_lock().lock().unwrap_or_else(|p| p.into_inner());
    let dir = test_support::tmp_workspace("c64-panic-survives");
    assert!(dir.is_dir());

    let unwound = std::panic::catch_unwind(|| {
        panic!(
            "simulated test failure — happens after workspace creation, like the real C22/C55 failures did"
        );
    });
    assert!(
        unwound.is_err(),
        "expected the simulated panic to actually unwind"
    );

    test_support::sweep_registered_workspaces();

    assert!(
        !dir.exists(),
        "a panic occurring after tmp_workspace() must not prevent the later sweep from removing its directory"
    );
}

/// Registration happens behind a `Mutex`, and `cargo test` runs tests from
/// a thread pool — confirm concurrent `tmp_workspace` calls from multiple
/// threads all land in the registry safely and are all removed by a single
/// sweep, with no directory left behind and no panic/poisoning.
#[test]
fn concurrent_registrations_are_all_swept() {
    let _guard = test_lock().lock().unwrap_or_else(|p| p.into_inner());
    let created = Arc::new(Mutex::new(Vec::new()));
    let counter = Arc::new(AtomicUsize::new(0));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let created = Arc::clone(&created);
            let counter = Arc::clone(&counter);
            thread::spawn(move || {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let dir = test_support::tmp_workspace(&format!("c64-concurrent-{n}"));
                created.lock().unwrap().push(dir);
            })
        })
        .collect();
    for h in handles {
        h.join().expect("worker thread must not panic");
    }

    let created = created.lock().unwrap().clone();
    assert_eq!(created.len(), 8);
    for dir in &created {
        assert!(dir.is_dir(), "{} should have been created", dir.display());
    }

    test_support::sweep_registered_workspaces();

    for dir in &created {
        assert!(!dir.exists(), "{} should have been swept", dir.display());
    }
}
