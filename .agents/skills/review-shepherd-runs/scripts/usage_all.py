#!/usr/bin/env python3
"""Token cost of every Claude Code session under ~/.claude/projects in a time window,
grouped by what the session is: a shepherd-manager run (manager + its subagents),
or any other session (tod lifecycle agents, interactive work), by project dir.

    python3 -I usage_all.py --since 2026-12-08T18:00:00Z [--until ISO] [--hourly] [--top 15]

Cost is in input-token equivalents (see usage.py); Opus messages are also shown
separately because a limit usually weights them heavier.
"""
import argparse, collections, glob, json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from usage import load, cost  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("--since", required=True)
ap.add_argument("--until")
ap.add_argument("--hourly", action="store_true")
ap.add_argument("--top", type=int, default=15)
ap.add_argument("--root", default=os.path.expanduser("~/.claude/projects"))
a = ap.parse_args()

def is_manager(path):
    try:
        with open(path) as f:
            for i, line in enumerate(f):
                if "shepherd-manager" in line and (
                    "command-name" in line or '"name":"Skill"' in line or "shepherd-manager skill" in line
                ):
                    return True
                if "shepherd-manager" in line and i < 4:
                    return True
                if i > 12:
                    break
    except OSError:
        pass
    return False

cat = collections.defaultdict(lambda: collections.Counter())
hour = collections.defaultdict(collections.Counter)
sessions = []
for p in glob.glob(a.root + "/*/**/*.jsonl", recursive=True):
    try:
        if os.path.getmtime(p) < 0:
            continue
    except OSError:
        continue
    rel = os.path.relpath(p, a.root)
    parts = rel.split(os.sep)
    proj = parts[0]
    sub = "subagents" in parts
    top = os.path.join(a.root, parts[0], parts[1] + ".jsonl") if sub else p
    rows = load(p, a.since, a.until)
    if not rows:
        continue
    mgr = is_manager(top)
    if mgr:
        kind = "shepherd-manager run"
        if sub:
            mt = p[:-6] + ".meta.json"
            try:
                t = json.load(open(mt)).get("agentType", "agent")
            except Exception:
                t = "agent"
            kind = "shepherd run: " + t
    else:
        kind = "other: subagent" if sub else "other: session"
    c = sum(cost(u) for _, _, u in rows)
    opus = sum(cost(u) for _, m, u in rows if "opus" in m)
    cat[kind]["cost"] += c
    cat[kind]["opus"] += opus
    cat[kind]["msgs"] += len(rows)
    cat[kind]["n"] += 1
    for ts, m, u in rows:
        hour[ts[:13]][kind] += cost(u)
    sessions.append((c, opus, len(rows), proj, os.path.basename(p), mgr, sub))

grand = sum(v["cost"] for v in cat.values())
print("TOTAL %.1fM (opus %.1fM)" % (grand / 1e6, sum(v["opus"] for v in cat.values()) / 1e6))
for k, v in sorted(cat.items(), key=lambda kv: -kv[1]["cost"]):
    print("  %-34s %8.1fM %5.1f%%  opus %7.1fM  %6d msgs  %4d files" % (k, v["cost"] / 1e6, 100 * v["cost"] / grand, v["opus"] / 1e6, v["msgs"], v["n"]))
if a.hourly:
    print("\nby hour (UTC):")
    for h in sorted(hour):
        tot = sum(hour[h].values())
        print("  %s %7.1fM  " % (h, tot / 1e6) + "  ".join("%s=%.1f" % (k.replace("shepherd-manager run", "mgr").replace("shepherd run: ", "sh:"), v / 1e6) for k, v in hour[h].most_common(4)))
print("\ntop sessions/agents:")
for c, o, n, proj, name, mgr, sub in sorted(sessions, reverse=True)[: a.top]:
    print("  %8.1fM opus %7.1fM %5d msgs  %s  %s%s" % (c / 1e6, o / 1e6, n, proj[-45:], name[:24], "  [shepherd]" if mgr else ""))
