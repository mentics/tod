# Inspect the self-improving lifecycle

Use the selected tod data root on every command.

| Question | Command |
| --- | --- |
| What is open, decided, or running? | `tod-cli --data-root "$root" improve status` |
| What failures recur, and what evidence supports them? | `tod-cli --data-root "$root" improve patterns`, then `improve pattern show <PATTERN>` |
| What changed, and did it help? | `tod-cli --data-root "$root" improve ledger`, optionally with `--target <TARGET>` |
| What do openings cost, and how does review perform? | `tod-cli --data-root "$root" improve stats` |
| Which cases should a process review look at now? | An operator runs `tod-cli --data-root "$root" improve review` |
| How did a candidate change affect a finished task? | An operator runs `tod-cli --data-root "$root" improve replay --change <CHANGE> --node <NODE>` |

Use the `improve-mine` skill for a date range the operator explicitly asks
to mine. Report decisions and unresolved evidence using the command output.
