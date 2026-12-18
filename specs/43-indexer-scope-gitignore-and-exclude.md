# amem — spec-43: the code indexer walks the repo's own source, not gitignored clones

#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18 from the Opus production-readiness review finding N5 (report 2.4) and the
  measured dry-run (N2).

## Verified premises (2026-12-18)

- `crates/codeidx/src/lib_parts/part01.rs` `walk_rust` only skipped `SKIP_DIRS`
  (`target,.git,_tmp,node_modules,dist,build,vendor,.cargo`) and dotfiles; it never read `.gitignore`.
- pi-improved's `.gitignore` ignores `_repos/` and `scratch/`. The walker therefore saw **6,200 `.rs`**:
  5,324 under `_repos/` (5 third-party clones), 822 under `crates/`, 37 `xtask/`, 54 scratch/benchmarks.
- The 3,644 stored rows of `pi-improved` are **all** under `_repos/` and none under its own `crates/`
  (the run was truncated mid-`pi_agent_rust` by the 300 s client timeout) — so `code_impact` for the
  own code is empty and the code graph is dominated by clones (159,548 entities / 483,700 relations).

## Requirements

- **R1** `WalkOptions { excludes: Vec<String>, respect_gitignore: bool }` (default: no excludes, respect
  true) and `walk_rust_with(root, &opts)`; `walk_rust(root)` delegates with defaults. Honour
  `.gitignore`/`.git/info/exclude` through the `ignore` crate (ripgrep's matcher; nested ignores,
  negation, directory rules; `require_git(false)` so a repo without `.git` still honours its
  `.gitignore`; `git_global(false)` and `parents(false)` for determinism). Hidden entries and
  `SKIP_DIRS` stay skipped.
- **R2** `excludes` entries are trimmed of `/`; an entry matches when the repo-relative path equals it,
  starts with `<entry>/`, or any path component equals it. A name that merely *contains* the entry
  (`crates/_repos_extra`) is NOT excluded.
- **R3** `--exclude <name>` is repeatable on `amem index`; plumbed through `config::Command::Index`,
  `code_cli::run`, both the local path (`index_repo_with`) and the remote path (`collect_updates_with`).
  `index_repo`/`collect_updates` keep their signatures and delegate with default options.
- **R4** tests in `amem-codeidx`: (a) `.gitignore` dirs skipped, sibling `crates/` indexed, near-miss
  `_repositories` indexed, control with `respect_gitignore: false` sees `_repos/`; (b) `--exclude` skips
  and keeps sibling, near-miss `_repos_extra` kept; (c) no `.gitignore` + `target/` skipped still walks
  `src/` and `xtask/`. Each case has a control that must take the normal path.
- **R5** after landing and deploy: `amem index /projects/pi-improved --base-url … --repo pi-improved
  --purge` stores only own source; `/v1/code/pi-improved/files` has `crates/` paths and zero `_repos/`
  paths; `code_impact` on an own symbol is non-empty.

## Exit criteria

- [ ] `cargo test -p amem-codeidx --lib walk_ 2>&1 | grep -q 'test result: ok. 3 passed'`
- [ ] `cargo test -p amem-codeidx --lib 2>&1 | grep -q 'test result: ok. 12 passed'`
- [ ] `grep -q 'WalkOptions' crates/core/src/code_index_parts/part01.rs && grep -q 'exclude' crates/server/src/config_parts/part01.rs`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never weaken `SKIP_DIRS` or the default `.gitignore` behaviour; `respect_gitignore: false` is a test-only
  escape hatch and must not be reachable from the CLI.
- No silent drop of a file that fails to parse (unchanged).
- No change to the extractor version (facts format unchanged).

## Files to Modify

- `crates/codeidx/Cargo.toml`, `Cargo.toml`, `crates/codeidx/src/lib_parts/part01.rs` and `part03.rs`,
  `crates/core/src/code_index_parts/part01.rs`, `crates/server/src/config_parts/part01.rs`,
  `crates/server/src/code_cli.rs`, `crates/server/src/main.rs`, `docs/ops/MCP.md`, `docs/ops/QUEUE-MASTER.md`.

## Live verification 2026-12-18 (deploy `0.1.0+ee3d86d`)

- `amem index /podman/_projects/pi-improved --base-url http://10.10.10.217:7420 --repo pi-improved --purge`
  → `files=869 defs=11941 symbols=12448 edges=34866 rows_written=59597 parse_ms=465 write_ms=1877`, rc 0.
- `/v1/code/pi-improved/files`: 869 files — `_repos/` **0**, `crates/` 827, `xtask/` 37, `benchmarks/` 5.
- `/v1/graph/stats` after the reindex: **30,951 entities / 75,557 relations** (was 159,548 / 483,700 with the
  clones indexed); live_items 43,192, knowledge 4,043, telemetry 39,149.
- `GET /v1/code/pi-improved/impact?file=crates/pii-abi/src/cap.rs&depth=2` → `report.matched`
  non-empty (`pi-improved:crates/pii-abi/src/cap.rs::cap::CapKind`, …).
