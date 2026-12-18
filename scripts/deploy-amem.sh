#!/usr/bin/env bash
# Deploy amem to host: build the release binary (since 2026-12-15), prove what it contains, swap it in atomically, restart, and verify the
# surfaces that matter. Supersedes `deploy-amem-heal.sh`, which was written for one heal and hard-codes its name.
#
# WHY EACH STEP IS HERE (all measured, none decorative):
#   1. build release            — the service runs the RELEASE binary since 2026-12-15; the debug build is 284 MiB and
#                                 measured 12x slower on graph-context (504.9 ms vs 39.8 ms, same store, same query).
#   2. verify the binary        — `grep -c graph-lane` is the check that caught a 40-day outage (DEF-001): a binary can
#                                 build, install and serve while missing the feature the deployment exists for.
#   3. back up the live binary  — dated, never overwritten. A rollback that needs a rebuild is not a rollback.
#   4. scp to `.new` then mv    — `mv` within the same filesystem is atomic, so the service never sees a half-written
#                                 binary; scp straight onto the live path does.
#   5. restart via systemctl --user
#                               — the unit is a USER unit on host: `systemctl status amem` at system scope says
#                                 "could not be found", which is how a deploy gets skipped on a false negative.
#   6. verify the service      — health answers, `vector_index.phase` is reported, and the graph answers a real query.
#                                 A restart that returns 0 is not a deployment.
#
# Usage:
#   scripts/deploy-amem.sh --dry-run     everything except the swap, restart and service checks
#   scripts/deploy-amem.sh               full deploy
#
# Exit codes: 0 deployed and verified; 1 refused or failed (reason printed); 2 usage/environment.
set -uo pipefail

REPO="${AMEM_REPO:-/projects/amem}"
HOST="${AMEM_HOST:-user@host}"
BIN_NAME="amem"
# The remote path must be ABSOLUTE for `scp` (which does not expand `$HOME`) while still being resolved on the
# remote side (2026-12-15). It used to be the literal string `\$HOME/.local/bin/amem`: the ssh steps expanded it
# because sshd runs a shell, but `scp host:\$HOME/...` does not, so the copy went to a file NAMED `$HOME` and the
# deploy refused with `scp: dest open "$HOME/.local/bin/amem.new": No such file or directory` after it had already
# backed up the live binary. Resolved once, here, and used verbatim by both.
REMOTE_HOME="${AMEM_REMOTE_HOME:-}"
UNIT="amem.service"
DRY_RUN=0

for arg in "$@"; do
    case "$arg" in
        --dry-run) DRY_RUN=1 ;;
        --help|-h) sed -n '2,28p' "$0"; exit 0 ;;
        *) echo "REFUSE: unknown argument '$arg'" >&2; exit 2 ;;
    esac
done

say() { printf '%s %s\n' "$(date -u +%H:%M:%SZ)" "$*"; }
refuse() { printf '%s REFUSE: %s\n' "$(date -u +%H:%M:%SZ)" "$*" >&2; exit 1; }

cd "$REPO" || refuse "repo not found at $REPO"
export PATH=/usr/local/cargo/bin:$PATH

# Resolve the remote home ONCE, before anything is written: every path below (backup, temp name, swap) must be the
# same absolute string on both sides, because `scp` does not run a shell and will not expand `$HOME` for you.
[ -n "$REMOTE_HOME" ] || REMOTE_HOME=$(ssh -o ConnectTimeout=10 "$HOST" 'printf %s "$HOME"') \
    || refuse "could not resolve the remote home directory on $HOST"
[ -n "$REMOTE_HOME" ] || refuse "remote home resolved to an empty string — refusing to guess a path"
REMOTE_BIN="$REMOTE_HOME/.local/bin/amem"

say "1/6 build the binary in the profile the service actually runs"
# RELEASE since 2026-12-15. The live binary was a DEBUG build (284 MiB) for a month, and the numbers the graph was
# blamed for were debug numbers: measured on a copy of the live store (8 627 entities, 14 335 relations) with the
# same code, graph-context is 504.9 ms per request in debug and 39.8 ms in release (node_view 0.38 vs 0.13 ms).
# The profile change is a deliberate change WITH its own measurement, which is this one; the bench is
# `cargo run --release -p agent-memory-core --features entity-graph --example entity_snapshot_bench -- <copy>`.
if ! cargo build --release -p agent-memory-server 2>&1 | tail -2; then
    refuse "build failed"
fi
BIN="/projects/_cache/targets/release/$BIN_NAME"
[ -x "$BIN" ] || refuse "release binary not found at $BIN"
say "    built $BIN ($(stat -c%s "$BIN") bytes, sha256 $(sha256sum "$BIN" | cut -c1-16)…)"

