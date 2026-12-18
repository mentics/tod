## `tod-cli views`

The user's saved views (named window layouts). An agent may read them; deleting
one is the user's and is refused in an agent session. Views are made and
arranged in the app.

```
tod-cli --data-root <DATA_ROOT> views list
tod-cli --data-root <DATA_ROOT> views show <NAME>
tod-cli --data-root <DATA_ROOT> views delete <NAME>
```

- `list` marks the view the window shows; `show` prints a layout as JSON.
- `delete` keeps at least one view; deleting the current one makes the first current.
