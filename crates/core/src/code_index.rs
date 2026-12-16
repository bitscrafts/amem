//! The code graph (spec-33 / NEED-006): index a codebase into amem's own entity/relation tables.
//!
//! - It reads the WORKING TREE (an agent reads files on disk, not `HEAD`).
//! - A file whose bytes are unchanged is NOT parsed again: its facts come from the last index
//!   (`CODE_FILES`), so a warm re-index costs the hash of every file and nothing else.
//! - The store WRITE is a delta: only the rows whose file changed (or whose resolution changed) are
//!   deleted or inserted, and a run with nothing to change writes nothing at all.
//! - Identity is `repo:path` for a file and `repo:path::symbol_path` for a symbol — never a line,
//!   never a hash. Line and hash are attributes, so an edit moves them without orphaning an edge.
//! - Every fact a file contributes cites that file's item key, so the file OWNS its entities and
//!   relations and a re-index can replace exactly them.
//!
//! Resolution (calls, imports) crosses files, so it runs over the merged facts of every file on each
//! pass; parsing and writing are the incremental parts.

include!("code_index_parts/part01.rs");
include!("code_index_parts/part02.rs");
include!("code_index_parts/part03.rs");
