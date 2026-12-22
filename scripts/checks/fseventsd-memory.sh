#!/usr/bin/env bash
# interval: 300
# Checks that macOS's file-event daemon, fseventsd, has not bloated. It
# normally uses a few MB; it once grew to 55 GB over 67 days, filled swap and
# slowed every build. Exits 1 above MAX_MB (default 1024). Needs no admin.
#
# Every run also appends its memory, its CPU time and the busiest processes to
# LOG (default ~/Library/Logs/tod-checks/fseventsd.log, last ~10000 runs kept),
# to show when growth started and what was running then.
#
# The failure message names no process, so a persisting failure alerts once.
set -uo pipefail

MAX_MB="${MAX_MB:-1024}"
LOG="${LOG:-$HOME/Library/Logs/tod-checks/fseventsd.log}"

[[ "$(uname)" == Darwin ]] || { echo "fseventsd exists only on macOS"; exit 1; }
pid="$(pgrep -x fseventsd)" || { echo "fseventsd is not running"; exit 1; }

# top's MEM is the footprint, swapped memory included; ps's RSS leaves that out
# (1.7 GB when the footprint was 55 GB).
out="$(top -l 1 -pid "$pid" -stats pid,mem,time 2>&1)" || { echo "top failed: $out"; exit 1; }
read -r mem cpu_time < <(awk -v p="$pid" '$1 == p { print $2, $3 }' <<<"$out")
mb="$(awk -v m="${mem:-}" 'BEGIN {
  if (m !~ /^[0-9.]+[BKMGT][+-]?$/) exit 1
  u = m; gsub(/[0-9.+-]/, "", u)
  f["B"] = 1 / 1048576; f["K"] = 1 / 1024; f["M"] = 1; f["G"] = 1024; f["T"] = 1048576
  printf "%d", m * f[u]
}')" || { echo "cannot read the memory of fseventsd from top: '${mem:-}'"; exit 1; }

busiest="$(ps -axro %cpu=,ucomm= | awk 'NR <= 8 { c = $1; $1 = ""; sub(/^ /, ""); printf "%s%s %s%%", (NR > 1 ? ", " : ""), $0, c }')"
{
  mkdir -p "$(dirname "$LOG")" &&
  echo "$(date '+%Y-%m-%d %H:%M:%S') pid=$pid mem=${mb}MB cpu_time=$cpu_time busiest: $busiest" >>"$LOG"
} || { echo "cannot write $LOG"; exit 1; }
if [[ "$(wc -l <"$LOG")" -gt 11000 ]]; then
  { tail -n 10000 "$LOG" >"$LOG.tmp" && mv "$LOG.tmp" "$LOG"; } || { echo "cannot trim $LOG"; exit 1; }
fi

if [[ "$mb" -gt "$MAX_MB" ]]; then
  echo "fseventsd uses ${mb} MB (limit ${MAX_MB} MB): it slows the whole Mac; restart to clear it"
  echo "what was running as it grew: $LOG"
  exit 1
fi
echo "fseventsd OK (${mb} MB)"
