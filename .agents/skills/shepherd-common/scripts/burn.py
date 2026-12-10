#!/usr/bin/env python3
"""What the lifecycle agents are spending, per node, from the root's database (read-only).

    python3 -I burn.py <root> [--hours 6] [--top 12] [--nodes slug,slug…] [--stop-m 10] [--stop-reviews 6]

Reads `conversation_usage` (one row per agent turn: model, input, cache read and
write, output) joined to `conversations` and `nodes`. Cost is in "input-token
equivalents" (input 1, cache write 1.25, cache read 0.1, output 5), the closest
cheap proxy for what a usage limit counts, in millions (M). Opus turns are also
totalled apart: they weigh more than Sonnet's in a limit.

Prints how many nodes have a run going now (`run_state` starting or working,
every node in the database, the user's own included), then the window's total by model and protocol, then each node by cost with
its Review sessions (main and risk reviewers count one each, so 2 = one round)
and the share of its cost that is review. A node is flagged BURN when its
window cost is at least `--stop-m` or it has at least `--stop-reviews` review
sessions in the window: the signal to stop resuming it (see shepherd-cli,
"Cost").
"""
import argparse
import collections
import sqlite3
import sys
import time

W = {"in": 1.0, "write": 1.25, "read": 0.1, "out": 5.0}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("root")
    ap.add_argument("--hours", type=float, default=6)
    ap.add_argument("--top", type=int, default=12)
    ap.add_argument("--nodes", help="comma-separated slugs; default all")
    ap.add_argument("--stop-m", type=float, default=10.0)
    ap.add_argument("--stop-reviews", type=int, default=6)
    a = ap.parse_args()

    db = sqlite3.connect("file:%s/tod.db?mode=ro" % a.root, uri=True)
    since = int((time.time() - a.hours * 3600) * 1000)
    rows = db.execute(
        """select coalesce(c.focus_node_id, c.focus_id), n.slug, n.title, c.id, c.protocol,
                  coalesce(u.model, c.model, '?'), u.input, u.cache_write, u.cache_read, u.output
           from conversation_usage u join conversations c on c.id = u.conversation_id
           left join nodes n on n.id = coalesce(c.focus_node_id, c.focus_id)
           where u.at_ms >= ?""",
        (since,),
    ).fetchall()
    want = set(a.nodes.split(",")) if a.nodes else None
    tot = collections.Counter()
    by_model = collections.Counter()
    by_proto = collections.Counter()
    nodes = {}
    for nid, slug, title, cid, proto, model, i, w, r, o in rows:
        if want and slug not in want:
            continue
        cost = W["in"] * (i or 0) + W["write"] * (w or 0) + W["read"] * (r or 0) + W["out"] * (o or 0)
        fam = "opus" if "opus" in model else "sonnet" if "sonnet" in model else "haiku" if "haiku" in model else model.split()[0]
        tot["cost"] += cost
        by_model[fam] += cost
        by_proto[(proto, fam)] += cost
        n = nodes.setdefault(nid, dict(slug=slug or "?", title=title or "", cost=0.0, review_cost=0.0, convs=set(), reviews=set(), turns=0))
        n["cost"] += cost
        n["turns"] += 1
        n["convs"].add(cid)
        if proto == "review":
            n["review_cost"] += cost
            n["reviews"].add(cid)
    run = db.execute(
        "select n.slug from run_state r join nodes n on n.id = r.node_id where r.phase in ('starting','working') order by r.since"
    ).fetchall()
    print("running now: %d node(s)%s" % (len(run), (": " + ", ".join(r[0][:30] for r in run)) if run else ""))
    print("window %.1fh: %.1fM total" % (a.hours, tot["cost"] / 1e6) + "  (" + ", ".join("%s %.1fM" % (k, v / 1e6) for k, v in by_model.most_common()) + ")")
    print("by protocol/model: " + "; ".join("%s/%s %.1fM" % (p, m, v / 1e6) for (p, m), v in by_proto.most_common(6)))
    print()
    print("%-9s %-36s %8s %8s %8s %6s" % ("", "node", "costM", "reviewM", "reviews", "turns"))
    for n in sorted(nodes.values(), key=lambda x: -x["cost"])[: a.top]:
        burn = n["cost"] / 1e6 >= a.stop_m or len(n["reviews"]) >= a.stop_reviews
        print("%-9s %-36s %8.1f %8.1f %8d %6d" % ("BURN" if burn else "", n["slug"][:36], n["cost"] / 1e6, n["review_cost"] / 1e6, len(n["reviews"]), n["turns"]))


if __name__ == "__main__":
    sys.exit(main())
