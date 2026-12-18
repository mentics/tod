## `tod-cli shepherd`

The Shepherd gets stalled tasks (failed, stopped, never started) moving again.
`tod-agentd` runs it once the user enables it. An agent only reads it; every
other command is the user's and is refused in an agent session.

```
tod-cli --data-root <DATA_ROOT> shepherd status
tod-cli --data-root <DATA_ROOT> shepherd show <NODE>
tod-cli --data-root <DATA_ROOT> shepherd enable
tod-cli --data-root <DATA_ROOT> shepherd disable
tod-cli --data-root <DATA_ROOT> shepherd pause
tod-cli --data-root <DATA_ROOT> shepherd resume
tod-cli --data-root <DATA_ROOT> shepherd next <NODE>
tod-cli --data-root <DATA_ROOT> shepherd leave <NODE>
tod-cli --data-root <DATA_ROOT> shepherd give-back <NODE>
```

- `status`: on, off or paused, and the tasks it holds by group.
- `show`: one task's group, why it stalled, and every step so far.
- `next` puts a task Up next first; `leave` leaves it to the user; `give-back`
  returns a left task to the Shepherd.
