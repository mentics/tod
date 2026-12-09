## `tod-cli context`

Read the saved text context given to agents working on a node.

```
tod-cli --data-root <DATA_ROOT> context show --node <SLUG_OR_UUID> [--phase <PHASE>]
tod-cli --data-root <DATA_ROOT> --json context show --node <SLUG_OR_UUID> [--phase <PHASE>]
```

The command does a read-only lookup of existing conversations. With no phase
filter it selects the most recently updated conversation with context, along
with the recorded reviewers from that same round if it is a review. A
lifecycle phase such as `active` or `review` limits the lookup. In `pr_draft`
the result includes the most recent PR worker conversation with context and the
latest review round with context from that phase. If a PR draft inherited a
review that ran before opening the PR, look it up with `--phase review`.

Each session gives the stored rendered context and corresponding user message
for each turn carrying context. When the rendered first turn is unavailable,
the saved opening is shown separately as a fallback. The JSON output includes
conversation and session identifiers, reviewer and round, timestamps in Unix
milliseconds, and any PR or repository heads from the session's report. Compare
recorded heads to the changes under review before relying on the review as
current. This is text from past runs; the command does not start a session or
replay attachments, tool results, or the full transcript.
