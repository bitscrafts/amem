#!/usr/bin/env bash
# spec-24 R2 + R2-CONTROL — the acceptance test: /v1/memory/{topic}/search
# must be BYTE-IDENTICAL whether or not the new graph-lane route is ever
# called.
#
# This runs `integration_graph_lane_surface.rs`'s
# `calling_graph_lane_never_changes_base_search_results` test, which is a
# deterministic in-process proof (MockEmbedder, one `Arc<dyn MemoryService>`,
# `tower::ServiceExt::oneshot` against the SAME router — no process restart,
# no network non-determinism). This is NOT a shortcut: a live-store HTTP
# round trip was tried first and found unusable for a byte-identity
# assertion — measured directly against a real `amem` process serving
# /projects/_tmp/c48-corpus, FIVE CONSECUTIVE `GET .../search?q=pi&k=10`
# calls with nothing else happening between them already produced two
# distinct response bodies (md5sum changed on the 4th->5th call). That
# jitter comes from the real FastEmbed (ONNX, multi-threaded) embedder and
# `search.rs`'s time-dependent decay multiplier -- both pre-existing
# properties of the base system, unrelated to this spec's route -- so a
# byte-identity check over that path would be a coin flip regardless of
# whether graph-lane is ever called. See this test file's own module doc for
# the measured numbers and the precedent it follows
# (`integration_entity_graph_surface.rs`'s `the_reader_does_not_change_ranking`,
# spec-12).
#
# Usage: specs/checks/24-base-unchanged.sh

set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO" || exit 1
export PATH="/usr/local/cargo/bin:$PATH"

echo "=============== spec-24 R2: base search is byte-identical ==============="
echo "test: integration_graph_lane_surface::calling_graph_lane_never_changes_base_search_results"
echo "(deterministic MockEmbedder proof -- see this script's header comment for why)"
echo

OUT="$(mktemp)"
if cargo test -p agent-memory-server --features entity-graph,llm \
    --test integration_graph_lane_surface \
    calling_graph_lane_never_changes_base_search_results \
    -- --nocapture 2>&1 | tee "$OUT"; then
  RC=0
else
  RC=1
fi

echo
if grep -q "^test result: ok\. 1 passed; 0 failed" "$OUT"; then
  echo "=============== summary ==============="
  echo "ALL CHECKS PASSED"
  rm -f "$OUT"
  exit 0
fi

echo "=============== summary ==============="
echo "FAILED: the base-search-unchanged test did not report '1 passed; 0 failed'"
rm -f "$OUT"
exit 1
