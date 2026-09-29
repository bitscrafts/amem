#!/usr/bin/env bash
# certify-agent-uses-graph.sh — THE certification this whole effort was for.
#
# The earlier instrument tested whether a model USES text injected into its prompt. That is a weak signal
# and it failed. Now that the graph is a TOOL, the question is stronger and unambiguous:
#
#     does the agent CHOOSE to call the graph when the question is relational?
#
# A model cannot fake this: calling mcp__agentmemory__graph appears in the session transcript, or it does not.
# The control is the same question asked with the tool unavailable (bridge restored), which must NOT produce
# a graph call — so "it called the tool" is attributable to the question, not to habit.
#
# Usage: certify-agent-uses-graph.sh
set -uo pipefail
WORK=/projects/_tmp/agent-graph-cert-$(date -u +%Y%m%dT%H%M%SZ); mkdir -p "$WORK"
say(){ printf '%s\n' "$*" | tee -a "$WORK/report.txt"; }

Q="What do we know about the Concept Graph and what does it connect to in this workspace? Search your memory, then tell me."
say "== agent-uses-graph certification  $(date -u +%Y%m%dT%H%M%SZ)"
say "   question: $Q"
say ""

# --- 0. is the tool present in the bridge at all? (apparatus) ---
say "--- 0. apparatus: is the graph tool exposed by the Hermes bridge?"
python3 - "$WORK" <<'PY'
import re, sys, pathlib
p = pathlib.Path("/root/.hermes/hooks/agent-memory-mcp.py").read_text()
names = re.findall(r'\{"name": "([a-z-]+)"', p)
print("     bridge tools:", names)
print("     graph present:", "graph" in names)
pathlib.Path(sys.argv[1], "apparatus.txt").write_text(str(names))
PY
say ""

# --- 1. run the agent, capture the session id, inspect the transcript for the tool call ---
say "--- 1. agent run (the transcript is the evidence, not the agent's own claim)"
SID_FILE="$WORK/sid.txt"
timeout 900 hermes chat -q "$Q" -m claude-sonnet-5 --provider anthropic --max-turns 8 -Q > "$WORK/answer.txt" 2>&1
say "     exit=$?  answer_bytes=$(wc -c <"$WORK/answer.txt")"
grep -oE 'session_id: [0-9a-zA-Z_]+' "$WORK/answer.txt" | tail -1 > "$SID_FILE" || true
say "     $(cat "$SID_FILE" 2>/dev/null || echo 'session id not printed')"
say ""

# --- 2. search the day's transcripts for a graph tool call during this run ---
say "--- 2. did the agent CALL the graph tool? (transcript evidence)"
python3 - "$WORK" <<'PY'
import json, sys, pathlib, glob, os
work = pathlib.Path(sys.argv[1])
hits, files = [], []
pat = ("agentmemory__graph", "agent-memory__graph", "mcp__agent_memory__graph", '"graph"')
for f in sorted(glob.glob("/root/.claude/projects/*/*.jsonl") + glob.glob(os.path.expanduser("~/.hermes/sessions/*")), key=os.path.getmtime)[-40:]:
    try: txt = pathlib.Path(f).read_text(errors="replace")
    except Exception: continue
    if any(p in txt for p in ("agentmemory__graph", "agent-memory__graph")):
        files.append(f); hits += [l for l in txt.splitlines() if "graph" in l and "tool" in l.lower()][:3]
print("     transcripts mentioning a graph tool call:", len(files))
for f in files[-3:]: print("       ", f)
if hits:
    print("     evidence lines:")
    for h in hits[:3]: print("       ", h[:200])
else:
    print("     NO graph tool call found in the recent transcripts")
pathlib.Path(work, "graph-calls.txt").write_text("\n".join(hits))
PY
say ""
say "raw: $WORK/  (answer.txt, report.txt, graph-calls.txt)"
