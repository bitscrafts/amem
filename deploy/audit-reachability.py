#!/usr/bin/env python3
"""deploy/audit-reachability.py — REACHABILITY GATE.

Fails (exit 1) when a public function is unreachable from any framework entry AND
is not in the baseline. This converts "dead code found by accident" into a build
that fails.

Exit codes:
  0  no new unreachable public function
  1  regression: new unreachable public function(s)
  2  self-test failed (the tool is broken; do not trust its output)

Usage:
  python3 deploy/audit-reachability.py            # gate mode
  python3 deploy/audit-reachability.py --list     # print the full classification
  python3 deploy/audit-reachability.py --update-baseline
"""
import pathlib, re, collections, json, sys

W = pathlib.Path(__file__).resolve().parent.parent
CR = W / 'crates'
BASELINE = W / 'deploy' / 'reachability-baseline.json'

def is_test(p):
    s = str(p)
    return ('/tests/' in s or '/examples/' in s or '/benches/' in s or s.endswith('_test.rs'))

def strip_test_modules(txt):
    out = txt
    while True:
        m = re.search(r'#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{', out)
        if not m: break
        i = m.start(); j = out.find('{', m.start()); depth = 0; k = j
        while k < len(out):
            if out[k] == '{': depth += 1
            elif out[k] == '}':
                depth -= 1
                if depth == 0: break
            k += 1
        out = out[:i] + out[k+1:]
    return out

def load():
    src = {}
    for p in CR.rglob('*.rs'):
        if 'target' in p.parts: continue
        src[p] = p.read_text(errors='replace')
    prod = {p: strip_test_modules(t) for p, t in src.items() if not is_test(p)}
    return src, prod

