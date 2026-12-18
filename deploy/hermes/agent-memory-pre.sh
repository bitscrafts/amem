#!/usr/bin/env bash
# agent-memory-pre.sh
# Hermes shell hook fired on pre_llm_call (before every model call).
# Searches the external agent-memory service (REST) for insights relevant to
# the current task and injects them into the prompt via {"context": ...}.
#
# Hermes analogue of Claude Code --append-system-prompt. Lives in
# ~/.hermes/hooks/ (outside the hermes-agent source tree) so it survives
# upgrades. Declared in ~/.hermes/config.yaml under hooks:.
#
# Wire protocol: stdin = JSON payload; stdout = {"context": "..."} to inject.
# Fail-open: any error -> empty stdout -> contributes nothing.
#
# ---------------------------------------------------------------------------
# 2026-09-27: ENTITY-GRAPH CONTEXT ADDED (user directive: "insert an insight
# from the graph in all queries"). The block below calls the deployed lane's
# route (/v1/memory/<topic>/graph-context, spec-12 surface) with the SAME query
# the search used and appends its typed entities + relations to the injected
# context.
#
# HONESTY REQUIREMENT, KEPT IN THE OUTPUT ITSELF: the judged answer-quality
# gate for this lane FAILED -- adding its context improved answers by +0.44 on
# a 0-10 scale against a bar of +0.50 registered before the run (register C112,
# docs/ops/DEPLOY-ENTITY-GRAPH-LANE-2026-09-27.md). Injecting it into every
# call is therefore a PRODUCT decision made with that number known, not a
# measured improvement; the injected header says so, and
# AGENT_MEMORY_GRAPH_IN_CONTEXT=0 turns it off without touching this file.
#
# BOUNDED ON PURPOSE: 3s timeout, 1600 chars total, and it fails open (no 200,
# no JSON, empty graph -> nothing appended). A memory service that is slow or
# empty must never break or bloat a model call.
# ---------------------------------------------------------------------------

set -u

# --- MEMORY-ACCESS INDICATOR (2026-09-27) -----------------------------------
# The shell-hook wire protocol has NO display directive (only block/modify/
# approve/context/continue), and hook stderr is logged at DEBUG — invisible in
# the CLI's default quiet mode. So the indicator uses the two channels that DO
# reach a human: (1) stderr, which the CLI renders on screen under `hermes -v`
# as "shell hook stderr (...): [amem] ..."; (2) a rolling one-line-per-access
# log the user can `tail -f`. Every access is recorded, INCLUDING zero hits and
# outages, because "memory was consulted and found nothing" is exactly the case
# that used to be invisible.
T0_NS="$(date +%s%N)"
AMEM_ACCESS_LOG="${HERMES_AMEM_ACCESS_LOG:-${HOME:-/root}/.hermes/state/amem-access.log}"
note() {  # note <items> <ents> <rels> <item_chars> <graph_chars> <chars> <query>
  local ms line
  ms=$(( ( $(date +%s%N) - T0_NS ) / 1000000 ))
  line="$(date -u +%Y-%m-%dT%H:%M:%SZ)  items=${1}  graph=${2}e/${3}r  item_chars=${4}  graph_chars=${5}  chars=${6}  ${ms}ms  qclass=${QCLASS:-na}  tel_slots=${TEL_SLOTS:-0}  keys=${KEYS_CSV:-}  q=\"$(printf '%s' "${7}" | tr -d '\n' | cut -c1-70)\""
  { mkdir -p "$(dirname "$AMEM_ACCESS_LOG")"; printf '%s\n' "$line" >> "$AMEM_ACCESS_LOG"; } 2>/dev/null || true
  printf '[amem] items=%s graph=%se/%sr item_chars=%s graph_chars=%s chars=%s %sms q=%s\n' "${1}" "${2}" "${3}" "${4}" "${5}" "${6}" "${ms}" "$(printf '%s' "${7}" | tr -d '\n' | cut -c1-50)" >&2 2>/dev/null || true
}
# skip_note (R3, spec-22): a skip is an access too -- without this line "the hook decided
# there was nothing worth injecting" and "the runtime never invoked the hook" were both
# silent, and looked identical from the ledger alone. Same two channels as note() above.
skip_note() {  # skip_note <reason> <query>
  local ms line
  ms=$(( ( $(date +%s%N) - T0_NS ) / 1000000 ))
  line="$(date -u +%Y-%m-%dT%H:%M:%SZ)  skipped=${1}  chars=0  ${ms}ms  q=\"$(printf '%s' "${2}" | tr -d '\n' | cut -c1-70)\""
  { mkdir -p "$(dirname "$AMEM_ACCESS_LOG")"; printf '%s\n' "$line" >> "$AMEM_ACCESS_LOG"; } 2>/dev/null || true
  printf '[amem] skipped=%s chars=0 %sms q=%s\n' "${1}" "${ms}" "$(printf '%s' "${2}" | tr -d '\n' | cut -c1-50)" >&2 2>/dev/null || true
}
# UNCONDITIONAL trace of every invocation (2026-09-27) — placed BEFORE any early exit so that
# "the runtime never invoked the hook" is distinguishable from "the hook ran and decided to inject
# nothing". Best-effort and silent on failure.
{ mkdir -p "${HOME:-/root}/.hermes/state" 2>/dev/null
  INV="${HOME:-/root}/.hermes/state/hook-invocations.log"
  printf 'invoked %s pid=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$$" >> "$INV" 2>/dev/null
  # Bound it: this is a diagnostic ledger, not an archive. Keep the last ~1000 lines.
  if [ "$(wc -l < "$INV" 2>/dev/null || echo 0)" -gt 1200 ]; then
    tail -n 1000 "$INV" > "$INV.tmp" 2>/dev/null && mv -f "$INV.tmp" "$INV" 2>/dev/null
  fi
} 2>/dev/null || true

