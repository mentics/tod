#!/usr/bin/env python3
"""Token usage of a shepherd run: the manager's transcript and every subagent it started.

    python3 -I usage.py <manager transcript> [--since ISO] [--until ISO] [--by-hour]

Each assistant message is streamed as several records that repeat one usage
block; usage is counted once per message id. Prints, per agent group (manager,
cli-shepherd, ui-shepherd, and the general-purpose fixers and verifiers), the
number of messages, the tokens by kind and a cost in "input-token equivalents"
(fresh input 1, cache write 1.25 for 5m / 2 for 1h, cache read 0.1, output 5),
which is the closest cheap proxy for what a usage limit counts. Model families
are not weighted differently here: read the per-model token counts for that.

Only this run's own sessions are counted. The tod lifecycle agents run in the
tod data root's own Claude sessions (see usage_tod.py for those).
"""
import argparse
import collections
import json
import os
import sys


def load(path, since, until):
    seen = {}
    with open(path) as f:
        for line in f:
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get("type") != "assistant":
                continue
            ts = d.get("timestamp", "")
            if since and ts < since:
                continue
            if until and ts > until:
                continue
            m = d.get("message") or {}
            u = m.get("usage")
            if not u:
                continue
            key = m.get("id") or d.get("uuid")
            seen[key] = (ts, m.get("model", "?"), u)
    return list(seen.values())


def cost(u):
    cc = u.get("cache_creation") or {}
    w1h = cc.get("ephemeral_1h_input_tokens", 0)
    w5m = cc.get("ephemeral_5m_input_tokens", 0)
    if not cc:
        w5m = u.get("cache_creation_input_tokens", 0)
    return (
        u.get("input_tokens", 0)
        + 1.25 * w5m
        + 2.0 * w1h
        + 0.1 * u.get("cache_read_input_tokens", 0)
        + 5.0 * u.get("output_tokens", 0)
    )


def agent_kind(sub):
    meta = sub[: -len(".jsonl")] + ".meta.json"
    try:
        with open(meta) as f:
            m = json.load(f)
        return m.get("agentType") or m.get("subagent_type") or "general-purpose", m.get(
            "description", ""
        )
    except (OSError, ValueError):
        return "general-purpose", ""


def totals(rows):
    t = collections.Counter()
    for ts, model, u in rows:
        t["msgs"] += 1
        t["in"] += u.get("input_tokens", 0)
        t["write"] += u.get("cache_creation_input_tokens", 0)
        t["read"] += u.get("cache_read_input_tokens", 0)
        t["out"] += u.get("output_tokens", 0)
        t["cost"] += cost(u)
    return t


def fmt(name, t, grand):
    share = 100.0 * t["cost"] / grand if grand else 0
    return "%-34s %6d msgs  in %9d  write %11d  read %13d  out %9d  cost %9.1fM (%4.1f%%)" % (
        name[:34], t["msgs"], t["in"], t["write"], t["read"], t["out"], t["cost"] / 1e6, share
    )


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("manager")
    ap.add_argument("--since")
    ap.add_argument("--until")
    ap.add_argument("--by-hour", action="store_true")
    ap.add_argument("--top", type=int, default=12)
    a = ap.parse_args()

    groups = collections.defaultdict(list)
    per_agent = []
    models = collections.Counter()
    hours = collections.Counter()

    rows = load(a.manager, a.since, a.until)
    groups["manager"] += rows
    per_agent.append(("manager", "", rows))
    sub_dir = a.manager[: -len(".jsonl")] + "/subagents"
    if os.path.isdir(sub_dir):
        for n in sorted(os.listdir(sub_dir)):
            if not n.endswith(".jsonl"):
                continue
            p = os.path.join(sub_dir, n)
            kind, desc = agent_kind(p)
            r = load(p, a.since, a.until)
            if not r:
                continue
            groups[kind] += r
            per_agent.append((kind, desc, r))
    allrows = [r for g in groups.values() for r in g]
    for ts, model, u in allrows:
        models[model] += cost(u)
        hours[ts[:13]] += cost(u)
    grand = sum(cost(u) for _, _, u in allrows)
    print("TOTAL cost %.1fM input-token equivalents, %d messages" % (grand / 1e6, len(allrows)))
    print()
    for k, rs in sorted(groups.items(), key=lambda kv: -totals(kv[1])["cost"]):
        print(fmt(k, totals(rs), grand))
    print("\nby model:")
    for m, c in models.most_common():
        print("  %-40s %9.1fM (%4.1f%%)" % (m, c / 1e6, 100 * c / grand if grand else 0))
    print("\ntop agents:")
    ranked = sorted(per_agent, key=lambda x: -totals(x[2])["cost"])[: a.top]
    for kind, desc, rs in ranked:
        print(fmt("%s %s" % (kind, desc), totals(rs), grand))
    if a.by_hour:
        print("\nby hour (UTC):")
        for h, c in sorted(hours.items()):
            print("  %s  %9.1fM" % (h, c / 1e6))


if __name__ == "__main__":
    sys.exit(main())
