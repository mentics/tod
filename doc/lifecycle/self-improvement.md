# Self-improvement: lessons and the process review

The app records what went wrong in its own process as **lessons**, and a
periodic **process review** turns groups of them into drafted changes that go
through the lifecycle for user approval. See the [lifecycle design](self-improving-lifecycle.md)
and the [Lessons dialog](../ui/self-improvement.md).

## Lessons

`improvement_lessons` (`tod_store::lessons`) is synced and journaled.
Each row has a `source`, links (node, request, conversation, send-back,
incident), a `category`, a `target` (where the fix belongs), a `summary`, the
user's own words when given (`user_quote`), a `status` (`new`, `grouped`,
`applied`, `declined`) and `applied_ref` (the commit or task that acted on it).

| Source | Written by |
|---|---|
| `triage` | the triage session's one reflection on a closed request (`record_triage_lesson`) |
| `send_back` | every send-back, automatically from its reason; a dispute is written once and revised when it resolves (`record_dispute_lesson`; a dispute resolved by a fix is `upstream_wrong`) |
| `ladder` | a quick fix that escalated (`record_quick_fix_escalation`); a configured fixer that failed (`record_fixer_failure`, `Op::FixerFailed`) |
| `incident` | a tool incident (`record_tool_incident`) |
| `user` | `tod-cli lessons add` |
| `review`, `outside` | local review stays and findings from the linked PR |
| `efficiency`, `shepherd` | session evidence, mechanical checks, and explicit shepherd gap reports |
| `audit`, `overlay`, `watch` | bounded mining audits, overlay reviews, and measured regressions |

Every mechanical writer carries an `event_key` (unique), so a replayed event,
a restart or a second writer never records the same lesson twice. The
migration (`migrate_request_feedback`) moves the rows of the old
`request_feedback` table into lessons on upgrade.

Writes go through `InterviewCommand::Lessons(Op)` on the fleet writer.
`Decline`, `Reopen` (a declined lesson back to `grouped` or `new`, user only, not exposed in `tod-cli`), `Group` and `FixerFailed` are refused for agent sessions; `Apply` is
allowed only from a process review session, and only for the lessons its own
run took in.

## `tod-cli lessons`

`list`, `show`, `stats`, `add`, `decline`, `apply` (`cli/lessons.md`, checked by
`doc_sync`). `stats` (`tod_store::lesson_stats`) prints the measures of
section 11.3: requests by reason and asking protocol, who settled them,
triage's rates, time to answer, cost at list prices for triage and quick fix,
incidents and the nodes they absorbed, send-backs by target phase. What the
data cannot give is listed under "Not measured" (`Stats::unavailable`) rather
than guessed.

## The process review

Open **Settings → Self-improvement** to set the review parent, schedule,
pattern thresholds, budgets, session sampling, watch and overlay intervals,
and replay sources. The desktop and ZGX settings use the workspace that
runs the daemon.

`ProtocolKind::ProcessReview` (`tod_core::conversation::process_review`,
recipe `PROCESS_REVIEW`, `surface/process-review.md`, lifecycle config key
`process_review`: Sonnet at low effort unless set). Settings
(`process_review` in the settings file):

- `parent`: the node under which each run's node is made. Unset means the
  review is off.
- `project_parent`: optional; groups whose target is project scoped (a
  project skill, `.claude/skills`) go in a second node under it. Without it
  they are in the one node.
- `every_hours`, `min_nodes`, `pattern_window_days`, and
  `pattern_min_cost_tokens` govern the cadence and eligible case history.
  `max_patterns` limits the ranked selection. Urgent lessons can open a
  request before the next scheduled review.
- `budget`, `watch_nodes`, and `watch_change_percent` govern guidance
  growth and the per-platform watch.

The daemon matches structured cases to persistent patterns and stores each
review's ranked selection and unsorted cases. `tod-cli improve review`
starts the same workflow on demand. The run inherits its parent's Files
location and has access to the evidence it was offered.

The review session runs as the autopilot's `process_review_step` when that node
runs (`process_review::owed`: lessons grouped and no review conversation yet).
It drafts the changes as commits in the node's checkout (context fragments,
role docs, triage's brief guidance, the request template, a project's skills;
the `node-request-brief` skill is where the brief format starts) and marks the
lessons its commits address with `tod-cli lessons apply --ref <commit>`. The
node goes through the lifecycle like any other, so nothing edits a prompt
silently. A lesson the user declines stays out of later groups.

## The view

The status bar's **Lessons** button (`views::self_improvement`, projection
`tod_core::self_improvement`): see `doc/ui/self-improvement.md`.

## Lifecycle reports

Use `tod-cli improve status` for patterns, verdict counts, and mining
progress. `improve patterns` lists persistent patterns, `improve ledger`
shows changes and verification, and `improve stats` reports measured
openings and phase outcomes. The Lessons dialog presents the same
projections and exposes mining progress and controls. Archived openings
without part sizes still show their recorded whole-opening totals.
