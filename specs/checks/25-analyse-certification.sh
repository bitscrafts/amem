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
import json, subprocess, sys, re, urllib.parse, pathlib
W, Q = sys.argv[1], sys.argv[2]
def get(path, **q):
    url="http://10.10.10.217:7420"+path+"?"+urllib.parse.urlencode(q)
    out=subprocess.run(["bash","-c",f"curl -s -m 25 '{url}'"],capture_output=True,text=True).stdout
    try: return json.loads(out)
    except Exception: return {}

# A. the ON arm's context = items + graph block (rebuilt from the live endpoints the hook calls)
s = get("/v1/memory/workspace/search", q=Q, k=3)
items = {i.get("key") for i in (s.get("results") or []) if i.get("key")}
g = get("/v1/memory/workspace/graph-context", q=Q, k=6)
gjson = json.dumps(g)
# entity names that are item-like keys (they carry '/')
ent_keys = { (e.get("name") or "") for e in (g.get("entities") or []) if "/" in (e.get("name") or "") }

print("--- step 0: apparatus ---")
print(f"  ON arm context  = {len(items)} items + graph block ({len(g.get('entities') or [])} entities, {len(g.get('relations') or [])} relations)")
print(f"  OFF arm context = {len(items)} items, no graph block")
print(f"  graph-only keys reachable ONLY with the block: {sorted(ent_keys - items) if (ent_keys-items) else 'NONE'}")
print()

# B. what each arm actually CITED in its answer
def cited(path):
    try: txt = pathlib.Path(path).read_text(errors="replace")
    except Exception: return set()
    return {m for m in re.findall(r'[a-zA-Z0-9.\-]+/[a-zA-Z0-9._/\-]{6,}', txt)}

on  = cited(f"{W}/hermes-on.txt")
off = cited(f"{W}/hermes-off.txt")
print("--- step 1: what each arm CITED (as answer text, not as context) ---")
print(f"  ON  cited: {sorted(on)[:6]}")
print(f"  OFF cited: {sorted(off)[:6]}")
print()

# C. the verdict, by the rules frozen in the check
graph_only_cited_on  = (on  & ent_keys) - items
graph_only_cited_off = (off & ent_keys) - items
shared_both = (on & off)
print("--- step 2: verdict ---")
print(f"  graph-only keys cited by ON : {sorted(graph_only_cited_on) or 'none'}")
print(f"  graph-only keys cited by OFF: {sorted(graph_only_cited_off) or 'none'}")
print(f"  keys cited by BOTH arms     : {sorted(shared_both) or 'none'}")
print()
if graph_only_cited_on and not graph_only_cited_off:
    print("  ==> CONSUMED: the ON arm cited graph-only content the OFF arm could not have had.")
elif not (graph_only_cited_on or graph_only_cited_off):
    print("  ==> INCONCLUSIVE (NOT a pass): neither arm cited graph-only content.")
    print("      The graph-only key set is empty (or uncited), so this question cannot discriminate —")
    print("      the verdict says nothing about whether the graph WOULD be consumed on a query where it")
    print("      carries unique content. That is the defect measured in the certification report:")
    print("      the 600-char cap fills with entity name+description, so the block duplicates the items.")
else:
    print("  ==> OTHER: inspect by hand.")
PY
echo
echo "raw arms: $W/hermes-on.txt  $W/hermes-off.txt"