MEMORY_URL="${AGENT_MEMORY_URL:-http://10.10.10.217:7420}"
# Bearer token (Opus full review 2026-12-16, F01): sent when present, so the day the service
# requires one these calls keep working. Token from AGENT_MEMORY_TOKEN, else the 0600 file
# $AGENT_MEMORY_TOKEN_FILE (default ~/.hermes/amem-bearer). Empty array = no header sent.
AMEM_AUTH=()
if [ -z "${AGENT_MEMORY_TOKEN:-}" ]; then
  _amem_tf="${AGENT_MEMORY_TOKEN_FILE:-$HOME/.hermes/amem-bearer}"
  [ -r "$_amem_tf" ] && AGENT_MEMORY_TOKEN="$(tr -d '[:space:]' < "$_amem_tf")"
fi
[ -n "${AGENT_MEMORY_TOKEN:-}" ] && AMEM_AUTH=(-H "Authorization: Bearer $AGENT_MEMORY_TOKEN")
PROBE_TIMEOUT_S=3   # per attempt
# MAX_CTX is overridable ONLY so specs/checks/15-hook-injection-shape.sh (R2)
# can drive the GRAPH_CHARS runtime clamp below without editing this file;
# every real Hermes invocation gets the unchanged 4000 default.
MAX_CTX="${AGENT_MEMORY_MAX_CTX:-4000}"   # cap injected context so a runaway service can't bloat the prompt
GRAPH_IN_CTX="${AGENT_MEMORY_GRAPH_IN_CONTEXT:-1}"   # 1 = inject graph context, 0 = off
ITEM_CHARS=600   # cap for each item's rendered content (R1, spec-15): word-boundary truncated, never a mid-word headline cut
GRAPH_CHARS="${AGENT_MEMORY_GRAPH_CHARS:-900}"   # cap for the graph block: ITEMS + relations together
# (was 600 for entities-only; the lane's items plus the relations appended beneath them need more,
# and C139's measurement showed the relations were being cut off entirely at the old size)
LANE_CHARS="${AGENT_MEMORY_LANE_CHARS:-900}"   # cap for the graph-LANE block (fix #4)
N_LANE=0
# Runtime clamp (R2): the graph block can never exceed 25% of MAX_CTX, so a
# smaller MAX_CTX (tests) tightens the graph cap proportionally.
_GRAPH_CAP=$(( MAX_CTX / 4 ))
if [ "$_GRAPH_CAP" -lt "$GRAPH_CHARS" ]; then GRAPH_CHARS="$_GRAPH_CAP"; fi

# Read stdin payload
read -r -d '' INPUT || true
[ -z "${INPUT:-}" ] && exit 0

