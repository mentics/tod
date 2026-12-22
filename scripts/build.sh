#!/usr/bin/env bash
# Brings everything a dev `tod` runs up to date, doing only what is stale:
#   1. host binaries (tod, tod-agentd, tod-cli, tod-sandbox, tod-zed-shim),
#      dev-fast profile: cargo's own fingerprints make this a no-op when fresh;
#   2. Linux sandbox binaries (tod-relay, tod-supervisor, tod-orchestrator,
#      tod-cli, ...) in target/sandbox/: rebuilt when a hash of their sources
#      differs from target/sandbox/.source-hash, or a binary is missing;
#   3. the cloud orchestrator: reported when its recorded hash,
#      <data root>/orchestrator-deployed.hash, differs from the orchestrator's sources (its
#      own crates and what they depend on; a supervisor-only change does not stale it);
#   4. the hourly watchdog job: reported when its recorded hash,
#      <data root>/watchdog-deployed.hash, differs the same way.
#
# Steps 3 and 4 only report. Deploying is scripts/deploy.sh's job.
#
# The host and sandbox builds run at the same time; the sandbox output is shown
# after the host build's.
#
# Usage: scripts/build.sh [--data-root DIR] [--no-sandbox | --check-sandbox]
#   The data root is --data-root, else TOD_DATA_ROOT, else the one in
#   install.toml (what tod itself uses), so normally you pass nothing. With
#   none of them the orchestrator and the watchdog are not checked (and the
#   output says so).
#   --no-sandbox     skip steps 2 to 4 (no cloud sandboxes in use)
#   --check-sandbox  step 2 only reports stale sandbox binaries (what run.sh
#                    asks for: rebuilding them slows every edit, and only work
#                    in a cloud sandbox uses them)
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/stamp.sh

root=""
sandbox=1
sandbox_build=1
while [[ $# -gt 0 ]]; do
    case "$1" in
        --data-root) root="${2:?--data-root needs a directory}"; shift ;;
        --no-sandbox) sandbox=0 ;;
        --check-sandbox) sandbox_build=0 ;;
        *) echo "usage: $0 [--data-root DIR] [--no-sandbox | --check-sandbox]" >&2; exit 1 ;;
    esac
    shift
done

[[ -n $root ]] || root="$(default_data_root)"

# Steps 1 and 2 run at the same time: they use different target directories (the
# sandbox one is shared by every checkout, see build-sandbox-binaries.sh), and
# each leaves the machine idle at times (a crate's final compile and its link are
# one core), so together they take about as long as the slower one, not the sum.
sandbox_binaries() {
    local want want_orch want_node stale="" b
    # Per artifact: the orchestrator (+ watchdog) and what a node sandbox runs
    # (supervisor, relay, tod-cli). A change to one does not stale the other.
    # The three hashes are independent, so they are taken at once.
    local tmp; tmp="$(mktemp -d)"
    sandbox_source_hash > "$tmp/all" &
    sandbox_source_hash orchestrator > "$tmp/orch" &
    sandbox_source_hash node > "$tmp/node" &
    wait
    want="$(cat "$tmp/all")"; want_orch="$(cat "$tmp/orch")"; want_node="$(cat "$tmp/node")"
    rm -rf "$tmp"
    printf '%s\n' "$want_orch" > "$sandbox_log.orch"
    [[ -n $want && -n $want_orch && -n $want_node ]] || { echo "could not hash the sandbox sources" >&2; return 1; }
    if [[ "$(cat target/sandbox/.source-hash 2>/dev/null)" != "$want" ]]; then
        stale="sources changed:"
        [[ "$(cat target/sandbox/.source-hash-orchestrator 2>/dev/null)" == "$want_orch" ]] || stale="$stale orchestrator"
        [[ "$(cat target/sandbox/.source-hash-node 2>/dev/null)" == "$want_node" ]] || stale="$stale node-sandbox (supervisor, relay, tod-cli)"
    fi
    for b in tod-relay tod-supervisor tod-orchestrator tod-cli tod-watchdog; do
        [[ -f target/sandbox/$b ]] || stale="$b is missing"
    done
    if [[ -n $stale && $sandbox_build == 0 ]]; then
        echo "==> WARNING: sandbox binaries are out of date and were not rebuilt ($stale)." >&2
        echo "    Cloud sandboxes would get the old ones. Rebuild them with: scripts/build.sh (or WITH_SANDBOX=1 scripts/run.sh)" >&2
    elif [[ -n $stale ]]; then
        echo "==> sandbox binaries ($stale)"
        scripts/build-sandbox-binaries.sh
        printf '%s\n' "$want" > target/sandbox/.source-hash
        printf '%s\n' "$want_orch" > target/sandbox/.source-hash-orchestrator
        printf '%s\n' "$want_node" > target/sandbox/.source-hash-node
    else
        echo "==> sandbox binaries up to date"
    fi
}

sandbox_log=""
if [[ $sandbox == 1 ]]; then
    sandbox_log="$(mktemp)"
    trap 'rm -f "$sandbox_log" "$sandbox_log.orch" "$sandbox_log.metadata"' EXIT
    # Read once, before any build starts (see sandbox_crate_dirs). Not --offline
    # or --locked: like the build below, it may have to fetch a new dependency.
    export SANDBOX_CARGO_METADATA="$sandbox_log.metadata"
    cargo metadata --format-version 1 > "$SANDBOX_CARGO_METADATA"
    sandbox_binaries > "$sandbox_log" 2>&1 &
    sandbox_pid=$!
fi

echo "==> host binaries"
host_status=0
cargo build --profile dev-fast -p tod -p tod-cli -p tod-sandbox-cli -p tod-zed-shim || host_status=$?

[[ $sandbox == 1 ]] || { echo "==> sandbox binaries and cloud checks skipped (--no-sandbox)"; exit "$host_status"; }

sandbox_status=0
wait "$sandbox_pid" || sandbox_status=$?
cat "$sandbox_log"
[[ $host_status == 0 ]] || exit "$host_status"
[[ $sandbox_status == 0 ]] || { echo "==> sandbox binaries failed (see above)" >&2; exit "$sandbox_status"; }
want_orch="$(cat "$sandbox_log.orch")"

if [[ -z $root ]]; then
    echo "==> orchestrator not checked: no data root: pass --data-root DIR, set TOD_DATA_ROOT, or name one in install.toml"
    echo "==> watchdog not checked: no data root: pass --data-root DIR, set TOD_DATA_ROOT, or name one in install.toml"
    exit 0
fi

if [[ "$(recorded_hash "$root/orchestrator-deployed.hash")" == "$want_orch" ]]; then
    echo "==> orchestrator up to date ($root)"
else
    echo "==> orchestrator is out of date (its own sources changed, or it was never deployed from here). It is shared, so it was left alone." >&2
    from="$(recorded_from "$root/orchestrator-deployed.hash")"; [[ -z $from ]] || echo "    Last deployed from: $from" >&2
    echo "    Deploy it with: scripts/deploy.sh" >&2
fi

if [[ "$(recorded_hash "$root/watchdog-deployed.hash")" == "$want_orch" ]]; then
    echo "==> watchdog up to date ($root)"
else
    echo "==> watchdog is out of date (or never deployed from here). It is shared, so it was left alone." >&2
    from="$(recorded_from "$root/watchdog-deployed.hash")"; [[ -z $from ]] || echo "    Last deployed from: $from" >&2
    echo "    Deploy it with: scripts/deploy.sh" >&2
fi
