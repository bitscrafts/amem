# Ollama Cloud: cost, quota, and per-model limits

**Written**: 2026-09-20 · **Status**: measured, verified against the live API
**Why it exists**: the working assumption was wrong in one specific way, and the
correction is only visible if you know which field to read.

## The short answer

**No, `nemotron-3-nano:30b` is not free to run** — it is metered and counts
toward the weekly quota. But it *is* usable, and it records no dollar cost. Those
are three different statements, and the gap between them is the whole point of
this note.

| Question | Answer | Where that lives in the API |
|---|---|---|
| Does it work? | yes — it is the configured consolidation model | `llm-config.json` → `model` |
| Is it billed in dollars? | **no** — `cost: "0.00000"`, no models listed, over 4 weeks | `activity.cost`, `activity.models` |
| Does it consume quota? | **yes**, ~2,559 requests/week | `limits.weekly.models[]` |

## The detection trick worth keeping

`limits.weekly.models` and `limits.session.models` are the **list of models being
metered** — with a per-model `request_count`. That list is the answer to "does
this model count against my quota?", and it is not obvious from anywhere else in
the payload.

Measured 2026-09-20:

```
limits.session.usage = 0.592      limits.weekly.usage = 0.991
limits.session.models:            limits.weekly.models:
  deepseek-v4.1-flash   1077        glm-5.3-flash           3887
  glm-5.3-flash          245        deepseek-v4.1-flash     3889
  nemotron-3-nano:30b   1094        nemotron-3-nano:30b     2559
  glm-5.2                  2        glm-5.3                   11
                                    deepseek-v4-flash:0731    28
                                    glm-5.2                    2
```

**Check this list from time to time.** A model appearing here is metered; a model
*absent* here while others are present is not.

### The trap: the `-cloud` suffix is NOT the criterion

We call `nemotron-3-nano:30b-cloud`, and the usage list names
`nemotron-3-nano:30b` — no suffix. Those are **the same model**. The suffix is a
transport detail (route this request to the hosted runtime); it is not a billing
marker, and its absence in the usage list is not evidence of anything.

The rule that actually holds: **the criterion is presence in
`limits.*.models`.** Read that field; ignore the suffix.

### A method that does NOT work

Comparing `usage` before and after a call is inconclusive — **reporting is
lagged**. Measured: identical counters (`session=0.591, weekly=0.99, cost=0`) both
before and after a call to `nemotron-3-nano:30b-cloud` *and* a control call to
`glm-5.2:cloud`, a model we know is billed. When a known-billed model moves
nothing, the delta method cannot decide anything. Do not use it; read the model
lists instead.

## Cost and quota are different axes

This is the framing that makes all of the above coherent:

- **Cost** is dollars, and here it is zero — Ollama lists no per-model dollar
  spend on this account (`activity.models: []`).
- **Quota** is a rate allowance, and it is nearly exhausted (`weekly.usage 0.991`).

A model can therefore be *unbilled* and still be *limited*. `nemotron` is exactly
that: no dollar cost, ~2,559 requests/week of quota consumption. "Free" and
"unlimited" are not the same claim, and neither is "no cost".

Practical consequence: **`nemotron` is not an escape hatch from a spent quota.**
When the weekly allowance is gone, a metered model is unavailable regardless of
its dollar cost. The only real lever is fewer requests — see
`docs/04-development/research-memory-synthesis-self-improvement-and-automation.md`,
where a measured night made **278 calls to serve 26 candidates**.

## Operational notes

- **Where to look**: `curl -s -H "Authorization: Bearer $KEY" https://ollama.com/api/usage`.
  The key is in `~/.config/amem/llm-key.env` (mode 600) on lnx — never print it.
- **Reset**: weekly allowance resets ~Sunday 21:00 local.
- **Reporting lag**: expect the counters to trail reality; do not conclude
  "nothing was spent" from an unchanged reading, and do not conclude "free"
  either.
- **Anthropic is different**: the Claude Code subscription has **no** equivalent
  API. Its usage is dashboard-only. See `hermes/rules/ollama-usage-api-vs-anthropic-subscription-no-api`.

## Related finding: `think` can produce empty verdicts

Testing `nemotron` surfaced a separate mechanism worth recording here because it
affects any Ollama Cloud model used for structured output.

Measured, prompt `Reply with exactly one word: ok`:

| `think` | `num_predict` | result |
|---|---|---|
| `true` | 24 | **`response` EMPTY**, `eval_count=24`, `done_reason='length'` |
| `true` | 256 | works (`eval=56`, `ok`) |
| `false` | 24 or 256 | clean (`eval=2`, `ok`, no thinking) |

With `think=true` and a small budget, the model spends the budget on internal
reasoning (which lands in the separate `thinking` field) and returns an **empty
`response`** — with `eval_count > 0`, so a caller checking only the token count
sees a successful call.

That is the same shape as the amem silent-failure nights (register **C22**:
`llm_calls ≈ detected + 27`, `validated = 0`, HTTP 200, exit 0). An empty body is
treated as "unparseable JSON" → `None` → no verdict, silently.

Production sets `think=false` (and did on the worst night too), so this is *a*
mechanism rather than proven to be *the* cause — but it is a concrete lever for
the C22 fix: **count empty/unparseable responses as errors**, and do not let a
correctness property depend on a config value nobody re-checks.
