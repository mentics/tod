# Process improvement patterns

- `tod-cli improve patterns [--status <STATUS>] [--target <TARGET>]` lists
  persistent patterns. The target filter matches the saved target.
- `tod-cli improve pattern show <PATTERN>` shows the pattern and its case history.

During a process review, file the unsorted cases listed in the opening. Use
full lesson and pattern IDs.

- `tod-cli improve pattern assign <LESSON> <PATTERN>` adds a case to a known pattern.
- `tod-cli improve pattern new <LESSON> --target <TARGET> --cause <CAUSE> --title <TITLE>`
  files the case under a persistent target and cause.
- `tod-cli improve pattern merge <FROM> <INTO>` combines two open patterns
  offered in the run. Future cases for either key follow the surviving pattern.

Use the specific path, check, fragment, or lookup key affected by the case.
Keep the title short enough to recognize in later reviews.


Record the evidence once you have committed a change made for a ranked pattern.

`tod-cli improve change record --pattern <PATTERN> --target <PATH> --mechanism <MECHANISM> --stronger-ruled-out <TEXT> --expects <TEXT>`

Use the changed checkout-relative file path and one of `check`, `context`,
`trigger`, `rule`, `consolidation`, or `code`. The command records `HEAD`
unless you pass `--ref <COMMIT>`. The row cites the run’s offered cases
for that pattern unless you narrow it with a `--lesson <LESSON>` flag per
case. If it contradicts a prior change, pass `--contradicts <CHANGE>` and
`--reconciled <TEXT>`. Then mark the cases addressed by that commit with
`tod-cli lessons apply --ref <COMMIT>`.
