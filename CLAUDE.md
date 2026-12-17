# CLAUDE.md

The project instructions for agents live in [`AGENTS.md`](AGENTS.md) — read it first, then
[`HANDOFF.md`](HANDOFF.md) (current state) and [`docs/INDEX.md`](docs/INDEX.md) (all docs).

Quick reference:

- Workspace: `cargo check|test|clippy --workspace --all-features --all-targets`
- Gate: `cargo xtask gate` (13 tasks; `cargo xtask ci` without the live canary)
- 450-line rule: `cargo xtask lint-files` (baseline empty — no file may exceed 450 lines)
- Falsification: `cargo xtask falsify`
- Never loosen a criterion; never delete anything; never name an AI tool in commits.
