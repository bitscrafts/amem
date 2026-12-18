# amem — spec-35: 35-nightly-consolidation-completes-within-its-budget
#: depends=- status=ready block=-

- **Project**: `/projects/amem`
- **Title**: the nightly consolidation must finish inside its budget (DEF-038 / DEF-052)
- **Authored**: 2026-12-18, from the first unattended-night verification (cron db84b8ecc1f4) and the
  Opus context-quality review (`docs/ops/OPUS-REVIEW-context-quality-paper-2026-12-17.md`).

## Verified premises (2026-12-18)

- First unattended night: timer 05:00:02 fired; the service logged `consolidate: request received (audit)`
  and `consolidation: LLM enhancer active (api=Ollama base_url=https://ollama.com model=gpt-oss:20b-cloud)`;
  no further line until the JOB's own client timeout: `consolidation-summary.log` has
  `2026-12-18T05:30:02Z ERROR: consolidate HTTP 000` and the body file is 0 bytes. The service restarted
  nothing and stayed healthy. So the pass did not crash: it ran longer than the job's 1800 s POST timeout
  (`crates/server/src/job/consolidate.rs:325`).
- `llm-config.json` on the host: `timeout_secs=60 max_retries=3 max_concurrent=4`. A synthesis pass that
  calls the LLM for thousands of pairs therefore takes hours; the pass has NO total call budget and NO
  wall-clock deadline (`crates/core/src/consolidate_parts/part01.rs` `ConsolidateOptions` has none).
- Downstream: `consolidate-health` exits 2 because the last summary line is the ERROR line
  (`docs/ops/QUEUE-MASTER.md` DEF-038 row; `consolidate-health.log` 2026-12-18 07:00:14).
- Store side effect of the hung pass: `agent-memory.redb` grew from ~0.4 GB to 4.1 GB in 24 h; the
  backup that night is 4.1 GB (see spec-38).

## Requirements

- **R1** `ConsolidateOptions` gains `llm_max_calls: Option<usize>` (default `None` = legacy unbounded) and
  `llm_deadline_secs: Option<u64>` (default `None`). When `Some(n)`, no LLM call is STARTED after `n` calls
  have been made; when `Some(s)`, no call is started after `s` seconds from pass start.
- **R2** `ConsolidationReport` gains `llm_budget_skipped: usize` (LLM-eligible steps skipped because budget
  or deadline ran out) and `llm_deadline_hit: bool`. Both are serialised in the REST consolidate response
  and rendered in the job's summary line as `llm_budget_skipped=` and `llm_deadline_hit=`.
- **R3** When the budget is exhausted the pass CONTINUES all deterministic steps (lexical merge, decay,
  archive, rescore) and leaves the skipped LLM-dependent steps undone; it returns 200 with the report.
  It must not fail and must not silently drop items.
- **R4** `amem job consolidate` passes defaults: env `AMEM_CONSOLIDATE_LLM_MAX_CALLS` (default 150) and
  `AMEM_CONSOLIDATE_LLM_DEADLINE_SECS` (default 1200), merged into the request options ONLY when the
  option is absent (an explicit value in `AMEM_CONSOLIDATE_OPTS` wins). The client POST timeout stays
  1800 s; with R4 the pass must finish before it.
- **R5** `amem job consolidate-health` recognises `llm_budget_skipped` and `llm_deadline_hit` in the
  summary counters list (`crates/server/src/job/consolidate_health.rs` `recognized`). A summary line with
  `llm_deadline_hit=1` alone is not an alert (it is visible, counted); the alert rules stay unchanged.

## TDD Contract

| test (must fail before the change) | input | expected |
|---|---|---|
| `llm_call_budget_stops_new_calls_and_reports_skipped` (`crates/core/tests/integration_consolidate_budget.rs`) | store of 12 near-duplicate items + mock `ConsolidationEnhancer` counting calls; `synthesise=true, llm_max_calls=Some(2)` | mock called exactly 2 times; `report.llm_budget_skipped >= 1`; pass returns Ok; no item lost |
| `zero_call_budget_makes_no_llm_call_and_still_completes` (control) | same store, `llm_max_calls=Some(0)` | mock called 0 times; pass Ok; deterministic counters unchanged from the no-LLM run |
| `wall_clock_deadline_stops_further_llm_calls` | mock enhancer that sleeps 50 ms per call; `llm_deadline_secs=Some(0)` | 0 calls; `report.llm_deadline_hit == true`; pass Ok |
| `job_defaults_set_llm_budget_without_overriding_explicit_opts` (`crates/server/src/job/consolidate_tests.rs`) | `AMEM_CONSOLIDATE_OPTS` with and without `llm_max_calls` | absent -> default 150 injected; present -> explicit value kept |
| `consolidate_health_accepts_summary_with_llm_budget_counters` | summary line `... llm_budget_skipped=3 llm_deadline_hit=1` | exit 0, log `ok:` |

## Exit criteria

- [ ] `cargo test -p agent-memory-core --features llm --test integration_consolidate_budget 2>&1 | grep -q 'test result: ok. 3 passed'`
- [ ] `cargo test -p agent-memory-server --lib job::consolidate::tests 2>&1 | grep -q 'job_defaults_set_llm_budget_without_overriding_explicit_opts'`
- [ ] `cargo test -p agent-memory-server --lib job::consolidate_health 2>&1 | grep -q 'consolidate_health_accepts_summary_with_llm_budget_counters'`
- [ ] `grep -n 'llm_max_calls' crates/core/src/consolidate_parts/part01.rs crates/server/src/job/consolidate.rs | grep -c 'llm_max_calls' | grep -qv '^0$'`
- [ ] `cargo clippy --workspace --all-targets --all-features 2>&1 | grep -q 'Finished'` (zero warnings via the gate)

## Guardrails

- Do NOT raise the job's 1800 s POST timeout to make the pass fit; the fix is the budget, not the wait.
- Do NOT skip deterministic steps when the LLM budget is exhausted; do NOT return an error for a budget hit.
- Do NOT change `llm-config.json` defaults or point `synthesise` off by default.
- Files stay under 450 lines: new option/report fields go in `part01.rs`; budget enforcement lives in the
  enhancer wrapper used by `part03.rs`/`conflict_detection.rs`; keep each file <=450 (split if needed).

## Files to Modify

- `crates/core/src/consolidate_parts/part01.rs` (options, report fields, defaults)
- `crates/core/src/consolidate_parts/part03.rs`, `conflict_detection.rs` (wrap enhancer calls with budget check)
- `crates/core/src/memory_parts/part0*.rs` (construct the counting wrapper in consolidate entry)
- `crates/server/src/job/consolidate.rs` (env defaults, summary line)
- `crates/server/src/job/consolidate_health.rs` (recognized counters)
- `crates/core/tests/integration_consolidate_budget.rs` (new), `crates/server/src/job/consolidate_tests.rs`
