//! Persistent storage layer: `redb` table definitions ([`schema`]) and the
//! [`RedbStore`] CRUD/index-maintenance implementation built on top of
//! them. See `PLAN.md`'s "redb Schema" table for the full table list and
//! atomicity contract.

#[cfg(feature = "code-index")]
pub mod code_graph;
#[cfg(feature = "code-index")]
pub mod code_migration;
#[cfg(feature = "code-index")]
pub mod code_store;
pub mod rebuild;
pub mod rebuild_export;
pub mod redb_store;
pub mod schema;
pub mod table_digest;

pub use redb_store::{ArchiveCensus, ConditionalDelete, RedbStore};
