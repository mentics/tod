# Reporting a gap

A gap is anything tod should have done itself: a bug, a missing feature, a
misleading status, a prompt that asked the user what tod could decide, a
`tod-cli` verb a shepherd needed and didn't have, a UI element the UI
shepherd couldn't reach. Shepherds report gaps; only the manager starts
fixers. Many nodes hit the same gap, so one gap must collect them all.

Check the manager's active queue with `L gap list`, where `L` invokes
`ledger.py <root>`. Use the same signature to join an active fix and retain
the returned numeric ID for the node verdict.

```sh
L gap report --owner "$OWNER" --node "$NODE" --signature "$SIGNATURE" --summary "$SUMMARY"
```
If the reply has `closed_before`, an earlier fix for it did not hold: say so
in the summary, with the commit it names.

## Signature

`<kind>:<area>:<short-slug>`, lowercase, stable across nodes. The same cause
on another node must produce the same signature.

- `kind`: one of `bug`, `enhancement`, `prompt`, `status`, `setup`,
  `cli-parity`, `ui`, `ui-target`, `measure` (a statistic tod should keep,
  that would have shown a problem sooner).
- `area`: the phase, protocol or component (`pr_draft`, `review`, `evaluator`,
  `runner-menu`, `sandbox`, `gate`, `babysitter`, `task-panel`, …).
- `short-slug`: the cause, not the symptom or the node:
  `bug:babysitter:bot-ask-not-counted`, not `eng-2925-stuck`.

`cli-parity` is a GUI action with no shepherd `tod-cli` verb. `ui-target` is
an element the UI shepherd could not find or name in the window's `tree`.

## Summary

One paragraph the manager can brief a fixer from without asking you:
- the symptom, with node, ids and evidence (log lines, table rows, a PR URL);
- the cause as far as you found it, and what you ruled out;
- every code path you know of that does the same thing;
- what tod should have done instead.

Record the finding as a tod lesson so the process review can group it.
Use a checkout-relative file, a named check, or a documented guidance
fragment as the target. The gap ID and signature make retries idempotent.
For a run-wide gap, use the process review parent for the lesson and omit
`--node` from the ledger command.

```sh
TOD_OPERATOR=shepherd tod-cli --data-root "$ROOT" lessons add --node "$NODE" --source shepherd \
  --key "$GAP_ID:$SIGNATURE" --target "$TARGET" --text "$SUMMARY"
```

For a blocked node, set its verdict to `blocked_on_gap` with the gap ID.
The manager's deploy command uses that ID to make the node due again.
If recording the lesson fails, retry it with the same key.
