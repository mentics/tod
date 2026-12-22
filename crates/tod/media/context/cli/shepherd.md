## `tod-cli shepherd`

The Shepherd gets stalled tasks (failed, stopped, never started) moving again.
`tod-agentd` runs it once the user enables it. An agent reads it, and the
Shepherd's diagnosis session records its diagnosis; every other command is the
user's and is refused in an agent session.

```
tod-cli --data-root <DATA_ROOT> shepherd status
tod-cli --data-root <DATA_ROOT> shepherd show <NODE>
tod-cli --data-root <DATA_ROOT> shepherd enable
tod-cli --data-root <DATA_ROOT> shepherd disable
tod-cli --data-root <DATA_ROOT> shepherd pause
tod-cli --data-root <DATA_ROOT> shepherd resume
tod-cli --data-root <DATA_ROOT> shepherd limits [--slots <N>] [--day-limit <DOLLARS>]
tod-cli --data-root <DATA_ROOT> shepherd source <COLLECTION> | --all
tod-cli --data-root <DATA_ROOT> shepherd next <NODE>
tod-cli --data-root <DATA_ROOT> shepherd not-next <NODE>
tod-cli --data-root <DATA_ROOT> shepherd leave <NODE>
tod-cli --data-root <DATA_ROOT> shepherd give-back <NODE>
tod-cli --data-root <DATA_ROOT> shepherd diagnosis <NODE> --cause <TEXT> [--suggest <TEXT>] [--app | --unknown]
```

- `status`: on, off or paused, its limits, the run's totals, the tasks it
  holds by group, and the problems in the app that hold tasks.
- `limits`: how many tasks it moves at once (1-12) and what a task may spend
  in a day (1-1000 dollars) before it comes to the user.
- `source`: take tasks only from one of the user's saved collections, by id,
  or from every stalled task (`--all`).
- `show`: one task's group, why it stalled, and every step so far.
- `next` puts a task Up next first and `not-next` undoes it; `leave` leaves it to the user; `give-back`
  returns a left task to the Shepherd.
- `diagnosis` (the diagnosis session only): why the task stalled again
  (`--cause`), the one thing that would get it moving (`--suggest`), and
  `--app` when the cause is in the app rather than the task, or `--unknown`
  when no cause was found.
