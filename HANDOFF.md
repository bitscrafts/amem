# Handoff: agent-memory (`amem`) — deployed, observable, installable

**Date**: 2026-09-21
**Status**: **GREEN** — consolidation intervention complete: every found defect
is closed, deployed, and live-verified; the nightly cron now produces a fully
self-explaining report.
**Repo**: `/projects/amem` · latest `5ccc5f6`; tree clean.
**Deployed**: lnx `10.10.10.217`, one native process `amem` on `:7420`,
`amem 0.1.0+5ccc5f6` (clean, `git_dirty=false`).

Supersedes the handoff dated 2026-09-20 (which described repo state `2fc9a41`).

## What this intervention (2026-09-20/21) did — 7 commits, all deployed

```
f296fe0  C22  a validator returning zero verdicts is now an ERROR (was silent HTTP 200)
1a7bd92  C32  `think` sent at top level, not nested in options (was silently ignored)
aa1f5aa  C33  OpenAI-compatible dialect → local llama.cpp (llamacpp-laguna) can serve consolidation
a4d6d6c  C23  count every dropped plan; normalise the action token; trust code, not the model's auto_resolvable
64a9956  C34  unit gains EnvironmentFile for the LLM key (C25's fix had never landed in the unit)
5a859b4  S1/C36  write-path type inference + backfill (infer_types), cron default ON
5ccc5f6  C36  expose memories_typed in the REST DTO
```

Config fix (host, not repo): `llm-config.json` `num_predict: 256 → 512`
(C35 — the root cause of the 25-run `plans_merged` stop: JSON truncated
mid-plan at 256 tokens). Backup kept: `llm-config.json.bak-20260921T040700Z`.

## Verified live (production, `:7420`)

| probe | result |
|---|---|
| health `build_id` | `0.1.0+5ccc5f6`, `git_dirty=false` (trap: `install` swaps the file but the old process keeps its inode — always verify `health.build_id`, not `--version`) |
| first post-deploy cron | `plans_merged 0→18` (vs the 256-token night), `unparseable 234→54` |
| same store, 301 pairs, only num_predict changed | `validated 67→247`, `plans_merged 0→18`; 17 of 74 merge pairs verified absorbed read-only |
| S1 backfill (hand-run) | `typed=6`, `lint_issues 751→327`; second pass types 0 (idempotent) |
| cron script | `amem-consolidate-cron.sh` with `-m 1800` (runs measured 9–12 min), opts `{"rescore_importance":true,"infer_types":true}` |

Cron history during the intervention (oldest→newest): scheduled 02:05 UTC on
the OLD binary (ambiguous, void as evidence) → HTTP 500/exit 2 (C34 found:
no credential — fixed with `EnvironmentFile`) → 256-token run
(`unparseable=234`, `plans_merged=0`) → 512 run (`plans_merged=18`) →
a4d6d6c run (`plans_merged=39`) → S1 run (`typed=6`, `lint=327`).

## Infrastructure added

- **llamacpp-laguna** podman quadlet on lnx (`:8082`, GGUF mounted read-only,
  ~20 MiB Alpine image) — measured `~17s/call`, `4/4` valid JSON plans at
  `response_format=json_object`; a full production pass ≈ 85–96 min
  (extrapolated). Use for small stores / targeted re-validation / overnight /
  when Ollama quota is exhausted. amem reaches it via
  `llm-config.json` `{"api":"openai","base_url":"http://127.0.0.1:8082",...}`.

## Items 1–3 closed (commit e8c42d4, live-verified 2026-09-21)

- **Retry-on-truncation (C35 durable fix)**: a response cut mid-object is
  repaired (stack-based walk, string-literal aware) and retried once with a
  doubled `num_predict`; the repaired fragment is salvaged if the retry fails.
- **Cosine lane capped** at `MAX_CANDIDATES` (C37), overflow visible as
  `conflict_candidates_overflow`.
- **Withholds inbox (C38)**: refused plans persist to topic `amem-hold`
  (tag `#conflict-hold`, pair-derived keys); 48 hold records live-proven;
  review via `GET /v1/memory/amem-hold/catalog`.

## What remains (next intervention — features, not defects)

Research doc Part 7 ranking, updated for what this intervention closed:

1. **S4 read-side counters** (`retrieved_count`, `last_retrieved_at`,
   `acted_on`) — importance that means *useful*, not *loud*.
2. **R2 minimal eval**: mine `workspace/activity` ledger → recall@k
   regression set (prerequisite for the generator work).
3. Then S3/S5/S6 (generalisation pass, value-based forgetting, temporal
   contradiction records) — each gated on 2.

## Guardrails (unchanged, still enforced)

- Workers never commit; orchestrator-only commits.
- Never probe a MUTATING endpoint (`consolidate`, `insights`, `upsert`,
  `delete`) against production — copy the store, bind a spare port, kill
  the probe server afterwards (and RE-CHECK the port range; a 2026-09-21
  cleanup initially missed two live probes).
- redb is single-writer; read stores via a copy.
- Never print or store the LLM key; `[REDACTED]` only.
- Test with `--test-threads=1`; baselines: clippy ≤ 29, fmt `Diff in` ≤ 169.
- Deploy = install new binary, RENAME the old one (`amem.rollback-<build>`),
  restart, verify `health.build_id` has no `.dirty` suffix.

## Memory keys (agent-memory)

`amem/fix/c22-zero-verdicts-is-now-an-error-2026-09-21` ·
`amem/fix/c32-think-was-nested-in-options-silently-ignored-2026-09-21` ·
`amem/fix/c23-plan-apply-drop-points-and-allowlist-2026-09-21` ·
`amem/ops/deploy-a4d6d6c-plus-c34-credential-and-c35-num_predict-truncation-2026-09-21` ·
`amem/findings/laguna-for-amem-consolidation-measured-verdict-2026-09-21` ·
`amem/findings/laguna-usefulness-measured-verdict-2026-09-21` ·
`amem/ops/s1-type-inference-deployed-live-verified-2026-09-21`

Rollback artefacts on lnx: `~/.local/bin/amem.rollback-{c2f759b,a4d6d6c,
64a9956dirty,5a859b4dirty}` and `amem-consolidate-cron.sh.rollback*`.