# One jq parse of the whole payload instead of five (Opus context-quality review 2026-12-17:
# the hook spent ~1.3-1.9 s per turn, largely re-serialising the conversation history).
eval "$(printf '%s' "$INPUT" | jq -r '@sh "EVENT=\(.hook_event_name // "") USER_MSG=\(.extra.user_message // .user_message // "") TASK_ID=\(.extra.task_id // .task_id // "") TURN_ID=\(.extra.turn_id // .turn_id // "") IS_FIRST=\(.extra.is_first_turn // .is_first_turn // "")"')"

# Only run on the pre_llm_call event (defensive).
[ "$EVENT" != "pre_llm_call" ] && exit 0

# --- HOUSEKEEPING ALLOWLIST (R1/R2/R4, spec-22; was spec-15 R3) -------------
# Hermes fires pre_llm_call on ITS OWN housekeeping turns too (background
# memory/skill review, liveness probes) -- turns with no task content to
# search for. Injecting a context block into those wastes the search+graph
# calls and the tokens for no benefit.
#
# WHOLE-MESSAGE, case-insensitive EQUALITY only -- never substring/prefix.
# The dangerous version of this feature is not "nothing gets injected", it is
# "a loose matcher that also swallows real user turns" (R2-CONTROL): the
# message "review the conversation above and tell me what I missed" is a
# real request that happens to START with the same words as Hermes' own
# background review prompts, and MUST still be injected. Equality on the
# whole message (not startswith/grep) is what tells the two apart.
#
# spec-15 shipped this as ONE exact-match list containing the OPENING WORDS
# of Hermes' background-review prompt ("review the conversation above" /
# "update the skill library") plus a blanket "<=2 tokens" fallback. Neither
# did what the commit claimed (verification review, register C126):
#   - the opening-words entries can never equal the REAL message, because
#     Hermes' actual prompt continues for thousands more characters -- so
#     the hook kept injecting into every background-review turn.
#   - "<=2 tokens" is not "no task content", it is "short" -- it silently
#     ate real questions like "foca-rec battery" and "check pidag!" whose
#     gold answers exist in the store.
#
# Fixed here by splitting the two concerns:
#   - HOUSEKEEPING_EXACT keeps the short literal forms as they are (R1):
#     liveness/smoke-test phrases and this repo's own check-script session
#     ids, none of which are real user text, plus the two spec-15 opening-
#     word phrases -- kept verbatim (not real Hermes text either) only
#     because specs/checks/15-hook-injection-shape.sh still asserts they are
#     swallowed as bare synthetic messages; removing them would fail that
#     guard for no behavioural gain, since real production messages never
#     equal a 3-4 word fragment.
#   - HOUSEKEEPING_FIXTURES holds the REAL background-review prompts,
#     captured verbatim into specs/checks/22-hermes-background-prompt.txt
#     (multiple prompts in that file are separated by the literal delimiter
#     "===PROMPT===" -- Hermes fires more than one distinct housekeeping
#     turn: skill-library review and memory review). Equality against a
#     captured fixture -- not a hand-written prefix -- means a future prompt
#     edit fails CLOSED (we start injecting into housekeeping, visibly)
#     instead of invisibly never matching again.
#   - The blanket "<=2 tokens" rule is REMOVED (R2). A short message with
#     real content (e.g. "foca-rec battery") is searched and injected like
#     any other message.
#   - Empty/whitespace-only messages are their own skip reason ("empty"),
#     handled below before is_housekeeping is even called -- see R2.
#
# AGENT_MEMORY_HOUSEKEEPING_FIXTURE overrides the fixture path (same pattern
# as AGENT_MEMORY_MAX_CTX) so checks can point at the repo copy; a real
# Hermes invocation gets the default, resolved next to this script. A
# missing/unreadable fixture yields zero fixture entries, so is_housekeeping
# simply never matches on that branch -- FAIL OPEN (inject), never skip
# everything (Error handling expectations).
HOUSEKEEPING_FIXTURE="${AGENT_MEMORY_HOUSEKEEPING_FIXTURE:-$(dirname "$0")/22-hermes-background-prompt.txt}"

HOUSEKEEPING_EXACT=(
  "review the conversation above"
  "update the skill library"
  "say only ok"
  "pong"
  "ledger-check"
)

normalize_text() {
  local s
  s="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
  # Trim with PARAMETER EXPANSION, not sed: sed is line-oriented, so it cannot remove a leading NEWLINE
  # (the first line is empty, and the newline belongs to it). The fixture format puts exactly such a
  # newline at the head of every block after the first, which is how the second captured prompt matched
  # only in that synthetic form while the REAL message was injected (measured 2026-09-28: raw block2
  # skipped, the same text without the writer's newline injected 2951 bytes). Parameter expansion strips
  # all leading/trailing whitespace, newlines included, and normalises both sides identically.
  s="${s#"${s%%[![:space:]]*}"}"
  s="${s%"${s##*[![:space:]]}"}"
  printf '%s' "$s"
}

HOUSEKEEPING_FIXTURES=()
HOUSEKEEPING_SUFFIX=""
if [ -r "$HOUSEKEEPING_FIXTURE" ]; then
  FIXTURE_CONTENT="$(cat "$HOUSEKEEPING_FIXTURE" 2>/dev/null)"
  if [ -n "$FIXTURE_CONTENT" ]; then
    # HERMES' APPENDED SUFFIX (measured 2026-09-28, spec-22 re-review): Hermes appends a fixed
    # tool-restriction sentence to EVERY review prompt before sending it
    # (background_review.py:1540-1545). Matching the bare constant by equality therefore never fires
    # on the real message -- and a check that feeds the constant passes anyway. The suffix lives in
    # its own block here so it can be asserted, and the matcher accepts prompt or prompt+suffix.
    case "$FIXTURE_CONTENT" in
      *"===SUFFIX==="*)
        HOUSEKEEPING_SUFFIX="$(normalize_text "${FIXTURE_CONTENT##*===SUFFIX===}")"
        FIXTURE_CONTENT="${FIXTURE_CONTENT%%===SUFFIX===*}"
        ;;
      *) HOUSEKEEPING_SUFFIX="" ;;
    esac
    _remaining="$FIXTURE_CONTENT"
    while :; do
      case "$_remaining" in
        *"===PROMPT==="*)
          HOUSEKEEPING_FIXTURES+=("${_remaining%%===PROMPT===*}")
          _remaining="${_remaining#*===PROMPT===}"
          ;;
        *)
          HOUSEKEEPING_FIXTURES+=("$_remaining")
          break
          ;;
      esac
    done
  fi