say "2/6 verify the binary carries what it must"
# The graph feature: a binary that builds without it serves every route and answers nothing (DEF-001, 40 days).
count=$(grep -c "graph-lane" "$BIN" 2>/dev/null || echo 0)
[ "$count" -gt 0 ] || refuse "the built binary contains no 'graph-lane' route — the entity-graph feature is missing"
# spec-31: the navigation verbs exist as subcommands. A help text is cheap and it is the surface the operator calls.
"$BIN" graph --help >/dev/null 2>&1 || refuse "the built binary has no \`graph\` subcommand — spec-31 is not in it"
say "    graph-lane present (×$count), \`graph\` subcommand present"

if [ "$DRY_RUN" -eq 1 ]; then
    say "DRY RUN: would back up the live binary, scp, mv, restart $UNIT and verify. Nothing was changed."
    exit 0
fi

say "3/6 back up the live binary on $HOST"
stamp=$(date -u +%Y%m%dT%H%M%SZ)
ssh -o ConnectTimeout=10 "$HOST" "cp $REMOTE_BIN $REMOTE_BIN.bak-$stamp && ls -l $REMOTE_BIN.bak-$stamp" \
    || refuse "could not back up the live binary — refusing to replace something I cannot restore"

say "4/6 copy and swap atomically"
scp -q "$BIN" "$HOST:$REMOTE_BIN.new" || refuse "scp failed"
ssh -o ConnectTimeout=10 "$HOST" "chmod 0755 $REMOTE_BIN.new && mv $REMOTE_BIN.new $REMOTE_BIN && sha256sum $REMOTE_BIN" \
    || refuse "swap failed"

say "5/6 restart $UNIT (user unit)"
ssh -o ConnectTimeout=10 "$HOST" "systemctl --user restart $UNIT" || refuse "restart failed"

say "6/6 verify the service"
# Bearer token for the authenticated verify calls (F01, 2026-12-16): the service on 0.0.0.0 now
# refuses to start without a token, and /v1/graph/topics needs it. From AGENT_MEMORY_TOKEN or the
# 0600 file ~/.hermes/amem-bearer; the health probe is public and needs none.
TOK="${AGENT_MEMORY_TOKEN:-}"
if [ -z "$TOK" ] && [ -r "${AGENT_MEMORY_TOKEN_FILE:-$HOME/.hermes/amem-bearer}" ]; then
    TOK="$(tr -d '[:space:]' < "${AGENT_MEMORY_TOKEN_FILE:-$HOME/.hermes/amem-bearer}")"
fi
remote_get() { # $1 = path; token travels over stdin, never on the ssh command line
    local path="$1"
    printf '%s\n' "$TOK" | ssh -o ConnectTimeout=10 "$HOST" "IFS= read -r T; curl -s -m 10 -H \"Authorization: Bearer \$T\" 'http://localhost:7420${path}'"
}
ok=0
for attempt in $(seq 1 45); do
    if ssh -o ConnectTimeout=8 "$HOST" 'curl -s -m 4 http://localhost:7420/v1/health >/dev/null 2>&1'; then
        say "    port answered after ${attempt}s"
        ok=1
        break
    fi
    sleep 1
done
[ "$ok" -eq 1 ] || refuse "the port did not answer within 45 s"

health=$(ssh -o ConnectTimeout=10 "$HOST" 'curl -s -m 8 http://localhost:7420/v1/health')
echo "$health" | grep -q '"entity_graph_serving":true' || refuse "health does not report the graph serving: $health"
echo "$health" | grep -q '"phase"' || refuse "health does not report vector_index.phase: $health"

topics=$(remote_get /v1/graph/topics)
echo "$topics" | grep -q '"count":[1-9]' || refuse "the navigation surface answers but holds no topic: $topics"
# Negative control (F01): a protected route with no token must be 401 — the auth is really on.
code=$(ssh -o ConnectTimeout=10 "$HOST" 'curl -s -o /dev/null -m 8 -w "%{http_code}" http://localhost:7420/v1/graph/topics')
[ "$code" = "401" ] || refuse "a protected route answered $code with no token — auth is NOT in force"
say "    health ok, graph serving (with token), topics present, no-token request = 401"

# spec-44: track the deploy (history + sha256) and keep only the newest DEPLOY_KEEP_BAKS backups
# next to the binary; older ones move to ~/.local/share/amem/retired-bin with a manifest.
KEEP_BAKS="${DEPLOY_KEEP_BAKS:-3}"
ssh -o ConnectTimeout=10 "$HOST" "mkdir -p \$HOME/.local/share/amem" >/dev/null 2>&1 || true
if scp -q "$(dirname "$0")/deploy-retention.py" "$HOST:$REMOTE_HOME/.local/share/amem/deploy-retention.py" 2>/dev/null; then
    retention=$(ssh -o ConnectTimeout=10 "$HOST" "python3 \$HOME/.local/share/amem/deploy-retention.py --bin $REMOTE_BIN --new-backup amem.bak-$stamp --keep $KEEP_BAKS" 2>&1 | tail -2 | tr '\n' ' ')
    say "    retention: ${retention:-skipped}"
else
    say "    retention: WARNING could not copy deploy-retention.py (deploy itself succeeded)"
fi

say "DEPLOYED: $BIN → $HOST:$REMOTE_BIN (backup .bak-$stamp)"
