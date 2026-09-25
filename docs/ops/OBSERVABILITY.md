# Observability — the metrics series

Companion to [`ARCHITECTURE.md`](../../ARCHITECTURE.md) §10 and
[`MEASUREMENT-HARNESS.md`](MEASUREMENT-HARNESS.md). Registers: C49, C49b, C73.

## Why this exists

Every instrument the service had was either a **snapshot** or a **short rotating
log**. The consolidation health watcher's baseline file is *overwritten* each
night, so it can compare against yesterday but can never show a trend;
`consolidation.log` keeps `KEEP=4` generations. Nothing could answer "how has
this behaved over the last N days?" — and that question **cannot be answered
retroactively**, because the data has to be kept as it is produced.

The gap had a live symptom, not a hypothetical one. Reading the one series that
did exist (the gate's own summary) showed:

```
2026-09-23T21:46   rate=0.122349   total=1226   unreachable=150
2026-09-24T04:45   rate=0.145614   total=1140   unreachable=166
                   +19%            -86 items     +16
```

The rate rose 19% **while the corpus shrank by 86 items**. That is not corpus
growth. With a threshold of `0.17` calibrated from a single measurement,
`0.145614` had already spent **71% of the headroom** — and nothing was watching
the trend.

## The three pieces

| piece | path | role |
|---|---|---|
| append | `amem metrics --append` (binary subcommand) | one JSONL row per run |
| backfill | `amem metrics --backfill` (binary subcommand) | recover history already on disk and being discarded by rotation |
| report | `amem metrics --report` (binary subcommand) | turn the file into an answer |
| schedule | `deploy/systemd/user/amem-metrics-append.timer` | daily 08:05 UTC |

### What the append reads

Four source files, all of which already existed — the append adds no new
instrumentation to the service:

```
no-loss-gate-summary.log          gate rate / threshold / total / unreachable
consolidation.log                 full JSON summary, per-night counters
consolidation-summary.log         compact `k=v` line (the one a human reads)
consolidate-health-baseline.env   health-watcher counters
```

A row is ~30 fields and carries `ts`, `sources` (naming which files it read) and,
for reconstructed rows, `backfill: true` — so any row can be audited after the
fact. It **never fails its caller**: a metrics append that could break the nightly
job would be worse than no metrics.

`consolidation-summary.log` was MISSED on the first pass and only found when a
different model read the store independently. The series was missing
`rescored`, `typed`, `merged`, `validated`, `false_pos` and `lint_issues` for
every night because of it.

### What the report computes

Per metric: first → last, delta, a least-squares **slope per day**, and a
verdict. Then, for the gate: headroom, and time-to-threshold by extrapolation.

## The honesty rules

These matter more than the statistics. A metrics tool that lies is worse than
none, because it converts absence of knowledge into false confidence.

1. **Absent is not zero.** A counter that could not be read is written as JSON
   `null`, never `0`. Otherwise a broken reader looks like a quiet night — the
   `validated=0 with calls made` failure mode (register C37).
2. **Backfilled is labelled.** Reconstructed rows carry `backfill: true` and
   `source`; the report counts and names them separately, because reconstructed
   history is weaker evidence than observed history.
3. **A slope is only a trend when it beats the noise.** The verdict reports
   `flat/noisy` unless the slope exceeds the series spread. It refuses to invent
   a direction.
4. **No extrapolation without enough samples.** Time-to-threshold prints its `n`
   and refuses to compute from fewer than 4 points; it is labelled a prompt to
   look, never a forecast.
5. **Unparseable rows are surfaced**, not skipped silently.

## Reading it

```bash
amem metrics --report          # summary
amem metrics --report --full   # every metric, including flat ones
```

**This used to be `~/.local/bin/amem-metrics-report.py`**, a standalone Python
script installed by hand. It is now a subcommand of `amem` itself (retired as
`deploy/amem-metrics-report.py.retired-*`), for one reason that is worth stating:
the script drifted from its own source. The C80 hardening — the `unreplicated`
caveat that stops a RISING/FALLING label being read as a validated trend — landed
in the repository at 20:21 on 2026-09-24, while the deployed copy on the host
dated from 12:32 the same day. **Production kept printing the retracted trend
label for a fix that had already been made.** A subcommand cannot drift: it ships
inside the binary that is already deployed, and `crates/server/tests/metrics_report_parity.rs`
pins it byte-for-byte against the retired script.

The series itself is append-only at `~/.local/state/amem/metrics.jsonl`. It is
never rewritten and never rotated by generation count — that is the whole point.

## The scheduling change that came with it (C49b)

While building this, the job schedule turned out to be **silently wrong**.

The jobs were scheduled by cron under a `CRON_TZ=UTC` line. **This host's cron
(`3.0pl1-197`, Debian/Vixie) does not implement `CRON_TZ`** and ignored it, so
every job ran one hour early in local time. `man 5 crontab` on this host
documents only `SHELL`/`MAILTO`/`HOME`/`LOGNAME`/`PATH`.

The crontab TEXT was correct the entire time; only the behaviour was wrong.
Consequence: `0 5` local = **04:00 UTC**, the exact edge of the deepseek
free-tier peak (01:00–04:00 UTC) the schedule existed to avoid.

**Proven with a designed test, not inference:** two jobs under one
`CRON_TZ=UTC` line — one at the current LOCAL hour, one at the current UTC hour.
Exactly one fired, and it was the local-hour one.

### Why systemd timers

The deciding property is **checkability**, not preference:
`systemd-analyze calendar` prints the next elapse in **both local and UTC**, so a
schedule can be verified *without waiting for it to fire* — the exact check cron
could not answer. Shifting the hour fields to local equivalents would only
relocate the bug to each DST switch.

```
deploy/systemd/user/amem-job@.service      one template, %i = script basename
deploy/systemd/user/amem-*.timer           five timers, OnCalendar=… UTC
```

| job | UTC | BST |
|---|---|---|
| consolidation | 05:00 | 06:00 |
| backup | 05:30 | 06:30 |
| no-loss gate | 05:45 | 06:45 |
| health watcher | 07:00 | 08:00 |
| metrics append | 08:05 | 09:05 |

Installed to `~/.local/share/systemd/user/` — **not** `.config/systemd/user` —
to match the precedence note in `amem.service`: the `~/.local` path sits below
the quadlet generator, so these do not shadow the container's unit.

## Two traps worth carrying forward

**Running a probe directly mutates the store it is given** (register C73).
`redb::Database::create` rewrites metadata on open, so an `sha256` taken before a
probe run will not match after it, and the file is dirtied even by a read-only
pass. `deploy/no-loss-gate.sh` is unaffected because it measures its own `mktemp`
copy. **Run probes through the gate, never directly on a store you care about**,
and treat the item **count** as the check that means something, not the hash.

**A probe that fails to fire is indistinguishable from a probe that passed.**
Both crontab test jobs written to prove C49b were duds before the third worked:
the first scheduled two identical hours, and the second used `date +%H:%M`,
where cron treats the unescaped `%` as its **stdin separator**, so the command
was mangled and neither job could fire. When a probe does not fire, ask whether
it *could* have fired.

## Related

- `ARCHITECTURE.md` §10 — where the series sits in the system
- `MEASUREMENT-HARNESS.md` — the no-loss probe the gate line comes from
- `KNOWLEDGE-PRESERVATION.md` — what must survive any change
- Registers C37, C49b, C73 — the failure modes these rules exist to prevent
- **Open register**: `/projects/docs/01-overview/OPEN-REGISTER.md` — the
  workspace-wide register of every open item and its verified status. C84 (the
  stale deployed report script) and C85 (script sprawl, and why the fix is a
  binary subcommand rather than `cargo xtask`) both live there. Read it before
  starting work on anything in this project; a status recorded here and not
  re-verified there is a claim, not a fact.
