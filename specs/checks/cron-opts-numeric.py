import json, re, sys
s = open(sys.argv[1]).read()
m = re.search(r'AMEM_CONSOLIDATE_OPTS:-(\{.*?\})\}', s, re.S)
if not m:
    print("no OPTS default found"); sys.exit(1)
raw = m.group(1).replace('\\"', '"')          # the script stores shell-escaped JSON
try:
    v = json.loads(raw)
except Exception as e:
    print("OPTS is not valid JSON after unescaping:", e); sys.exit(1)
g = v.get("archive_grace_days")
print("archive_grace_days =", repr(g), type(g).__name__)
sys.exit(0 if isinstance(g, (int, float)) else 1)
