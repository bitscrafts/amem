#!/usr/bin/env python3
# HISTORICAL — one-shot measurement from the F15 code-graph reconciliation (2026-12-15); result recorded in docs/ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md. Kept for provenance.
"""F15 — callers agreement between `demo-repo graph callers` and amem's code graph (records hygiene).

The acceptance for the code graph (`docs/ops/F15-CODE-GRAPH-RECONCILIATION-2026-12-15.md`) is callers
recall: for a sample of top-level `fn`s of demo-repo, the callers amem answers with (incoming `calls`
edges, `amem graph node <repo>:<file>::<mod>::<fn>`) are compared with `demo-repo graph callers`.

For each symbol:
    demo-repo pair  = (file, caller path after the crate prefix)   e.g. ("crates/x/src/a.rs", "a::f")
    amem pair  = (file, symbol path after `repo:file::`)       e.g. ("crates/x/src/a.rs", "a::f")
    hit        = |demo-repo ∩ amem|;  recall = hits / demo-repo callers

Two modes:
  --replay <json>    replay the exact 27 symbols of a previous run (the JSON it wrote) — reproduces a
                     quoted figure;
  (default)          sample: every 8th .rs file (sorted), top-level fns per `demo-repo graph skeleton`,
                     up to --per-file with a non-empty caller set, until --n-symbols.

Usage:
  scripts/f15-callers-recall.py --store /path/to/store-copy --replay docs/ops/F15-callers-f11-2026-12-16.json
  scripts/f15-callers-recall.py --store /path/to/store-copy --out /tmp/f15.json

The store must be a COPY indexed from the same tree (`amem index <demo-repo-src> --data-dir <copy>`); never
point it at the live data dir. `demo-repo` and `amem` come from PATH (or --demo-repo-bin/--amem-bin).
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ORIG = Path("/projects/demo-repo")


def sh(cmd, cwd=None):
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=120)
    if r.returncode != 0:
        raise SystemExit(f"command failed ({r.returncode}): {' '.join(cmd)}\n{r.stderr[:400]}")
    return r.stdout


def crate_dirs(src: Path):
    """crate name (underscores, as demo-repo prints it) -> (crate root dir, src dir)."""
    out = {}
    for cargo in sorted((src / "crates").glob("*/Cargo.toml")):
        text = cargo.read_text()
        m = re.search(r'^name\s*=\s*"([^"]+)"', text, re.M)
        if not m:
            continue
        out[m.group(1).replace("-", "_")] = (cargo.parent, cargo.parent / "src")
    return out


def symbol_to_file(symbol: str, crates: dict) -> tuple[str, str]:
    """`crate::mod::fn` -> (repo-relative file, mod path) by locating the file under the crate's src."""
    segs = symbol.split("::")
    crate, modsegs = segs[0], segs[1:-1]
    root, srcdir = crates[crate]
    if modsegs:
        cand = srcdir.joinpath(*modsegs).with_suffix(".rs")
        if cand.exists():
            return str(cand.relative_to(root.parent.parent)), "::".join(modsegs)
        cand = srcdir.joinpath(*modsegs) / "mod.rs"
        if cand.exists():
            return str(cand.relative_to(root.parent.parent)), "::".join(modsegs)
    else:
        for leaf in ("lib.rs", "main.rs"):
            if (srcdir / leaf).exists():
                return str((srcdir / leaf).relative_to(root.parent.parent)), ""
    raise SystemExit(f"cannot locate the file of {symbol}")


def orki_callers(orki_bin, orki_src, symbol):
    out = sh([orki_bin, "graph", "callers", symbol, "--json"], cwd=orki_src)
    data = json.loads(out)
    pairs = set()
    for c in data.get("callers", []):
        if c.get("how") != "calls":
            continue
        caller = c["caller"]
        # demo-repo prints `<crate>::<mod...>::<fn>`; amem's path is `<mod...>::<fn>` (no crate segment)
        parts = caller.split("::")
        path = "::".join(parts[1:]) if len(parts) > 1 else caller
        pairs.add((c["file"], path))
    return pairs


