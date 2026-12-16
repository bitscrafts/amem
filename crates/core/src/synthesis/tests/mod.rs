use super::*;

use chrono::Utc;

pub(super) fn item(key: &str, topic: &str, content: &str, tags: &[&str]) -> MemoryItem {
    MemoryItem {
        key: key.to_string(),
        content: content.to_string(),
        metadata: Metadata {
            topic: topic.to_string(),
            related_topics: vec![],
            tags: tags.iter().map(|t| t.to_string()).collect(),
            scope: MemoryScope::Topic(topic.to_string()),
            timestamp: Utc::now(),
            importance: 0.5,
        },
    }
}

pub(super) fn fact(key: &str, topic: &str, content: &str) -> MemoryItem {
    item(key, topic, content, &[])
}

pub(super) fn synthesis_item(key: &str, topic: &str, depth: u8, cites: &[&str]) -> MemoryItem {
    let mut tags = vec![type_tag("synthesis"), format!("{DEPTH_TAG_PREFIX}{depth}")];
    for c in cites {
        tags.push(format!("{CITES_TAG_PREFIX}{c}"));
    }
    let tags_ref: Vec<&str> = tags.iter().map(|s| s.as_str()).collect();
    item(
        key,
        topic,
        "a synthesis body long enough to pass the minimum content length check for tests",
        &tags_ref,
    )
}

// -- R7: validate_draft ----------------------------------------------

pub(super) fn long_content(label: &str) -> String {
    format!(
        "This synthesis generalises the shared pattern across the cited items: {label}. \
         It is written long enough to pass the minimum synthesis content length check."
    )
}

pub(super) fn cluster3(topic: &str, concept: &str, depth: u8, members: Vec<MemoryItem>) -> Cluster {
    Cluster {
        topic: topic.to_string(),
        concept: concept.to_string(),
        depth,
        members,
    }
}

pub(super) fn three_fact_cluster() -> (Cluster, Vec<String>) {
    let members = vec![
        fact("f/a", "t", "alpha bravo charlie"),
        fact("f/b", "t", "alpha bravo delta"),
        fact("f/c", "t", "alpha bravo echo"),
    ];
    let keys = members.iter().map(|m| m.key.clone()).collect();
    (cluster3("t", "alpha", 1, members), keys)
}

// -- R4: select_clusters ----------------------------------------------

/// A word-like token free of digits, so the shape filter in
/// `graph::extract_concepts` never drops it and it never accidentally
/// forms a bigram with a neighbour we did not intend.
pub(super) fn word(i: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    let mut n = i;
    let mut s = String::new();
    loop {
        s.push(LETTERS[n % 26] as char);
        n /= 26;
        if n == 0 {
            break;
        }
    }
    // Pad so every token clears the >= 4 char / stopword filter.
    format!("{s}word")
}
mod part1;
