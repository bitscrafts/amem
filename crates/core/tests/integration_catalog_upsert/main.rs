//! Integration tests for catalog, upsert, lint, and search_with_type functionality.

use agent_memory_core::config::{MemoryConfig, VectorBackendKind};
use agent_memory_core::embedder::MockEmbedder;
use agent_memory_core::memory::AgentMemory;
use agent_memory_core::types::{LintIssueKind, MemoryScope, Metadata};
use chrono::{Duration, Utc};
mod part1;
mod part2;
#[path = "../test_support.rs"]
mod test_support;
