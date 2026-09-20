#!/usr/bin/env python3
"""Check whether an Ollama Cloud model consumes the quota bar.

WHY THIS EXISTS
---------------
We got this wrong once by inference: `limits.weekly.models[]` was read as a
billing statement, and presence in it was taken to mean the model consumes
quota. The user challenged it; a burst test disproved it. So the rule is: do not
infer from the lists, MEASURE the bar over a burst.

    limits.*.models[] is a LOG OF REQUESTS SEEN, not a billing statement.
    A model's own request_count moving proves the call landed, not that it cost.

METHOD (single-call before/after deltas DO NOT WORK -- reporting lags; a control
call to the known-billed glm-5.2 moved nothing):

    baseline -> burst of N calls -> immediate read -> settle -> read again
    compare: (a) the model's own count growth
             (b) the usage bar delta
             (c) AMBIENT traffic on another model (the live control)

    Bar unchanged + control moved  => the null is real, the model is free.
    Bar moved                      => it consumes quota.

PRECISION CAVEAT: the bar is reported to 3 decimal places, so 0.001 = 0.1% of
the allowance. A short burst cannot distinguish "consumes nothing" from "consumes
less than 0.001". Scale N up if you need to rule out a small true cost -- and
mind the allowance, since a metered model at N calls WILL spend some.

    usage: check-ollama-usage.py [model-tag] [burst]
           check-ollama-usage.py                  # nemotron-3-nano:30b-cloud, 25
"""
import json, os, pathlib, sys, time, urllib.request

MODEL = sys.argv[1] if len(sys.argv) > 1 else "nemotron-3-nano:30b-cloud"
N = int(sys.argv[2]) if len(sys.argv) > 2 else 25

KEY = ""
key_file = os.path.expanduser("~/.config/amem/llm-key.env")
for line in pathlib.Path(key_file).read_text().splitlines():
    if line.startswith("AGENT_MEMORY_LLM_API_KEY="):
        KEY = line.split("=", 1)[1].strip()
if not KEY:
    raise SystemExit(f"no AGENT_MEMORY_LLM_API_KEY in {key_file}")
BASE = "https://ollama.com"
H = {"Authorization": f"Bearer {KEY}", "Content-Type": "application/json"}


def snap():
    """Read the usage payload. Returns usage bars, costs, and per-model counts."""
    req = urllib.request.Request(f"{BASE}/api/usage",
                                 headers={"Authorization": f"Bearer {KEY}"})
    with urllib.request.urlopen(req, timeout=30) as r:
        d = json.load(r)
    # `models` may be absent/None depending on the account state -- normalise to
    # a dict rather than assuming a list, which is what crashed an earlier
    # version of this script.
    def counts(scope):
        return {m.get("name"): m.get("request_count") for m in
                (d["limits"][scope].get("models") or [])}
    return {"session": d["limits"]["session"]["usage"],
            "weekly": d["limits"]["weekly"]["usage"],
            "cost": d["activity"]["cost"],
            "session_models": counts("session"),
            "weekly_models": counts("weekly")}


def stem(tag):
    """Model identity without the transport suffix (`-cloud` / `:cloud`)."""
    return tag.replace("-cloud", "").split(":cloud")[0].split(":")[0]


def counts_for(s, tag):
    """Every tracked key that belongs to this model, across both scopes."""
    want = stem(tag)
    out = {}
    for scope in ("session_models", "weekly_models"):
        for k, v in (s[scope] or {}).items():
            if want in k:
                out[f"{scope}:{k}"] = v
    return out


def ambient(s):
    """The live control: counts for models we are NOT testing."""
    want = stem(MODEL)
    return {k: v for k, v in (s["session_models"] or {}).items() if want not in k}


def show(label, s):
    print(f"  {label:10} session={s['session']:<8} weekly={s['weekly']:<8} cost={s['cost']}")
    print(f"             {stem(MODEL)} tracked: {counts_for(s, MODEL) or '{}  (not listed)'}")
    print(f"             ambient control  : {ambient(s)}")


