## `tod-cli tagcheck`

What the tag-change check records about the one task it reads. It works only
from the check session started for that task, and ends the turn with one
answer.

```
tod-cli --data-root <DATA_ROOT> tagcheck answer --as <no-action|reverify|send-back> --reason <TEXT> [--obligation <OBLIGATION_ID> (repeatable)] [--to <STATE>]
```

- `--as no-action`: the change does not touch what the task did. Say why.
- `--as reverify`: the change bears on what the task already verified. Name
  every obligation whose evidence no longer stands with `--obligation` (the
  8-character prefix is fine); their verdicts reopen and the task goes back to
  verifying. Only an obligation with a verified verdict can be named.
- `--as send-back --to <STATE>`: the change reaches an earlier phase (the
  design, the plan, the requirements); the task goes back to that state, before
  `pr_review`, with your reason in front of the agent that takes it.

The reason is in terms of what the task did and what the change is. A
send-back the app has refused before for the same reason is stopped and put to
the user; end your turn then.
