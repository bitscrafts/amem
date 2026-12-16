//! `amem metrics --report` — read the append-only metrics series and answer
//! "how has this behaved?".
//!
//! WHY THIS IS IN THE BINARY (and not a script)
//!
//! This replaces `deploy/amem-metrics-report.py`, one of ~15 scripts the user
//! called *"inconceivable for a professional application"* (translated — this
//! repository is English-only). The scheduled jobs
//! write `metrics.jsonl`; reading it back is a job for the same artifact, so
//! there is no second thing to install, version, and drift out of sync.
//!
//! WHY THE PARSER IS HAND-WRITTEN
//!
//! `metrics.jsonl` rows are built by `deploy/amem-metrics-append.sh` from files
//! the nightly jobs write, and they are **heterogeneous by construction**:
//! a backfilled row carries `sum_*` counters, a live row carries `cons_*` and
//! `synth_*`, and any subset of them may be absent. The report must therefore
//! read an arbitrary `{"key": number|string|bool|array|object}` map and pick out
//! the numbers, exactly as the Python did with `isinstance(v, (int, float))`.
//! A fixed `#[derive(Deserialize)]` struct would reject the older shapes and —
//! worse — a missing field would look like a zero. **Absent is not zero**: it is
//! this module's central rule (inherited from the script it replaces, and from
//! register C37), so the reader keeps "absent" and "0" distinguishable all the
//! way to the report.

include!("metrics_parts/part01.rs");
include!("metrics_parts/part02.rs");
include!("metrics_parts/part03.rs");
