# Documentation review (2026-12-17)

Full review of every document after the publication-hygiene scrub and the documentation overhaul
of 2026-12-16 (commit `52131c7` plus the scrub/container/scripts pass).

## Scope and method

- **Corpus:** 123 markdown files tracked in the repository (`README`, `AGENTS`, `CLAUDE`,
  `HANDOFF`, `PLAN`, `ARCHITECTURE`, `docs/**`, `specs/**`, crate READMEs, `scripts/README.md`,
  `xtask/README.md`, `.github` workflow docs are non-markdown).
- **Automated checks (all run in the gate):**
  - `cargo xtask doc-drift-check` — every backticked repo path in `HANDOFF.md` and every relative
    markdown link in every `.md` resolves (185 links at the time of writing; a planted broken
    link is falsified by `cargo xtask falsify`).
  - Token scrub verification — case-insensitive boundary grep for the private host name, the
    other workspace project name and the private IP returns **0** lines across all tracked text.
  - Stale-fact scan — the old claims (two live services, port 7421, "35 tests", MCP "seven
    tools") appear nowhere except inside dated historical quotes (PLAN.md log entry); the current
    numbers are 579 tests in 63 binaries (default features; 607 / 65 with `--all-features`), ≈43 500 live items, 13 xtask gate tasks, 19 MCP
    tools, one process on port 7420.
  - Placeholder/banner audit — every non-current document carries an explicit dated-record
    banner (`Status: review / analysis / historical / reference`); the two current proposal docs
    carry a "current analysis/plan" banner.

## Changes made in this pass

1. **Private references scrubbed** (the operator's correction): the other project name →
   `demo-repo`, the host name → `host` (files renamed: `docs/ops/HOST-NATIVE-CUTOVER.md`,
   `docs/ops/host-native-migration-caveats.md`), the private IP → documentation range
   `192.0.2.10`, ssh user → `user@host`, `/home/<user>` → `~`. 765 replacements in 100 tracked
   text files with word-boundary matching (a first case-insensitive pass corrupted identifiers
   such as `ErrorKind`; it was reverted and redone with boundaries, verified by a full build and
   test run). Deploy defaults now read `AMEM_HOST` (no host hard-coded in the repository).
2. **`scripts/` tidy-up and documentation**: one-shot and superseded scripts moved to
   `scripts/archive/` with a `HISTORICAL` banner; new `scripts/README.md` lists active scripts,
   archived ones with reason, and where the rest lives (xtask, deploy/, deploy/hermes, container
   files); references in docs updated.
3. **Container files brought to the current architecture**: `Containerfile` (multi-stage
   `rust:1.95-slim` → `debian:bookworm-slim`, single binary, port 7420 REST+MCP, non-root user,
   `/data` volume, absolute `/data/store`, healthcheck), `docker-compose.yml` (one service,
   `amem-data` volume, env-driven bearer/LLM key, concept graph off by default) and
   `.dockerignore`; documented in `INSTALL-AND-SYSTEMD.md` §6b as the optional non-production
   path.
4. **Status banners and index reconciliation**: 26 dated records received a banner; `docs/INDEX.md`
   status cells reconciled with the banner status of every file.
5. **Cross-links**: README/HANDOFF/INDEX point to the new docs (install/systemd, hooks, MCP,
   CI/CD, roadmap, review tracking, scripts, container section).

## Consistency checks on the current-state documents

| fact | where stated | value |
|---|---|---|
| test suite | README, AGENTS, PRODUCTION-READINESS, HANDOFF | 579 tests (63 binaries) default; 607 (65) all-features |
| live store | README, PRODUCTION-READINESS | ≈43 500 live items |
| gate | README, AGENTS, XTASK-AND-GATE, CI-CD | 13 tasks, falsified |
| port / process | README, ARCHITECTURE, INSTALL, MCP | one process, port 7420, REST + `/mcp` |
| MCP surface | README, crates/mcp/README, MCP | 19 tools (4 on the stdio Hermes bridge) |
| 450-line rule | README, AGENTS, XTASK-AND-GATE | baseline empty, enforced by `lint-files` |
| open blockers | HANDOFF, ROADMAP, REVIEW-TRACKING | DEF-038, DEF-032e, NEED-003/DEF-004, DEF-019, NEED-014 |

## Not reviewed / open for the owner

- **Tool and model names in dated records** (review reports, session notes): still present by
  design of provenance; the public-hygiene audit flags them. Decision pending (PUB-001): keep the
  dated review records out of the public tree, or scrub names in a second pass.
- **Commit history** (tool-named authors, the untracked-but-in-history model blob): owner's
  decision (fresh history vs rewrite) — recorded in PRODUCTION-READINESS §5.
- **Numbers inside dated records** are quoted as of their date (e.g. 42 727 items, 579 tests at
  an earlier commit) and must not be read as current; the banner says so on each file.

## How to re-run this review

```bash
cargo xtask doc-drift-check
git grep -n -i -P '(?<![A-Za-z0-9_])(orki|lnx)(?![A-Za-z0-9_])|10\.10\.10\.217'   # expect no lines
cargo xtask gate
```
