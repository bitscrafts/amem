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
///
/// POINTED OUTPUT (user directive 2026-09-20: *"amem is a tool to be used by
/// models! so the output must have a pointed target!"*). A model reading this
/// does not want a description of a build — it wants to know **which field to
/// compare and what to do if it differs**. So the object carries, alongside the
/// facts, exactly two pointers:
///
/// - `check` — the one field a caller should compare against its expectation
///   (`build_id`), so a model does not have to guess among six fields.
/// - `hint` — the action, stated conditionally, including what `git_dirty`
///   means for trust. No inference required.
///
/// This mirrors the existing `store.note` convention (spec-01 R13c), which
/// reports a remedy rather than only a state — the same pointedness one level
/// down, where an empty store says what to check.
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
        // --- pointers: what to compare, and what to do about it ---
        "check": "build_id",
        "hint": identity_hint(),
    })
}

/// The actionable pointer that accompanies the identity facts.
///
/// Split out (and tested) because a pointer that does not name the concrete
/// field, or that omits the dirty-tree consequence, is decoration rather than
/// an instruction.
///
/// Written as proper prose (user, 2026-09-20: *"i dont have no problem with a
/// well written output!"*), while staying **one physical line per JSON object**
/// so the output remains machine-parseable — the two goals are compatible: good
/// English, no embedded newlines.
pub fn identity_hint() -> &'static str {
    if git_dirty() {
        // A dirty build is the dangerous case: it claims a commit hash but does
        // not correspond to that commit, so saying so is the whole point.
        "compare `build_id` against the build you expect; if it differs, a \
         different binary is serving — install the intended one and restart the \
         service. git_dirty=true: this build came from uncommitted changes, so it \
         does not correspond to git_hash and cannot be reproduced from a commit."
    } else {
        "compare `build_id` against the build you expect; if it differs, a \
         different binary is serving — install the intended one and restart the \
         service. git_dirty=false: this build corresponds exactly to git_hash."
    }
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

    /// THE POINTED-OUTPUT CONTRACT (user directive: *"amem is a tool to be used
    /// by models! so the output must have a pointed target!"*).
    ///
    /// A model must not have to guess which of six identity fields to compare,
    /// nor infer what a mismatch means. The object therefore has to name the
    /// field explicitly and state the action — and the hint must actually
    /// *match the state it is describing*: a dirty build that omits the dirty
    /// caveat, or a clean build that claims one, is worse than no hint.
    #[test]
    fn identity_points_the_reader_at_a_field_and_an_action() {
        let v = identity_json();

        // It must name the field to compare, and that field must exist.
        let check = v["check"].as_str().expect("`check` names the field");
        assert_eq!(check, "build_id", "the pointed field is build_id");
        assert!(
            !v[check].is_null(),
            "`check` names {check:?} but that field is absent from the object"
        );

        // And it must state what to do, not merely describe.
        let hint = v["hint"].as_str().expect("`hint` is present");
        assert!(hint.contains(check), "the hint must name the field: {hint}");
        assert!(
            hint.contains("restart") || hint.contains("install"),
            "the hint must name an action: {hint}"
        );

        // The hint must agree with the actual state. This is the assertion that
        // catches a hardcoded hint that has drifted from git_dirty().
        if git_dirty() {
            assert!(
                hint.contains("git_dirty=true"),
                "a dirty build must say so: {hint}"
            );
            // Wording-agnostic: the hint must convey that the build does not
            // correspond to the hash. Asserting the exact phrase made this test
            // fail on a reword ("does NOT" -> "does not"), which is a test bug:
            // the contract is the meaning, not the casing.
            let lower = hint.to_lowercase();
            assert!(
                lower.contains("does not correspond") || lower.contains("not correspond"),
                "a dirty build must warn it is not reproducible: {hint}"
            );
        } else {
            assert!(
                hint.contains("git_dirty=false"),
                "a clean build must say so: {hint}"
            );
        }
    }

    /// MODEL-PARSABLE OUTPUT (user directive: *"all output must be model
    /// parsable!"*).
    ///
    /// Every string this module emits has to survive a consumer that splits on
    /// whitespace, greps, or inlines it into a prompt. An embedded newline or
    /// tab inside a JSON string is a parsing hazard that a model will silently
    /// mis-read, so it is asserted against rather than reviewed by eye.
    #[test]
    fn no_output_string_contains_control_characters() {
        let v = identity_json();
        for (key, val) in v.as_object().expect("object") {
            if let Some(s) = val.as_str() {
                assert!(
                    !s.contains(['\n', '\r', '\t']),
                    "field {key:?} contains a newline/tab, which is not \
                     model-parsable: {s:?}"
                );
                assert!(
                    !s.chars().any(|c| c.is_control()),
                    "field {key:?} contains a control character: {s:?}"
                );
            }
        }
        // And the JSONL form must be exactly ONE line.
        let jsonl = identity_jsonl();
        assert_eq!(
            jsonl.lines().count(),
            1,
            "identity_jsonl must be a single line, got: {jsonl:?}"
        );
    }
}
