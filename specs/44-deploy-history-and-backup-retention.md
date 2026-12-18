# amem — spec-44: every deploy is tracked and old binary backups are archived, not piled up

#: depends=- status=ready block=-

- **Project**: `/projects/amem`
- **Authored**: 2026-12-18, from the operator's directive ("esse tipo de rastreamento tem de ser feito!") after
  `~/.local/bin` on lnx held 67 `amem.bak-*` files (4.1 GB) and 6.7 GB in total.

## Verified premises (2026-12-18)

- `scripts/deploy-amem.sh:86-88` creates `cp $REMOTE_BIN $REMOTE_BIN.bak-$stamp` on every deploy and nothing
  collects them: 67 `amem.bak-*` (4.1 GB) plus rollback/retired copies took `~/.local/bin` to 6.7 GB / 160
  entries (measured on lnx). The manual tidy of 2026-12-18 moved 116 files (5.79 GB) to
  `/var/tmp/lnx-local-bin-retired-20261218/` with a `MANIFEST.tsv` (name, size, sha256, mtime, origin) —
  the ad-hoc version of what this spec makes routine.

## Requirements

- **R1** `scripts/deploy-retention.py` (host-side, stdlib only): appends one TSV row
  `ts<TAB>sha256<TAB>size_bytes<TAB>backup_name` to `~/.local/share/amem/deploy-history.tsv` for the live
  binary; keeps the newest `--keep` (default 3) `<bin>.bak-*` files beside it; MOVES older ones to
  `~/.local/share/amem/retired-bin/` (on the root LV, not the `/podman` backups volume) and records each
  in `retired-bin/MANIFEST.tsv` (`name`, `size_bytes`, `sha256`, `mtime_utc`, `out_of`) BEFORE/AFTER the move.
  Nothing is deleted; unrelated files are never touched.
- **R2** `scripts/deploy-retention.py --self-test` proves it on a fixture (5 backups, keep 3 → 2 moved with
  manifest rows and hashes, 3 left, history row length/sha256, near-miss: the live binary is not moved).
- **R3** `scripts/deploy-amem.sh` calls it after a successful deploy (`DEPLOY_KEEP_BAKS`, default 3); a failure
  of the retention step prints a WARNING line and does NOT fail the deploy itself.
- **R4** docs: `docs/ops/INSTALL-AND-SYSTEMD.md` names the history/manifest paths and the retention env.

## Exit criteria

- [ ] `python3 scripts/deploy-retention.py --self-test 2>&1 | grep -q 'deploy-retention self-test: ok'`
- [ ] `grep -q 'deploy-history.tsv' scripts/deploy-retention.py && grep -q 'MANIFEST.tsv' scripts/deploy-retention.py`
- [ ] `grep -q 'deploy-retention.py' scripts/deploy-amem.sh && bash -n scripts/deploy-amem.sh`
- [ ] `cargo xtask gate` rc 0

## Guardrails

- Never delete a backup; retired files stay on disk with their sha256 in the manifest.
- `--keep` has a floor of 1; unrelated files are never moved.
- The deploy itself still succeeds when retention fails (warning, not refusal).

## Files to Modify

- `scripts/deploy-retention.py` (new), `scripts/deploy-amem.sh`, `docs/ops/INSTALL-AND-SYSTEMD.md`,
  `docs/ops/QUEUE-MASTER.md` (OPS row), `HANDOFF.md`.