fi

is_housekeeping() {
  local norm
  norm="$(normalize_text "$1")"
  case "$norm" in
    indicator-test*) return 0 ;;
  esac
  local p
  for p in "${HOUSEKEEPING_EXACT[@]}"; do
    [ "$norm" = "$p" ] && return 0
  done
  local fp fpn wanted
  for fp in "${HOUSEKEEPING_FIXTURES[@]}"; do
    [ -z "$fp" ] && continue
    fpn="$(normalize_text "$fp")"
    [ -z "$fpn" ] && continue
    [ "$norm" = "$fpn" ] && return 0
    # the form Hermes actually sends: the prompt, then its tool-restriction suffix
    if [ -n "$HOUSEKEEPING_SUFFIX" ]; then
      wanted="$fpn"$'\n\n'"$HOUSEKEEPING_SUFFIX"
      [ "$norm" = "$wanted" ] && return 0
    fi
  done
  return 1
}

# Empty/whitespace-only message: too little text to search meaningfully, but
# a DIFFERENT reason than a housekeeping match (R2/R3) -- distinguishable in
# the ledger as "invoked, found nothing to search" rather than "recognized
# housekeeping text".
if [ -z "$(printf '%s' "$USER_MSG" | tr -d '[:space:]')" ]; then
  skip_note "empty" "$USER_MSG"
  exit 0
fi

is_housekeeping "$USER_MSG" && { skip_note "housekeeping" "$USER_MSG"; exit 0; }

# --- Task-anchored query (Opus context-quality review 2026-12-17, D1) -------
# The raw user message is only a query when it carries information: over 30 days
# 47.5 % of firings were continuations ("prossiga"), background-process notices or
# cron preambles, and those queries retrieved the agent's own telemetry. A
# low-content turn reuses the task's first informative message (already written to
# $GATE_DIR/<task>.query for the gate) or skips; it never overwrites that file.
GATE_DIR="${HERMES_AMEM_GATE_DIR:-$HOME/.hermes/state/amem-gate}"
SAFE_TASK=""
TASK_QUERY_FILE=""
if [ -n "$TASK_ID" ]; then
  mkdir -p "$GATE_DIR" 2>/dev/null
  SAFE_TASK="$(printf '%s' "$TASK_ID" | tr -c 'A-Za-z0-9._-' '_')"
  TASK_QUERY_FILE="$GATE_DIR/$SAFE_TASK.query"
fi
QCLASS="task"
_lc_tokens="$(printf '%s' "$USER_MSG" | grep -oE '[[:alnum:]_]{2,}' | tr '[:upper:]' '[:lower:]' \
  | grep -vwE 'continue|prossiga|status|ok|yes|no|next|thanks|thank|good|please|the|and|for|with|that|this|you|are|was|has' | wc -l | tr -d ' ')"
[ "${_lc_tokens:-0}" -lt 2 ] && QCLASS="low-content"
case "$USER_MSG" in
  *"IMPORTANT Background process"*|*"IMPORTANT background process"*|*"background process results arrived"*|*"cronjob"*"last_status"*) QCLASS="low-content" ;;
esac
QUERY=""
if [ "$QCLASS" = "low-content" ]; then
  if [ -n "$TASK_QUERY_FILE" ] && [ -s "$TASK_QUERY_FILE" ]; then
    QUERY="$(cat "$TASK_QUERY_FILE" 2>/dev/null)"
    QCLASS="low-content-reuse"
  else
    QCLASS="low-content-skip"
    skip_note "$QCLASS" "$USER_MSG"
    exit 0
  fi
else
  QUERY="$USER_MSG"
fi
[ -z "$QUERY" ] && QUERY="$TASK_ID"
if [ -z "$QUERY" ]; then
  skip_note "no-query" "$USER_MSG"
  exit 0
fi

# --- Record the task's own words for the gate (informative messages only) --
# The pre_tool_call gate cannot see the user's message (that is a pre_llm_call
# field), so it can only search well if the task text is on disk. Write it here,
# per task, so every tool call in that task searches with the REAL task terms
# instead of a constant. (User, 2026-09-19: "on every task we must have
# context!") A low-content message ("prossiga") never overwrites it.
if [ -n "$TASK_QUERY_FILE" ] && [ "$QCLASS" = "task" ]; then
  printf '%s' "$USER_MSG" > "$TASK_QUERY_FILE" 2>/dev/null
fi

