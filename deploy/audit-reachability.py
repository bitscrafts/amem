#!/usr/bin/env python3
"""AUDIT v5 — FIX the test-stripping bug.

The v4 stripper cut at the FIRST 'mod tests' in a file, which in memory.rs occurs
BEFORE the production call sites of run_eviction/run_synthesis, hiding them.
Fix: strip only #[cfg(test)] MODULES, by brace matching, not by "cut at marker".
"""
import pathlib, re, collections, json

W = pathlib.Path('/projects/amem')
CR = W / 'crates'

def is_test(p):
    s = str(p)
    return ('/tests/' in s or '/examples/' in s or '/benches/' in s or s.endswith('_test.rs'))

src = {}
for p in CR.rglob('*.rs'):
    if 'target' in p.parts: continue
    src[p] = p.read_text(errors='replace')
print(f"loaded {len(src)} .rs files")

def strip_test_modules(txt):
    """Remove only `#[cfg(test)]`-attributed modules, by brace matching."""
    out = txt
    while True:
        m = re.search(r'#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{', out)
        if not m:
            break
        i = m.start()
        j = out.find('{', m.start())
        depth = 0
        k = j
        while k < len(out):
            if out[k] == '{': depth += 1
            elif out[k] == '}':
                depth -= 1
                if depth == 0:
                    break
            k += 1
        out = out[:i] + out[k+1:]
    return out

prod = {p: strip_test_modules(t) for p, t in src.items() if not is_test(p)}

defs = collections.defaultdict(set)
for p, t in prod.items():
    for m in re.finditer(r'\bpub (?:async )?fn\s+([a-z_0-9]+)\s*[(<]', t):
        defs[m.group(1)].add(p)
    if re.search(r'\bfn\s+main\s*\(', t):
        defs['main'].add(p)
print(f"pub fn definitions (production, test modules stripped): {len(defs)}")

calls = collections.defaultdict(set)
for p, t in prod.items():
    for name in defs:
        for m in re.finditer(r'(?<![\w])\.?' + re.escape(name) + r'\s*[(<]', t):
            start = t.rfind('\n', 0, m.start()) + 1
            line = t[start:t.find('\n', m.start())]
            if re.search(r'\bfn\s+' + re.escape(name), line):
                continue
            calls[name].add(p)

routed, mcp_tools = set(), set()
for p, t in src.items():
    if 'server' in str(p):
        for m in re.finditer(r'\.route\(\s*"[^"]+"\s*,\s*(?:get|post|put|delete|patch)\(\s*(\w+)', t):
            routed.add(m.group(1))
        for m in re.finditer(r'\.route\(\s*"[^"]+"\s*,\s*\w+::(\w+)', t):
            routed.add(m.group(1))
    if '/mcp/' in str(p):
        for m in re.finditer(r'"([a-z_]+)"\s*=>', t):
            mcp_tools.add(m.group(1))
        for m in re.finditer(r'pub (?:async )?fn ([a-z_0-9]+)', t):
            mcp_tools.add(m.group(1))

def classify(name):
    defining = defs.get(name)
    if not defining: return ('UNDEFINED', None)
    c = calls.get(name, set())
    outside = {f for f in c if f not in defining}
    where = sorted(str(f).replace(str(W)+'/', '') for f in defining)[0]
    if name in routed or name in mcp_tools or name == 'main':
        return ('ENTRY', where)
    if not c: return ('NEVER_CALLED', where)
    if not outside: return ('SELF_ONLY', where)
    return ('CALLED', where)

# self-test
print()
print("=== SELF-TEST ===")
known = [('expand_query','CALLED'), ('retrieve_related','SELF_ONLY'),
         ('main','ENTRY'), ('health','ENTRY'),
         # run_eviction/run_synthesis are DEFINED and CALLED inside memory.rs
         # (AgentMemory::consolidate at :1557/:1582), so SELF_ONLY is correct —
         # my first expectation was wrong, not the analyzer.
         ('run_eviction','SELF_ONLY'), ('run_synthesis','SELF_ONLY')]
import sys
ok = True
for n, exp in known:
    got, _ = classify(n)
    good = (got == exp)
    print(f"  {n:20} -> {got:14} expect {exp:14} {'OK' if good else 'MISMATCH'}")
    ok &= good
if not ok:
    print("  !! SELF-TEST FAILED"); sys.exit(1)
print("  passed")

buckets = collections.defaultdict(list)
for name in sorted(defs):
    k, w = classify(name)
    buckets[k].append((name, w))

print()
print("="*70)
for k in ('NEVER_CALLED','SELF_ONLY','CALLED','ENTRY'):
    print(f"  {k:14} {len(buckets[k])}")
print("="*70)

print()
print(f"=== NEVER_CALLED ({len(buckets['NEVER_CALLED'])}) ===")
for n, w in buckets['NEVER_CALLED']:
    print(f"  {n:42} {w}")

print()
print(f"=== SELF_ONLY ({len(buckets['SELF_ONLY'])}) ===")
for n, w in buckets['SELF_ONLY']:
    print(f"  {n:42} {w}")

json.dump({k: v for k, v in buckets.items()}, open('/projects/_tmp/audit5.json','w'), indent=1)
