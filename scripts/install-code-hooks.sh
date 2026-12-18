#!/usr/bin/env bash
# Install the amem code-refresh git hooks (post-commit, post-merge, post-checkout) into repos.
# spec-45: the code graph follows every commit. Hooks are fail-open and detached.
# Usage: scripts/install-code-hooks.sh <repo-path> [<repo-path> ...] [--force]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
HOOK_SRC="$ROOT/deploy/code-hooks/amem-code-refresh-hook.sh"
force=0
repos=()
for a in "$@"; do
  case "$a" in
    --force) force=1 ;;
    *) repos+=("$a") ;;
  esac
done
if [ "${#repos[@]}" -eq 0 ]; then
  echo "usage: $0 <repo-path> [...] [--force]" >&2
  exit 2
fi
for repo in "${repos[@]}"; do
  gitdir="$repo/.git"
  if [ ! -d "$gitdir/hooks" ]; then
    echo "REFUSE: $repo has no .git/hooks directory" >&2
    continue
  fi
  for h in post-commit post-merge post-checkout; do
    dst="$gitdir/hooks/$h"
    if [ -f "$dst" ] && ! grep -q "amem code-refresh hook (spec-45)" "$dst"; then
      if [ "$force" -eq 1 ]; then
        cp -p "$dst" "$dst.pre-amem-$(date -u +%Y%m%dT%H%M%SZ)"
      else
        echo "REFUSE: $dst exists and is not an amem hook (use --force to back it up and replace)" >&2
        continue
      fi
    fi
    cp "$HOOK_SRC" "$dst"
    chmod 0755 "$dst"
    echo "installed $dst"
  done
done