def call(i):
    body = json.dumps({"model": MODEL,
                       "prompt": f"Answer with exactly one word: ok ({i})",
                       "stream": False,
                       "options": {"num_predict": 16}}).encode()
    req = urllib.request.Request(f"{BASE}/api/generate", data=body, headers=H)
    try:
        with urllib.request.urlopen(req, timeout=180) as r:
            d = json.load(r)
        return (d.get("eval_count") or 0), None
    except Exception as e:
        return -1, str(e)


def main():
    print(f"MODEL = {MODEL}   burst = {N}")
    print("\n=== A. baseline ===")
    before = snap()
    show("before", before)

    print(f"\n=== B. burst of {N} calls ===")
    ok = tok = 0
    errs = {}
    for i in range(N):
        ev, err = call(i)
        if err:
            errs[err[:80]] = errs.get(err[:80], 0) + 1
        else:
            ok += 1
            tok += ev
        if (i + 1) % 5 == 0:
            print(f"    ... {i+1}/{N} ({ok} ok, {tok} tokens)")
    print(f"  {ok}/{N} succeeded, {tok} output tokens")
    for e, c in errs.items():
        print(f"    ERR x{c}: {e}")

    print("\n=== C. immediate re-read (may still be lagged) ===")
    show("immediate", snap())

    print("\n=== D. settle 120s ===")
    time.sleep(120)
    after = snap()
    show("after", after)

    print("\n=== E. VERDICT ===")
    g_before, g_after = counts_for(before, MODEL), counts_for(after, MODEL)
    growth = {k: (g_after.get(k, 0) or 0) - (g_before.get(k, 0) or 0)
              for k in set(g_before) | set(g_after)}
    amb_b, amb_a = ambient(before), ambient(after)
    amb_growth = {k: (amb_a.get(k, 0) or 0) - (amb_b.get(k, 0) or 0)
                  for k in set(amb_b) | set(amb_a)}
    d_s = round(after["session"] - before["session"], 5)
    d_w = round(after["weekly"] - before["weekly"], 5)

    print(f"  {stem(MODEL)} count growth : {growth or 'not tracked'}")
    print(f"  ambient control growth : {amb_growth}")
    print(f"  session bar delta      : {d_s}")
    print(f"  weekly bar delta       : {d_w}")
    print()
    recorded = sum(v for v in growth.values() if v and v > 0)
    if recorded >= ok * 0.5:
        print(f"  calls landed: YES (count +{recorded} for {ok} calls)")
    elif growth:
        print(f"  calls landed: PARTIAL (count +{recorded} for {ok} calls)")
    else:
        print(f"  calls landed: not reflected in the per-model lists "
              f"(this model is not tracked there at all)")

    # THE VERDICT MUST BE HONEST ABOUT ATTRIBUTION.
    #
    # The bar is reported to 3 decimals and LAGS, and this machine runs other
    # Ollama traffic constantly (our own agent sessions use deepseek). So if the
    # ambient control moved at all, any bar movement cannot be attributed to the
    # model under test -- an earlier version of this script wrongly reported
    # "DOES consume quota" for gpt-oss on exactly that confound. Require the
    # control to be still before believing a positive.
    control_moved = any(v for v in amb_growth.values() if v)
    bar_moved = d_s != 0 or d_w != 0

    if bar_moved and control_moved:
        print("  consumption: *** INCONCLUSIVE *** — the bar moved, but so did the")
        print(f"    ambient control {amb_growth}. Movement cannot be attributed to")
        print("    this model. Re-run in a QUIET window (no other Ollama traffic).")
    elif bar_moved:
        print(f"  consumption: **bar MOVED by session {d_s} / weekly {d_w} with the")
        print("    control still => this model DOES consume quota.**")
    elif control_moved:
        print("  consumption: **bar did not move while the control did => free at this")
        print("    precision** (0.001). A small true cost below 0.001% is not excluded;")
        print("    raise the burst size to narrow that.")
    else:
        print("  consumption: INCONCLUSIVE — neither the bar nor the control moved, so")
        print("    reporting may simply be lagged. Retry with a longer settle.")


if __name__ == "__main__":
    main()
