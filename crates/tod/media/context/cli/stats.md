# Lifecycle statistics

This command is available in the operator tier.

```text
tod-cli stats [<NODE>] [--section <NAME>] [--since <DURATION>]
tod-cli stats session <CONVERSATION>
```

The session report accepts a conversation UUID. It groups calls by tool class,
counts results and compactions, and shows reported tokens and format problems.
It reads original or retained session files. Use `--json` for structured output.

The `--section measures` report groups lifecycle outcomes and reported usage
by phase, platform, and opening version.
