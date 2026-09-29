#!/usr/bin/env bash
# analyse-graph-cert.sh — settle the certification verdict from EVIDENCE, with the apparatus checked first.
# The trap this avoids: a key appearing in the ON arm is NOT evidence of consumption unless it was
# (a) available ONLY in the ON arm's context, and (b) cited as an answer by the ON arm.
# Two earlier hand-readings flipped the verdict because they skipped step (b) and step (a) respectively.
set -uo pipefail
W="${1:-$(ls -dt /projects/_tmp/graph-cert-* | head -1)}"
Q="Which of the stored memory items links the concept-graph findings to the consolidation work, and what is the relationship? Cite the item key."
echo "== certification analysis  work=$W"
echo

# --- step 0: the two contexts, rebuilt exactly as the arms received them (from the captured arm files) ---
python3 - "$W" "$Q" <<'PY'
import json, subprocess, sys, re, os, pathlib
W, Q = sys.argv[1], sys.argv[2]
HOOK = os.path.expanduser("~/.hermes/hooks/agent-memory-pre.sh")

def delivered(flag):
    """THE LIVE PATH: run the real hook and take what it actually delivers."""
    payload = json.dumps({"hook_event_name":"pre_llm_call",
        "extra":{"user_message":Q,"task_id":"analyse","turn_id":"t1","is_first_turn":"true"}})
    r = subprocess.run(["bash","-c",f"printf '%s' {json.dumps(payload)} | AGENT_MEMORY_GRAPH_IN_CONTEXT={flag} bash {HOOK}"],
                       capture_output=True, text=True)
    try: return json.loads(r.stdout).get("context") or ""
    except Exception: return ""

on_ctx, off_ctx = delivered(1), delivered(0)
pat = re.compile(r'[A-Za-z0-9][A-Za-z0-9._-]{2,}/[A-Za-z0-9._/-]{6,}')
on_keys = {k for k in pat.findall(on_ctx) if not k.startswith(("/v1/","http"))}
off_keys = {k for k in pat.findall(off_ctx) if not k.startswith(("/v1/","http"))}
graph_only = on_keys - off_keys

print("--- step 0: apparatus (context taken from the HOOK, the live path) ---")
print(f"  ON  delivered context: {len(on_ctx)} bytes, {len(on_keys)} keys")
print(f"  OFF delivered context: {len(off_ctx)} bytes, {len(off_keys)} keys")
print(f"  GRAPH-ONLY keys (ON has, OFF cannot): {len(graph_only)}")
for k in sorted(graph_only)[:6]: print("     -", k[:88])
print()

def cited(path):
    try: txt = pathlib.Path(path).read_text(errors="replace")
    except Exception: return set()
    return set(pat.findall(txt))

on, off = cited(f"{W}/hermes-on.txt"), cited(f"{W}/hermes-off.txt")
print("--- step 1: what each arm CITED ---")
print(f"  ON  cited: {sorted(on)[:5]}")
print(f"  OFF cited: {sorted(off)[:5]}")
print()
g_on, g_off = (on & graph_only), (off & graph_only)
print("--- step 2: verdict (frozen rules) ---")
print(f"  graph-only keys cited by ON : {sorted(g_on) or 'none'}")
print(f"  graph-only keys cited by OFF: {sorted(g_off) or 'none'}")
print()
if g_on and not g_off:
    print("  ==> CONSUMED: the ON arm cited content ONLY the graph block could have supplied.")
elif not graph_only:
    print("  ==> INCONCLUSIVE (NOT a pass): the block adds no key the items lack — the")
    print("      question cannot discriminate. (Fix #4 was meant to change this.)")
else:
    print("  ==> INCONCLUSIVE (NOT a pass): graph-only content existed but neither arm cited it.")
    print("      Injection is proven; consumption is not.")
PY

echo
echo "raw arms: $W/hermes-on.txt  $W/hermes-off.txt"
