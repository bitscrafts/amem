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
install -m 0755 "$BINARY" "$BIN_DIR/amem"
echo "    $BIN_DIR/amem  ($(stat -c %s "$BIN_DIR/amem") bytes, sha256 $(sha256sum "$BIN_DIR/amem" | cut -c1-16)…)"

say "4/5 install the unit"
install -m 0644 "$SCRIPT_DIR/amem.service" "$UNIT_DIR/$UNIT_NAME"
systemctl --user daemon-reload
echo "    $UNIT_DIR/$UNIT_NAME"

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
