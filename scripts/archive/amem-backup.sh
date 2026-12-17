#!/usr/bin/env bash
# HISTORICAL — replaced by the binary subcommand `amem job backup`; the timer runs amem-backup.service. Kept for provenance; do not run.
# amem nightly backup — tiered, verified, generation-pruned.
#
# WHY THIS EXISTS
# ---------------
# Found 2026-09-22 (register C42): the backup *pattern* existed and was sound —
# ~/.local/share/amem/backups/{pre-native,pre-move}-20260920T*/ each hold a copy
# of the live store plus a SHA256SUMS manifest — but those are *migration
# artefacts from the 2026-09-20 cutover*, not a policy. Nothing ran on a
# schedule; the only nightly job was consolidation. Severity is high because the
# store's own rule is "knowledge is not lost, ever"
# (docs/ops/KNOWLEDGE-PRESERVATION.md), and spec-04's new USAGE table writes
# into the same unbacked-up file.
#
# WHAT IS BACKED UP, AND WHY NOT EVERYTHING
# -----------------------------------------
#   TIER 1  agent-memory.redb   IRREPLACEABLE. The knowledge itself: items,
#                                archive, vectors, every index, and now USAGE.
#                                8.6 MB for ~1070 items. Copied every run.
#   TIER 1  fulltext/           IRREPLACEABLE. tantivy index. ~1 MB. Without it
#                                the store still opens but keyword search
#                                silently returns nothing until reindexed.
#   TIER 1  llm-config.json     IRREPLACEABLE. 183 bytes, holds the LLM API key.
#                                Copied with mode 0600 preserved.
#
#   TIER 2  concept-graph.json  NOT BACKED UP — 1.3 GB, and *derived*.
#                                Deliberately excluded for three reasons:
#                                  (a) SIZE. 1.3 GB is ~150x the database it
#                                      accompanies (it is a whole-file JSON
#                                      reserialisation of the co-occurrence
#                                      graph, rewritten on every commit). Daily
#                                      copies would be 1.3 GB/day.
#                                  (b) IT IS STALE/WRONG. Register C44:
#                                      ConceptGraph::remove_item exists and is
#                                      correct, but is called from NO production
#                                      path — only its own unit test. Every
#                                      removal (archive, merge loser, decay
#                                      eviction) cleans the vector index and the
#                                      redb tables but leaves the item's concepts
#                                      and edges in the graph forever. So the
#                                      graph overstates reality and grows
#                                      monotonically.
#                                  (c) IT IS REBUILDABLE. Because of (b), a
#                                      rebuild by replaying index_item over the
#                                      live items produces a *better* graph than
#                                      the live one. Restoring a stale, polluted
#                                      graph is worse than rebuilding clean.
#                                The graph is therefore treated as a cache. If
#                                it is ever lost, replay the store.
#
#   TIER 3  models/              SKIPPED — the ONNX embedder weights are
#                                re-downloadable, and they are large and static.
#                                Not worth the I/O; note it in the manifest so a
#                                restore knows to fetch them.
#
# ATOMICITY — WHY THIS IS SAFE ON A LIVE SYSTEM
# ---------------------------------------------
# Every file above is *atomically replaced* by its writer, so a copy taken while
# the service is committing can only ever capture a complete file, never a
# half-written one:
#   * redb commits atomically (its own MVCC copy-on-write); the live .redb file
#     is never partially updated.
#   * tantivy commits a segment at a time; a copy racing a commit at worst
#     misses the newest segment.
#   * ConceptGraph::save() writes to a `.json.tmp` sibling and renames into
#     place (graph.rs), so a reader never sees a partial JSON — but that file is
#     excluded anyway.
# The residual risk is NOT file corruption but *cross-file skew*: the .redb and
# fulltext/ are copied sequentially, so they can differ by one commit. That is
# acceptable (fulltext is rebuildable from items) and is why the manifest
# records the item count and build_id at snapshot time: a restore can tell what
# it got.
#
# VERIFY — the step that makes this a backup rather than a copy
# ------------------------------------------------------------
# A copy that has never been restored is a rumour. `--verify` restores the
# snapshot into a scratch dir and serves it on a SPARE PORT with the SAME
# binary, then compares live item count against the manifest. It never touches
# the production store or port (the project rule: never probe production
# mutating endpoints; copy to a spare port instead).
#
# USAGE
#   amem-backup.sh                 # take a backup (used by cron)
#   amem-backup.sh --verify        # take one, then verify it restores
#   amem-backup.sh --verify-only <generation>   # verify an existing backup
#   amem-backup.sh --list          # list generations
#   AMEM_BACKUP_KEEP_DAILY=7 AMEM_BACKUP_KEEP_WEEKLY=4 amem-backup.sh
#
# Exit codes: 0 ok · 1 source missing/unreadable · 2 copy or manifest failed
#             3 verification failed (snapshot did NOT restore)

