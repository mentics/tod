#!/usr/bin/env bash
# Runs every check in scripts/checks/, each on its own schedule, until Ctrl+C
# (or the terminal closes).
#
# A check is an executable scripts/checks/<name>.sh that runs once: exit 0 is
# OK, anything else is a problem, and what it prints says why. A line
# `# interval: <seconds>` in it sets how often it runs (default 300). To add a
# check, drop a new script there; nothing else to change.
#
# OK results go to stdout; a problem goes to stderr with the check's output,
# and posts a macOS notification plus an alert dialog that stays until dismissed when the check starts failing or its message
# changes (numbers ignored, so a growing age does not re-notify). Recovery is
# reported on stdout.
#
# Usage: scripts/check-everything.sh [--once] [--list] [name ...]
#   --once   run each check once, at the same time; exit 1 if any failed
#   --list   list the checks and their intervals
#   name     run only these checks (file name without .sh)
set -uo pipefail

CHECKS_DIR="$(cd "$(dirname "$0")" && pwd)/checks"
DEFAULT_INTERVAL=300

ONCE=0 LIST=0 ONLY=()
for a in "$@"; do
  case "$a" in
    --once) ONCE=1 ;;
    --list) LIST=1 ;;
    -h|--help) sed -n '2,/^set /p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    -*) echo "check-everything: unknown option $a" >&2; exit 2 ;;
    *) ONLY+=("$a") ;;
  esac
done

checks=()
if [[ ${#ONLY[@]} -gt 0 ]]; then
  for n in "${ONLY[@]}"; do
    [[ -x "$CHECKS_DIR/$n.sh" ]] || { echo "check-everything: no executable check $CHECKS_DIR/$n.sh" >&2; exit 2; }
    checks+=("$CHECKS_DIR/$n.sh")
  done
else
  for f in "$CHECKS_DIR"/*.sh; do [[ -x "$f" ]] && checks+=("$f"); done
fi
[[ ${#checks[@]} -gt 0 ]] || { echo "check-everything: no checks in $CHECKS_DIR" >&2; exit 2; }

interval_of() {
  local v
  v="$(sed -n 's/^# interval: *\([0-9][0-9]*\).*/\1/p' "$1" | head -n 1)"
  echo "${v:-$DEFAULT_INTERVAL}"
}
name_of() { basename "$1" .sh; }
stamp() { date '+%Y-%m-%d %H:%M:%S'; }

notify() { # TITLE MESSAGE; passed as arguments so quotes cannot break the AppleScript
  # A banner (display notification) disappears on its own, and whether it stays
  # is the user's per-app setting, which a script cannot change. So also raise
  # an alert dialog, which stays until it is dismissed. It blocks osascript, so
  # it runs in the background and never holds up the check loop.
  osascript - "$1" "$2" <<'EOF' >/dev/null 2>&1
on run argv
  display notification (item 2 of argv) with title (item 1 of argv) sound name "Basso"
end run
EOF
  ( osascript - "$1" "$2" <<'EOF' >/dev/null 2>&1 & )
on run argv
  display alert (item 1 of argv) message (item 2 of argv) as critical buttons {"Dismiss"} default button "Dismiss"
end run
EOF
}

if [[ $LIST -eq 1 ]]; then
  for c in "${checks[@]}"; do printf '%-24s every %ss\n' "$(name_of "$c")" "$(interval_of "$c")"; done
  exit 0
fi

# Runs one check once and reports it. Prints the failure key (output without
# digits) on fd 3, empty when OK, so the loop can tell a new failure apart.
run_one() { # CHECK PREVIOUS_KEY
  local c="$1" prev="$2" name out status key summary
  name="$(name_of "$c")"
  out="$("$c" 2>&1)"
  status=$?
  if [[ $status -eq 0 ]]; then
    if [[ -n "$prev" ]]; then
      echo "[$(stamp)] $name: recovered: ${out%%$'\n'*}"
    else
      echo "[$(stamp)] $name: ${out%%$'\n'*}"
    fi
    echo "" >&3
    return 0
  fi
  {
    echo "[$(stamp)] $name: FAILED (exit $status)"
    sed 's/^/    /' <<<"$out"
  } >&2
  key="$(tr -d '0-9' <<<"$out")"
  if [[ "$key" != "$prev" ]]; then
    summary="$(grep -v '^[[:space:]]*$' <<<"$out" | grep -v ' failed (exit ' | head -n 1 | cut -c1-200)"
    notify "Check failed: $name" "${summary:-exit $status, no output}"
  fi
  echo "$key" >&3
  return 1
}

if [[ $ONCE -eq 1 ]]; then
  pids=()
  for c in "${checks[@]}"; do run_one "$c" "" 3>/dev/null & pids+=($!); done
  failed=0
  for p in "${pids[@]}"; do wait "$p" || failed=1; done
  exit $failed
fi

loop() { # CHECK
  local c="$1" interval prev="" keyfile
  interval="$(interval_of "$c")"
  keyfile="$STATE_DIR/$(name_of "$c")"
  while true; do
    run_one "$c" "$prev" 3>"$keyfile"
    prev="$(cat "$keyfile")"
    sleep "$interval"
  done
}

STATE_DIR="$(mktemp -d -t check-everything)"
LOOPS=()
stop() {
  trap - EXIT INT TERM
  local p
  for p in ${LOOPS[@]+"${LOOPS[@]}"}; do
    kill -TERM "$p" 2>/dev/null
    pkill -TERM -P "$p" 2>/dev/null  # its sleep or the check running now
  done
  rm -rf "$STATE_DIR"
  exit 0
}
trap stop EXIT INT TERM

echo "Running ${#checks[@]} checks (Ctrl+C to stop):"
for c in "${checks[@]}"; do echo "  $(name_of "$c") every $(interval_of "$c")s"; done
for c in "${checks[@]}"; do loop "$c" & LOOPS+=($!); done
wait
