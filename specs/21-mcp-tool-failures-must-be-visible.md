# amem — spec-21: an MCP tool failure must be visible
#: depends=- status=done block=-

- **Project**: `/projects/amem`
- **Priority**: **MEDIUM, and the same class as F1.** Every MCP tool turns an internal failure into a *successful*
  JSON-RPC result carrying `{"error": …}`, and logs nothing. An agent (which is how consolidation is normally
  triggered) cannot tell a failure from a result, and no operator can either — the second silent-failure channel
  after the one spec-14 closed for HTTP.
- **Status**: DONE — committed 20260928T051714Z · *(lifecycle: SPECIFIED → IN PROGRESS → IMPLEMENTED — awaiting review → RE-REVIEWED → DONE)*
- **Source**: the verification review's defect 2 (`/projects/_tmp/amem-research/opus-review-result-20260928T043210Z.md`), register row C126.
- **Depends-on**: none (independent of specs 14–20).

## Verified Premises

1. **Six handlers convert a domain error into a successful result.** CONFIRMED by reading
   `crates/mcp/src/tools.rs`: `store` (`:475`), `search` (`:542`), `retrieve_by_tag` (`:589`), `catalog`
   (`:629`), `upsert` (`:714`) and `consolidate` (`:760`) each end
   `match self.memory.<op>(…) { Ok(x) => …, Err(e) => json!({"error": e.to_string()}).to_string() }` — the value
   returned on failure is a normal tool result, not a JSON-RPC error.
2. **That difference is visible to a client.** CONFIRMED by the reviewer's live call: `consolidate_memory`
   against a forced 500 returned `HTTP 200` with `"isError": false` — so a caller cannot distinguish failure
   from success without parsing the body, and a *generic* MCP client will not.
3. **Nothing is logged.** CONFIRMED: `grep -n 'tracing' crates/mcp/src/tools.rs` finds no logging in these error
   arms, and none of them pass through `ApiError::into_response` (spec-14's logging lives in the HTTP error
   funnel, which these never reach). The reviewer demonstrated a real failure producing **no journal line**.
4. **The server already has the level it needs.** CONFIRMED: `crates/server/src/error.rs` (spec-14) logs
   `tracing::error!` for ≥500 in the HTTP path; the MCP path is a separate binary surface
   (`agent-memory-mcp`), so the same convention applies there independently.

## Requirements

### Functional

- **R1** — each of the six handlers must **log** its failure at `error` level before returning, with the tool
  name and the error, e.g. `tracing::error!(tool = "consolidate_memory", error = %e, "amem MCP tool error")`.
  The log must reach the process's standard logging (the MCP server's journal), not a discarded sink.
- **R2** — the **result shape stays as it is** (`{"error": …}`, HTTP 200, `isError:false`). This is deliberate:
  changing it to a JSON-RPC error would break every existing caller, and the repo's `amem` gate relies on the
  current shape. Visibility is added; compatibility is preserved. *(The reviewer's suggestion — mark the result
  as an MCP error — is recorded as an option in §"Not in this spec", not smuggled in.)*
- **R3** — the error text must name the **operation** as well as the error, so a log reader can tell which tool
  failed without correlating by timestamp.

### Non-Functional

- **N1** — no behaviour change: same results, same status codes, same bodies; the six handlers' success paths are
  untouched. Existing MCP tests must pass unmodified.
- **N2** — no new dependency; use the `tracing` crate already used elsewhere in the workspace.
- **N3** — do not log at `warn` or lower: this is an internal failure surfaced as a success, which deserves
  `error`.

## Architecture

```
MCP client
   └── tools/call consolidate_memory
         └── handler match self.memory.consolidate(opts) {
               Ok(report) => …                                  unchanged
               Err(e)     => { tracing::error!(tool=…, error=%e, …);   ← R1 (new)
                               json!({"error": …}) }                    ← R2 (unchanged shape)
             }
```

**Key decision — log, do not re-shape.** The reviewer offered two fixes: log the failure, or return an MCP-level
error. Only the first is safe here: `isError` semantics are the client's contract, and amem's own gate/tests pin
the current shape. The defect being closed is *invisibility*, and a log closes it without a compatibility break.
The second option is left as an explicitly deferred decision with its own criterion, not implemented quietly.