set -uo pipefail

DATA_DIR="${AMEM_DATA_DIR:-$HOME/.local/share/amem/data/rest}"
BACKUP_ROOT="${AMEM_BACKUP_ROOT:-$HOME/.local/share/amem/backups}"
SPARE_PORT="${AMEM_BACKUP_SPARE_PORT:-7443}"
KEEP_DAILY="${AMEM_BACKUP_KEEP_DAILY:-7}"
KEEP_WEEKLY="${AMEM_BACKUP_KEEP_WEEKLY:-4}"
BIN="${AMEM_BIN:-$HOME/.local/bin/amem}"
URL="${AMEM_URL:-http://127.0.0.1:7420}"

# Bearer token (Opus full review 2026-12-16, F01): sent when present so the day the service
# requires one these calls keep working. Token from AGENT_MEMORY_BEARER_TOKEN (systemd
# EnvironmentFile) or the 0600 file ~/.config/amem/bearer.env. Empty array = no header sent.
if [ -z "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && [ -r "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}" ]; then
  . "${AMEM_BEARER_ENV:-$HOME/.config/amem/bearer.env}"
fi
AMEM_AUTH=()
[ -n "${AGENT_MEMORY_BEARER_TOKEN:-}" ] && AMEM_AUTH=(-H "Authorization: Bearer $AGENT_MEMORY_BEARER_TOKEN")


# ---------------------------------------------------------------- helpers ----
# Log destination. Defaults to the same state dir the consolidation job uses.
# WHY THIS IS NOT OPTIONAL: the cron line is "... >/dev/null 2>&1", so before
# this existed a backup run produced NO record anywhere — its only proof of life
# was a new generation directory, and a FAILURE was completely silent. A backup
# that fails silently is a backup you do not have. Verified 2026-09-22 after
# checking whether the 03:30 job had run and finding no way to tell.
#
# Set AMEM_BACKUP_LOG="" to log to stdout only (useful in tests).
LOG_FILE="${AMEM_BACKUP_LOG-$HOME/.local/state/amem/backup.log}"

# NOTE the destination: STDERR, never stdout. main captures take_snapshot's
# stdout to learn the generation name, and an earlier version logged to stdout,
# so a failure put the ERROR TEXT into $gen — the emptiness guard then passed and
# the script exited 0 with no backup. stdout is the generation-name channel; log
# goes to stderr, and the log FILE when set.
log() {
  local msg="$*"
  if [ -n "$LOG_FILE" ]; then
    mkdir -p "$(dirname "$LOG_FILE")" 2>/dev/null
    printf '%s %s\n' "$(date -u +%FT%TZ)" "$msg" >> "$LOG_FILE" 2>/dev/null
  fi
  printf '%s %s\n' "$(date -u +%FT%TZ)" "$msg" >&2
}
die() { log "ERROR: $*"; exit "${2:-2}"; }

