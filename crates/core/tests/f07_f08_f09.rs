//! F07/F08/F09 (Opus full-codebase review 2026-12-16) — regression tests.

use std::path::PathBuf;

use agent_memory_core::maintenance::{Lease, backup_store_file};

fn tmp(sub: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "amem-f789-{sub}-{}-{}",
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

#[cfg(feature = "code-index")]
#[test]
fn an_unparseable_file_keeps_its_previous_facts() {
    use agent_memory_core::code_index::index_repo;
    use agent_memory_core::store::RedbStore;

    let repo = tmp("repo-parse");
    let store_dir = tmp("store-parse");
    std::fs::write(repo.join("lib.rs"), "pub fn alpha() {}\n").unwrap();
    let store = RedbStore::open(&store_dir).unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents, _rels) = store.dump_entity_graph().unwrap();
    assert!(
        ents.iter()
            .any(|e| e.entity_type == "CODE_SYMBOL" && e.description.contains("alpha")),
        "the first index must contain the symbol"
    );

    // Break the file (new bytes -> new sha, parse error).
    std::fs::write(repo.join("lib.rs"), "pub fn alpha( { broken\n").unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents_after, _) = store.dump_entity_graph().unwrap();
    assert!(
        ents_after
            .iter()
            .any(|e| e.entity_type == "CODE_SYMBOL" && e.description.contains("alpha")),
        "an unparseable file must keep its previous facts (F07a)"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store_dir);
}

#[cfg(feature = "code-index")]
#[test]
fn a_changed_file_rewrites_its_symbol_descriptions() {
    use agent_memory_core::code_index::index_repo;
    use agent_memory_core::store::RedbStore;

    let repo = tmp("repo-line");
    let store_dir = tmp("store-line");
    std::fs::write(repo.join("lib.rs"), "pub fn beta() {}\n").unwrap();
    let store = RedbStore::open(&store_dir).unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents, _) = store.dump_entity_graph().unwrap();
    let before = ents
        .iter()
        .find(|e| e.description.contains("beta"))
        .map(|e| e.description.clone())
        .expect("beta present");

    // Move the symbol down by three lines (mtime changes, sha changes).
    std::fs::write(
        repo.join("lib.rs"),
        "// one\n// two\n// three\npub fn beta() {}\n",
    )
    .unwrap();
    index_repo(&store, &repo, "r").unwrap();
    let (ents2, _) = store.dump_entity_graph().unwrap();
    let after = ents2
        .iter()
        .find(|e| e.description.contains("beta"))
        .map(|e| e.description.clone())
        .expect("beta present after edit");
    assert_ne!(before, after, "F07b: the description must be rewritten");
    assert!(
        after.contains(":4"),
        "the new line number must be recorded: {after}"
    );
    let _ = std::fs::remove_dir_all(&repo);
    let _ = std::fs::remove_dir_all(&store_dir);
}

/// F08: a 402 (or a quota-worded 429) aborts immediately with the provider's body in the error —
/// it must not be retried, and "payment past due" must reach the caller/log instead of "HTTP 402".
#[tokio::test]
async fn llm_payment_refusal_aborts_with_the_body() {
    use agent_memory_core::llm::{LlmApi, LlmConfig, OllamaClient};
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let count_thread = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { break };
            count_thread.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf);
            let body =
                r#"{"error":{"message":"payment past due - update your billing at ollama.com"}}"#;
            let resp = format!(
                "HTTP/1.1 402 Payment Required\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });

    let cfg = LlmConfig {
        base_url: format!("http://{addr}"),
        model: "test-model".into(),
        api_key: None,
        api: LlmApi::Ollama,
        timeout_secs: 5,
        max_retries: 3,
        max_concurrent: 1,
        num_predict: 16,
        think: Some(false),
    };
    let client = OllamaClient::new(cfg).expect("client");
    let started = std::time::Instant::now();
    let err = client
        .complete("system", "user")
        .await
        .expect_err("402 must be an error");
    let msg = err.to_string();
    assert!(msg.contains("402"), "status in the error: {msg}");
    assert!(
        msg.contains("payment past due"),
        "body snippet in the error: {msg}"
    );
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "must not retry a payment refusal"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "no backoff sleep on a payment refusal"
    );
}
