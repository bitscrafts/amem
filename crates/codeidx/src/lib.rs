//! Rust source extraction for amem's code graph (spec-33 / NEED-006).
//!
//! Pure: reads files, parses them with `syn`, returns facts. No store, no network, no node/python.
//! The identity rules are the spec's: a symbol is `module::path` inside its file (the store prefixes
//! `repo:path::`), never a line number and never a hash — line and hash are attributes here.
//!
//! What it extracts: definitions (fn, struct, enum, variant, trait, impl method, const, static, type,
//! mod), the calls each function makes (by final name; the store resolves them against the whole repo),
//! `use` imports, and enum variants as `case_of` their enum.

include!("lib_parts/part01.rs");
include!("lib_parts/part02.rs");
include!("lib_parts/part03.rs");
