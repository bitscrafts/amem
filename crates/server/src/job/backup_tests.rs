//! Tests for `amem job backup`: retention (daily/weekly), manifest parsing, size and the
//! snapshot write path (without a running service the health fields are "unknown").

use super::*;
use crate::job::backup_snapshot::{SnapshotInfo, SnapshotSource};
use agent_memory_core::store::table_digest::{RedbTableDigester, TableDigester};

struct FakeSpace {
    free: u64,
    total: u64,
}
impl SpaceProbe for FakeSpace {
    fn free_and_total(&self, _dir: &Path) -> std::io::Result<(u64, u64)> {
        Ok((self.free, self.total))
    }
}

/// Test snapshot source: copies the (closed, consistent in tests) store file and reports the
/// items rows from its digests.
struct LocalSnapshot {
    src: std::path::PathBuf,
}
impl SnapshotSource for LocalSnapshot {
    fn snapshot(&self, dst: &Path, code: bool) -> Result<SnapshotInfo, String> {
        if code {
            // An empty code.redb beside the main store (the test store predates the split).
            let dir = dst.parent().ok_or("dst has no parent")?;
            let _cs = agent_memory_core::store::code_store::CodeRedbStore::open(dir)
                .map_err(|e| format!("code store: {e}"))?;
        } else {
            std::fs::copy(&self.src, dst).map_err(|e| format!("copy: {e}"))?;
        }
        let d = RedbTableDigester.digests(dst)?;
        Ok(SnapshotInfo {
            items_rows: d.get("items").map(|t| t.rows).unwrap_or(0),
            total_rows: d.values().map(|t| t.rows).sum(),
            dst_bytes: std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0),
        })
    }
}

fn mkgen(root: &Path, name: &str) {
    std::fs::create_dir_all(root.join(name)).unwrap();
}

#[test]
fn prune_keeps_newest_daily_and_weekly_generations() {
    let tmp = tempfile::tempdir().unwrap();
    for n in [
        "amem-20261201T000000Z",
        "amem-20261202T000000Z",
        "amem-20261203T000000Z",
        "amem-weekly-20261122T000000Z",
        "amem-weekly-20261129T000000Z",
        "amem-weekly-20261206T000000Z",
    ] {
        mkgen(tmp.path(), n);
    }
    let removed = prune_generations(tmp.path(), 2, 2);
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert!(tmp.path().join("amem-20261203T000000Z").is_dir());
    assert!(tmp.path().join("amem-20261202T000000Z").is_dir());
    assert!(!tmp.path().join("amem-20261201T000000Z").exists());
    assert!(tmp.path().join("amem-weekly-20261206T000000Z").is_dir());
    assert!(tmp.path().join("amem-weekly-20261129T000000Z").is_dir());
    assert!(!tmp.path().join("amem-weekly-20261122T000000Z").exists());
    // A non-generation directory is never touched.
    mkgen(tmp.path(), "keep-me");
    let removed = prune_generations(tmp.path(), 2, 2);
    assert!(removed.is_empty());
    assert!(tmp.path().join("keep-me").is_dir());
}

#[test]
fn sha256_and_manifest_helpers() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path().join("x");
    std::fs::write(&f, b"hello").unwrap();
    let h = sha256_file(&f).unwrap();
    assert_eq!(
        h,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    let m = tmp.path().join("MANIFEST.sha256");
    std::fs::write(&m, "generation=g\nlive_items=42\n").unwrap();
    assert_eq!(manifest_value(&m, "live_items").as_deref(), Some("42"));
    assert_eq!(manifest_value(&m, "build_id"), None);
}

#[test]
fn human_size_formats_units() {
    assert_eq!(human_size(512), "512.0B");
    assert_eq!(human_size(2048), "2.0K");
    assert!(human_size(1024 * 1024).ends_with("M"));
}

