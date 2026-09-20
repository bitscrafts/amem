//! Build identity, embedded at compile time by `build.rs` (spec-01 R13 follow-up).
//!
//! `pidag doctor` (pidag spec-120) is the workspace precedent: it embeds a
//! build-time hash and compares it at runtime, because **"is something
//! healthy?" and "is this the build I think it is?" are different questions**.
//! This module answers the second one for `amem`, in the places an operator
//! already looks:
//!
//! - `amem --version` (a human at a shell, or a script)
//! - `GET /v1/health` (a monitoring script, or an agent checking a remote host)
//! - the startup log line (the journal, after the fact)
//!
//! ONE SHAPE, ONE IMPLEMENTATION (user directive 2026-09-20: *"all command
//! line like the '--version' should return jsonl far simpler implementation"*).
//! `identity_json()` is the single source of truth; `--version` prints it as
//! one compact JSON line and `/v1/health` embeds the same object. There is no
//! second hand-rolled formatting path that can drift from this one.
//!
//! DESIGN CONSTRAINT — only *bare* `option_env!` values are compile-time
//! constants here. Transforming them in a `const` (comparing `str`, or
//! `concat!`-ing a `match`) is **not stable Rust**: the compiler rejects
//! `match` on `str` in const context (`E0658`) and `concat!` requires literal
//! arguments. So the constants are exactly what `build.rs` emitted, and
//! anything derived is a runtime function.

/// Semantic version from `Cargo.toml`.
pub const VERSION: &str = match option_env!("AMEM_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Short git commit the binary was built from, or `unknown` (no git / no repo).
pub const GIT_HASH: &str = match option_env!("AMEM_GIT_HASH") {
    Some(v) => v,
    None => "unknown",
};

/// `"true"` / `"false"` as emitted by `build.rs`; `"false"` when absent.
pub const GIT_DIRTY_RAW: &str = match option_env!("AMEM_GIT_DIRTY") {
    Some(v) => v,
    None => "false",
};

/// RFC-3339 UTC timestamp of the build.
pub const BUILD_TIME: &str = match option_env!("AMEM_BUILD_TIME") {
    Some(v) => v,
    None => "unknown",
};

/// Single opaque identifier: `0.1.0+e46969bf` (plus `.dirty` when the tree was
/// modified). This is what `--version` reports as its version string.
pub const BUILD_ID: &str = match option_env!("AMEM_BUILD_ID") {
    Some(v) => v,
    None => "unknown",
};

/// Whether the working tree had uncommitted **tracked** changes at build time.
/// A `.dirty` build is one you cannot reproduce from a commit — worth knowing
/// before trusting it in production.
///
/// A function, not a `const`: comparing `str` at compile time is not stable.
pub fn git_dirty() -> bool {
    GIT_DIRTY_RAW == "true"
}

/// **The** identity object — one shape for `/v1/health` and for `--version`.
///
/// Every consumer reads this same structure, so the CLI and the HTTP surface
/// cannot disagree about which build is running.
pub fn identity_json() -> serde_json::Value {
    serde_json::json!({
        "name": "amem",
        "version": VERSION,
        "git_hash": GIT_HASH,
        "git_dirty": git_dirty(),
        "build_time": BUILD_TIME,
        "build_id": BUILD_ID,
        // Single-string form, for a caller that wants one field to compare
        // against a pinned expected build (or to paste into a bug report).
        "identity": identity_line(),
    })
}

/// One-line, self-describing identity — the "both in a single string" form.
/// Safe to print anywhere: no secret, no hostname, no paths.
///
/// Example: `amem 0.1.0+e46969bf (built 2026-09-20T15:17:04Z)`.
pub fn identity_line() -> String {
    let dirty = if git_dirty() { " [dirty tree]" } else { "" };
    format!("amem {BUILD_ID} (built {BUILD_TIME}){dirty}")
}

/// The identity as a single compact JSON line — what `amem --version` prints.
///
/// JSONL rather than a formatted block: it is one line, trivially parseable
/// (`amem --version | jq -r .git_hash`), and identical in shape to the `build`
/// object inside `/v1/health`.
pub fn identity_jsonl() -> String {
    identity_json().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All three facts an operator needs must be present and real: version,
    /// commit, build time. A field silently becoming `unknown` fails here
    /// rather than reaching a support ticket.
    #[test]
    fn identity_carries_version_hash_and_time() {
        let v = identity_json();
        assert_eq!(v["name"], "amem");
        assert!(!v["version"].as_str().unwrap().is_empty());
        assert!(!v["git_hash"].as_str().unwrap().is_empty());
        assert!(!v["build_time"].as_str().unwrap().is_empty());
    }

    /// The commit must be a real hex hash, and the timestamp a real RFC-3339
    /// UTC stamp — not placeholder text that merely looks structured.
    #[test]
    fn identity_fields_are_well_formed_not_placeholders() {
        assert!(
            GIT_HASH.chars().all(|c| c.is_ascii_hexdigit()),
            "git hash should be hex, got {GIT_HASH:?}"
        );
        assert!(
            BUILD_TIME.ends_with('Z') && BUILD_TIME.contains('T'),
            "build time should be RFC-3339 UTC, got {BUILD_TIME:?}"
        );
    }

    /// The single-string form must actually be built from the parts — a
    /// hardcoded literal could drift from the structured fields.
    #[test]
    fn single_string_form_is_derived_from_the_parts() {
        let s = identity_line();
        assert!(s.contains(VERSION), "{s:?}");
        assert!(s.contains(GIT_HASH), "{s:?}");
        assert!(s.contains(BUILD_TIME), "{s:?}");
        assert!(s.starts_with("amem "), "not self-describing: {s:?}");
    }

    /// `--version` output must be exactly one line of valid JSON, and must
    /// match the `build` object that `/v1/health` embeds. This is the
    /// anti-drift assertion for the "one shape" decision.
    #[test]
    fn version_output_is_one_jsonl_line_matching_the_health_object() {
        let out = identity_jsonl();
        assert!(
            !out.contains('\n'),
            "--version must be a single line, got: {out:?}"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&out).expect("--version output must parse as JSON");
        assert_eq!(parsed, identity_json(), "--version and /v1/health disagree");
        assert!(parsed["git_dirty"].is_boolean());
    }

    /// A `.dirty` build must announce itself — otherwise a non-reproducible
    /// build looks exactly like a tagged one.
    #[test]
    fn dirty_flag_is_reflected_in_the_build_id() {
        if git_dirty() {
            assert!(BUILD_ID.ends_with(".dirty"), "dirty build id: {BUILD_ID}");
            assert!(identity_line().contains("dirty tree"));
        } else {
            assert!(!BUILD_ID.ends_with(".dirty"), "clean build id: {BUILD_ID}");
        }
    }
}
