//! Read-only per-table size report for a COPY of a redb store (DEF-054b measurement, 2026-12-18).
//!
//! Usage: cargo run -p agent-memory-core --example redb_table_stats -- <path-to-copy.redb>
//!
//! REFUSES to open a file that a writer holds (redb takes its own lock), so it can never touch the
//! live store. Prints the file's apparent size, the database-level stats from a write transaction
//! (no commit happens) and one row per table/multimap table: entry count, leaf/branch pages,
//! stored bytes, metadata bytes and fragmented bytes. This is the measurement the Opus
//! production-readiness review asked for (2026-12-18) to attribute the 0.54 GB -> 4.29 GB growth
//! and to predict what a rebuild would reclaim.

use redb::{MultimapTableHandle, ReadableTableMetadata, TableHandle};
use std::path::PathBuf;

fn main() {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            eprintln!("usage: redb_table_stats <copy.redb>");
            std::process::exit(2);
        });
    let file_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let db = match redb::Database::open(&path) {
        Ok(db) => db,
        Err(e) => {
            // A locked file means the store is in use: refuse rather than wait or copy it.
            eprintln!(
                "REFUSE: cannot open {} ({e}); pass a COPY, never the live store",
                path.display()
            );
            std::process::exit(3);
        }
    };
    println!("file={} apparent_bytes={}", path.display(), file_len);
    {
        let wtxn = match db.begin_write() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("ERROR: begin_write failed: {e}");
                std::process::exit(4);
            }
        };
        match wtxn.stats() {
            Ok(s) => println!(
                "database allocated_pages={} page_size={} leaf_pages={} branch_pages={} stored_bytes={} metadata_bytes={} fragmented_bytes={} tree_height={}",
                s.allocated_pages(),
                s.page_size(),
                s.leaf_pages(),
                s.branch_pages(),
                s.stored_bytes(),
                s.metadata_bytes(),
                s.fragmented_bytes(),
                s.tree_height(),
            ),
            Err(e) => eprintln!("ERROR: wtxn.stats: {e}"),
        }
        // No commit: dropping the txn discards it (the write lock is released).
        drop(wtxn);
    }
    let rtxn = match db.begin_read() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("ERROR: begin_read failed: {e}");
            std::process::exit(4);
        }
    };
    println!(
        "kind\ttable\tentries\tleaf_pages\tbranch_pages\tstored_bytes\tmetadata_bytes\tfragmented_bytes\ttree_height"
    );
    match rtxn.list_tables() {
        Ok(iter) => {
            for h in iter {
                let name = h.name().to_string();
                match rtxn.open_untyped_table(h) {
                    Ok(t) => {
                        let st = t.stats().ok();
                        let len = t.len().unwrap_or(0);
                        let f =
                            |v: Option<u64>| v.map(|x| x.to_string()).unwrap_or_else(|| "?".into());
                        println!(
                            "table\t{name}\t{len}\t{}\t{}\t{}\t{}\t{}\t{}",
                            f(st.as_ref().map(|s| s.leaf_pages())),
                            f(st.as_ref().map(|s| s.branch_pages())),
                            f(st.as_ref().map(|s| s.stored_bytes())),
                            f(st.as_ref().map(|s| s.metadata_bytes())),
                            f(st.as_ref().map(|s| s.fragmented_bytes())),
                            st.as_ref().map(|s| s.tree_height()).unwrap_or(0),
                        );
                    }
                    Err(e) => println!("table\t{name}\tERROR {e}"),
                }
            }
        }
        Err(e) => eprintln!("ERROR: list_tables: {e}"),
    }
    match rtxn.list_multimap_tables() {
        Ok(iter) => {
            for h in iter {
                let name = h.name().to_string();
                match rtxn.open_untyped_multimap_table(h) {
                    Ok(t) => {
                        let st = t.stats().ok();
                        let len = t.len().unwrap_or(0);
                        let f =
                            |v: Option<u64>| v.map(|x| x.to_string()).unwrap_or_else(|| "?".into());
                        println!(
                            "multimap\t{name}\t{len}\t{}\t{}\t{}\t{}\t{}\t{}",
                            f(st.as_ref().map(|s| s.leaf_pages())),
                            f(st.as_ref().map(|s| s.branch_pages())),
                            f(st.as_ref().map(|s| s.stored_bytes())),
                            f(st.as_ref().map(|s| s.metadata_bytes())),
                            f(st.as_ref().map(|s| s.fragmented_bytes())),
                            st.as_ref().map(|s| s.tree_height()).unwrap_or(0),
                        );
                    }
                    Err(e) => println!("multimap\t{name}\tERROR {e}"),
                }
            }
        }
        Err(e) => eprintln!("ERROR: list_multimap_tables: {e}"),
    }
}
