# xtask

Standalone task runner for the repository (deliberately outside the Cargo workspace so
`cargo metadata` keeps exactly one binary target, `amem`). Run with `cargo xtask <task>`.

Tasks: `usage-check`, `lint`, `fmt`, `lint-files`, `deps-check`, `doc-drift-check`, `features`,
`dead-code`, `falsify`, `test`, `ci`, `gate`, `canary`.

See [`../docs/ops/XTASK-AND-GATE.md`](../docs/ops/XTASK-AND-GATE.md) for what each task catches,
the falsification rule, the 450-line ratchet and how to run the gate before a commit.

```bash
cargo xtask ci        # repo-side checks (no live service)
cargo xtask gate      # ci + falsify + canary
cargo xtask falsify   # each gate must refuse a planted defect, naming the file
```