# --- Query sanitizer. REQUIRED, not cosmetic. ------------------------------
# The backend runs a raw full-text (SQLite FTS5) MATCH against the query
# string. FTS5 treats [ ] ( ) { } " ^ * : - \ and bare punctuation as SYNTAX,
# so a query containing them makes the endpoint return HTTP 500 — not a
# connection failure, a server-side error.
#
# Verified 2026-09-18 against http://10.10.10.217:7420:
#     q=[IMPORTANT      -> 500        q=[IMPORTANT (stripped) -> 200
#     q=---             -> 500        q=some text             -> 200
#     q=por que (isso)? -> 500        q=por que isso          -> 200
# A 500 is far more common than a real outage, because pasted text, diffs,
# shell commands, background-process notices and code snippets are full of
# these characters.
#
# Keep only plain word tokens ([A-Za-z0-9_] of length >= 2), capped in count.
# Dropping the punctuation loses nothing: the match is lexical anyway.
sanitize_query() {
  local raw="$1" max_tokens="${2:-40}"
  printf '%s' "$raw" | grep -oE '[[:alnum:]_]{2,}' | head -n "$max_tokens" | paste -sd' ' -
}

# --- SEARCH agent-memory. This call doubles as the health probe. ------------
# We must tell a REAL OUTAGE (no HTTP response at all -> service unreachable)
# apart from a QUERY ERROR (HTTP 500 -> service alive, query rejected).
# Conflating the two produced false "AGENT-MEMORY IS DOWN" halts (2026-09-18),
# which is worse than useless: it tells the agent to stop and ask the user to
# restart a container that was healthy the entire time.
#
# -s (not -sf!) + -w '%{http_code}' keeps the status code visible even when
# the body is an error page. `curl -sf` silently discards error bodies and
# returns empty, which was exactly what made a 500 look like an outage.
#
# Progressive fallback: if the sanitized query still 500s, retry with fewer
# tokens (a narrower query) before giving up — cheaper than losing the search.
RESP=""
HTTP_CODE="000"
ATTEMPTED=0        # guards against crying outage when we never even sent a request
Q_SAFE=""
for _attempt in 1 2 3; do
  case "$_attempt" in
    1) Q_SAFE="$(sanitize_query "$QUERY" 40)";;
    2) Q_SAFE="$(sanitize_query "$QUERY" 15)";;
    3) Q_SAFE="$(sanitize_query "$QUERY" 5)";;
  esac
  # Nothing searchable left (e.g. the message was pure punctuation) -> skip.
  [ -z "$Q_SAFE" ] && break
  ATTEMPTED=1

  RAW_OUT="$(curl "${AMEM_AUTH[@]}" -s -m "$PROBE_TIMEOUT_S" -w '\n%{http_code}' \
    "$MEMORY_URL/v1/memory/_all/search" \
    --get --data-urlencode "q=$Q_SAFE" --data-urlencode "k=10" 2>/dev/null)"
  HTTP_CODE="${RAW_OUT##*$'\n'}"
  BODY="${RAW_OUT%$'\n'*}"
  [ -z "$HTTP_CODE" ] && HTTP_CODE="000"

  if [ "$HTTP_CODE" = "200" ] && [ -n "$BODY" ]; then
    RESP="$BODY"
    break
  fi
  sleep 1
done

# (a) GENUINE OUTAGE: we actually sent a request and got no HTTP status at all
#     — DNS/TCP/connect timeout. Only here do we tell the agent to halt.
if [ "$ATTEMPTED" = "1" ] && [ "$HTTP_CODE" = "000" ]; then
  note 0 0 0 0 0 0 "OUTAGE: no HTTP response"
  printf '{"context": "<AGENT-MEMORY IS UNREACHABLE — %s gave no HTTP response after 3 attempts. DO NOT proceed as if working with memory. HALT and ask the user for consent to restart the agent-memory container on lnx (see ~/.hermes/hooks/agent-memory-restart.sh, which is consent-gated).>"}\n' "$MEMORY_URL"
  exit 0
fi

# (b) Service answered but the search returned nothing usable (4xx/5xx after
#     every fallback). The service is UP — do NOT cry outage and do NOT ask for
#     a restart. Fail open and stay quiet.
[ -z "${RESP:-}" ] && { note 0 0 0 0 0 0 "${QUERY:-}"; exit 0; }

