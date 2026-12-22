#!/usr/bin/env bash
# interval: 120
# Checks the Blaxel workspace's sandboxes, once (scripts/check-everything.sh
# repeats it). Read-only. Exits 1 and reports:
#   - anything but exactly one orchestrator (tod-orchestrator),
#     one workspace golden (wsx-golden-*) and one tod golden (tod-golden-*).
#     A golden refresh (scripts/deploy.sh, the daemon, Settings, the scheduled
#     workspace refresh) makes the new golden before it deletes the old one, so
#     extra goldens younger than 30 minutes (GOLDEN_GRACE_MIN) are not counted
#   - every other tod-* sandbox created more than 10 minutes ago
#     (MAX_AGE_MIN overrides)
#   - the sandboxes unrelated to tod, when there are more than 2 (MAX_OTHER)
#
# Uses the `bl` CLI, so it needs `bl login` (or the workspace from the
# environment). Prints "OK" when it finds nothing to report.
set -uo pipefail

MAX_AGE_MIN=${MAX_AGE_MIN:-10}
MAX_OTHER=${MAX_OTHER:-2}
GOLDEN_GRACE_MIN=${GOLDEN_GRACE_MIN:-30}

json=$(bl get sandboxes -o json 2>&1) || { echo "bl get sandboxes failed: $json"; exit 1; }
JSON=$json MAX_AGE_MIN=$MAX_AGE_MIN MAX_OTHER=$MAX_OTHER GOLDEN_GRACE_MIN=$GOLDEN_GRACE_MIN python3 -I - <<'PY'
import json, os
from datetime import datetime, timezone

max_age = int(os.environ["MAX_AGE_MIN"])
max_other = int(os.environ["MAX_OTHER"])
grace = int(os.environ["GOLDEN_GRACE_MIN"])
now = datetime.now(timezone.utc)
orch, wsx, golden, nodes, other = [], [], [], [], []

def age_min(ts):
    ts = ts.rstrip("Z")
    if "." in ts:
        head, frac = ts.split(".")
        ts = head + "." + frac[:6]
    return (now - datetime.fromisoformat(ts).replace(tzinfo=timezone.utc)).total_seconds() / 60

for s in json.loads(os.environ["JSON"]):
    m = s["metadata"]
    n = m["name"]
    if n == "tod-orchestrator":
        orch.append(n)
    elif n.startswith("wsx-golden"):
        wsx.append((n, age_min(m["createdAt"])))
    elif n.startswith("tod-golden"):
        golden.append((n, age_min(m["createdAt"])))
    elif n.startswith("tod-"):
        nodes.append((n, age_min(m["createdAt"])))
    else:
        other.append(n)

problems = []
refreshing = []
def expect_one(label, names):
    problems.append(f"expected exactly 1 {label}, found {len(names)}" + (": " + ", ".join(names) if names else ""))

if len(orch) != 1:
    expect_one("orchestrator", orch)
for label, found in (("workspace golden (wsx-golden)", wsx), ("tod golden", golden)):
    # A refresh in progress is the old golden beside a young new one.
    if not found or sum(a > grace for _, a in found) > 1:
        expect_one(label, [n for n, _ in found])
    elif len(found) > 1:
        refreshing.append(label)
for n, a in sorted(nodes, key=lambda x: -x[1]):
    if a > max_age:
        problems.append(f"tod sandbox older than {max_age} min: {n} ({a:.0f} min old)")
if len(other) > max_other:
    problems.append(f"{len(other)} sandboxes unrelated to tod: " + ", ".join(sorted(other)))

if problems:
    for p in problems:
        print(p)
    raise SystemExit(1)
else:
    print(f"OK ({len(orch)} orchestrator, {len(wsx)} wsx golden, {len(golden)} tod golden, {len(nodes)} node, {len(other)} other)"
          + (f"; refreshing: {', '.join(refreshing)}" if refreshing else ""))
PY
