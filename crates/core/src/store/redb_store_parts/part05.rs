/// Decode raw little-endian `f32` bytes back into an embedding.
///
/// Returns `None` when `bytes.len()` is not a multiple of 4 — the only
/// structural corruption this fixed encoding can detect. Dimension
/// validation against `MemoryConfig::embedding_dim` happens at the
/// `AgentMemory::new` rebuild site, which knows the expected dimension.
fn decode_vector(bytes: &[u8]) -> Option<Vec<f32>> {
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut embedding = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        // as_chunks::<4>() yields &[u8; 4] directly (len already proven a
        // multiple of 4 above), so no try_into is needed.
        embedding.push(f32::from_le_bytes(*chunk));
    }
    Some(embedding)
}

/// Remove all index entries that belong to `item` from the provided open
/// table handles. Called from both `store_item` (before re-inserting) and
/// `archive_item`.
fn remove_item_index_entries(
    item: &MemoryItem,
    topic_table: &mut redb::MultimapTable<'_, &str, &str>,
    global_table: &mut redb::Table<'_, &str, ()>,
    shared_table: &mut redb::MultimapTable<'_, &str, &str>,
    tag_table: &mut redb::MultimapTable<'_, &str, &str>,
) -> Result<()> {
    // Remove provenance-topic index entry.
    topic_table.remove(item.metadata.topic.as_str(), item.key.as_str())?;

    // Remove scope-specific index entries.
    match &item.metadata.scope {
        MemoryScope::Topic(t) if t != &item.metadata.topic => {
            topic_table.remove(t.as_str(), item.key.as_str())?;
        }
        MemoryScope::Topic(_) => {}
        MemoryScope::Global => {
            global_table.remove(item.key.as_str())?;
        }
        MemoryScope::Shared(topics) => {
            for t in topics {
                shared_table.remove(t.as_str(), item.key.as_str())?;
            }
        }
    }

    // Remove tag index entries.
    for tag in &item.metadata.tags {
        tag_table.remove(tag.as_str(), item.key.as_str())?;
    }

    Ok(())
}
