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

out="$(cd "$WORKSPACE" && DIRENV_LOG_FORMAT= direnv exec "$WORKSPACE" db-query "$DB_ID" "SELECT 1" 2>&1)"
status=$?
if [[ $status -eq 0 ]] && grep -q '"success": *true' <<<"$out"; then
  echo "db-query $DB_ID OK"
  exit 0
fi
echo "db-query $DB_ID failed (exit $status):"
echo "$out"
exit 1
