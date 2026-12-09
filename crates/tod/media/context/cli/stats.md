# Lifecycle statistics

This command is available in the operator tier.

```text
tod-cli stats [<NODE>] [--section <NAME>] [--since <DURATION>]
tod-cli stats session <CONVERSATION>
tod-cli stats context [--phase <PHASE>]
```

The session report accepts a conversation UUID. It groups calls by tool class,
counts results and compactions, and shows reported tokens and format problems.
It reads original or retained session files. Use `--json` for structured output.

The `--section measures` report groups lifecycle outcomes and reported usage
by phase, platform, and opening version.

The context report shows the latest stamped opening for each phase, platform,
and protocol with the estimated size of each part and the total for grown
guidance. When the store has only archived openings, it shows the size of
the recorded opening as a whole.
