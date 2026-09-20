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
//! ONE SHAPE, ONE IMPLEMENTATION. `identity_json()` is the single source of
//! truth: `/v1/health` embeds that object under `build`, and `--version`
//! renders the *same* object as tab-separated `key<TAB>value` lines (with
//! `--json` for the raw object). The renderings differ; the data cannot, which
//! is asserted by tests comparing them field for field.
//!
//! DESIGN CONSTRAINT — only *bare* `option_env!` values are compile-time
//! constants here. Transforming them in a `const` (comparing `str`, or
//! `concat!`-ing a `match`) is **not stable Rust**: the compiler rejects
//! `match` on `str` in const context (`E0658`) and `concat!` requires literal
//! arguments. So the constants are exactly what `build.rs` emitted, and
//! anything derived is a runtime function.

use serde_json::json;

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

/// The identity object, with keys in a deliberate reading order.
///
/// `serde_json`'s `Map` is a BTreeMap by default (alphabetical), which is fine
/// for machines but reads badly on screen: `build_id` before `name`, `hint`
/// buried between `git_hash` and `identity`. Emitting an explicitly ordered
/// object means the human-facing output leads with what the tool is, then what
/// it is running, then what to check — while remaining an ordinary JSON object
/// that a model or `jq` parses unchanged.
fn ordered_identity() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("name", json!(VERSION_NAME)),
        ("version", json!(VERSION)),
        ("build_id", json!(BUILD_ID)),
        ("identity", json!(identity_line())),
        ("git_hash", json!(GIT_HASH)),
        ("git_dirty", json!(git_dirty())),
        ("build_time", json!(BUILD_TIME)),
        ("check", json!("build_id")),
        ("hint", json!(identity_hint())),
    ]
}

/// Build a JSON object from ordered pairs.
///
/// `serde_json::Map` collects `(String, Value)` — not `(&str, Value)` — so the
/// keys are converted here rather than at every call site.
fn to_object(pairs: Vec<(&'static str, serde_json::Value)>) -> serde_json::Value {
    let mut map = serde_json::Map::with_capacity(pairs.len());
    for (k, v) in pairs {
        map.insert(k.to_string(), v);
    }
    serde_json::Value::Object(map)
}

/// The tool's name, as reported in every identity surface.
pub const VERSION_NAME: &str = "amem";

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
    to_object(ordered_identity())
}

/// The identity as one compact JSON object on a single line — for machines.
///
/// This is what `/v1/health` embeds and what a script compares; `--version`
/// prints the pretty form of the *same* object (user directive: *"well written
/// jsonl on the screen is a must"*), so screen readability does not cost
/// machine-parseability.
pub fn identity_jsonl() -> String {
    identity_json().to_string()
}

/// The identity pretty-printed for a terminal — still exactly one JSON value,
/// so `amem --version | jq .git_hash` works unchanged.
///
/// Pretty rather than compact because this is the one surface a human reads on
/// screen; the ordering from [`ordered_identity`] keeps it legible top to
/// bottom instead of alphabetical.
pub fn identity_pretty() -> String {
    serde_json::to_string_pretty(&identity_json()).unwrap_or_else(|_| identity_jsonl())
}

/// The identity as **tab-separated `key<TAB>value` fields, one per line** — the
/// form `amem --version` prints.
///
/// Chosen deliberately (user directives 2026-09-20: *"well written jsonl on the
/// screen is a must"* · *"tabbed fields"* · *"all output must be model
/// parsable"*): tab-separated fields read cleanly as a column on screen AND are
/// unambiguous to parse — split each line on the first tab, no quoting rules, no
/// escaping, no nesting.
///
/// Why not JSON for this surface: a compact JSON object is one long line that
/// wraps badly in a terminal, and a pretty-printed one spends most of its
/// characters on braces and quotes. Tab-separated fields put every value in the
/// same column and lose nothing a consumer needs. The JSON form still exists —
/// `/v1/health` embeds `identity_json()`, and `identity_jsonl()` serves any
/// caller that prefers it.
///
/// Values are guaranteed free of tabs and newlines (asserted in the tests), so
/// `cut -f2` and `awk -F'\t'` are safe.
pub fn identity_fields() -> String {
    let mut out = String::new();
    for (key, value) in ordered_identity() {
        // Flatten any non-string/non-bool value, and strip anything that would
        // break the one-line-one-field contract. Values here are strings,
        // booleans and numbers, but the guard keeps the format honest if that
        // ever changes.
        let rendered = match value {
            serde_json::Value::String(s) => s,
            other => other.to_string(),
        };
        let clean: String = rendered
            .chars()
            .map(|c| {
                if c == '\t' || c == '\n' || c == '\r' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        out.push_str(key);
        out.push('\t');
        out.push_str(clean.trim());
        out.push('\n');
    }
    out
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

    /// THE TERMINAL FORMAT CONTRACT (user directives: *"well written jsonl on the
    /// screen is a must"* · *"tabbed fields"*).
    ///
    /// `--version` prints tab-separated fields. The whole value of that choice is
    /// that each line splits into exactly two parts on the FIRST tab, with no
    /// quoting rules — so a consumer can use `cut -f2` or `awk -F'\t'` without a
    /// parser. A value containing a tab would silently shift every later column,
    /// so it is asserted here rather than trusted.
    #[test]
    fn version_fields_are_tab_separated_and_unambiguous() {
        let out = identity_fields();

        // One field per line, every line has exactly ONE tab.
        let mut seen = Vec::new();
        for line in out.lines() {
            if line.is_empty() {
                continue;
            }
            assert_eq!(
                line.matches('\t').count(),
                1,
                "each field line needs exactly one tab (key<TAB>value): {line:?}"
            );
            let (key, value) = line.split_once('\t').expect("split on the first tab");
            assert!(!key.is_empty(), "empty key in {line:?}");
            assert!(!value.trim().is_empty(), "empty value for {key:?}");
            // The whole point: no control characters inside a value.
            assert!(
                !value.chars().any(|c| c.is_control()),
                "value for {key:?} contains a control character: {value:?}"
            );
            seen.push(key);
        }

        // Every fact a caller needs must be present, and the pointers must be
        // the last two fields so a human reads "what is this" before "what to do".
        for required in [
            "name",
            "version",
            "build_id",
            "identity",
            "git_hash",
            "git_dirty",
            "build_time",
            "check",
            "hint",
        ] {
            assert!(
                seen.contains(&required),
                "missing field {required:?} in {seen:?}"
            );
        }
        assert_eq!(
            seen.last().copied(),
            Some("hint"),
            "hint reads last: {seen:?}"
        );

        // And the fields must be DERIVED from the same object the JSON surface
        // uses — otherwise the two formats could disagree about the build.
        let from_json = identity_json();
        for line in out.lines().filter(|l| !l.is_empty()) {
            let (key, value) = line.split_once('\t').unwrap();
            let expected = match &from_json[key] {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            assert_eq!(
                value.trim(),
                expected,
                "field {key:?} disagrees between the tabbed and JSON forms"
            );
        }
    }
}
