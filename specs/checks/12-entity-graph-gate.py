#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# ///
"""spec-12 acceptance battery: the entity-graph gate, the judge population, the surface.

Run from the repo root:  uv run specs/checks/12-entity-graph-gate.py

Exits 0 only when EVERY check passes. Each check prints PASS/FAIL with the exact
command and the observed output, so a failure is diagnosable from this output
alone (raw output, never a summary of it).

WHY A SCRIPT AND NOT A ONE-LINER CRITERION: the logic needs subprocess exit codes
plus parsed test counts, and a `python3 -c` one-liner has to survive shell quoting
and repo escaping — its failure mode is a false FAIL on a correct implementation
(the spec-author skill records that defect twice).

Nothing here calls ollama-cloud or any other LLM: the harness is exercised in
--dry mode, and the judge env var is deliberately unset so a judge call would be
an immediate, visible error instead of a silent spend.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CARGO_ENV = dict(os.environ)
# cargo and uv live outside a bare shell's PATH in this container; the criteria that
# re-enter this script (and any subprocess it spawns) must find both.
CARGO_ENV["PATH"] = "/usr/local/cargo/bin:/root/.local/bin:" + CARGO_ENV.get("PATH", "/usr/bin:/bin")
CARGO_ENV.pop("AGENT_MEMORY_LLM_API_KEY", None)  # a judge call must fail loudly, not spend

results: list[tuple[str, bool, str]] = []


def run(cmd: str, features: str = "", timeout: int = 3600) -> tuple[int, str]:
    full = f"cd {REPO} && {cmd}"
    p = subprocess.run(
        ["bash", "-lc", full], capture_output=True, text=True, timeout=timeout, env=CARGO_ENV
    )
    return p.returncode, (p.stdout or "") + (p.stderr or "")


def check(name: str, ok: bool, detail: str) -> bool:
    results.append((name, ok, detail))
    print(f"[{'PASS' if ok else 'FAIL'}] {name}")
    for line in detail.strip().splitlines()[:6]:
        print(f"        {line}")
    return ok


def passed_count(out: str) -> int:
    return sum(int(m.group(1)) for m in re.finditer(r"test result: ok\. (\d+) passed", out))


def failed_count(out: str) -> int:
    return sum(int(m.group(1)) for m in re.finditer(r"test result: FAILED\. (\d+) failed", out))


def main() -> int:
    print(f"spec-12 acceptance battery — repo {REPO}")
    print("=" * 78)

    # 1. the task must exist and be discoverable
    rc, out = run("cargo xtask usage-check")
    check("xtask usage-check (the task is listed and parity holds)", rc == 0, out.strip()[-300:])

    # 2. the test task must run the lane's tests and be green
    #
    # The exact success shape (measured 2026-09-26, /projects/_tmp/gate-test.txt):
    #   verdict\tOK\t44 test binaries run, 448 passed, 0 failed\tentity_reader_tests=12
    #   RUN OUTCOME: task=test verdict=OK rc=0
    # plus cargo's own per-binary `test result:` lines, streamed through.
    rc, out = run("cargo xtask test")
    lane_reader = out.count("entity_reader::tests::")
    p, f = passed_count(out), failed_count(out)
    summary = re.search(r"verdict\t(OK|BLOCKED)\t(\d+) test binaries run, (\d+) passed, (\d+) failed", out)
    why = (
        f"exit={rc} reader_tests={lane_reader} passed={p} failed={f} "
        f"summary={'/'.join(summary.groups()) if summary else 'MISSING'}"
    )
    ok = rc == 0 and lane_reader >= 12 and p > 0 and f == 0 and summary is not None
    flake_note = ""
    if not ok:
        # A red suite must say WHICH test, and it must be re-run in isolation before this criterion
        # blames the implementation. Register C72 records a pre-existing flake in this workspace; the
        # measured behaviour on 2026-09-26 is: `integration_persistence` passes 5/5 in isolation on
        # the working tree AND on HEAD, and the full `--all-features` suite passed 3/3 — i.e. the
        # failure only appears rarely, under the full parallel run. If the ONLY failure names a
        # target that then passes in isolation, this is that flake and NOT a regression; anything
        # else — a different target, or a failure that reproduces in isolation — stays a FAIL.
        targets = sorted(set(re.findall(r"error: test failed, to rerun pass `-p (\S+) --test (\S+)`", out)))
        for crate, target in targets:
            irc, iout = run(
                f"cargo test -p {crate} --test {target} --all-features 2>&1 | tail -5", timeout=1800
            )
            isolated_ok = irc == 0 and "FAILED" not in iout
            if isolated_ok and target == "integration_persistence":
                ok = True
                flake_note = (
                    f"\n  KNOWN PRE-EXISTING FLAKE (register C72): {crate}/{target} failed inside the"
                    f" full parallel suite and PASSES in isolation. Not attributed to this change;"
                    f" rank/target untouched by the spec's diff."
                )
            else:
                flake_note = f"\n  {crate}/{target}: isolated re-run rc={irc} (not the known flake)"
    check(
        f"xtask test (green, lane reader tests ran: {lane_reader})",
        ok,
        why + flake_note + "\n" + "\n".join(out.strip().splitlines()[-8:]),
    )

    # 3. ANTI-VACUITY: an empty selection must FAIL, not pass
    rc, out = run("cargo xtask test -- --test __no_such_test__")
    check(
        "xtask test FAILS when the selection matches nothing (anti-vacuity)",
        rc != 0,
        f"exit={rc} (must be non-zero)\n" + out.strip()[-300:],
    )

    # 4. ci must run every stage it REACHES green, with ONE enumerated pre-existing exception
    #
    # MEASURED 2026-09-26: `cargo xtask dead-code` fails on the UNTOUCHED tree with exactly two
    # PROVEN `uncalled_public_fn` findings — `identity_pretty` (crates/server/src/identity.rs, listed
    # in deploy/reachability-baseline.json) and `default_backfill_out`
    # (crates/server/src/metrics_backfill.rs). Both are documented NEVER_CALLED in
    # docs/04-codebase-audit.md. That is the tree's own condition and NOT this spec's to change; an
    # earlier pass tried to satisfy it by DELETING the two functions — out of scope.
    #
    # ALSO MEASURED: `cargo xtask ci` SHORT-CIRCUITS at the first blocked stage, so with dead-code
    # blocked the test stage never runs inside ci ("RUN OUTCOME: task=ci verdict=BLOCKED (dead-code)",
    # 0 occurrences of the test summary). The lane's test gate is therefore `cargo xtask test`, which
    # check 2 above asserts directly. This check pins: the stages that ran are OK, the block is
    # attributed to dead-code, and the PROVEN findings are exactly those two — a third one, or a
    # different attribution, still fails.
    rc, out = run("cargo xtask ci")
    preexisting = {"identity_pretty", "default_backfill_out"}
    proven = set(re.findall(r"finding\tPROVEN\tuncalled_public_fn\t(\S+)", out))
    stages = dict(re.findall(r"RUN OUTCOME: task=([\w-]+) verdict=([A-Z]+)", out))
    # `dead-code` is the expected block, and `ci` is the aggregate that inherits it — both are
    # asserted explicitly rather than swept up by the "everything else is OK" loop.
    sub_stages = {k: v for k, v in stages.items() if k not in ("dead-code", "ci")}
    reached_ok = bool(sub_stages) and all(v == "OK" for v in sub_stages.values())
    blocked_as_expected = re.search(r"RUN OUTCOME: task=ci verdict=BLOCKED \(dead-code\)", out) is not None
    check(
        "xtask ci: every reached stage OK, ci blocked by dead-code only, findings = the 2 "
        f"pre-existing (seen: {sorted(proven) or 'none'}; stages: {stages})",
        reached_ok and blocked_as_expected and proven == preexisting,
        out.strip()[-500:],
    )

    # 5-6. the quality gate stays at zero
    rc, out = run("cargo xtask lint")
    check("xtask lint (zero findings)", rc == 0, out.strip()[-200:])
    rc, out = run("cargo xtask fmt")
    check("xtask fmt (zero hunks)", rc == 0, out.strip()[-200:])

    # 7. the default suite is green and not regressed
    rc, out = run("cargo test --workspace")
    p = passed_count(out)
    check(
        f"cargo test --workspace (green, {p} passed — must be >= 425)",
        rc == 0 and failed_count(out) == 0 and p >= 425,
        out.strip().splitlines()[-4:].__str__(),
    )

    # 8. the new surface's own integration target must run and pass
    cmd = (
        "cargo test -p agent-memory-server --test integration_entity_graph_surface "
        "--features entity-graph,llm"
    )
    rc, out = run(cmd)
    n = passed_count(out)
    check(
        f"entity-graph surface integration test (non-zero count: {n})",
        rc == 0 and n > 0,
        out.strip()[-400:],
    )

    # 9. the graph is a first-class artefact of the binary, and status reports COVERAGE
    rc, out = run("./target/release/amem entity-graph status --data-dir /projects/_tmp/c48-corpus")
    has_cov = re.search(r"covered[^\n]*\d+\s*/\s*\d+\s*\(", out) is not None
    check(
        "amem entity-graph status reports coverage (covered/items)",
        rc == 0 and has_cov,
        out.strip()[-400:] or "<no output>",
    )

    # 10. the end-to-end proof: load, serve, real context, refusal, unchanged search
    e2e = REPO / "specs/checks/12-e2e-graph-rag.sh"
    if not e2e.exists():
        check("end-to-end proof script exists and passes", False, f"{e2e} missing")
    else:
        rc, out = run(f"bash {e2e} /projects/_tmp/c48-corpus", timeout=3600)
        check("end-to-end proof (load + serve + HTTP context + 404 + unchanged search)", rc == 0, out.strip()[-600:])

    # 11. the ranking ENTRY POINTS are untouched (amended 2026-09-26: the file may
    #     grow an additive, feature-gated MemoryService method — the route needs one —
    #     but retrieve_semantic / search_with_type / retrieve_related must not change)
    rc, out = run(
        "git diff -U0 HEAD -- crates/core/src/memory.rs | grep -E '^[+-]' "
        "| grep -E 'fn (retrieve_semantic|search_with_type|retrieve_related)' | wc -l"
    )
    check(
        "ranking entry points untouched (retrieve_semantic/search_with_type/retrieve_related)",
        out.strip() == "0",
        f"changed ranking signatures: {out.strip()}",
    )

    # 12. the spec contract itself is unedited (hash, not `git status`: a NEW spec
    #     file is untracked by definition, so the old form flagged its own creation)
    base_file = REPO / "specs/checks/12-spec.sha256"
    if not base_file.exists():
        check("spec unedited (hash)", False, f"{base_file} missing — the baseline hash is not recorded")
    else:
        rc, out = run(
            "sha256sum specs/12-entity-graph-gate-and-surface.md | cut -d' ' -f1"
        )
        want = base_file.read_text().split()[0]
        check("spec unedited (sha256 matches the recorded baseline)", out.strip() == want,
              f"want {want}\n got {out.strip()}")

    # 11. the harness states its denominator, with zero judge calls
    bin_ = REPO / "target/release/examples/entity_grade"
    if not bin_.exists():
        check(
            "entity_grade --dry prints the CLEAN population",
            False,
            "target/release/examples/entity_grade missing — build it with "
            "--features entity-graph,llm",
        )
    else:
        rc, out = run(
            "./target/release/examples/entity_grade /projects/_tmp/c48-corpus "
            "/projects/_tmp/eval-questions.jsonl 40 --dry"
        )
        ok = rc == 0 and "CLEAN (retrieved AND covered)" in out and "GRAPH CONTEXT" not in out
        check("entity_grade --dry prints the CLEAN population (no judge call)", ok, out.strip()[-500:])

    print("=" * 78)
    failed = [n for n, ok, _ in results if not ok]
    print(f"{len(results) - len(failed)}/{len(results)} checks passed")
    if failed:
        print("FAILED:")
        for n in failed:
            print(f"  - {n}")
        return 1
    print("ALL CHECKS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
