//! [`RedbStore`]: the `redb`-backed CRUD and archive-lifecycle
//! implementation described in `PLAN.md`'s "redb Schema" section.
//!
//! `redb` itself is a synchronous, embedded database (no async I/O), so
//! every method here is synchronous; [`crate::memory::AgentMemory`] is
//! responsible for wrapping calls into this module in `tokio::task::
//! block_in_place` where needed to avoid blocking the async executor on
//! larger writes/scans.

include!("redb_store_parts/part01.rs");
include!("redb_store_parts/part02.rs");
include!("redb_store_parts/part03.rs");
include!("redb_store_parts/part04.rs");
include!("redb_store_parts/part05.rs");
include!("redb_store_parts/part06.rs");
include!("redb_store_parts/part07.rs");
include!("redb_store_parts/part08.rs");
