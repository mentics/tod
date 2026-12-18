## `tod-cli collections`

The user's saved collections: named filters, sorts and groupings of the items
that the app's panels and the Shepherd's source use. An agent may read them;
creating, renaming and deleting are the user's and are refused in an agent
session.

```
tod-cli --data-root <DATA_ROOT> collections list
tod-cli --data-root <DATA_ROOT> collections show <ID>
tod-cli --data-root <DATA_ROOT> collections create <NAME> --chips <JSON> [--id <ID>]
tod-cli --data-root <DATA_ROOT> collections rename <ID> <NAME>
tod-cli --data-root <DATA_ROOT> collections delete <ID>
```

- `--chips` is a JSON array in the app's own form (`--chips -` reads stdin),
  for example a filter, a sort and a grouping:
  `[{"Filter":{"field":"Status","operator":"Is","value":"Stalled"}},{"Sort":{"field":"Name","descending":false}},{"Group":"Kind"}]`.
  `collections show` on an existing collection is the best example.
- `delete` is refused while the Shepherd takes its tasks from the collection.
