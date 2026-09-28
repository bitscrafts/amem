# deploy/hermes — the Hermes-side artefacts this project owns

These files live **outside** the repository in production but are part of this system's behaviour, so they are
tracked here to be reviewable and reproducible. The live file is the authority; the copy here must stay
byte-identical to it.

| file | live path | what it does |
|---|---|---|
| `agent-memory-pre.sh` | `~/.hermes/hooks/agent-memory-pre.sh` | the `pre_llm_call` hook: searches amem and injects `{"context": …}` into **every** model call (the insights block plus the graph block, with the gate's verdict carried in the block itself) |

| `22-hermes-background-prompt.txt` | `~/.hermes/hooks/22-hermes-background-prompt.txt` | the captured REAL Hermes background-review prompts (skill review + memory review, extracted from `agent/background_review.py`). The hook skips a turn only when the whole message equals one of these, so the file must sit BESIDE the hook — the hook resolves it as `dirname "$0"/22-hermes-background-prompt.txt` and fails OPEN (injects) if it is missing. |

## Why a copy

The hook is production behaviour — it decides what the model is told on every turn — but it was edited in
user space with no diff anywhere. Spec-15 (register C124) changed it (600-character items, a capped graph
block, housekeeping skips) and the only reviewable artefact was the live file. This directory fixes that.

## Keeping them in sync (do this after every hook edit)

```bash
# 1. copy the live file in and verify it is byte-identical
cp -p ~/.hermes/hooks/agent-memory-pre.sh deploy/hermes/agent-memory-pre.sh
cp -p ~/.hermes/hooks/22-hermes-background-prompt.txt deploy/hermes/22-hermes-background-prompt.txt
cmp -s ~/.hermes/hooks/agent-memory-pre.sh deploy/hermes/agent-memory-pre.sh && echo identical

# 2. record the checksum so drift is detectable later
sha256sum deploy/hermes/agent-memory-pre.sh | cut -c1-16

# 3. refresh the allowlist record BEFORE verifying (register C118 — an edited hook is
#    silently skipped while the recorded approval mtime is stale, and `hermes hooks doctor`
#    still reports it allowlisted)
uv run /projects/_tmp/refresh-hook-allowlist.py

# 4. verify in a NEW session, from the ledger — never from the doctor
hermes chat -v -q 'Say only OK' 2>&1 | grep -E '\[amem\]'
tail -3 ~/.hermes/state/amem-hook-firings.log
```

**Budget ≥900 s for any check that runs a real session** (register C119/C123: the hook costs 77–186 ms, but a
fresh session on the degraded default model chain takes minutes). The deterministic alternative is
`specs/checks/15-hook-injection-shape.sh`, which drives the hook against a stub in milliseconds with `HOME`
redirected to a scratch dir.

## Checksum at the time of copying (2026-09-28)

```
1a730c83f13260f8  agent-memory-pre.sh
```