def amem_callers(amem_bin, store, repo, rel, modpath, fn):
    node = f"{repo}:{rel}::{modpath}::{fn}" if modpath else f"{repo}:{rel}::{fn}"
    out = sh([amem_bin, "graph", "node", node, "--depth", "1", "--json", "--data-dir", store])
    data = json.loads(out)
    pairs = set()
    prefix = f"{repo}:"
    for n in data.get("neighbours", []):
        if n.get("direction") != "in" or n.get("description") != "calls":
            continue
        other = n["other"]
        if not other.startswith(prefix):
            continue
        rest = other[len(prefix):]
        if "::" not in rest:
            continue
        rel2, path = rest.split("::", 1)
        pairs.add((rel2, path))
    return pairs


def sample_symbols(orki_bin, orki_src, crates, n_symbols, per_file):
    rss = sorted(str(p.relative_to(orki_src)) for p in (orki_src / "crates").rglob("*.rs"))
    picked = []
    for rel in rss[::8]:
        if len(picked) >= n_symbols:
            break
        try:
            sk = json.loads(sh([orki_bin, "graph", "skeleton", rel, "--json"], cwd=orki_src))
        except SystemExit:
            continue
        top = []
        for it in sk.get("items", []):
            if it.get("depth") != 0:
                continue
            m = re.match(r"^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)", it.get("text", ""))
            if m:
                top.append(m.group(1))
        crate = None
        for cname, (root, _src) in crates.items():
            if str((orki_src / rel).resolve()).startswith(str(root.resolve())):
                crate = cname
                break
        if crate is None:
            continue
        rest = Path(rel).parts[3:]  # after crates/<dir>/src/
        stem = Path(rest[-1]).stem
        mods = list(rest[:-1])
        if stem not in ("mod", "lib", "main"):
            mods.append(stem)
        modpath = "::".join(mods)
        for fn in top:
            if len(picked) >= n_symbols:
                break
            if len([p for p in picked if p["file"] == rel]) >= per_file:
                break
            symbol = f"{crate}::{modpath}::{fn}" if modpath else f"{crate}::{fn}"
            if orki_callers(orki_bin, orki_src, symbol):
                picked.append({"symbol": symbol, "file": rel, "modpath": modpath, "fn": fn})
    return picked


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--demo-repo-src", default=str(ORIG))
    ap.add_argument("--repo-name", default="demo-repo")
    ap.add_argument("--store", required=True, help="a COPY of the store indexed from --demo-repo-src")
    ap.add_argument("--demo-repo-bin", default="demo-repo")
    ap.add_argument("--amem-bin", default="amem")
    ap.add_argument("--replay", help="JSON from a previous run: replay its exact symbol list")
    ap.add_argument("--n-symbols", type=int, default=27)
    ap.add_argument("--per-file", type=int, default=3)
    ap.add_argument("--out", help="write the full JSON here")
    args = ap.parse_args()

    src = Path(args.orki_src)
    crates = crate_dirs(src)

    if args.replay:
        prev = json.loads(Path(args.replay).read_text())
        entries = prev["per"] if isinstance(prev, dict) else prev
        symbols = []
        for e in entries:
            sym = e["symbol"]
            rel, modpath = symbol_to_file(sym, crates)
            symbols.append({"symbol": sym, "file": rel, "modpath": modpath, "fn": sym.split("::")[-1]})
    else:
        symbols = sample_symbols(args.orki_bin, src, crates, args.n_symbols, args.per_file)

    per = []
    total_a = total_hit = 0
    for s in symbols:
        a = orki_callers(args.orki_bin, src, s["symbol"])
        b = amem_callers(args.amem_bin, args.store, args.repo_name, s["file"], s["modpath"], s["fn"])
        hit = a & b
        per.append({
            "symbol": s["symbol"],
            "A": len(a),
            "B": len(b),
            "hit": len(hit),
            "missed": sorted([list(x) for x in a - b]),
            "extra": sorted([list(x) for x in b - a]),
        })
        total_a += len(a)
        total_hit += len(hit)
    summary = {
        "symbols": len(per),
        "orki_callers": total_a,
        "matched": total_hit,
        "recall": round(total_hit / total_a, 3) if total_a else 0.0,
    }
    out = {"summary": summary, "per": per}
    text = json.dumps(out, indent=1)
    if args.out:
        Path(args.out).write_text(text + "\n")
    print("symbols\t{}".format(summary["symbols"]))
    print("orki_callers\t{}".format(summary["orki_callers"]))
    print("matched\t{}".format(summary["matched"]))
    print("recall\t{:.3f}".format(summary["recall"]))
    for p in per:
        if p["missed"]:
            print("miss\t{}\t{}".format(p["symbol"], p["missed"]))


if __name__ == "__main__":
    main()
