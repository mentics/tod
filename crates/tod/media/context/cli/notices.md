## `tod-cli notices`

What the app told the user about (the notices their app lists) and the tasks they
muted. An agent may read them; marking one read and muting or unmuting a task
are the user's, refused in an agent session.

```
tod-cli --data-root <DATA_ROOT> notices list [--all]
tod-cli --data-root <DATA_ROOT> notices read <KEY>
tod-cli --data-root <DATA_ROOT> notices read --all
tod-cli --data-root <DATA_ROOT> notices mute <NODE>
tod-cli --data-root <DATA_ROOT> notices unmute <NODE>
tod-cli --data-root <DATA_ROOT> notices muted
```

- `list` shows the open notices, unread ones marked with `*`; `--all` adds the settled ones.
- `mute` stops every kind of notice for a task, in the app and on the desktop.
