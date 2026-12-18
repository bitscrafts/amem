#!/bin/sh
# amem code-refresh hook (spec-45) — the code graph follows every commit.
# Installed as .git/hooks/post-commit, post-merge and post-checkout by scripts/install-code-hooks.sh.
# Fail-open: never blocks the git command, never writes to the terminal, works from the container
# (binary in the shared target, token in ~/.hermes/amem-bearer) and from the host (~/.local/bin).
REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0
[ -n "$REPO_ROOT" ] || exit 0
LOG="${HOME:-/tmp}/.local/state/amem/code-refresh-hook.log"
mkdir -p "$(dirname "$LOG")" 2>/dev/null || true
BIN="$(command -v amem 2>/dev/null || true)"
[ -z "$BIN" ] && [ -x "$HOME/.local/bin/amem" ] && BIN="$HOME/.local/bin/amem"
[ -z "$BIN" ] && [ -x /projects/_cache/targets/release/amem ] && BIN=/projects/_cache/targets/release/amem
[ -z "$BIN" ] && exit 0
export AMEM_URL="${AMEM_URL:-http://10.10.10.217:7420}"
LOCK="$REPO_ROOT/.git/amem-code-refresh.lock"
if command -v flock >/dev/null 2>&1; then
    ( flock -n 9 || exit 0; "$BIN" job code-refresh --path "$REPO_ROOT" >>"$LOG" 2>&1 ) 9>"$LOCK" >/dev/null 2>&1 &
else
    ( "$BIN" job code-refresh --path "$REPO_ROOT" >>"$LOG" 2>&1 ) >/dev/null 2>&1 &
fi
exit 0