FN_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+|async\s+|unsafe\s+)*fn\s+([a-z_0-9]+)\s*[(<]', re.M)

def analyse():
    src, prod = load()
    spans = {p: [(m.group(1), m.start()) for m in FN_RE.finditer(t)] for p, t in prod.items()}
    def enclosing(p, pos):
        best = None
        for name, start in spans.get(p, ()):
            if start < pos: best = name
            else: break
        return best
    defs = collections.defaultdict(set)
    # ONLY `pub fn` — the private helpers are an implementation detail of whatever
    # calls them, and test functions are not production surface. Counting them made
    # the gate report `test_fastembed_...` and `visit_map` as "truly dead", which is
    # noise that would train the reader to ignore the gate.
    for p, t in prod.items():
        for m in re.finditer(r'\bpub (?:async )?fn\s+([a-z_0-9]+)\s*[(<]', t):
            defs[m.group(1)].add(p)
        if re.search(r'\bfn\s+main\s*\(', t):
            defs['main'].add(p)
    ALL = set(defs)
    edges = collections.defaultdict(set)
    for p, t in prod.items():
        for name in ALL:
            for m in re.finditer(r'(?<![\w])\.?' + re.escape(name) + r'\s*[(<]', t):
                st = t.rfind('\n', 0, m.start()) + 1
                line = t[st:t.find('\n', m.start())]
                if re.search(r'\bfn\s+' + re.escape(name), line): continue
                c = enclosing(p, m.start())
                if c: edges[c].add(name)
    routed = set()
    for p, t in src.items():
        if 'server' not in str(p): continue
        flat = re.sub(r'\s+', ' ', t)
        for m in re.finditer(r'\.route\(', flat):
            i = m.end(); depth = 1; k = i
            while k < len(flat) and depth:
                if flat[k] == '(': depth += 1
                elif flat[k] == ')': depth -= 1
                k += 1
            chunk = flat[i:k]
            for h in re.finditer(r'\b([a-z_]+)::([a-z_]+)\b', chunk): routed.add(h.group(2))
            for h in re.finditer(r'\b(?:get|post|put|delete|patch)\(\s*([a-z_]+)\s*\)', chunk):
                routed.add(h.group(1))
    mcp = set()
    for p, t in src.items():
        if '/mcp/' not in str(p): continue
        for m in re.finditer(r'"([a-z_]+)"\s*=>', t): mcp.add(m.group(1))
        for m in re.finditer(r'pub (?:async )?fn ([a-z_0-9]+)', t): mcp.add(m.group(1))
    entries = ({'main'} | routed | mcp) & ALL
    reach = set(entries); stack = list(entries)
    while stack:
        n = stack.pop()
        for c in edges.get(n, ()):
            if c not in reach: reach.add(c); stack.append(c)
    # test/example reachability
    nonprod = {p: t for p, t in src.items() if is_test(p)}
    cfg = {}
    for p, t in src.items():
        if is_test(p): continue
        blocks = []
        for m in re.finditer(r'#\[cfg\(test\)\]\s*(?:pub\s+)?mod\s+\w+\s*\{', t):
            i = m.start(); j = t.find('{', m.start()); depth = 0; k = j
            while k < len(t):
                if t[k] == '{': depth += 1
                elif t[k] == '}':
                    depth -= 1
                    if depth == 0: break
                k += 1
            blocks.append(t[i:k+1])
        if blocks: cfg[p] = '\n'.join(blocks)
    test_reach = set()
    for name in ALL:
        for txt in list(nonprod.values()) + list(cfg.values()):
            if re.search(r'(?<![\w])\.?' + re.escape(name) + r'\s*[(<]', txt):
                test_reach.add(name); break
    unreachable = sorted(n for n in ALL if n not in reach)
    return unreachable, test_reach, entries, ALL

def selftest(unreachable, reach_ok):
    """14 known cases. If this fails, the tool is broken -> exit 2."""
    checks = [('retrieve_related', False), ('expand_query', False), ('hard_delete_item', False),
              ('decay_inputs', True), ('last_touched', True), ('effective_half_life', True),
              ('retrieve_semantic', True), ('consolidate', True), ('synthesise_cluster', True),
              ('trigger_consolidate', True), ('delete_item', True), ('by_tag', True),
              ('health', True), ('upsert', True)]
    bad = [(n, e, (n in reach_ok)) for n, e in checks if (n in reach_ok) != e]
    return bad

def main():
    argv = sys.argv[1:]
    unreachable, test_reach, entries, ALL = analyse()
    reach = ALL - set(unreachable)
    bad = selftest(unreachable, reach)
    if bad:
        print("SELF-TEST FAILED — the tool is not trustworthy:")
        for n, exp, got in bad:
            print(f"  {n:22} reachable={got} expected={exp}")
        return 2
    dead_truly = [n for n in unreachable if n not in test_reach]
    if '--list' in argv:
        print(f"entries: {len(entries)}  total pub fns: {len(ALL)}")
        print(f"unreachable from an entry : {len(unreachable)}")
        print(f"  of which TEST/EXAMPLE-only (legitimate): {len(unreachable) - len(dead_truly)}")
        print(f"  TRULY DEAD (nothing reaches them): {len(dead_truly)}")
        print()
        for n in dead_truly:
            print(f"  TRULY DEAD  {n}")
        return 0
    if '--update-baseline' in argv:
        BASELINE.write_text(json.dumps({'truly_dead': dead_truly}, indent=1) + '\n')
        print(f"baseline written: {BASELINE} ({len(dead_truly)} entries)")
        return 0
    base = json.loads(BASELINE.read_text())['truly_dead'] if BASELINE.exists() else []
    new = [n for n in dead_truly if n not in base]
    fixed = [n for n in base if n not in dead_truly]
    print(f"reachability gate: {len(ALL)} pub fns · {len(unreachable)} unreachable · "
          f"{len(dead_truly)} truly dead · baseline {len(base)}")
    if fixed:
        print(f"  IMPROVED — {len(fixed)} baselined entries are now reachable: {', '.join(fixed)}")
        print("  (update the baseline with --update-baseline)")
    if new:
        print(f"\n  REGRESSION — {len(new)} new unreachable public function(s):")
        for n in new:
            print(f"    {n}")
        print("\n  A public function nothing reaches is dead weight or an unwired feature.")
        print("  Wire it (with a test that fails when it is removed), or delete it.")
        return 1
    print("  OK — no new unreachable public function")
    return 0

if __name__ == '__main__':
    sys.exit(main())