# ------------------------------------------------------------- subcommands ---
if [ "${1:-}" = "--list" ]; then
  [ -d "$BACKUP_ROOT" ] || { echo "no backups at $BACKUP_ROOT"; exit 0; }
  printf '%-34s %10s  %s\n' GENERATION SIZE ITEMS
  # Every directory under the backup root, not just the ones this script names:
  # hand-made snapshots (e.g. the quiescent stop/copy/start ones) live in the
  # same place, and a listing that hides them is worse than no listing — it
  # implies they do not exist.
  for d in "$BACKUP_ROOT"/*/; do
    d="${d%/}"
    [ -d "$d" ] || continue
    sz="$(du -sh "$d" 2>/dev/null | cut -f1)"
    items="$(grep -m1 '^live_items' "$d/MANIFEST.sha256" 2>/dev/null | cut -d= -f2 || echo '?')"
    printf '%-34s %10s  %s\n' "$(basename "$d")" "$sz" "$items"
  done
  exit 0
fi

VERIFY_ONLY=""
if [ "${1:-}" = "--verify-only" ]; then
  [ -n "${2:-}" ] || die "--verify-only needs a generation name"
  VERIFY_ONLY="$2"
fi
VERIFY=0
[ "${1:-}" = "--verify" ] && VERIFY=1
[ -n "$VERIFY_ONLY" ] && VERIFY=1

# ---------------------------------------------------------------- snapshot ---
take_snapshot() {
  SNAPSHOT_OK=0
  SNAPSHOT_GEN=""
  [ -d "$DATA_DIR" ]      || die "data dir missing: $DATA_DIR" 1
  [ -f "$DATA_DIR/agent-memory.redb" ] || die "store missing: $DATA_DIR/agent-memory.redb" 1

  # UTC timestamp so generations sort lexically; weekday decides daily vs weekly.
  local ts gen dow
  ts="$(date -u +%Y%m%dT%H%M%SZ)"
  dow="$(date -u +%u)"                      # 1=Mon .. 7=Sun
  if [ "$dow" = "7" ]; then gen="amem-weekly-$ts"; else gen="amem-$ts"; fi

  local dest="$BACKUP_ROOT/$gen"
  mkdir -p "$dest" || die "cannot create $dest"
  chmod 0700 "$BACKUP_ROOT" "$dest" || true   # llm-config.json holds a secret

  # ---- TIER 1: the irreplaceable core --------------------------------------
  cp -a "$DATA_DIR/agent-memory.redb" "$dest/" || die "copy of store failed"
  if [ -d "$DATA_DIR/fulltext" ]; then
    cp -a "$DATA_DIR/fulltext" "$dest/" || die "copy of fulltext failed"
  fi
  if [ -f "$DATA_DIR/llm-config.json" ]; then
    cp -a "$DATA_DIR/llm-config.json" "$dest/" || die "copy of llm-config failed"
    chmod 0600 "$dest/llm-config.json" || true
  fi

  # ---- manifest: checksums + enough context to know what we captured -------
  local items build_id
  items="$(curl "${AMEM_AUTH[@]}" -s -m 10 "$URL/v1/health" 2>/dev/null \
           | sed -n 's/.*"live_items":\([0-9]*\).*/\1/p')"
  build_id="$(curl "${AMEM_AUTH[@]}" -s -m 10 "$URL/v1/health" 2>/dev/null \
           | sed -n 's/.*"build_id":"\([^"]*\)".*/\1/p')"

  {
    echo "# amem backup manifest"
    echo "generation=$gen"
    echo "taken_at_utc=$ts"
    echo "live_items=${items:-unknown}"
    echo "build_id=${build_id:-unknown}"
    echo "source_data_dir=$DATA_DIR"
    echo "# NOT included (see header): concept-graph.json (1.3GB, derived, stale"
    echo "# per C44 — rebuild by replaying index_item over live items);"
    echo "# models/ (re-downloadable ONNX weights)."
    echo "# restore: copy agent-memory.redb + fulltext/ + llm-config.json back"
    echo "# into a data dir, then serve with the same build_id and check"
    echo "# live_items matches the value above."
    echo "# --- checksums ---"
  } > "$dest/MANIFEST.sha256" || die "manifest header failed"

  ( cd "$dest" && sha256sum agent-memory.redb llm-config.json \
      $( [ -d fulltext ] && find fulltext -type f ) 2>/dev/null \
      >> MANIFEST.sha256 ) || die "checksums failed"

  # verify the checksums we just wrote actually validate
  ( cd "$dest" && sha256sum -c --quiet MANIFEST.sha256 2>/dev/null ) \
    || log "WARNING: checksum re-read did not validate for $gen"

  local sz; sz="$(du -sh "$dest" | cut -f1)"
  log "backup ok: $gen ($sz, items=${items:-unknown}, build=${build_id:-unknown})"
  # Publish through globals, NOT stdout: a command substitution would run this
  # function in a subshell and discard both of these. (That is precisely how the
  # earlier version lost die's exit status and ended up capturing the error text
  # as the generation name.)
  SNAPSHOT_GEN="$gen"
  SNAPSHOT_OK=1
}

prune() {
  # Keep the newest KEEP_DAILY daily gens and KEEP_WEEKLY weekly gens.
  local n
  n="$(ls -1d "$BACKUP_ROOT"/amem-2* 2>/dev/null | sort -r | tail -n +$((KEEP_DAILY + 1)))"
  for d in $n; do [ -n "$d" ] && rm -rf "$d" && log "pruned $(basename "$d")"; done
  n="$(ls -1d "$BACKUP_ROOT"/amem-weekly-* 2>/dev/null | sort -r | tail -n +$((KEEP_WEEKLY + 1)))"
  for d in $n; do [ -n "$d" ] && rm -rf "$d" && log "pruned $(basename "$d")"; done
  # Never prune hand-made or migration-era backups: pre-native-*, pre-move-*,
  # quiescent-*. Only generations this script created (amem-<ts>, amem-weekly-<ts>)
  # are eligible, which is what the globs above encode.
  return 0
}

# ------------------------------------------------------------------ verify ---
verify() {
  local dest="$BACKUP_ROOT/$1"
  [ -d "$dest" ] || die "generation not found: $1" 3

  local scratch; scratch="$(mktemp -d /tmp/amem-restore-verify.XXXXXX)"
  # Track the probe pid in a global so the EXIT trap can clean up safely:
  # referencing a `local` from the trap body trips `set -u` once the function
  # has returned (the local is out of scope by then).
  VERIFY_SCRATCH="$scratch"
  VERIFY_PID="" 

  # Restore exactly as a human would: copy the tier-1 files into a fresh dir.
  cp -a "$dest/agent-memory.redb" "$scratch/" || die "restore copy failed" 3
  [ -d "$dest/fulltext" ] && cp -a "$dest/fulltext" "$scratch/"
  # Deliberately do NOT restore llm-config.json into the probe: verification
  # must not need the secret, and must not risk using it against live data.

  [ -x "$BIN" ] || die "binary not found/executable: $BIN (set AMEM_BIN)" 3

  # Serve the restored store on a SPARE PORT. Never the production port.
  # --bind-addr is the ADDRESS and --bind-port is the PORT: passing a
  # combined "host:port" to --bind-addr makes getaddrinfo fail with
  # "Name or service not known" (found by running this very check live).
  "$BIN" --data-dir "$scratch" --bind-addr 127.0.0.1 --bind-port "$SPARE_PORT" \
      >"$scratch/serve.log" 2>&1 &
  VERIFY_PID=$!

  local code="" tries=0
  while [ "$tries" -lt 30 ]; do
    code="$(curl "${AMEM_AUTH[@]}" -s -o /dev/null -m 2 -w '%{http_code}' \
            "http://127.0.0.1:$SPARE_PORT/v1/health" 2>/dev/null)"
    [ "$code" = "200" ] && break
    sleep 1; tries=$((tries + 1))
  done
  if [ "$code" != "200" ]; then
    kill "$VERIFY_PID" 2>/dev/null; VERIFY_PID=""
    log "VERIFY FAILED: restored store did not serve (health=$code) for $1" >&2
    sed -n '1,12p' "$scratch/serve.log" >&2
    return 3
  fi

  # Read the item count while the probe is STILL SERVING — the earlier version
  # killed it first, so the count came back empty and every verification failed
  # with "restored live_items= but manifest says N" (found by running it live).
  local got want
  got="$(curl "${AMEM_AUTH[@]}" -s -m 10 "http://127.0.0.1:$SPARE_PORT/v1/health" \
        | sed -n 's/.*"live_items":\([0-9]*\).*/\1/p')"
  kill "$VERIFY_PID" 2>/dev/null; VERIFY_PID=""
  want="$(grep -m1 '^live_items' "$dest/MANIFEST.sha256" | cut -d= -f2)"
  if [ -n "$want" ] && [ "$want" != "unknown" ] && [ "$got" != "$want" ]; then
    log "VERIFY FAILED: restored live_items=$got but manifest says $want" >&2
    return 3
  fi
  log "verify ok: $1 restored and served (live_items=$got, manifest=$want)"
  return 0
}

