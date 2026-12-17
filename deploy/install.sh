#!/usr/bin/env bash
# install.sh — install the single-process `amem` onto a host.
#
# Runs ON the target host (does not cross ssh). Copies the binary into place and
# installs the systemd user unit, then optionally starts it.
#
# Usage (on the host):
#   ./install.sh --binary /path/to/amem            # install + enable + start
#   ./install.sh --binary /path/to/amem --no-start # install only
#   ./install.sh --binary ... --rollback           # restore the retired pair
#
# Design notes (learned the hard way — see docs/ops/single-process-deploy-caveats.md):
#   * Unit goes to ~/.local/share/systemd/user, NOT ~/.config/systemd/user.
#     That path sits BELOW the quadlet generator, so a unit here does not shadow
#     a container unit; the cutover stays explicit (caveat C12 / K4).
#   * The old two-service pair both bind :7420. If left enabled, the new unit
#     fails to bind and loops (Restart=always). So they must be STOPPED,
#     DISABLED and their unit FILES REMOVED — not merely stopped (caveat K4).
#   * Nothing is deleted. Retired units are MOVED to *.retired/.
#   * Boot-start needs BOTH `enable` (persistent symlink) and `Linger=yes`.

set -euo pipefail

BIN_DIR="$HOME/.local/bin"
UNIT_DIR="$HOME/.local/share/systemd/user"
RETIRED_DIR="$HOME/.local/share/systemd/user.retired"
UNIT_NAME="amem.service"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

BINARY=""
DO_START=1
ROLLBACK=0

while [ $# -gt 0 ]; do
  case "$1" in
    --binary)   BINARY="${2:-}"; shift 2 ;;
    --no-start) DO_START=0; shift ;;
    --rollback) ROLLBACK=1; shift ;;
    -h|--help)  sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

say() { printf '==> %s\n' "$*"; }

# ---------------------------------------------------------------- rollback ---
if [ "$ROLLBACK" = "1" ]; then
  say "ROLLBACK: restoring the retired two-service pair"
  systemctl --user stop "$UNIT_NAME" 2>/dev/null || true
  systemctl --user disable "$UNIT_NAME" 2>/dev/null || true
  for u in agent-memory-rest.service agent-memory-mcp.service; do
    if [ -f "$RETIRED_DIR/$u" ]; then
      mv -f "$RETIRED_DIR/$u" "$UNIT_DIR/$u"
      echo "    restored $u"
    else
      echo "    !! $u not found in $RETIRED_DIR" >&2
    fi
  done
  systemctl --user daemon-reload
  systemctl --user enable --now agent-memory-rest.service agent-memory-mcp.service
  say "rollback done — verify:"
  curl -s -m 8 http://127.0.0.1:7420/v1/health || true
  echo
  exit 0
fi

# ---------------------------------------------------------------- install ----
[ -n "$BINARY" ] || { echo "error: --binary <path> is required" >&2; exit 2; }
[ -f "$BINARY" ] || { echo "error: binary not found: $BINARY" >&2; exit 2; }
[ -x "$BINARY" ] || { echo "error: binary not executable: $BINARY" >&2; exit 2; }

say "0/5 preflight"
echo "    linger: $(loginctl show-user "$USER" 2>/dev/null | grep -i linger || echo 'UNKNOWN')"
if ! loginctl show-user "$USER" 2>/dev/null | grep -qi 'linger=yes'; then
  echo "    !! Linger is NOT enabled — the service will not start at boot until login." >&2
  echo "       Fix with: sudo loginctl enable-linger $USER" >&2
fi
if ss -ltn 2>/dev/null | grep -q ':7420'; then
  echo "    :7420 is currently BOUND (old service still running?) — it will be stopped next."
fi

say "1/5 stop + disable the old pair (they hold :7420)"
systemctl --user stop agent-memory-rest.service agent-memory-mcp.service 2>/dev/null || true
systemctl --user disable agent-memory-rest.service agent-memory-mcp.service 2>/dev/null || true
sleep 3
systemctl --user is-active agent-memory-rest.service agent-memory-mcp.service 2>/dev/null || true

say "2/5 move the old unit FILES aside (disable alone is not enough)"
mkdir -p "$RETIRED_DIR"
for u in agent-memory-rest.service agent-memory-mcp.service; do
  if [ -f "$UNIT_DIR/$u" ]; then
    mv -f "$UNIT_DIR/$u" "$RETIRED_DIR/$u"
    echo "    retired $u"
  fi
done

say "3/5 install the binary"
# `--binary` may legitimately point AT the install destination when the caller has
# already deployed (e.g. deploy-amem.sh put it in ~/.local/bin/amem, then install.sh
# runs to place the units). `install` refuses to copy a file onto itself — "are the
# same file" — and under `set -e` that aborted the run BEFORE the units were
# installed, leaving the timers unarmed. Measured during the 2026-09-25 deploy.
# Compare realpaths and treat a self-install as already-done.
if [ "$(readlink -f "$BINARY")" = "$(readlink -f "$BIN_DIR/amem" 2>/dev/null || echo '')" ]; then
  echo "    $BIN_DIR/amem  (already the given binary — nothing to copy)"
else
  install -m 0755 "$BINARY" "$BIN_DIR/amem"
fi
echo "    $BIN_DIR/amem  ($(stat -c %s "$BIN_DIR/amem") bytes, sha256 $(sha256sum "$BIN_DIR/amem" | cut -c1-16)…)"

