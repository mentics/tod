## `tod-cli lessons`

The improvement lessons the app records about its own process: requests that
should not have been asked, send-backs and disputes, quick fixes that
escalated, tool failures and the user's remarks. The process review reads them
and drafts changes.

```
tod-cli --data-root <DATA_ROOT> lessons list [--status <STATUS>] [--source <SOURCE>]
tod-cli --data-root <DATA_ROOT> lessons show <LESSON_ID>
tod-cli --data-root <DATA_ROOT> lessons stats [--days <N>]
tod-cli --data-root <DATA_ROOT> lessons add --node <NODE> --text <TEXT> [--category <CATEGORY>] [--target <TEXT>]
tod-cli --data-root <DATA_ROOT> lessons waste --conversation <ID> --kind <KIND> --turns <FROM>-<TO> --prevented-by <TEXT> --target <TEXT>
tod-cli --data-root <DATA_ROOT> lessons attribute <LESSON_ID> --origin <PHASE> --cause <CAUSE> [--missed-by <PHASE>:<CAUSE>] ...
tod-cli --data-root <DATA_ROOT> lessons decline <LESSON_ID>
tod-cli --data-root <DATA_ROOT> lessons apply [<LESSON_ID>] [--lesson <LESSON_ID> (repeatable)] --ref <TEXT>
```

- `list` shows the lessons, oldest first. `--status` is `new`, `grouped`,
  `applied` or `declined`; `--source` is `triage`, `send_back`, `incident`,
  `ladder`, `user`, `review`, `outside`, `efficiency`, `shepherd` or `audit`.
- `show` prints one lesson in full, with where it came from. The 8-character
  prefix of its id is enough.
- `stats` prints the measures of the improvement loop (requests by reason and
  asking protocol, who settled them, triage's rates, time to answer, cost at
  list prices, incidents with their `auth` failures by environment (this machine,
  dev container or sandbox) and how many came within 30 minutes of that
  environment starting, failed looks at GitHub by class (`transport`, `server`,
  `rate_limit`, `auth`, `semantic_4xx:<status>`) and operation, with `semantic_4xx`
  marked as GitHub's definite answer handled as a failure to read it, send-backs
  by target phase). `--days` limits it to
  the recent past. It also says which figures the data cannot give.
- `add` records a lesson in the user's own words about the task `--node`.
  `--category` is one of `asker_could_decide`, `app_should_handle`,
  `upstream_unclear`, `brief_unclear`, `necessary` or `upstream_wrong` (default
  `asker_could_decide`); `--target` names what it points at.
- `waste` records an efficiency finding from the reader's assigned source
  conversation. Give the inclusive numbered turn range. The app computes
  its cost from known token usage. Kinds are `goose_chase`, `stumble`,
  `avoidable_research`, and `redundant_work`.
- `attribute` records the phase where a finding originated and the cause.
  Give any later misses as repeated `--missed-by` values. Only the
  attribution session assigned that finding can use it. In Learn, the phase
  session can also attribute its own task's outside findings. Causes are
  `missing_context`, `missing_rule`, `rule_ignored`, `wrong_design`,
  `plan_gap`, `lens_gap`, `shallow_review`, `fixer_regression`, `noise`
  and `tool_friction`.
- `decline` is the user's: the lesson is not acted on. It is refused in an
  agent session and for a lesson already applied.
- `apply` marks lessons acted on, by the commit (or task) in `--ref`. Only the
  process review's session may use it, and only for the lessons its own run
  took in.

The shepherd operator records a live gap with `lessons add --source shepherd
--key <EVENT> --node <NODE> --target <TARGET> --text <TEXT>`. Reusing an
event key on the same node returns the original lesson.
