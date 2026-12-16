//! Maintenance lease and store backup: a taken-over lease is not removed by its original holder,
//! the heartbeat guard drops promptly, and `backup_store_file` copies and checksums the store.

use std::path::PathBuf;

use agent_memory_core::maintenance::{Lease, backup_store_file};

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-lease-backup-{sub}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_lease_taken_over_is_not_removed_by_the_original_holder() {
    let dir = tmp("lease");
    let path = dir.join("maintenance.lock");
    let lease = Lease::acquire(&path).expect("acquire");
    // Simulate a takeover after the TTL: the file now carries another owner's nonce.
    std::fs::write(&path, "pid=999 since=0 nonce=someone-else\n").unwrap();
    drop(lease);
    assert!(
        path.exists(),
        "the original holder must not delete a lease another runner owns"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_lease_heartbeat_stops_promptly_on_drop() {
    let dir = tmp("hb");
    let path = dir.join("maintenance.lock");
    let lease = Lease::acquire(&path).expect("acquire");
    let hb = lease.start_heartbeat();
    let started = std::time::Instant::now();
    drop(hb);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "drop must not wait for the heartbeat period"
    );
    drop(lease);
    assert!(!path.exists(), "the owner's lease file is removed on drop");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backup_store_file_copies_and_checksums() {
    let dir = tmp("backup");
    let bytes = b"fake redb payload 0123456789";
    std::fs::write(dir.join("agent-memory.redb"), bytes).unwrap();
    let backup = backup_store_file(&dir).expect("backup");
    assert!(backup.exists(), "backup file exists: {}", backup.display());
    assert_eq!(
        std::fs::read(&backup).unwrap(),
        bytes,
        "backup content must equal the store file"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
