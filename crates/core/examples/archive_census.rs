//! archive_census — read-only census of the `ARCHIVE` table (register C77).
//!
//! WHY THIS EXISTS
//!   spec-08's E0 requires a census of the archive before any eviction work is
//!   considered safe: how many rows exist, how old they are, and how many keys
//!   sit in BOTH `ITEMS` and `ARCHIVE` (the precondition for C77's silent
//!   overwrite). None of that was obtainable — `ArchiveEnvelope` is private and
//!   no accessor surfaced its timestamp — so every statement about the archive's
//!   size was an unmeasured claim. This probe is that measurement.
//!
//! WHAT IT IS NOT
//!   It reads and prints. It writes nothing, deletes nothing, and does not open
//!   the store for mutation beyond what `RedbStore::open` itself does (register
//!   C73: `Database::create` rewrites metadata on open, so run this against a
//!   COPY, never the live data dir).
//!
//! Usage:
//!   archive_census <data_dir> [--json]
//!
//! Exit: 0 on success · 1 on failure to open.

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = match args.next() {
        Some(d) => PathBuf::from(d),
        None => {
            eprintln!("usage: archive_census <data_dir> [--json]");
            std::process::exit(1);
        }
    };
    let as_json = args.any(|a| a == "--json");

    let store = match agent_memory_core::store::RedbStore::open(&dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot open store at {}: {e}", dir.display());
            std::process::exit(1);
        }
    };

    let census = match store.archive_census() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("archive_census failed: {e}");
            std::process::exit(1);
        }
    };

    if as_json {
        match serde_json::to_string_pretty(&census) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("serialize failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // Machine-parsable `key<TAB>value` lines, matching no_loss_gate.rs, so the
    // output can be diffed across runs without parsing prose.
    println!("archive_rows\t{}", census.rows);
    println!("archive_unreadable\t{}", census.unreadable);
    println!("live_and_archived\t{}", census.live_and_archived);
    // NOT proof of a past overwrite (C77) — see ArchiveCensus::overwrite_suspects'
    // doc comment. A matching timestamp is a suspect signature, consistent
    // with archive-restore-archive having happened, but equally consistent
    // with an innocent coincidence.
    println!("overwrite_suspects\t{}", census.overwrite_suspects);
    match census.oldest_archived_at {
        Some(t) => println!("oldest_archived_at\t{}", t.to_rfc3339()),
        None => println!("oldest_archived_at\t(none)"),
    }
    match census.newest_archived_at {
        Some(t) => println!("newest_archived_at\t{}", t.to_rfc3339()),
        None => println!("newest_archived_at\t(none)"),
    }
    println!("days_with_archive\t{}", census.per_date.len());
    for (day, n) in &census.per_date {
        println!("per_date\t{day}\t{n}");
    }
}
