# Shipped configuration

What a new data root starts with. These are configuration, not code: the app
copies each file into the data root the first time it finds none there
(`zgx-views.json`, `zgx-collections.json`), and from then on the user's copy
is the only one read. Users change, add and delete views and collections
freely; nothing here is special once copied.

- `views.json`: the views (Default, Resolve blockers, Shepherding) and their layouts.
- `collections.json`: the saved collections the views and panels name by id.
