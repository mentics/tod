#!/usr/bin/env bash
# Deploys whatever shared cloud piece is out of date, and nothing that is not:
#   - the cloud orchestrator, recorded in <data root>/orchestrator-deployed.hash,
#   - the hourly watchdog job, recorded in <data root>/watchdog-deployed.hash,
#   - each repository's golden sandbox, which is made again on every deploy.
# Each record is compared with the hash of the orchestrator artifact's sources
# (not the supervisor, relay or tod-cli, which node sandboxes run). A deploy
# records the hash it deployed, so the next run finds it up to date.
#
# Usage: scripts/deploy.sh
#   Takes no arguments. The data root is TOD_DATA_ROOT, else the one in
#   install.toml (what tod itself uses). Without one there is nothing to check
#   against, so it stops.
#
# The Linux sandbox binaries a deploy uses are built first, by build.sh.
# Nodes are not redeployed here: each node sandbox keeps the binaries it was
# made with, and tod uploads the new ones when it makes or replaces one.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/stamp.sh

if [[ $# -gt 0 ]]; then
    echo "usage: $0 (takes no arguments)" >&2
    exit 1
fi

root="$(default_data_root)"
if [[ -z $root ]]; then
    echo "no data root: set TOD_DATA_ROOT, or run tod once to create install.toml" >&2
    exit 1
fi

scripts/build.sh --data-root "$root"
# The tod-sandbox build.sh just made (dev-fast). Not `cargo run --release`: that
# is a second, fully optimized build of tod-sandbox-cli and everything under it
# (about a minute) for a command that waits on the network.
tod_sandbox=(target/dev-fast/tod-sandbox --data-root "$root")
# The orchestrator and the watchdog are judged by the orchestrator artifact
# alone: a supervisor-only change does not make them stale.
want="$(sandbox_source_hash orchestrator)"

if [[ "$(recorded_hash "$root/orchestrator-deployed.hash")" == "$want" ]]; then
    echo "==> orchestrator up to date ($root)"
else
    echo "==> deploying the orchestrator"
    "${tod_sandbox[@]}" orchestrator
    record_deploy "$root/orchestrator-deployed.hash" "$want"
fi

# The watchdog job's image is built from target/sandbox/tod-watchdog.
if [[ "$(recorded_hash "$root/watchdog-deployed.hash")" == "$want" ]]; then
    echo "==> watchdog up to date ($root)"
else
    echo "==> deploying the watchdog"
    "${tod_sandbox[@]}" watchdog deploy
    record_deploy "$root/watchdog-deployed.hash" "$want"
fi

# Each repository's golden sandbox (its tod golden: a fork of the workspace's
# own golden with this build's files), so nodes made after a deploy fork it at
# once. `golden` lists "<owner/name>: <setting>" lines, or "(none set)".
while IFS= read -r repo; do
    [[ -n $repo ]] || continue
    echo "==> refreshing the golden sandbox of $repo"
    "${tod_sandbox[@]}" golden refresh "$repo"
done < <("${tod_sandbox[@]}" golden | sed -n 's/^\([^:]*\): .*/\1/p')