# Extract key + up to ITEM_CHARS of content per item (R1), word-boundary
# truncated with an ellipsis rather than a hard character cut -- a truncated
# headline with no finding in it is exactly the defect this spec fixes --
# plus the item's date and kind tag when present (R4) so the model can weigh
# stale context against current.
# Telemetry exclusion (Opus context-quality review 2026-12-17, D2): over-fetch k=10 and drop
# workspace/activity/* rows before the top-3 cut. On real traffic 60.8 % of the injected slots
# were telemetry (the agent's own tool-call ledger); on the curated gold set the filter leaves
# gold@3 unchanged (11/24 with and without).
TEL_SLOTS="$(printf '%s' "$RESP" | jq -r '[.results[]? | select(((.key // "") | startswith("workspace/activity/")))] | length' 2>/dev/null || echo 0)"
RESULTS="$(printf '%s' "$RESP" | jq -r --argjson n "$ITEM_CHARS" '
  def wordtrunc(n):
    . as $s
    | if ($s | length) <= n then $s
      else
        ($s[0:(n - 1)]) as $cut
        | ($cut | sub("[^\\s]*$"; "") | sub("\\s+$"; "")) as $trimmed
        | (if ($trimmed | length) > 0 then $trimmed else $cut end) + "…"
      end;
  [.results[]? | select(((.key // "") | startswith("workspace/activity/")) | not) | {
      key: (.key // "unknown"),
      snippet: ((.content // "") | wordtrunc($n)),
      date: ((.metadata.timestamp // "") | if (length >= 10) then .[0:10] else "" end),
      kind: ([(.metadata.tags // [])[] | select(startswith("type:"))] | first // "")
  } | (
      (if (.date != "" or .kind != "") then
         " [" + .date + (if (.date != "" and .kind != "") then " " else "" end) + .kind + "]"
       else "" end) as $meta
      | "  - \(.key)\($meta): \(.snippet)"
  )] | .[0:3] | join("\n")')" || exit 0

[ -z "${RESULTS:-}" ] && exit 0

CTX="[agent-memory insights (from $MEMORY_URL)]
$RESULTS"

# --- ENTITY-GRAPH CONTEXT (2026-09-27) --------------------------------------
# Same query, the lane's route. Appended to the same injected block, so every
# model call sees both the items that matched and the graph's typed context.
# Fail-open at every step: a non-200, unparseable JSON, `"graph":"empty"`, or
# an empty entity list contributes NOTHING and never an error message.
GRAPH_BLOCK=""
# FIX #4 (2026-09-28 certification): query the ITEM-RETURNING lane, not the describe-only
# graph-context. Measured cause of the failed certification: graph-context lists entities
# BEFORE relations and then truncates at GRAPH_CHARS (~6 entities x ~100 chars = the whole
# cap), so the block shipped entity NAMES that the injected items already contained and cut
# the relations -- the only novel content. Result: 46% of firings carried entity names the
# items already had, and the two-arm consumption test could not discriminate (INCONCLUSIVE).
#
# /graph-lane returns ITEMS the graph selected, each labelled with the entities that led to
# it -- content the items alone may not contain. We EXCLUDE the keys the base search already
# returned, so the block can never duplicate the items above it.
LANE_BLOCK=""
LANE_KEYS=""
if [ "$GRAPH_IN_CTX" != "0" ] && [ -n "${Q_SAFE:-}" ]; then
  # keys already in the injected items -> excluded from the lane so it cannot repeat them
  LANE_KEYS="$(printf '%s' "${RESULTS:-}" | grep -oE '^  - [^:]+' 2>/dev/null | sed 's/^  - //' | paste -sd, - 2>/dev/null || true)"
  LRAW="$(curl "${AMEM_AUTH[@]}" -s -m "$PROBE_TIMEOUT_S" -w '\n%{http_code}' \
    "$MEMORY_URL/v1/memory/workspace/graph-lane" \
    --get --data-urlencode "q=$Q_SAFE" --data-urlencode "k=4" \
    ${LANE_KEYS:+--data-urlencode "exclude_keys=$LANE_KEYS"} 2>/dev/null)"
  LCODE="${LRAW##*$'\n'}"
  LBODY="${LRAW%$'\n'*}"
  if [ "$LCODE" = "200" ] && [ -n "$LBODY" ]; then
    N_LANE="$(printf '%s' "$LBODY" | jq -r '(.items // []) | length' 2>/dev/null || echo 0)"
    # C139 FIX 1: count honestly on the LANE path. It used to leave N_ENTS/N_RELS at 0, so the
    # access log read `graph=0e/0r` while graph_chars>0 -- self-contradictory, and it made the
    # relation-share measurement read 0 forever. entities = DISTINCT matched_entities across
    # the lane's items; relations are counted where they are now actually fetched (above).
    N_ENTS="$(printf '%s' "$LBODY" | jq -r '[.items[]? | (.matched_entities // [])[]] | unique | length' 2>/dev/null || echo 0)"
    N_RELS="$(printf '%s' "$LBODY" | jq -r '(.relations // []) | length' 2>/dev/null || echo 0)"
    if [ "${N_RELS:-0}" -gt 0 ]; then
      REL_BLOCK="$(printf '%s' "$LBODY" | jq -r '
        ([.relations[]? | "  - relation: \(.source // "?") -> \(.target // "?")  \((.description // "")[0:90])"]
        ) | join("\n")' 2>/dev/null)"
    fi
    # relations first: they carry the relationship the entity names do not
    LANE_BLOCK="$(printf '%s' "$LBODY" | jq -r --argjson n "$LANE_CHARS" '
      if (.lane // "") == "ok" and ((.items // []) | length) > 0 then
        ([.items[]? |
           select((.key // "") | startswith("amem-hold/") | not)
           | select((((.content // "") | test("^WITHHELD CONFLICT PLAN")) | not))
           | "  * " + ((.content // .title // "") | gsub("[[:space:]]+"; " "))[0:220]
           + "  [via " + ((.matched_entities // []) | join(", ")) + "]" + "  (" + (.key // "?") + ")"]
        ) | join("\n")
      else empty end' 2>/dev/null)"
    # truncate at a LINE boundary, never mid-word (the old cap cut mid-word)
    if [ -n "$LANE_BLOCK" ] && [ "${#LANE_BLOCK}" -gt "$LANE_CHARS" ]; then
      LANE_BLOCK="$(printf '%s' "$LANE_BLOCK" | awk -v cap="$LANE_CHARS" '{ if (acc + length($0) + 1 > cap) exit; acc += length($0) + 1; print }')"
    fi
  fi
  # RELATIONS ARE FETCHED ALWAYS (C139 FIX 2). The lane returns ITEMS; the describe-only
  # route returns RELATIONS. Fix #4 made the lane primary and thereby dropped relations from
  # every firing -- measured in the live access log: >=1 relation in 43% of firings BEFORE
  # fix #4 (35/81), 0 of 407 AFTER. Relations are the one thing the graph has that keyword
  # search cannot supply, so they earn their tokens; entity NAMES do not (the items already
  # carry them), so with a lane block present only the relations are added.
  # The lane response already carries relations; only call the describe-only route when the
  # lane gave neither items nor relations (Opus context-quality review 2026-12-17: one HTTP
  # call less per turn). REL_BLOCK may already hold the lane's relations above.
  REL_BLOCK="${REL_BLOCK:-}"
  if [ "$LCODE" != "200" ] || { [ -z "${LANE_BLOCK:-}" ] && [ "${N_RELS:-0}" -eq 0 ]; }; then
  GRAW="$(curl "${AMEM_AUTH[@]}" -s -m "$PROBE_TIMEOUT_S" -w '\n%{http_code}' \
    "$MEMORY_URL/v1/memory/workspace/graph-context" \
    --get --data-urlencode "q=$Q_SAFE" --data-urlencode "k=6" 2>/dev/null)"
  GCODE="${GRAW##*$'\n'}"
  GBODY="${GRAW%$'\n'*}"
  if [ "$GCODE" = "200" ] && [ -n "$GBODY" ]; then
    N_RELS="$(printf '%s' "$GBODY" | jq -r '(.relations // []) | length' 2>/dev/null || echo 0)"
    # count entities for the WHOLE body, not only inside the relations branch: the entity-only
    # branch below reads N_ENTS, and leaving it unset there is what made spec-15's log-split fail.
    [ -z "${LANE_BLOCK:-}" ] && N_ENTS="$(printf '%s' "$GBODY" | jq -r '(.entities // []) | length' 2>/dev/null || echo 0)"
    if [ "${N_RELS:-0}" -gt 0 ]; then
      REL_BLOCK="$(printf '%s' "$GBODY" | jq -r '
        ([.relations[]? | "  - relation: \(.source // "?") -> \(.target // "?")  \((.description // "")[0:90])"]
        ) | join("\n")' 2>/dev/null)"
    fi
    # no lane block: the describe-only block is all we have. Lead with relations when there are
    # any; when there are NONE but there ARE entities, still emit the entity block -- returning
    # nothing for a graph that answered is the defect spec-15's log-split guard caught.
    if [ -z "${LANE_BLOCK:-}" ] && [ "${N_RELS:-0}" -gt 0 ]; then
      GRAPH_BLOCK="$(printf '%s' "$GBODY" | jq -r '
        ([.relations[]? | "  - relation: \(.source // "?") -> \(.target // "?")  \((.description // "")[0:90])"]
         + [.entities[]? | select(.description != null and .description != "") | "  - [\(.type // "?")] \(.name // "?"): \((.description // "")[0:90])"]
        ) | join("\n")' 2>/dev/null)"
    elif [ -z "${LANE_BLOCK:-}" ] && [ "${N_ENTS:-0}" -gt 0 ]; then
      GRAPH_BLOCK="$(printf '%s' "$GBODY" | jq -r '
        [.entities[]? | select(.description != null and .description != "") | "  - [\(.type // "?")] \(.name // "?"): \((.description // "")[0:90])"]
        | join("\n")' 2>/dev/null)"
    fi
  fi
  fi
fi

# THE EMIT (C139 FIX 2): when the lane produced items, its ITEMS are the block and the
# RELATIONS from graph-context are appended beneath them. Neither half alone is the graph's
# full contribution -- the lane is what search misses, the relations are what search cannot say.
if [ -n "${LANE_BLOCK:-}" ]; then
  GRAPH_BLOCK="$LANE_BLOCK"
  [ -n "${REL_BLOCK:-}" ] && GRAPH_BLOCK="$GRAPH_BLOCK
  - relations among the above:
$REL_BLOCK"
else
  GRAPH_BLOCK="${GRAPH_BLOCK:-}"
fi
GRAPH_BLOCK="${GRAPH_BLOCK:-${LANE_BLOCK:-}}"
if [ -n "${GRAPH_BLOCK:-}" ]; then
  # Cap at a LINE boundary, never mid-word -- and cap the ITEMS part first so the RELATIONS,
  # which are appended beneath, are the last thing cut rather than the first (C139).
  _cap="$GRAPH_CHARS"
  if [ "${#GRAPH_BLOCK}" -gt "$_cap" ]; then
    _rels_part=""
    case "$GRAPH_BLOCK" in
      *"- relations among the above:"*)
        _rels_part="${GRAPH_BLOCK#*- relations among the above:}" ;;
    esac
    _items_part="${GRAPH_BLOCK%%- relations among the above:*}"
    _items_cap=$(( _cap - ${#_rels_part} - 40 ))
    [ "$_items_cap" -lt 200 ] && _items_cap=200
    _items_part="$(printf '%s' "$_items_part" | awk -v cap="$_items_cap" '{ if (acc + length($0) + 1 > cap) exit; acc += length($0) + 1; print }')"
    if [ -n "$_rels_part" ]; then
      GRAPH_BLOCK="$_items_part
  - relations among the above:$_rels_part"
    else
      GRAPH_BLOCK="$_items_part"
    fi
  fi
  CTX="$CTX

[graph lane (from $MEMORY_URL) — ITEMS the graph SELECTED (entity -> items), each labelled with the
entity that led to it. These are NOT the items above: they were excluded by key. Treat as a pointer to
what the corpus links, never as a replacement for the items above. No arm passed a pre-registered bar here:
graph-context judged +0.375 order-averaged (n=36, p~0.06); the injected lane-h1 block measured +0.075
(4W/6L/30T). Disable: AGENT_MEMORY_GRAPH_IN_CONTEXT=0]
$GRAPH_BLOCK"
fi

# Post-edit code impact note (NEED-021): written by agent-memory-ledger.sh after an edit in an
# indexed repo, consumed here ONCE (so the note reaches the next model call, not every later one).
IMPACT_DIR="${HERMES_AMEM_IMPACT_DIR:-$HOME/.hermes/state/amem-impact}"
IMPACT_FILE="$IMPACT_DIR/${SAFE_TASK:-none}.impact"
if [ -n "${SAFE_TASK:-}" ] && [ -s "$IMPACT_FILE" ]; then
  IMPACT_NOTE="$(tail -n 3 "$IMPACT_FILE" | cut -c1-220)"
  : > "$IMPACT_FILE" 2>/dev/null
  if [ -n "$IMPACT_NOTE" ]; then
    CTX="$CTX

[code impact from recent edits — callers in the indexed code graph; pull more with code_callers/code_impact]
$IMPACT_NOTE"
  fi
fi

# Cap length (fail-open: if it's still too long, truncate).
if [ "${#CTX}" -gt "$MAX_CTX" ]; then
    CTX="${CTX:0:$MAX_CTX}"
fi

# Emit context for injection.
N_ITEMS="$(printf '%s' "$RESULTS" | grep -c '^  - ' || true)"
KEYS_CSV="$(printf '%s' "${RESULTS:-}" | grep -oE '^  - [^ ]+' 2>/dev/null | sed 's/^  - //' | paste -sd, - 2>/dev/null || true)"
N_ENTS="${N_ENTS:-0}"; N_RELS="${N_RELS:-0}"
note "${N_ITEMS}" "${N_ENTS}" "${N_RELS}" "${#RESULTS}" "${#GRAPH_BLOCK}" "${#CTX}" "${Q_SAFE:-}"
printf '{"context": %s}\n' "$(jq -n --arg c "$CTX" '$c')"

# --- best-effort firing ledger (2026-09-27) --------------------------------
# Records that the hook RAN during a real model call, with the size of what it injected and whether
# the graph block was included. Append-only, one line per firing, never blocks and never fails:
# `|| true` everywhere, and the whole block is discarded if the dir is not writable. It exists so
# that "the hook fires in a live session" is evidence on disk rather than an assumption.
{
  LEDGER_DIR="${HERMES_AMEM_LEDGER_DIR:-$HOME/.hermes/state}"
  mkdir -p "$LEDGER_DIR" 2>/dev/null
  printf '%s\tchars=%s\tgraph=%s\ttask=%s\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "${#CTX}" \
    "$(printf '%s' "$CTX" | grep -qE 'entity-graph context|graph lane' && echo yes || echo no)" \
    "$(printf '%s' "${TASK_ID:-}" | tr -c 'A-Za-z0-9._-' '_')" \
    >> "$LEDGER_DIR/amem-hook-firings.log" 2>/dev/null
} 2>/dev/null || true

exit 0
