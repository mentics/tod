#!/usr/bin/env bash
# interval: 900
# Checks that the workspace's db-query works: runs `db-query prod-kb "SELECT 1"`
# in the workspace with its direnv environment (which puts scripts/shell/bin on
# PATH and loads .env). One run; scripts/check-everything.sh repeats it.
# Env: WORKSPACE (default ~/dev/git/workspace), DB_ID (default prod-kb).
set -uo pipefail

WORKSPACE="${WORKSPACE:-$HOME/dev/git/workspace}"
DB_ID="${DB_ID:-prod-kb}"

command -v direnv >/dev/null || { echo "direnv not found"; exit 1; }
[[ -f "$WORKSPACE/.envrc" ]] || { echo "no .envrc in $WORKSPACE (set WORKSPACE)"; exit 1; }

# A dropped connection is often momentary, so it takes ATTEMPTS failures in a row
# to report one.
ATTEMPTS=3
RETRY_SECONDS=20

for ((attempt = 1; attempt <= ATTEMPTS; attempt++)); do
  out="$(cd "$WORKSPACE" && DIRENV_LOG_FORMAT= direnv exec "$WORKSPACE" db-query "$DB_ID" "SELECT 1" 2>&1)"
  status=$?
  if [[ $status -eq 0 ]] && grep -q '"success": *true' <<<"$out"; then
    echo "db-query $DB_ID OK$([[ $attempt -gt 1 ]] && echo " (on attempt $attempt)")"
    exit 0
  fi
  [[ $attempt -lt $ATTEMPTS ]] && sleep "$RETRY_SECONDS"
done

# The alert shows only the first line after the "failed" one: make it the reason,
# not the "{" that opens db-query's JSON.
reason="$(jq -r '.error // empty' <<<"$out" 2>/dev/null | tr '\n\t' '  ' |
  sed 's/connection to server at .* failed: //')"
echo "db-query $DB_ID failed (exit $status), $ATTEMPTS attempts:"
[[ -n "$reason" ]] && echo "$DB_ID: $reason"
echo "$out"
exit 1