# -------------------------------------------------------------------- main ---
if [ -n "$VERIFY_ONLY" ]; then
  verify "$VERIFY_ONLY" || exit 3
  exit 0
fi

# Clean up any restore-probe scratch dir / process, even on failure. Uses
# globals (set by verify) so it is safe under `set -u` at any point.
VERIFY_SCRATCH=""; VERIFY_PID=""
cleanup_verify() {
  # Capture the status FIRST: an EXIT trap's return value becomes the script's
  # exit status, so the previous `return 0` made every failure look like success
  # to cron. (Found 2026-09-22: the failure path exited 0.)
  local st=$?
  [ -n "${VERIFY_PID:-}" ] && kill "$VERIFY_PID" 2>/dev/null
  [ -n "${VERIFY_SCRATCH:-}" ] && rm -rf "$VERIFY_SCRATCH"
  return "$st"
}
trap cleanup_verify EXIT

# Called DIRECTLY, not in $( ). A subshell would discard SNAPSHOT_OK and
# SNAPSHOT_GEN along with die's exit status — which is how this script used to
# exit 0 after a failed backup.
SNAPSHOT_OK=0
SNAPSHOT_GEN=""
take_snapshot
gen="$SNAPSHOT_GEN"
if [ "$SNAPSHOT_OK" != "1" ]; then
  log "ERROR: snapshot failed; no backup was taken and nothing was pruned"
  exit 2
fi
prune
if [ "$VERIFY" = "1" ]; then
  verify "$gen" || exit 3
fi
exit 0
