//! Build-time identity for the `amem` binary.
//!
//! Emits compile-time environment values that `/v1/health` and `--version`
//! both report, so the running process can answer **"which build is this?"**
//! — not merely "is something listening?".
//!
//! Modelled on the workspace precedent (`pidag doctor`, pidag spec-120), which
//! embeds a source hash and re-derives it at runtime precisely because
//! "healthy" and "correct" are different questions. The amem defect this
//! addresses is the same class: a stale binary and a current one are
//! indistinguishable from their health output.
//!
//! Values (all optional — an absent tool degrades to `unknown`, never a build
//! failure, because a source tarball with no `.git` must still build):
//!
//!   AMEM_VERSION       CARGO_PKG_VERSION
//!   AMEM_GIT_HASH      short commit hash (`git rev-parse --short HEAD`)
//!   AMEM_GIT_DIRTY     "true"/"false" — uncommitted changes at build time
//!   AMEM_BUILD_TIME    RFC-3339 UTC build timestamp
//!   AMEM_BUILD_ID      single opaque string: version+hash[+dirty]

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn main() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());

    let hash = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());

    // `--porcelain` prints one line per modified path; empty output == clean.
    // An untracked build artefact would make this flaky, so only tracked
    // changes are considered (`git status --porcelain` respects .gitignore).
    let dirty = match Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=no"])
        .output()
    {
        Ok(o) if o.status.success() => !o.stdout.is_empty(),
        _ => false, // no git => cannot know => do not claim dirty
    };
    let dirty_flag = if dirty { "true" } else { "false" };

    // Allow a reproducible stamp via AMEM_SOURCE_DATE_EPOCH (seconds, the same
    // name `cargo` itself honours); unset means "now".
    let build_time = std::env::var("AMEM_SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });

    // Human-readable RFC-3339 stamp without pulling a dependency into the
    // build script: derive it from the Unix epoch with a small civil-date
    // conversion (Howard Hinnant's days-from-civil, inverted).
    let stamp = rfc3339_from_unix(build_time as i64);

    let build_id = if dirty {
        format!("{version}+{hash}.dirty")
    } else {
        format!("{version}+{hash}")
    };

    println!("cargo:rustc-env=AMEM_VERSION={version}");
    println!("cargo:rustc-env=AMEM_GIT_HASH={hash}");
    println!("cargo:rustc-env=AMEM_GIT_DIRTY={dirty_flag}");
    println!("cargo:rustc-env=AMEM_BUILD_TIME={stamp}");
    println!("cargo:rustc-env=AMEM_BUILD_ID={build_id}");

    // Re-run when the commit or the working tree changes, so the embedded
    // identity cannot silently go stale.
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=AMEM_BUILD_EPOCH");
    // Allow a reproducible stamp via AMEM_BUILD_EPOCH (seconds), useful for
    // byte-identical rebuilds; unset means "now".
    println!("cargo:rerun-if-env-changed=AMEM_SOURCE_DATE_EPOCH");
}

/// Convert a Unix timestamp (UTC) to an RFC-3339 string, seconds precision.
fn rfc3339_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // days from 1970-01-01 -> civil date (Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}
