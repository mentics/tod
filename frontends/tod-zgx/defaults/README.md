# Shipped configuration

What a new data root starts with. These are configuration, not code: the app
writes them into the data root's `tod.db` (`tod_store::saved_views`) the first
time it finds none there, and from then on the stored rows are the only ones
read. Users change, add and delete views and collections
freely; nothing here is special once copied.

- `views.json`: the views (Default, Resolve blockers, Shepherding) and their layouts.
- `collections.json`: the saved collections the views and panels name by id (**Activity** lists the data root's Edit and Event entries, newest first). **Tasks** (item type Task, by name, grouped by status) is the Default view's collection; **All items** stays available beside it.
- `collections.json` also ships **Agent sessions running** (item type Agent session, with Model, Cost, Running and Task columns), which the status bar's agents count opens; older data roots receive it through `upgrades.json` version 2.
- `upgrades.json`: defaults shipped after a data root was made, by version. An older data root receives each version once (the store records the latest it received); each step applies only where the data root still has what was shipped, so nothing the user changed or deleted comes back. To ship a default later, add it to `views.json` or `collections.json` and a step under a new version here. A new data root is seeded with everything and recorded as having received every version. See `doc/ui/shell-redesign.md` ("Shipped defaults").
