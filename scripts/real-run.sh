#!/usr/bin/env bash
# Real end-to-end run of the runner against a RUNNING `millhouse serve`.
#
# Creates a ticket (project millhouse, context personal, a trivial README change),
# queues it, then polls every 10 seconds (at most 30 minutes) and prints each status
# change. Exit 0 with the pull request URL on `in_review`; exit 1 with the last history
# entry on `blocked`; exit 2 on a timeout or an API error.
# It starts and stops nothing, and never prints the bearer token.
set -euo pipefail

# Re-run this script under `timeout -k 5 1800`, so that nothing can hang for longer.
if [ -z "${REAL_RUN_INNER:-}" ]; then
  rc=0
  REAL_RUN_INNER=1 timeout -k 5 1800 bash "$0" "$@" || rc=$?
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
    echo "timed out after 1800s" >&2
    exit 2
  fi
  exit "$rc"
fi

HOME_DIR="${MILLHOUSE_HOME:-$HOME/.config/millhouse}"
TOKEN_FILE="$HOME_DIR/token"
CONFIG="$HOME_DIR/config.toml"
LIMIT_SECS=1800 # enforced by the timeout above
POLL_SECS=10

command -v curl >/dev/null || { echo "curl is required" >&2; exit 2; }
command -v jq >/dev/null || { echo "jq is required" >&2; exit 2; }
[ -r "$TOKEN_FILE" ] || { echo "no token file at $TOKEN_FILE (run millhouse serve once)" >&2; exit 2; }

PORT=7878
if [ -r "$CONFIG" ]; then
  found=$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$CONFIG" | head -n 1)
  PORT="${found:-$PORT}"
fi
BASE="http://127.0.0.1:$PORT/api"

# The token goes to curl on standard input, so it never shows in the process list.
api() {
  local method="$1" path="$2"
  shift 2
  { printf 'header = "Authorization: Bearer %s"\n' "$(tr -d '[:space:]' <"$TOKEN_FILE")"; } |
    curl --silent --show-error --fail-with-body --max-time 30 -K - \
      -X "$method" "$@" "$BASE$path"
}

poll_loop() {
  local id="$1" last="" t status
  while true; do
    t=$(api GET "/tickets/$id")
    status=$(jq -r '.status' <<<"$t")
    if [ "$status" != "$last" ]; then
      echo "$(date +%H:%M:%S) $id: $status"
      last="$status"
    fi
    case "$status" in
    in_review)
      echo "pr_url: $(jq -r '.pr_url // "(none)"' <<<"$t")"
      return 0
      ;;
    blocked)
      echo "blocked: $(jq -r '.history[-1] | "\(.at) \(.actor): \(.text)"' <<<"$t")" >&2
      return 1
      ;;
    esac
    sleep "$POLL_SECS"
  done
}

body=$(jq -n '{
  title: "Add a runner note to the README",
  project: "millhouse",
  context: "personal",
  tags: ["no-attachments"],
  priority: "low",
  description: "Add one sentence to the end of README.md saying that tickets can be queued and handled by the runner. Change nothing else."
}')
created=$(api POST /tickets -H 'Content-Type: application/json' --data "$body")
id=$(jq -r '.id' <<<"$created")
echo "created $id"
api POST "/tickets/$id/queue" >/dev/null
echo "queued $id; polling every ${POLL_SECS}s (limit ${LIMIT_SECS}s)"

poll_loop "$id"
