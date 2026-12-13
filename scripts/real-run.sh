#!/usr/bin/env bash
# Real end-to-end run of the runner against a RUNNING `millhouse serve`.
#
# Usage: real-run.sh [TICKET_ID]
#
# Without an argument it creates a ticket (project millhouse, which must be registered; it
# runs in that project's context; a trivial README change), prints its id, and queues it. With TICKET_ID (project/T-n, such as millhouse/T-0007) it creates
# nothing and follows that ticket instead, queueing it only if it is in `backlog`; use it to
# pick up a run again after this script stopped. It then polls every 10 seconds (at most 30
# minutes) and prints each status change; a `needs_you` ticket counts as still running and
# its question is printed once. Exit 0 with the pull request URL on `in_review`;
# exit 1 with the last history entry on `blocked`; exit 2 on a timeout or an API error.
# Each read is tried up to 3 times, 2 seconds apart, before it counts as an error. A write
# is sent again only after a read shows it did not land, so a lost reply never makes a
# second ticket or queues a ticket the runner has already picked up.
# It starts and stops nothing, and never prints the bearer token.
set -euo pipefail

# Re-run this script under `timeout -k 5 1800`, so that nothing can hang for longer.
if [ -z "${REAL_RUN_INNER:-}" ]; then
  if command -v timeout >/dev/null; then
    TIMEOUT_BIN=timeout
  elif command -v gtimeout >/dev/null; then
    TIMEOUT_BIN=gtimeout
  else
    echo "timeout (or gtimeout from coreutils) is required" >&2
    exit 2
  fi
  rc=0
  REAL_RUN_INNER=1 "$TIMEOUT_BIN" -k 5 1800 bash "$0" "$@" || rc=$?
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
TRIES=3
RETRY_SECS=2

if [ "$#" -gt 1 ]; then
  echo "usage: $0 [TICKET_ID]" >&2
  exit 2
fi
EXISTING="${1:-}"
if [ -n "$EXISTING" ] && ! [[ "$EXISTING" =~ ^[A-Za-z0-9._-]+/T-[0-9]+$ ]]; then
  echo "not a ticket id: $EXISTING (expected project/T-n, e.g. millhouse/T-0007)" >&2
  exit 2
fi

command -v curl >/dev/null || { echo "curl is required" >&2; exit 2; }
command -v jq >/dev/null || { echo "jq is required" >&2; exit 2; }
[ -r "$TOKEN_FILE" ] || { echo "no token file at $TOKEN_FILE (run millhouse serve once)" >&2; exit 2; }

PORT=7878
if [ -r "$CONFIG" ]; then
  found=$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$CONFIG" | head -n 1)
  PORT="${found:-$PORT}"
fi
BASE="http://127.0.0.1:$PORT/api"

# One API call, tried up to $TRIES times; exit 2 when every try fails. Only for reads.
api() {
  api_n "$TRIES" "$@"
}

# One API call, tried up to $1 times; exit 2 when every try fails. The token goes to
# curl on standard input, so it never shows in the process list.
api_n() {
  local tries="$1" method="$2" path="$3" try out
  shift 3
  for ((try = 1; try <= tries; try++)); do
    if out=$({ printf 'header = "Authorization: Bearer %s"\n' "$(tr -d '[:space:]' <"$TOKEN_FILE")"; } |
      curl --silent --show-error --fail-with-body --max-time 30 -K - \
        -X "$method" "$@" "$BASE$path"); then
      printf '%s\n' "$out"
      return 0
    fi
    if [ "$try" -lt "$tries" ]; then
      echo "$method $path failed (try $try of $tries); retrying in ${RETRY_SECS}s" >&2
      sleep "$RETRY_SECS"
    fi
  done
  if [ "$tries" -eq 1 ]; then
    echo "$method $path failed; checking whether it went through" >&2
  else
    echo "$method $path failed $tries times; giving up" >&2
  fi
  exit 2
}

# Queue ticket $1 if it is in backlog. Each try reads the status first, so a queue whose
# reply was lost is not sent again (the runner may have moved the ticket on already).
queue_if_backlog() {
  local id="$1" try status
  for ((try = 1; try <= TRIES; try++)); do
    status=$(api GET "/tickets/$id" | jq -r '.status')
    if [ "$status" != "backlog" ]; then
      [ "$try" -gt 1 ] && echo "queued $id"
      return 0
    fi
    if (api_n 1 POST "/tickets/$id/queue" >/dev/null); then
      echo "queued $id"
      return 0
    fi
    [ "$try" -lt "$TRIES" ] && sleep "$RETRY_SECS"
  done
  echo "could not queue $id; giving up" >&2
  exit 2
}

# Create this run's ticket and print its id. A create is never sent twice blind: before a
# retry, the ticket is looked up by this run's own tag, in case the lost reply hid it.
create_ticket() {
  local body="$1" tag="$2" try id created
  for ((try = 1; try <= TRIES; try++)); do
    if [ "$try" -gt 1 ]; then
      id=$(api GET "/tickets?tag=$tag" |
        jq -r '[.[] | select(.kind == "ok") | .ticket.id] | first // empty')
      if [ -n "$id" ]; then
        printf '%s\n' "$id"
        return 0
      fi
      sleep "$RETRY_SECS"
    fi
    if created=$(api_n 1 POST /tickets -H 'Content-Type: application/json' --data "$body"); then
      jq -r '.id' <<<"$created"
      return 0
    fi
  done
  echo "could not create the ticket; giving up" >&2
  exit 2
}

poll_loop() {
  local id="$1" last="" asked="" t status q
  while true; do
    t=$(api GET "/tickets/$id")
    status=$(jq -r '.status' <<<"$t")
    if [ "$status" != "$last" ]; then
      echo "$(date +%H:%M:%S) $id: $status"
      last="$status"
    fi
    case "$status" in
    needs_you)
      # Still running: the agent waits for an answer. Print the question once.
      q=$(jq -r '.question.text // ""' <<<"$t")
      if [ "$q" != "$asked" ]; then
        echo "question: $q"
        asked="$q"
      fi
      ;;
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

if [ -n "$EXISTING" ]; then
  id="$EXISTING"
  t=$(api GET "/tickets/$id")
  status=$(jq -r '.status' <<<"$t")
  echo "following $id ($status)"
  queue_if_backlog "$id"
else
  # Unique to this run, so a create whose reply was lost can be found again.
  run_tag="real-run-$(date +%Y%m%d%H%M%S)-$$"
  body=$(jq -n --arg tag "$run_tag" '{
    title: "Add a runner note to the README",
    project: "millhouse",
    tags: ["no-attachments", $tag],
    priority: "low",
    description: "Add one sentence to the end of README.md saying that tickets can be queued and handled by the runner. Change nothing else."
  }')
  id=$(create_ticket "$body" "$run_tag")
  echo "created $id (pass it as the argument to follow this ticket again)"
  queue_if_backlog "$id"
fi
echo "polling $id every ${POLL_SECS}s (limit ${LIMIT_SECS}s)"

poll_loop "$id"
