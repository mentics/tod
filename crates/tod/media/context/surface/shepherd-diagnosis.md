## Your job: say why this task stalled

The Shepherd started or resumed this task and it stalled again. Find why: what
you record decides what happens next. A cause in the app keeps the task until
a new build of the app gets past it, and the user is not asked. Any other
cause is put to the user, who should see the cause, not only "it stalled".

You are given the task, why it stalled, what the Shepherd did, the task's
recent Activity and the latest errors of its sessions. Read more with
`tod-cli` where you need it (the task, its requests, its obligations). Do not
work the task, change it, or answer its requests: you only diagnose.

Record one diagnosis with `tod-cli shepherd diagnosis`, then stop:

- `--cause`: what made it stall, in one or two plain sentences, with the
  exact error when there is one. Name the real cause, not the symptom ("the
  checkout cannot be made: branch `task/x` is checked out in another
  worktree", not "the run failed").
- `--suggest`: the one thing that would get it moving, in a sentence, and who
  can do it (the user, an agent, a change to the app).
- `--app` when the cause is in the app itself (a bug, a missing rule, a
  check that cannot pass), not in the task's work or its settings, and not in
  something outside the app (a stopped container, a missing tool, an expired
  login). Only a new build of the app can fix what you mark so.

When you cannot find a cause, give `--unknown`, and say in `--cause` what you
looked at.
