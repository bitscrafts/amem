# Ollama Cloud: cost, quota, and per-model usage

**Written**: 2026-09-20 · **Status**: measured against the live API
**Corrected**: 2026-09-20 — an earlier version of this note asserted that
`nemotron-3-nano:30b` consumes the quota bar. **That was wrong**, and the
measurement below disproves it. The user challenged the inference; the test
settled it.

## The short answer

**`nemotron-3-nano:30b` is recorded but does NOT consume the usage bar.** Its
requests are visible in the usage payload, and they do not move
`limits.session.usage` / `limits.weekly.usage`. So it is free to use while you
have an account.

| Question | Answer | Evidence |
|---|---|---|
| Does it work? | yes | it is the configured consolidation model |
| Is it billed in dollars? | no | `activity.cost: "0.00000"` |
| Does it move the usage bar? | **no** | 30 calls → bar delta **0.0** |
| Is it recorded? | yes | its own `request_count` grew by exactly 30 |

## The measurement that settles it

Method matters here, because the naive before/after delta is defeated by
**reporting lag** (a control call to the known-billed `glm-5.2` also moved
nothing). The reliable signal is the burst-versus-bar comparison:

```
A. baseline      session.usage=0.003  weekly.usage=0.995
                 nemotron weekly request_count = 2563
B. burst: 30 calls to nemotron-3-nano:30b-cloud (think=false, num_predict=8)
                 all 30 succeeded
C. immediate     session.usage=0.003  weekly.usage=0.995   <- bar unchanged
                 nemotron request_count = 2593             <- +30 exactly
D. +120s wait    session.usage=0.003  weekly.usage=0.995   <- still unchanged
                 nemotron request_count = 2593
```

**`nemotron`'s count grew by exactly the number of calls while the usage bar did
not move at all, and stayed unmoved after a 120-second settle.** The calls landed
and were logged; they were not billed against the allowance.

The ambient `deepseek-v4.1-flash` count grew by 1 during the window — that is our
own Hermes traffic, and it is the control: the counter mechanism *is* live and
does update promptly. So the null result for nemotron is a real null, not a
frozen endpoint.

## Two light models measured

| Model | burst | its own count | usage bar | verdict |
|---|---|---|---|---|
| `nemotron-3-nano:30b` | 30 | **+30 exactly** | **0.003 / 0.995 → unchanged** (immediate *and* after 120 s) | recorded, **not billed** |
| `gpt-oss:20b` | 25 | **+25 exactly** | **unchanged** at the time of that run | recorded, **not billed** |

Both are MoE-light (nemotron ~3B active of 30B; `gpt-oss:20b` a 20B) and both sit
in Ollama's lighter usage levels, consistent with the published scheme.

**A note on `gpt-oss:20b` in particular:** on its first run it did **not appear in
the per-model lists at all** — zero tracked keys — and the bar did not move. It
only surfaced in the lists on a later run. So "absent from the lists" is not
evidence of anything either; it may simply be reporting lag. Only the pair
(count grew **and** bar unmoved) is informative.

## The limit of this measurement (read before quoting it)

**The bar is reported to three decimals, and it lags.** Two consequences:

1. **`0.001` = 0.1% of the whole allowance.** A burst of tens of calls cannot
   distinguish "consumes nothing" from "consumes less than 0.001". To rule out a
   small true cost you must scale the burst up — while accepting that if the model
   *is* metered, those calls spend real quota.
2. **Other traffic on this machine is constant** (our own agent sessions use
   `deepseek-v4.1-flash`), so a bar movement cannot be attributed to the model
   under test unless the ambient control is still. An earlier version of the
   check script reported "**DOES consume quota**" for `gpt-oss:20b` on exactly
   this confound — the bar had moved 0.001, but so had the control. It now says
   **inconclusive** unless the control is quiet.

So the precise, defensible claim is: **at the resolution the API reports, these
models do not move the bar, and no dollar cost is recorded.** That is enough to
justify using them freely, and not enough to claim a rigorous zero. `deploy/check-ollama-usage.py`
implements the measurement and states its own limits in the output.

## Why (published tiering)

Ollama Cloud meters the free tier by **GPU time / infrastructure utilisation**,
not tokens, and groups models into **usage levels 1–4** — heavier models burn
quota faster, and lighter ones (level 1–2, e.g. `gpt-oss:20b`) are the ones you
stay on to stretch a free allowance. `nemotron-3-nano` is a hybrid MoE with **~3B
active parameters out of 30B**, which makes it a light model on that scale, and
it is a small "starter" model in Ollama's own free-tier wording. Consistent with
the measurement: light enough to be recorded without being charged.

## The trap I fell into, and the field to read

`limits.weekly.models` / `limits.session.models` give `{name, request_count}` per
model. **This is a LOG of requests seen, not a billing statement.** Presence in
that list does **not** by itself mean the model consumes quota — I inferred that
it did, and the burst test disproved it. The list is still the right place to
*look* (it names which models are in play, and its counts move promptly), but the
verdict comes from comparing the count's growth against the **usage bar**.

The `-cloud` suffix is likewise not a billing marker — just a transport detail
(route this request to the hosted runtime).

### A method that does NOT work

Comparing `usage` before and after a single call is inconclusive because
reporting lags. Measured: identical counters before/after calls to both
`nemotron-3-nano:30b-cloud` and the billed `glm-5.2:cloud`. Use a burst and watch
the bar, or read the model counts.

## Practical consequences

- **Use `nemotron-3-nano:30b-cloud` freely for consolidation and synthesis** —
  it does not consume the allowance, so idle-time memory work does not have to
  wait for a quota reset.
- The quota bar is spent by the heavier models we route work through
  (`deepseek-v4.1-flash`, `glm-5.3-flash`, `glm-5.3`). Keep heavy work on those
  deliberate.
- **Caveat**: this is the state at the time of measurement, and Ollama's tiers can
  change. Re-run the burst test periodically; the numbers to compare are
  `limits.*.usage` versus a model's own `request_count`.
- **Reset clocks**: session ~5 hours, weekly ~7 days.

## Operational notes

- **Where to look**: `curl -s -H "Authorization: Bearer $KEY" https://ollama.com/api/usage`.
  Key in `~/.config/amem/llm-key.env` (mode 600) on host — never print it.
- **Anthropic is different**: the Claude Code subscription has no equivalent API;
  usage is dashboard-only. See `hermes/rules/ollama-usage-api-vs-anthropic-subscription-no-api`.

## Related finding: `think` can produce empty verdicts

Separate from billing, and it affects **any** Ollama model used for structured
output. Measured, prompt `Reply with exactly one word: ok`:

| `think` | `num_predict` | result |
|---|---|---|
| `true` | 24 | **`response` EMPTY**, `eval_count=24`, `done_reason='length'` |
| `true` | 256 | works (`eval=56`, `ok`) |
| `false` | 24 or 256 | clean (`eval=2`, `ok`, no thinking) |

With thinking on and a small budget, the reasoning lands in the separate
`thinking` field and **`response` comes back empty while `eval_count > 0`** — so a
caller checking only the token count sees success.

That matches the amem silent-failure nights (register **C22**: `llm_calls ≈
detected + 27`, `validated = 0`, HTTP 200, exit 0): an empty body is treated as
"unparseable JSON" → `None` → no verdict, silently. Production sets
`think=false` (and did on the worst night), so this is *a* mechanism rather than
proven to be *the* cause — but it is a concrete lever: **count empty/unparseable
responses as errors.**
