use super::*;

/// END-TO-END through `AgentMemory`: an item must be findable by a TAG after the
/// real store path indexes it.
///
/// FALSIFICATION FOUND THIS GAP: mutating `memory.rs` so the store path passed
/// `&[]` instead of the item's tags left every other test GREEN, because they
/// call `FulltextIndex::index_item` directly. The unit tests prove the FIELD
/// works; only this proves the STORE actually populates it. A fix wired at the
/// library but not at the call site is a fix that does nothing in production.
mod store_path {
    use super::tmp;
    use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
    use agent_memory_core::embedder::MockEmbedder;
    use agent_memory_core::types::{MemoryItem, MemoryScope, Metadata};

    fn config_for(dir: std::path::PathBuf) -> MemoryConfig {
        MemoryConfig {
            data_dir: dir,
            embedding_dim: 8,
            calibration_sample_size: 4,
            vector_backend: VectorBackendKind::Hnsw,
            concept_graph_enabled: true,
        }
    }

    #[test]
    fn an_item_stored_through_agent_memory_is_findable_by_its_tag() {
        let dir = tmp("storepath");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let embedder = Box::new(MockEmbedder::new(8));
            let mem =
                agent_memory_core::memory::AgentMemory::new(config_for(dir.clone()), embedder)
                    .await
                    .unwrap();

            // The tag is distinctive and appears NOWHERE in the content or the
            // key, so only tag indexing can make this item findable by it.
            let tag = "uniquetagterm";
            let it = MemoryItem {
                key: "probe/plain-key-name".to_string(),
                content: "ordinary prose with no distinctive words at all".to_string(),
                metadata: Metadata {
                    topic: "probe".to_string(),
                    related_topics: vec![],
                    tags: vec![tag.to_string(), "type:finding".to_string()],
                    scope: MemoryScope::Topic("probe".to_string()),
                    timestamp: chrono::Utc::now(),
                    importance: 0.5,
                },
            };
            assert!(
                !it.content.contains(tag),
                "PRECONDITION: tag absent from content"
            );
            assert!(!it.key.contains(tag), "PRECONDITION: tag absent from key");

            mem.upsert_insight(it).await.unwrap();
            mem.flush().await.unwrap();

            let hits = mem.retrieve_semantic(Some("probe"), tag, 10).await.unwrap();
            let keys: Vec<String> = hits.into_iter().map(|(i, _)| i.key).collect();
            assert!(
                keys.contains(&"probe/plain-key-name".to_string()),
                "the store path must index tags, or a tag-only query finds nothing; got {keys:?}"
            );
            Ok::<_, agent_memory_core::error::Error>(())
        })
        .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_stale_index_version_forces_a_rebuild() {
    // FOUND BY A DEPLOY GAP: fix (c) changed what is WRITTEN into the index (tags
    // in `key_terms`) without changing the SCHEMA, so nothing triggered a rebuild
    // and the existing index kept serving stale contents — tags would never have
    // become searchable in production. The deploy verification printed "no rebuild
    // line", which was the bug announcing itself.
    //
    // So the contents version is a first-class signal, independent of the schema.
    let dir = tmp("version");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        ft.index_item("t/a/one", "content", &["tagword".to_string()])
            .unwrap();
        ft.commit().unwrap();
        ft.stamp_version();
        // A brand-new index legitimately reports reindex_required (never
        // populated); this test is about the CONTENTS version, so the meaningful
        // check is on a REOPEN of a populated index.
    }
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        assert!(
            !ft.reindex_required(),
            "PRECONDITION: a populated, stamped index is current"
        );
    }

    // Corrupt the marker to simulate an index built by an older CONTENTS version.
    let marker = dir.join("fulltext").join("amem-index-version");
    assert!(marker.exists(), "the version marker must be written");
    std::fs::write(&marker, "1").unwrap();

    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(
        ft2.reindex_required(),
        "an index stamped with an older CONTENTS version must be rebuilt"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_version_marker_is_written_and_current_after_population() {
    // The complement: after the rebuild + stamp, a further open must NOT rebuild,
    // or every startup would be O(corpus).
    let dir = tmp("versionok");
    {
        let ft = FulltextIndex::open_or_create(&dir).unwrap();
        ft.index_item("t/a/one", "content", &[]).unwrap();
        ft.commit().unwrap();
        ft.stamp_version();
    }
    let ft2 = FulltextIndex::open_or_create(&dir).unwrap();
    assert!(!ft2.reindex_required(), "a stamped index must be current");
    let hits: Vec<String> = ft2
        .search("content", 10)
        .unwrap()
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    assert!(
        hits.contains(&"t/a/one".to_string()),
        "and still searchable; got {hits:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
