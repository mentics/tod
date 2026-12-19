# Shipped configuration

What a new data root starts with. These are configuration, not code: the app
writes them into the data root's `tod.db` (`tod_store::saved_views`) the first
time it finds none there, and from then on the stored rows are the only ones
read. Users change, add and delete views and collections
freely; nothing here is special once copied.

- `views.json`: the views (Default, Resolve blockers, Shepherding) and their layouts.
- `collections.json`: the saved collections the views and panels name by id (**Activity** lists the data root's Edit and Event entries, newest first; a data root seeded before it existed adds it with New collection). **Tasks** (item type Task, by name, grouped by status) is the Default view's collection; **All items** stays available beside it.
