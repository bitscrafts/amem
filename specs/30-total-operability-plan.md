# amem — spec-30: total operability, ordered so the first restart is the last expensive one
#: depends=29-boot-is-seconds-not-an-hour status=ready block=G1

- **Project**: `/projects/amem`
- **Priority**: the operator's own words: **«entao vamos planear! isso tem de estar funcional!»** — and the review that
  produced this order found the reason his symptom persisted for 40 days: **the graph is not compiled into the running
  binary** (`default = []`, no `entity-graph` feature; `grep -c graph-lane ~/.local/bin/amem` → `0`), while the unit
  sets `AGENT_MEMORY_ENTITY_GRAPH=true` and `/health` echoes that configuration back as if it were a capability.
- **Source**: the fourth review of 2026-12-13 (`/projects/_tmp/amem-opus-20261213/run4/opus-review-plan-20261213T211222Z.md`),
  building on `run2` (graph + scratch) and `run3` (boot). Measurements that predate it and still hold:
  `docs/ops/AMEM-OUTAGE-2026-12-13.md`.
- **Status**: READY — G0 done, G1 started (parallel insert measured at 8–10× and deployed; the feature build is in flight).

## The items, in the order they must be done

| # | item | cost | gate |
|---|---|---|---|
| **G0** | Let a boot finish; find who restarted it (answered: the watchdog guard's own 40-minute budget, now progress-aware); make the Hermes hook fail open (done) | 0 | `/health` 200; `OUTAGE` lines stop |
| **G1** | Ship spec-28 R1–R3 (bind first, phase health, races) **and** build with `entity-graph,llm` **as default features**; graph state **derived from the store** in `/v1/health`, never echoed from config; the canary goes red on `graph-context` 404 or an empty body | 2–3 days | `/health` in **<20 s** on the real store; canary green with `"graph":"ok"`; the hook logs `graph>0e` again; clippy and fmt at zero |
| **G2** | Ledger rows are stored but not embedded, indexed, paired or folded into Global retrieval; a one-time migration that moves the vectors aside rather than deleting them. **Operator decision required.** | 1 day + migration | knowledge-only vector count; consolidation summary with counters on the first night; boot rebuild in minutes |
| **G3** | `EXTRACTION` table + import of the 1 538-record cache; incremental `graph-merge` with an **incremental == rebuild** parity test; the multimap clearing defect; an `Arc` snapshot instead of a per-query dump | 2 days | the parity test; `coverage` in `/v1/status` equals the pre-import figure |
| **G4** | **Maintenance runner** — the operator's *"re-index when idle, use the spare cores"*: a lease, an idle gate, `MAINT_JOBS`, and resume-on-boot; `extract-pending` with the extractor's selects | 3 days + ½ | an interrupted job resumes from its cursor (test); coverage rises overnight with **no 5xx and no hook p95 regression** |
| **G5** | **Topic-aware reader** — the operator's *"topics never analysed"*: a `TopicIndex` with scoped and unscoped modes, and bridges; the hook sends a real topic (project or cwd) or omits it to receive `topics_touched` | ~200 lines + hook change; E3 first | E3 recorded; route tests per mode; **re-judged in both orders against the +0.50 bar** |
| **G6** | `/v1/status?since=24h` over `EVENTS`; per-lane latency (BM25 / vector / entity-graph); spec-29 item 2 (persist the HNSW dump) | 2 days | a restart reaches `ready` in **<30 s** with a dump; status shows 24 h of jobs |
| **G7** | Archive the `scratch/` tree (1 077 MB JSON + 87 MB model cache) with checksums before and after; fix the stale doc comment at `server/config.rs:236-239`; default `--concept-graph` to false | hours | checksums recorded; the doc no longer contradicts the code |

## What is dropped to pay for it

The concept-graph lane work; spec-25 communities; spec-27 relations-as-targets (parked until G5 is re-judged on a fresh,
topic-aware graph); multi-hop beyond 1 (already measured as not worth it); scheduled codebook refits; any import of the
1 GB JSON; and **ledger rows in semantic search** (they stay stored as audit data).

**Kept because it was measured, not assumed:** the parallel index insert. The review's condition was "keep it only if
it shows at least 2×"; measured on this host the same day, the rebuild went from **16.1 to ~121 vectors/s — 8× to 10×**,
and the boot from ~56 minutes projected to **326 s** (`index rebuild: done … elapsed_s=326`).

## Guardrails

- Every item lands on a **green gate** and through `deploy/deploy-amem.sh` from a **clean tree**; no hand-built binary
  reaches `~/.local/bin`.
- **The health of a capability is derived from the store, never from the configuration that was asked for.** G1 exists
  because that rule was broken for 40 days: `ENTITY_GRAPH=true` in the unit and `/health`, and no graph in the binary.
- A canary that passes on an empty body is the defect, not the check: `graph-context` returning `[]` is a **failure**.
- Nothing is deleted: the scratch archive moves, the migration moves vectors aside, the old binaries stay beside the new
  ones.
- Do not restart the service to test something that a test can prove. Each restart costs the boot, and the boot is only
  cheap once G6 lands.

## The one-line answer to "what was missing for the graph to be functional"

It was not the topic scope, not the harm gate, and not the cost: **the feature was not compiled into the binary**, and
nothing in the system compared the capability that existed with the capability that was configured. G1 fixes the
compilation; G5 fixes the scope; the health derivation in G1 fixes the class.