#[tokio::test]
async fn snapshot_writes_store_manifest_and_refuses_missing_store() {
    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let args = |dd: PathBuf| Args {
        data_dir: Some(dd),
        backup_root: Some(root.path().to_path_buf()),
        list: false,
        verify: false,
        verify_only: None,
        url: "http://127.0.0.1:1".into(),
        token: None,
    };
    // Missing store -> exit 1, nothing created.
    assert_eq!(run(args(data.path().to_path_buf())).await, 1);
    // Store + fulltext + llm config -> generation with manifest and checksums. The store is a
    // REAL (empty) redb file, so the spec-41 per-table digests are computed on a real database.
    drop(agent_memory_core::store::RedbStore::open(data.path()).expect("real redb store"));
    assert!(data.path().join("agent-memory.redb").is_file());
    std::fs::create_dir_all(data.path().join("fulltext")).unwrap();
    std::fs::write(data.path().join("fulltext/index"), b"idx").unwrap();
    std::fs::write(data.path().join("llm-config.json"), b"{}").unwrap();
    let space = FakeSpace {
        free: 1 << 50,
        total: 1 << 50,
    };
    let copier = StdSparseCopier::default();
    let digester = RedbTableDigester;
    let snapshot = LocalSnapshot {
        src: data.path().join("agent-memory.redb"),
    };
    let deps = Deps {
        space: &space,
        copier: &copier,
        digester: &digester,
        snapshot: &snapshot,
    };
    let code = run_with(args(data.path().to_path_buf()), &deps).await;
    assert_eq!(code, 0);
    let gens: Vec<PathBuf> = std::fs::read_dir(root.path())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    assert_eq!(gens.len(), 1);
    let g = &gens[0];
    assert!(g.join("agent-memory.redb").is_file());
    assert!(g.join("fulltext/index").is_file());
    assert!(g.join("llm-config.json").is_file());
    let manifest = std::fs::read_to_string(g.join("MANIFEST.sha256")).unwrap();
    assert!(manifest.contains("agent-memory.redb"), "{manifest}");
    assert!(
        manifest.contains("live_items=0"),
        "live_items is the snapshot's own items rows (empty seeded store): {manifest}"
    );
    assert!(manifest.contains("snapshot=service-export"), "{manifest}");
    assert!(
        manifest.contains("code_snapshot=service-export"),
        "{manifest}"
    );
    assert!(manifest.contains("code_digest.entity=0:"), "{manifest}");
    assert!(manifest.contains("build_id=unknown"), "{manifest}");
    // spec-41: sparse copy + per-table digests recorded on the copy.
    assert!(manifest.contains("redb_allocated_bytes="), "{manifest}");
    assert!(manifest.contains("redb_copy_written_bytes="), "{manifest}");
    assert!(manifest.contains("digest.items=0:"), "{manifest}");
    assert!(manifest.contains("digest.tag_index=0:"), "{manifest}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(g.join("llm-config.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(m, 0o600);
    }
}

#[tokio::test]
async fn list_mode_prints_generations() {
    let root = tempfile::tempdir().unwrap();
    mkgen(root.path(), "amem-20261217T000000Z");
    std::fs::write(
        root.path().join("amem-20261217T000000Z/MANIFEST.sha256"),
        "live_items=7\n",
    )
    .unwrap();
    let code = run(Args {
        data_dir: None,
        backup_root: Some(root.path().to_path_buf()),
        list: true,
        verify: false,
        verify_only: None,
        url: "http://127.0.0.1:1".into(),
        token: None,
    })
    .await;
    assert_eq!(code, 0);
}

#[tokio::test]
async fn run_with_refuses_low_free_space_without_creating_a_generation() {
    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    drop(agent_memory_core::store::RedbStore::open(data.path()).expect("real redb store"));
    let args = Args {
        data_dir: Some(data.path().to_path_buf()),
        backup_root: Some(root.path().to_path_buf()),
        list: false,
        verify: false,
        verify_only: None,
        url: "http://127.0.0.1:1".into(),
        token: None,
    };
    // Planted low free space: 1000 bytes total, 1 byte free -> reserve 100 -> REFUSE.
    let space = FakeSpace {
        free: 1,
        total: 1_000,
    };
    let copier = StdSparseCopier::default();
    let digester = RedbTableDigester;
    let snapshot = LocalSnapshot {
        src: data.path().join("agent-memory.redb"),
    };
    let deps = Deps {
        space: &space,
        copier: &copier,
        digester: &digester,
        snapshot: &snapshot,
    };
    let code = run_with(args, &deps).await;
    assert_eq!(code, 2, "guard refuses with exit 2");
    let gens = std::fs::read_dir(root.path()).unwrap().flatten().count();
    assert_eq!(
        gens, 0,
        "no generation directory is created when the guard refuses"
    );
}
