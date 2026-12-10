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


## Historical evidence

An operator starts a bounded date range with `tod-cli improve mine`.
Dates are UTC and the end is exclusive. Pass `--node <TASK>` for each task
or `--under <PARENT>` for a subtree. Use `--dry-run` to see the planned work
and estimated spending. The model budget is zero unless you pass
`--budget <DOLLARS>`. `--then review` hands the mined patterns to a process
review. `mine status <RUN>`, `mine stop <RUN>`, and `mine resume <RUN>` use the
same saved job.

Import input comes only from supplied paths. Use `--greptile-db`,
`--greptile-state`, `--gaps-db`, and `--reviews-file`. For dated review
notes, also pass `--reviews-node <TASK-UUID>`. `--prose-log <PATH>` marks
a legacy log as unread in the report.


## Project agent docs

An operator runs `tod-cli improve overlay seed --project <CHECKOUT>` once
for a GitHub project. Use an initialized local checkout with its default
branch and any submodule default branches available locally. Seeding
reads committed files and leaves the project checkout untouched.
`--from <DIR>` takes matching agent docs from an existing candidate mirror.


An upstream conflict opens a process review with all three versions.
Record each choice with `tod-cli improve overlay decide <PATH> --take
project|overlay|merge --reason <TEXT>`. Pass the merged body in
`--text <BODY>` for `merge`. After review, the operator runs
`tod-cli improve overlay accept <NODE>` to merge the local overlay and record
the decisions in the improvement ledger.

## Replay and watch

Use `--measure opening_tokens_down` with `improve change record` when a
smaller stamped opening is the expected effect. The watch always checks
the recorded pattern's rate.

An operator can run `tod-cli improve replay --change <ID> --node <NODE>`
for one or more finished tasks. Pass `--phase design|active|review` to pick
the first phase. `--guidance half` halves the candidate guidance.
`--guidance without:<ITEM>` omits the named guidance file or heading.
Replay compares kickbacks against the original task and stops before
publishing.

## Shepherd sessions

At the start of a live shepherd run, register the current transcript with
`tod-cli improve session register --kind shepherd --path <FILE> --role manager|cli|ui --owner <ID>`.
Use the owner ID from the current ledger. Pass `--platform codex` for a
Codex rollout, or `--node <NODE>` to attach the profile to a node.

## Lifecycle reports

- `tod-cli improve status` shows pattern status, ledger verdicts and mining progress.
- `tod-cli improve ledger [--target <TARGET>] [--limit <N>]` shows recent changes
  with their expected effects, replay checks and platform verdicts.
- `tod-cli improve stats` shows opening guidance budgets and lifecycle measures.
- An operator runs `tod-cli improve review` to start a review of eligible cases now.