say "4/5 install the unit"
# Path must be `systemd/amem.service` (where the file lives), not `$SCRIPT_DIR/amem.service`.
# Measured 2026-09-25: the old path made step 4 abort with "cannot stat" — and because
# step 4 precedes 4b, the SCHEDULED JOB UNITS were never installed either, so the
# install silently did less than it claimed while looking like it had run.
install -m 0644 "$SCRIPT_DIR/systemd/amem.service" "$UNIT_DIR/$UNIT_NAME"
echo "    $UNIT_DIR/$UNIT_NAME"

# The SCHEDULED job units (timers + their services) have no other install path:
# before this step, nothing in the repository copied them, so the five job units
# on the host got there by hand and could not be reproduced from a clean checkout
# (register C89 — and `deploy-drift` could not see it, because units were outside
# its `deployable_globs` scope at the time).
#
# ORDER MATTERS AND IS CHECKED, NOT ASSUMED: a unit that calls a subcommand the
# deployed binary does not implement fails on every tick and nothing amem-side
# records it. `amem-metrics-append.service` runs `amem metrics --append`, which
# does NOT exist in binaries before this change. So the units are installed only
# after the binary above, and the subcommand is probed first — if the binary
# cannot answer it, the units are SKIPPED with a loud message rather than left
# to fail quietly at 08:05.
say "4b/5 install the scheduled job units (timers + services)"
JOB_UNITS="amem-backup.timer amem-consolidate-cron.timer amem-consolidate.service amem-consolidate-health.service amem-no-loss-gate.service amem-backup.service amem-consolidate-health.timer amem-metrics-append.timer amem-no-loss-gate.timer amem-job@.service amem-metrics-append.service"
# Scripts that a binary subcommand has SUPERSEDED. They are retired (renamed, not
# deleted) rather than left in place: an executable orphan is how a stale
# reference runs the wrong implementation later, and the host has no repo to
# compare against (register C84/C88). Verified before adding this: the host's
# copy is still present and executable, and nothing arms it once the timer points
# at the new unit (the old instantiation is `static`/`inactive`).
# Scripts that a subcommand replaced AND that were actually deployed to the
# host. Retired here (moved aside, never deleted) so a stale copy cannot be
# re-run by a stale reference.
#
# `backfill-metrics.py` is deliberately NOT in this list: it was never
# deployed (measured — no crontab entry, no unit, absent from ~/.local/bin),
# so there is nothing on the host to retire. Its replacement is
# `amem metrics --backfill`, available on demand.
SUPERSEDED="amem-metrics-append.sh amem-metrics-report.py amem-consolidate-cron.sh consolidate-health.sh no-loss-gate.sh amem-no-loss-probe amem-backup.sh"
if "$BIN_DIR/amem" metrics --append --log /dev/null >/dev/null 2>&1 || \
   "$BIN_DIR/amem" metrics --report --log /dev/null >/dev/null 2>&1; then
  for u in $JOB_UNITS; do
    if [ -f "$SCRIPT_DIR/systemd/user/$u" ]; then
      install -m 0644 "$SCRIPT_DIR/systemd/user/$u" "$UNIT_DIR/$u"
      echo "    $UNIT_DIR/$u"
    else
      echo "    !! missing in the repo: systemd/user/$u" >&2
    fi
  done
  systemctl --user daemon-reload
  for old in $SUPERSEDED; do
    if [ -f "$BIN_DIR/$old" ]; then
      RETIRED="$BIN_DIR/$old.retired-$(date -u +%Y%m%dT%H%M%SZ)"
      mv "$BIN_DIR/$old" "$RETIRED"
      echo "    retired (superseded by a subcommand): $RETIRED"
    fi
  done
  # `enable` on a TIMER is what arms the schedule; enabling the service alone
  # does nothing. Only timers are enabled here — the services are oneshot units
  # started by their timer, and `amem-job@` is a template that is never enabled.
  for t in $JOB_UNITS; do
    case "$t" in *.timer) systemctl --user enable --now "$t" ;; esac
  done
  echo "    timers enabled:"
  systemctl --user list-timers --all 2>/dev/null | grep -E 'amem' | sed 's/^/      /' || true
else
  echo "    !! SKIPPED: the installed binary does not support \`metrics --append\`." >&2
  echo "       These units call it, so arming them now would fail every tick with" >&2
  echo "       nothing amem-side recording the failure. Install a binary that has" >&2
  echo "       the subcommand, then re-run, or copy the units by hand once it does." >&2
fi

say "5/5 enable (persistent boot symlink) + start"
systemctl --user enable "$UNIT_NAME"
if [ "$DO_START" = "1" ]; then
  systemctl --user start "$UNIT_NAME"
  sleep 18
fi

# ---------------------------------------------------------------- verify -----
say "verify — identity, not just liveness"
systemctl --user is-active "$UNIT_NAME" || true
PORT="$(grep -oP 'AGENT_MEMORY_BIND_PORT=\K[0-9]+' "$UNIT_DIR/$UNIT_NAME" 2>/dev/null || echo 7420)"
curl -s -m 8 "http://127.0.0.1:$PORT/v1/health" | python3 -m json.tool 2>/dev/null \
  || curl -s -m 8 "http://127.0.0.1:$PORT/v1/health" \
  || echo "    (health endpoint did not answer)"

echo
say "check that store.data_dir above is the store you EXPECTED."
echo "    If it is wrong, you are serving a different (possibly empty) store and"
echo "    the service will still look healthy. Fix AGENT_MEMORY_DATA_DIR in the unit."
echo
say "verify boot wiring (stop, then run what boot runs):"
echo "    systemctl --user stop $UNIT_NAME"
echo "    systemctl --user start default.target   # what a lingering manager does at boot"
echo "    systemctl --user is-active $UNIT_NAME"