## TDD Contract

| id | case (in `crates/mcp/tests/tool_error_visibility.rs`) | given | expects |
|----|------|-------|---------|
| R1 | `error_is_logged` | a handler forced to fail (a memory stub whose op returns `Err`), captured through a test subscriber | the captured output contains `error` level, the tool name and the error text |
| R1-control | `success_is_not_logged` | the same handler succeeding | **no** `error`-level record from this path (the control: logging must not fire on success) |
| R3 | `names_the_operation` | each of the six handlers forced to fail | six records, each naming its own tool |
| R2 | `shape_is_unchanged` | a failing handler | the returned value is still `{"error": …}` and the call is not an MCP error |

**The requirement a plausible implementation satisfies in appearance only**: logging at the *outer* dispatch site
once (a single `map_err` in the router) — it passes `error_is_logged` but loses which tool failed, which is the
whole point of R3, and it tends to also fire on success paths (caught by `success_is_not_logged`). The six
per-handler logs are what the spec requires.

## Exit Criteria

- [ ] `cd /projects/amem && cargo test -p agent-memory-mcp --test tool_error_visibility 2>&1 | grep -qE '^test result: ok\. [1-9]'` — the four cases in that test FILE run and pass. Two traps avoided here: a bare `cargo test <name-filter>` exits 0 even when it matches NOTHING (how the first form 'passed' pre-implementation), and a name filter only resolves if the tests are named after the file — `--test <file>` is the reliable form
- [ ] `cd /projects/amem && grep -c 'MCP tool error' crates/mcp/src/tools.rs` — prints at least `6` (R1: one per handler)
- [ ] `cd /projects/amem && grep -c 'tracing::error' crates/mcp/src/tools.rs` — prints at least `6` (R1)
- [ ] `cd /projects/amem && cargo test -p agent-memory-mcp` [guard] — the existing MCP suite passes unmodified (N1)
- [ ] `cd /projects/amem && cargo xtask lint && cargo xtask fmt` [guard] — both `verdict OK`
- [ ] `cd /projects/amem && [ "$(git diff --name-only | grep -c 'crates/server/\|deploy/')" = "0" ]` [guard] — the HTTP path and the deploy surface are untouched


**Criterion repair (orchestrator, 2026-09-28).** The first form was `cargo test -p agent-memory-mcp tool_error_visibility` — a cargo filter that matches no test still exits 0, so it PASSED pre-implementation and the pre-dispatch gate flagged it SUSPECT. It now requires `test result: ok. N` with **N≥1**, the anti-vacuity rule this repo already records (`cargo xtask test -- --test __no_such_test__` exits 1).

**Criterion rules:** the first backticked span is the command. Acceptance criteria fail on the
pre-implementation tree (the test file does not exist; there is no log call, so the greps print 0). `[guard]`
criteria hold before and after.

## Files to modify

| file | change |
|------|--------|
| `crates/mcp/src/tools.rs` | the six `Err(e) =>` arms gain the `tracing::error!` call (R1, R3) |
| `crates/mcp/tests/tool_error_visibility.rs` | the cases above (new) |

## Guardrails

- **G1** — do not edit this spec; report a wrong premise instead.
- **G2** — do not commit, push, deploy, restart a service, or write to live data.
- **G3** — do not weaken, skip or delete a test; no `#[allow]`, no `#[ignore]`; do not change an existing MCP
  test to make it pass (N1).
- **G4** — **do not change the returned shape** (R2). If you believe the shape *should* change, stop and report;
  that is a product decision, not this spec's.
- **G5** — do not log on the success path (the control exists for this).

## Error handling expectations

- The error text logged must be the same string the caller receives, so a log line and a client report can be
  correlated.
- A failure inside the logging itself must not change the result (use the crate's own conventions; do not `unwrap`).

## Rollback

Revert `crates/mcp/src/tools.rs` and delete the new test file; no data, schema, or protocol change is involved.
