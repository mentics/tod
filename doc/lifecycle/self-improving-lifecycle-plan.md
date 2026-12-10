# The self-improving lifecycle: implementation plan

The work-item breakdown for [self-improving-lifecycle.md](self-improving-lifecycle.md)
(the design; section references below are to it). Sixteen items in build
order, each split into steps sized for one worktree and one commit. Each item
is useful alone and is merged to `main` when its **Done when** holds.

Nothing here mines the real history. Step 8 builds and tests the miner on
fixtures and on a few days of one node; running it over the live root is the
user's.

## What the code already has

Found on 2026-12-09, so each step starts from the right place:

| Design piece | Today |
|---|---|
| Session readers | `tod-agent` reads display transcripts for Claude, Cursor, and Codex. The Codex display reader and rollout lookup landed on local `main` before this work. The existing readers do not expose tool classes, result sizes, or a normalized event stream. |
| Transcript collection | `tod_store::fleet::session_log` and `tod-supervisor/src/transcripts.rs` already recognize Codex rollouts. The interactive sandbox's bulk pull still selects Claude only. |
| Lessons | `improvement_lessons` (`tod_store::lessons`, writers in `lessons/writers.rs`), synced, with journey triggers. `source` and `category` are `CHECK` lists in the table, so a new source needs the table rebuilt |
| Process review | `tod_core::process_review` (`groups`, `due`, `start_run`), `autopilot/process_review.rs`, `tod-agentd` `runners.rs` `process_review_pass`, `ProcessReviewSettings` in `tod_store::settings` |
| Outside findings | `tod_core::outside_findings` reads GitHub when `learn`'s opening is built. Nothing is stored |
| Usage | `conversation_usage` per turn; `lesson_stats`, `shepherd_stats`, `tod-cli stats`, and three Python scripts |
| Skills by name | `tod-cli skills show <NAME>` exists for tod's own skills (`SkillsPaths`) |
| Places | `worktree::ensure_worktree`, `cloud_sync::sync_now`, `environment_reset::reset`, `checks::fingerprint`, `tod-sandbox golden refresh` |
| View | `views::self_improvement` over `tod_core::self_improvement` |

## Rules for every step

These are the project's standing rules, restated because every step meets them.

- **Schema.** Each step that adds a table or column takes the next free
  schema version at the time it merges (the latest is past v113; check
  `fleet/schema.rs`). Migrations are idempotent, as `lessons::ensure_columns` is.
- **Sync and journeys.** A new table that describes nodes follows
  `improvement_lessons`: listed in `sync/mod.rs` and given a
  `journey_changes` trigger and a row key in `journey_rows::ROW_KEYS`
  so the journey bundle can resolve its contents. A table left out says why
  at its definition.
  Machine-local tables (the overlay's applied commit, the efficiency
  profiles) are named as such below.
- **Layers.** Transcript reading is in `tod-agent` and knows no node. Stores
  are in `tod-store`. Deciding when to run is in `tod-core`. The daemon
  (`tod-agentd`) only calls passes.
- **New sessions.** A new kind of session is a `ProtocolKind`, a protocol
  impl, a registry arm, a `surface/*.md`, a `ContextRecipe` in `ALL_RECIPES`,
  a lifecycle config key in `PHASES`, a `launch::phase_for` arm and a mock
  directive. It records its result with `tod-cli`; replies are never parsed.
- **New commands.** A `tod-cli` verb wraps a store mutation, is documented in
  `media/context/cli/<noun>.md` and passes `doc_sync`. Operator-only verbs
  call `refuse_agent_session`.
- **Errors.** A transcript that cannot be found, a blame that cannot run, a
  GitHub read that fails: each is recorded with its reason on the row it
  belongs to. None is skipped silently and none falls back to a guess.
- **Off the UI thread.** Everything here runs in the daemon or a background
  executor.
- **Tests.** Store and core steps come with `cargo nextest run -p <crate>`
  tests using `tod_test_util::scratch_dir`; session steps with a
  `--agent mock` run.

## Order and what can overlap

```
1 readers ──────────────┬─> 5 efficiency ─┐
2 stamp + measures ─┬───┼─────────────────┼─> 7 ledger + budget ─> 12 watch
3 capture ─> 4 attribution ─> 6 patterns ─┘         │
                               │                    └─> 11 follow project
                               └─> 8 mining ─> 9 audit
2 ─> 10 overlay ─> 11, 15          3 ─> 13 replay          5, 6 ─> 14 shepherds
                                                           everything ─> 16 view
```

Built one after another in number order, as the design says. Where two people
or two agents work at once, the only pairs that do not touch the same files
are: 1 with 2; 10 with any of 3 to 9; 13 with 11 or 12.

| Milestone | Items | What the user has at the end |
|---|---|---|
| A. Evidence | 1 to 5 | Every kickback and every wasteful session is recorded with its fault, live, on both platforms; measures by version |
| B. Accumulate | 6, 7 | The process review works from persistent patterns, sees its own past changes, and cannot grow a prompt past the budget |
| C. History | 8, 9 | `tod-cli improve mine` over any range; running it again audits the process |
| D. Project docs | 10, 11 | The overlay in every worktree, kept current, following the project |
| E. Proof | 12, 13 | A verdict on each change; replay before merging |
| F. One process | 14, 15, 16 | Shepherd runs reviewed here; the old tools removed; the whole thing in the Lessons dialog |

---

## 1. Session readers

**Goal.** One normalized session, read the same way from Claude and Codex,
wherever the file is. (Design: "Agent platforms".)

1.1 **The session model.** In `tod_agent::transcript`, add `Session`: ordered
   events (prompt, text, thought, tool call, tool result, compaction), each
   with a timestamp; a tool call carries its name, a `ToolClass` (`Read`,
   `Search`, `Edit`, `Shell`, `TodCli`, `Subagent`, `Other`), its target
   (path, pattern or command). The associated result carries `ok`/`error`
   and size in its own event linked by call ID, preserving result order.
   Usage is recorded per assistant turn. `Transcript` stays as the view
   the app shows (`Session::to_transcript`), so no caller changes.
1.2 **Claude reader.** Extend `transcript/claude.rs` to fill the model:
   tool results joined to their calls by id, `is_error`, byte size, usage
   from each assistant record, compaction records, subagent sidechains
   attached to the call that started them. Claude repeats an API response's
   usage across content blocks, so count the latest reported usage once per
   message ID. Match subagent logs through the launching tool result's
   `agentId` and preserve unlinked logs with a format problem.
1.3 **Codex reader.** Extend the existing `transcript/codex.rs` for
   `rollout-*.jsonl`: the `session_meta` record gives the session id; map
   function calls, their outputs, reasoning and token counts. Read real
   rollouts from the live root first (read-only) and commit three trimmed
   ones as fixtures; the format is not documented and must not be guessed.
   The sampled rollouts were located in the host Codex directory using
   conversation session IDs from the live root. They record the prompt as
   a completed `UserMessage` and usage as cumulative turn snapshots alongside
   legacy token events. Count one usage sample per turn. Nested command
   execution events in a wrapper have separate IDs, so a result without
   explicit call-level status stays unknown.
1.4 **Tool classes.** One table per platform from tool name to class. A
   shell command starting with `tod-cli` is `TodCli`; `rg`, `grep`, `find`
   and `ls` in a shell are `Search`; `cat`, `sed -n`, `head` are `Read`. An
   unknown tool is `Other` and counted as a `FormatProblem`. Codex's
   generic `exec` and `js` wrappers can run multiple kinds of work, so their
   calls are known `Other` tools without inferring a class from script text.
1.5 **The locator.** `tod_store::fleet::session_files::locate(conversation)`
   returns the file for a conversation or the reason there is none: the
   agent's own directory on this machine, `<data root>/sandbox-sessions/<node>/`,
   or a supervisor mirror available to this process (the mounted Agent
   Drive, a configured mirror, or an orchestrator's local transcript
   directory). Remote copies are available to the host once collected.
   Prefer the largest copy because a session can have continued elsewhere.
   For Codex, index the session IDs from each file's first record and cache
   them by path, mtime and size.
1.6 **Collection covers Codex.** `session_log` and
   `tod-supervisor/src/transcripts.rs` take a platform and collect
   `${CODEX_HOME:-~/.codex}/sessions` as they do Claude's projects directory.
   A conversation whose transcript was never collected is marked so
   (`conversations.transcript_missing`, with the reason). This step waits on
   the Codex support being finished separately; 1.1 to 1.5 do not. The
   supervisor already mirrors both native transcript directories through
   the Codex VM support. The interactive collector now selects the active
   platform and scopes Codex to the reported session ID. Schema v155
   persists the transcript absence reason and clears it when a copy arrives.

**Tests.** Fixture sessions of each platform produce the same event counts
and classes for the same scripted work; an unknown record is reported, not
fatal; the locator returns a reason for each kind of absence.

**Done when.** `tod-cli stats session <conversation>` (a debugging verb added
here) prints the same profile shape for a Claude and a Codex conversation of
the live root.

## 2. Version stamp and measures

**Goal.** Every conversation says exactly what it was given, and one module
computes every number. (Design: section 6, "Version stamp", "Measures".)

2.1 **What an opening is made of.** `context_recipes::build_message` and the
   launch sites return, beside the text, a manifest: each part's kind
   (fragment, role doc, skill, guidance item, codebase rules, dynamic block),
   its name, a hash of its text, its token count and whether it is **grown
   guidance** (skills, project docs, lessons, rules) or fixed core. Dynamic
   blocks contribute their kind and size, not their hash, so two nodes on the
   same prompts share a version.
2.2 **The stamp.** Table `context_versions` (hash, created, the manifest as
   rows in `context_version_parts`) and `conversations.context_version`,
   written by the driver when the opening is sent. The hash covers the parts,
   the platform, the model and effort, and the overlay commit (empty until
   item 10). A rotation stamps again. The global version catalog syncs even
   to node replicas. The dispatched user turn also keeps its own manifest
   and version because nodes and rotations can share a version while
   receiving different live data and opening sizes. A node supervisor may
   append a catalog version when an in-scope user turn references it in the
   same batch. The receiver checks the version hash and preserves existing
   entries, including their original sample sizes.
2.3 **Token counting.** One function in `tod-agent`, the same for both
   platforms, good to a few percent (a tokenizer crate if one is already a
   dependency, else characters over four, stated as such). The budget needs
   consistency, not exactness. No tokenizer was already present. The
   shared estimate counts Unicode characters divided by four, rounded down.
   The transport's context meter now counts characters as its API specifies;
   provider-reported usage is unchanged.
2.4 **The measures module.** `tod_store::measures`: by phase, platform and
   context version over a date range: first-pass clean review rate, new
   findings in round 2 or later (split in item 3), rejected findings, outside
   findings per PR, send-backs by target, tokens and turns. `lesson_stats`
   and `shepherd_stats` call it for the figures they share. Reuse the store's
   completed lead review and its partners as one round. Credit its outcome
   to the lead opening's version. Older reviews without phase-entry events
   form one stay per node and phase. Outside findings stay explicitly
   unavailable until item 3 stores them.
2.5 **Baseline.** `tod-cli stats context [--phase]` prints each phase's
   opening by part, with grown guidance totalled. The figures of the first
   run on the live root go into the design's budget section, and
   `budget.max_tokens` is revisited against them (the design's one deferred
   decision). The live schema predates context stamps. For that first run,
   use a SQLite read-only snapshot and report archived opening totals by
   phase, platform and protocol. Part sizes and grown guidance are only
   available from a dispatched manifest.
2.6 **The scripts.** `usage.py`, `usage_all.py` and `burn.py` are left in
   place until item 14 removes them; `tod-cli stats` gains what they print
   that it lacks, checked by running both on the same fixture range. The
   transcript report requires explicit files or an explicit projects
   directory to avoid an implicit scan. Item 14 validates the native reports
   with fixtures and switches the shepherd skills to those commands.

**Tests.** Two conversations with the same prompts and different nodes share
a version; a one-word change to a fragment makes a new one; the measures
match hand-counted fixtures.

**Done when.** New conversations on a mock root carry a version whose parts
can be listed, and `tod-cli stats` reports the headline rate per version.

## 3. Kickback capture and mechanical attribution

**Goal.** Every kickback is a lesson, with as much of its fault as can be
decided without a model. (Design: section 1 and its table.)

3.1 **Lessons table rebuilt.** A migration that recreates
   `improvement_lessons` without the `CHECK` lists (the lists move to
   constants validated in `lessons::record`, as `STATUSES` is) and adds:
   `origin_phase`, `cause`, `platform`, `model`, `context_version`,
   `review_finding_id`, `outside_finding_id`, `cost_tokens`, `cost_turns`,
   `urgent`, `backfill`, `era`, `run_id`. New sources: `review`, `outside`,
   `efficiency`, `shepherd`, `audit`. New table `lesson_misses` (lesson,
   phase, round, reviewer, lens, cause) for `missed_by`. Its node ID scopes
   sync and journey records. The lesson also stores `attribution_reason`
   so an undecided origin can retain the reason required by step 3.3.
3.2 **Outside findings stored.** Table `outside_findings` (node, PR, thread
   or review id, author, bot or person, path, line, text, time, resolved),
   written by `tod_core::outside_findings` whenever it reads GitHub, keyed by
   GitHub's id. Submitted reviews use the REST review ID within their PR.
   Capture stores each PR read outcome as well, including the error if
   GitHub could not be read, and uses the successful reads for the per-PR
   measure. `learn`'s section reads the stored findings.
3.3 **Capture at the end of a review stay.** One function,
   `tod_core::kickbacks::capture_stay(node, stay)`, called when a node leaves
   `review` (and when a `pr_draft`/`pr_review` review loop ends). For each
   finding of the stay it writes one lesson by `event_key`
   (`finding:<id>`):
   - rejected and not upheld: no origin; `noise` against its reviewer;
   - rejected by the fixer, then upheld by the user or the next round: a
     miss by `fix`;
   - found in round 2 or later: `git blame` of the finding's lines at the
     round's head, through `Workdir`, against the stay's fix commits.
     Review findings store one line. Local fixes may never appear in
     `pr_pushes`, so schema v129 records each Git head by checkout path
     before review and before and after Fix and Quick Fix turns. Only
     observed, first-parent non-merge commits count as fix commits.
     The writer records rejections and user reopenings. A later reviewer
     upholds a rejection mechanically when the summary, path and line
     match. The phase timeline queues closed stays, and the PR babysitter
     queues completed loops. Only rounds observed at launch are captured.
     Lines a fix wrote: origin `fix`, cause `fixer_regression`. Lines
     that predate the fixes: a miss by every earlier
     round and by the lens that covered the file (`review_coverage`), origin
     left for 3.4's caller;
   - everything else: origin undecided.
   A finding with no path, or a branch that cannot be blamed, is recorded as
   undecided with the reason. A GitHub read records one outside lesson per
   finding and a miss by review in the same transaction, ready for `learn`.
3.4 **What is left for the model.** `lessons::needs_attribution(node, round)`
   lists lessons with no origin. The lead conversation identifies the round,
   including its risk reviewer. Noise and declined lessons are terminal.
   Item 4 consumes the query.
3.5 **Existing writers.** `record_dispute_lesson`, send-backs, quick-fix
   escalations and incidents fill `origin_phase`, `platform` and
   `context_version` where they know them. Send-backs use the target
   phase and the sending turn's stamped launch. Quick-fix escalations
   use the quick-fix role and its own launch. Tool incidents use the first
   sighting's phase when recorded and the linked request's launch when
   present. Resolution keeps that evidence.

**Tests.** A scripted stay with a fixer regression, a reviewer miss, a
rejected finding and an upheld one produces exactly the table's rows;
capturing the same stay twice writes nothing new.

**Done when.** A mock node that takes two review rounds leaves lessons with
the right origins and misses, visible in `tod-cli lessons list --source review`.

## 4. The attribution session

**Goal.** A cheap read-only session decides origin and cause where blame
could not. (Design: section 1, "attribution session".)

4.1 **The protocol.** `ProtocolKind::Attribution`, lifecycle config key
   `attribution` (lowest tier, low effort), stance `bounded-session`,
   `surface/attribution.md`. The opening holds at most
   `attribution.max_findings` findings of one round, the design, the plan,
   the obligations and the round's diff. It may not edit the node
   (`conversation::settled` refuses it, as for an evaluator). Schema v130
   assigns a batch in the same transaction as its conversation. The
   session runs in its own scratch directory. The opening uses the saved
   review commit and its merge base with the locally recorded default
   branch, showing missing evidence and marking truncated excerpts.
4.2 **Recording.** `tod-cli lessons attribute <LESSON> --origin <PHASE>
   --cause <CAUSE> [--missed-by <PHASE>:<CAUSE>]...`, refused outside an
   attribution session and for a value not in the lists. The session is done
   when `needs_attribution` is empty for its batch. The writer checks
   membership and refuses all other writes from the attribution session.
4.3 **The step.** `Autopilot::attribution_step`, run after the node has left
   `review`, never before its gate, so it cannot delay the node. A round with
   more than the maximum is split by file. A failure is an Activity note and
   leaves the lessons undecided for the next pass; it never stops the node.
   The daemon calls the step on a separate worker, without a lifecycle
   lease. Schema v131 time-bounds the claim and retains the last failure,
   including across a restart.
4.4 **Outside findings in `learn`.** The `learn` phase agent's opening lists
   the node's unattributed outside lessons and its usual actions include
   `lessons attribute`. Every outside finding gets a miss by our review
   mechanically (3.3); `learn` supplies the origin and causes. The
   command is scoped to that task's outside lessons while it is in
   `learn`. The existing retrospective gate is unchanged.
4.5 **Mock.** Directive `attribute <lesson>: <origin> <cause>`. With
   the normal starter, the mock gives each pending lesson a fixed fixture
   judgment through the same validated write.

**Done when.** On a mock root, a node's undecided lessons are all decided
after it leaves `review`, in one session per round, and the node's own run
never waited on it.

## 5. Session efficiency review

**Goal.** Every session is profiled; waste that repeats across sessions is
counted; a sample is read. (Design: section 5.)

5.1 **Profile.** `tod_core::efficiency::profile(&Session)`: turns, tokens,
   failed calls, calls retried after an error, repeated reads of one file,
   searches and reads before the first edit, help lookups, time to first
   write, turns after the last change. Stored in `session_profiles` (one row
   per conversation, synced) when a conversation's turn ends its session and
   again when the transcript is collected. Schema v132 stores one summary
   per conversation and keeps its observed provider segments through a
   rotation. Unsupported or missing transcripts and parse problems are
   recorded. The profiler counts explicit successful undo commands and
   leaves the effect of arbitrary shell commands unknown.
5.2 **Lookups.** `session_lookups` (conversation, kind, a normalized key):
   files read, search patterns, failed commands, help topics.
   `efficiency::common_lookups(window)` returns keys seen in sessions of at
   least `min_nodes` nodes, with their count and cost. Each becomes one
   lesson of source `efficiency`, kind `avoidable_research` (or `stumble` for
   a failing command), keyed by the lookup, its cases the sessions. Schema
   v133 keeps provider segments separate until grouping. It uses the log's
   opening directory for absolute paths and counts identifiable tool text
   as an estimate, without apportioning provider usage to individual calls.
   Cases sync with their lesson, including references to other tasks.
5.3 **Outliers and sample.** `efficiency::to_read(day)`: sessions beyond a
   fixed distance from their protocol's median on any profile measure, plus
   `efficiency.sample_percent` of the rest chosen by a hash of the
   conversation id (so a re-run picks the same ones). The cohort is the
   report's day and protocol. Require three observations for a median.
   The default reads upper outliers past twice the median before the
   ordinary sample, and reports unavailable profiles with their reasons.
5.4 **The reading session.** `ProtocolKind::Efficiency`, key `efficiency`,
   lowest tier. Given one session rendered turn by turn (tool results
   shortened to their size and first lines), it records each stretch of waste
   with `tod-cli lessons waste --conversation <ID> --kind <KIND> --turns
   <FROM>-<TO> --prevented-by <TEXT> --target <TEXT>`. The app computes the
   stretch's cost from the turns named. Schema v134 assigns a specific
   provider segment with numbered turns and their recorded usage. A turn
   without usage leaves the stretch's token cost unknown. The lifecycle
   flow lists Attribution and Efficiency as supporting sessions, and the
   settings editor names both.
5.5 **The daily pass.** `tod-agentd` `efficiency_pass`: 5.1 and 5.2 for
   sessions ended since the last pass, then 5.4 until
   `efficiency.daily_budget` is spent, recording what it left unread.
   Sessions of `Attribution` and `Efficiency` themselves are profiled but
   never read by 5.4. Schema v135 keeps a machine-local ledger for each
   closed UTC day. The worker records reservations before dispatch and
   settles them against priced usage where available. Unknown prices,
   interruptions, unavailable logs and budget skips have distinct reasons.

**Tests.** Fixture sessions with a retried command, a reverted edit and a
repeated read profile as expected; the same file read in sessions of three
nodes yields one lesson with three cases; the budget stops the pass.

**Done when.** After a day of mock runs, `tod-cli lessons list --source
efficiency` shows profile-derived and read-derived lessons with costs.

## 6. Patterns

**Goal.** Lessons accumulate in persistent patterns, and the process review
works from those. (Design: section 2.)

6.1 **Tables.** `improvement_patterns` (target, cause, title, platforms,
   status `open`/`addressed`/`resolved`/`declined`, first and last case) and
   `improvement_lessons.pattern_id`. Cost and node count are computed over
   `pattern_window_days`, never stored. Schema v136 scopes a shared
   pattern to the slices with a linked lesson. The lesson link records
   membership in its journey, and pattern changes journal to each member
   task.
6.2 **Matching.** `tod_store::patterns::assign(lesson)`: a normalized target
   (a path, a fragment name, a check, a lookup key) and the cause give the
   pattern; same target and cause is the same pattern, with no model. A
   lesson whose target is free text goes to an `unsorted` list. The daemon
   matches on the main store so replicated cases use the same pattern.
   Known file locations use the path without the finding's line.
6.3 **Sorting the unsorted.** The process-review run's first action is to
   file each unsorted lesson under an existing pattern or a new one
   (`tod-cli improve pattern assign|new|merge`). This is the only place a
   model groups, and its result persists. Schema v137 retains merged keys
   as aliases. A review can file its own unsorted cases and merge its own
   open patterns. The operator can also correct sorting.
6.4 **Eligibility and rank.** `patterns::eligible(now)`: at least
   `min_nodes` nodes in the window or cost past a threshold; ordered by cost.
   Urgent lessons bypass it (item 14). The cost threshold defaults to
   10,000 tokens and is configurable. Rank uses tokens, then known turns,
   then cases. A shared lookup contributes its separate task cases and their
   observation times, without counting its summary cost a second time.
6.5 **The process review takes patterns.** `process_review::due` and
   `start_run` take the costliest eligible patterns, up to a number the run
   can do; `render_groups` becomes `render_patterns` with each pattern's full
   case history. A lesson keeps its pattern after a run; `STATUS_GROUPED` is
   retired for new runs (schema v138 reopens old grouped rows and preserves
   their run links). `min_lessons` gives way to `min_nodes`. The run stores
   the IDs it offered, including up to 20 unsorted cases, so selection and
   write scope survive a restart. Process-review parents use local Files:
   sandbox slices exclude the cross-task cases the review must update.
6.6 **Commands.** `tod-cli improve patterns [--status] [--target]` and
   `improve pattern show <ID>`. New noun `improve`, with `cli/improve.md`.

**Tests.** Two lessons a month apart on one target are one pattern; a pattern
passed over is offered again next run; a lesson outside the window counts as
history, not rank.

**Done when.** A process-review run on a mock root opens with ranked patterns
and their cases, and the lessons are still attached afterwards.

## 7. Ledger and budget

**Goal.** Every change is recorded with its evidence and size, later changes
see earlier ones, and growth is capped by a check. (Design: sections 3, 4.)

7.1 **The ledger.** `improvement_changes`: target, pattern, the lessons that
   were its evidence, mechanism (`check`, `context`, `trigger`, `rule`,
   `consolidation`, `code`), why no stronger mechanism fits, expected measure
   and direction, tokens and rules added or removed, commit, context version
   after, verdict (empty until item 12), run node. Schema v139 stores
   signed token and rule deltas. They stay empty until measured. The run
   owns each row and journals the change. Slices copy a referenced pattern
   once even when several ledger rows cite it.
7.2 **Recording.** `tod-cli improve change record --pattern <ID> --target
   <PATH> --mechanism <M> --stronger-ruled-out <TEXT> --expects <TEXT>
   [--contradicts <CHANGE> --reconciled <TEXT>]`, in a process-review session
   only. The command resolves the run’s HEAD by default (override with
   `--ref`) and checks the commit changed that target. It cites the offered
   pattern’s cases unless `--lesson` narrows the evidence. New ranked reviews
   require a ledger row covering every case passed to `lessons apply --ref`.
   In-flight legacy reviews retain their previous write path.
7.3 **The ledger in the opening.** `process_review::render_context` adds, per
   target the run's patterns name, that target's ledger: each past change,
   its evidence and its verdict. `surface/process-review.md` states the
   mechanism order and the no-flip rule.
7.4 **Measuring a change.** `tod_core::budget::measure(run_node)`: for each
   target the branch changed, tokens and distinct rules before and after
   (2.3's counter; a rule is a list item or sentence in imperative form,
   counted by one stated heuristic), and per phase the grown guidance of an
   opening built from the branch. The check reads committed Git objects at
   HEAD and its merge base. It uses the review node’s inherited phase skill
   groups and selected guidance. For each phase it takes the largest measured
   opening, including risk review. Code targets still need a ledger row
   and have no prompt size. The rule heuristic counts distinct Markdown
   list items and imperative sentences outside fenced examples.
7.5 **The check.** A gate criterion on process-review nodes,
   `process-review.budget`: fails when a target grew more than
   `budget.step_percent`, when a phase's grown guidance passes
   `budget.max_tokens`, when rules pass `budget.max_rules`, when a changed
   target has no ledger row, or when a row marked `--contradicts` lacks its
   reconciliation. The session's opening states its allowance per target;
   warned at 100 rules. The sampled defaults are 12,000 design, 8,000
   implementation, 16,000 for both review lanes, and 12,000 fix. Guidance
   already above a cap may hold steady or shrink. The native gate runs
   before PR work, checks each target’s ledger against branch commits, and
   saves signed sizes from the cited commits.
7.6 **The evaluator.** The process-review node's evaluator role doc gains
   one checklist line: each change's evidence is cited and no earlier change
   is reversed without reconciliation. The shared evaluator role is extended
   only for a ranked process-review node, and receives that run’s current and
   earlier entries for the changed files.
7.7 **Settings.** `ProcessReviewSettings` gains the design's `budget`,
   `min_nodes`, `pattern_window_days`, `watch_nodes`, `attribution`,
   `efficiency` and `overlay` keys with their defaults. Pattern and budget
   settings landed with their checks. An existing top-level attribution setting
   remains effective unless the nested setting overrides it.

**Tests.** A branch that grows a fragment 6 percent fails the gate and one
that grows it 4 percent passes; at the maximum only a net-zero change passes;
a change with no row fails.

**Done when.** A mock process-review run cannot reach `pr` with an over-budget
or unrecorded change, and its opening shows earlier changes to the same file.

## 8. Mining

**Goal.** `tod-cli improve mine` runs the same analysis over a past range,
any number of times, only when started. (Design: "Mining".)

8.1 **Runs.** `improvement_runs` (kind `mine` or `live`, range, scope,
   passes, budget, miner version, spent, counts per pass, state). The run is
   a job under `tod-agentd`, resumable from its last finished unit (a node
   within a pass), stoppable, with progress readable by the app.
   `MINER_VERSION` is a constant raised whenever a pass's logic changes.
   Schema v140 keeps the operator's queue and its input paths on the primary
   store. A task checkpoint journals to its task. The daemon dispatch is
   enabled by the CLI step once the passes are present.
8.2 **Eras.** `tod_core::era::for_time(t)`: the tod commit on `main` at that
   time, from the build's own checkout when present, else from a table
   shipped with the build. Backfilled lessons carry `backfill = 1` and the
   era in place of a context version. Use first-parent main commits and
   commit timestamps. Builds embed their main history with a checked-in
   fallback for builds made without a Git checkout.
8.3 **Mechanical pass.** For each node in scope: stays from `node_timeline`
   (else gaps between sessions, marked as inferred), `kickbacks::capture_stay`
   per stay, the existing writers for send-backs, quick fixes and incidents,
   `efficiency::profile` and lookups for every locatable transcript, usage
   from the transcript where `conversation_usage` has none. No model. Each
   stand-in of the design's table is tested on scratch evidence. Review
   sessions grouped by gaps are marked inferred. Historical findings retain
   missing-blame reasons when head snapshots or a host checkout are absent.
   The pass uses timestamped transcript usage and leaves an existing usage
   record intact.
8.4 **Import pass.** Readers for `improve-review`'s `data/greptile.db`
   (findings as `outside_findings` and lessons, verdicts kept), the shepherd
   ledger's open gaps, `reviews.md`. Each takes a path argument; none is
   found by guessing. The two prose logs are not parsed: the report lists
   them as unread. Greptile stores replay results and analyses separately
   in `state.json`, so that file has its own option. Schema v141 stores
   those artifacts alongside linked archive findings. Dated review notes
   use an explicitly named owner task when the old log names no task.
8.5 **Model passes.** Attribution (item 4's session, costliest nodes first)
   and efficiency reading (item 5's), each until the run's `--budget` is
   spent; what was left is in the report. Schema v142 records a durable
   reservation before dispatch and the actual provider charge when
   available. The current ACP adapters do not expose a provider-enforced
   dollar limit, so the daemon cancels at metered exhaustion and reports
   any overrun. The historical trial uses the mock transport for its model
   passes to stay within the hard one-dollar limit.
8.6 **Patterns and the changed-since check.** `patterns::assign` over
   everything the run wrote, then for each pattern `git log` on its target
   since its latest case: changed with no later case records the pattern
   `resolved` and a ledger row for that commit; changed with later cases
   records the row as `no_effect`. Search starts at the first case so
   changes followed by later cases can be detected, and compares each
   candidate against the last case. A historical ledger row is owned by
   the task with the mined case. Noise does not enter the unsorted queue.
8.7 **The command and report.** The design's flags, with `--dry-run`
   printing what each pass would read and its estimated cost. The report:
   per pass, derived / known / new; then new and changed patterns by cost.
   `--then review` starts a review and records its handoff in one write
   transaction (schema v143). The preview uses a read-only store and can show
   previously recorded evidence from an identical run. The daemon can run
   only mining on a copied root during the trial, bypassing live passes and
   startup work.
8.8 **The skill.** `assets/skills/improve-mine.md`: run the command, read the
   report, discuss. No logic of its own.
8.9 **Trial.** On a copy of the live root (never the live root), one node
   over three days, all passes, a one-dollar budget. This is the only mining
   this plan does. The December 6–9 UTC trial used a read-only SQLite
   backup and copied transcript inputs for
   `flag-cleanup-kb-tasks-and-workflows-re-2`. All five passes completed.
   The mechanical pass derived six observations, five new and one known.
   The mock transcript reader added one lesson and recorded $0.000365
   in simulated usage. The other scoped transcripts were missing from
   the copy, and the new lesson remained unsorted. A second, read-only
   preview reported the six recorded mechanical observations and the
   transcript result as known. The copy had one mining job and one
   checkpoint task.

**Tests.** A fixture root mined twice writes nothing the second time; a
stopped run resumes without repeating a unit; `--dry-run` writes nothing.

**Done when.** 8.9's run produces a report. Repeating the preview reports
the recorded evidence as known without a second mining job. The fixture
tests exercise actual repeat mining.

## 9. The audit comparison

**Goal.** Mining a covered range says how well the live process did.
(Design: "Mining a range again, as an audit".)

9.1 **Comparison.** For each kickback a run derives whose `event_key` is
   already recorded, compare origin, cause and pattern (never wording) and
   class it `known`, `unstable`, or, when absent, `capture_gap` if its date
   is after live capture began for that source and `new` otherwise. Live
   capture's start per source is the first successful live writer after
   this schema is deployed. Earlier installations have no saved activation
   dates. Mechanical and imported candidates save their structured evidence
   before inserting the missing lesson. When the source cannot rederive a
   field, the comparison leaves it unknown.
9.2 **Pattern-level findings.** `recurrence` (a case after a `confirmed`
   change: the pattern reopens and the verdict drops to `no_effect`),
   `pattern_gap`, `passed_over`. A pattern gap needs unmatched live cases
   that satisfy the configured eligibility threshold on the run's date.
   A passed-over pattern needs a finished review with a saved ranked
   selection and no ledger change for that pattern. Older reviews do not
   record enough information to infer patterns excluded from selection.
9.3 **Lessons against the process.** Each audit finding is a lesson of
   source `audit` whose target is the improvement process (the attribution
   or efficiency surface doc, `patterns::assign`, a threshold). Instability
   is one lesson per run carrying the rate, not one per item. The last
   checkpoint writes these lessons atomically with completion. Comparable
   observations have an existing lesson and at least one rederived field.
9.4 **Miner version.** The report splits what is new under the same miner
   from what is new under a newer one. The mechanical pass differing under
   the same miner is reported as a bug in the miner. Compare completed
   jobs with the same tasks, dates, platform, passes, and import options.
   The mechanical checkpoint hashes stable events, transcript profiles,
   and provider counts before deduplication. Older jobs have no signature.
9.5 **The count.** `improvement_runs.audit_count`, printed first. Known
   observations and new evidence from before live capture are outside the
   count. The report shows structured findings and the instability rate.
   The mining model passes reuse recorded assignments and fill missing
   results. They do not rerun settled model assignments to measure variance.

**Tests.** A fixture where one live lesson was deleted reports one
`capture_gap`; one with a flipped cause reports `unstable`; an unchanged one
reports zero.

## 10. The overlay

**Goal.** tod's own copy of the project's agent docs, in every worktree, on
every kind of place, for both platforms. (Design: "The project overlay".)

10.1 **The repository.** `tod_store::overlay`: create and open
   `<data root>/agent-docs/<owner>-<repo>/`, read and write `overlay.toml`
   (per repository: reconciled commit, removed paths, agent-doc globs),
   commit with tod's identity. Its head is the overlay commit. The manifest
   identifies the GitHub project so colliding owner–repository directory
   names cannot silently share an overlay. Default paths also recognize the
   Codex skill and agent directories.
10.2 **Seeding.** `tod-cli improve overlay seed --project <LOCATION>
   [--from <DIR>]`: copy the agent-doc paths of the default branch (and each
   submodule's) into the overlay, record the commits. `--from` takes
   `improve-review`'s `candidate/` mirror for the paths it holds. The split
   by lens is not code: it is the first process-review change, with a ledger
   row of mechanism `consolidation` and no change in content. Seeding reads
   locally available default branch objects from an initialized checkout.
   The candidate archive puts its project tree under a repository-named
   directory, so either that directory or its parent can be passed.
10.3 **One source, two files.** `overlay::render(platform)`: the shared
   source plus the text marked for one platform gives `CLAUDE.md` or
   `AGENTS.md`, and the skills directory each agent reads. Every skill is
   written with the opt-out from listing. Each repository can adopt the
   shared `AGENT-DOCS.md` and mark platform sections with
   `<!-- tod:claude -->` or `<!-- tod:codex -->` through
   `<!-- tod:end -->`. Until consolidation, rendering keeps seeded platform
   instructions as written. Claude skills carry `disable-model-invocation`
   and Codex skills carry `policy.allow_implicit_invocation: false` in
   `agents/openai.yaml`. A project may make the two names one file
   (`CLAUDE.md` a link to `AGENTS.md`, `.claude/skills` to `.agents/skills`),
   so the bundle also carries, for each such pair, one version both read
   (`Rendered::unified`: the shared source with every platform's sections, a
   skill with both front matters merged). The script resolves each path
   through the project's links when it prepares the paths, on every apply,
   so a checkout that changes the layout is followed. Where two paths are
   one file it writes that version, and refuses when there is none. Seeding
   and following skip links and keep the documents they name.
   [Claude Code skills](https://code.claude.com/docs/en/skills)
   [Codex skills](https://learn.chatgpt.com/docs/build-skills#optional-metadata)
10.4 **Apply.** `overlay::apply(&Workdir)`: copy, delete removed paths,
   `git update-index --skip-worktree` for tracked paths, `info/exclude` for
   new ones, in the superproject and each submodule; write the applied
   commit to a file in the git directory. One tar stream per place, so a
   sandbox pays one payload transfer. Linked worktrees share Git's default
   `info/exclude`, so the applied worktree configures a private exclude file.
   Applying refuses staged or modified guidance, and untracked files that
   already occupy a rendered path.
10.5 **The script and hooks.** `assets/overlay/tod-overlay` (POSIX shell:
   `lift`, `apply`, `merge <ref>`) installed in each worktree's git
   directory with `post-merge` and `post-checkout` hooks that re-apply a
   lifted worktree. `apply` in the script reads a copy of the rendered
   overlay kept beside it, so it works with no connection to tod. Hooks
   chain existing hooks and defer reapplication while Git has an
   unresolved merge.
10.6 **`overlay::ensure`.** Compares the applied commit with the head and
   replaces the cached render when the head changes. Called from
   provisioning a worktree, the node's Sync now action in `cloud_jobs`, environment
   reset, and the driver before an opening is built (never during a turn).
   Cloud reset uses the supervisor's setup path. The version stamp reads
   the applied commit from the actual worktree, including on a supervisor
   without a local copy of the overlay repository.
10.7 **tod's own merges.** Every place tod merges or rebases a node's branch
   (`update_branches`, the PR agent's base merge, `ensure_worktree`'s
   upstream link) goes through one helper that lifts, merges and applies.
   `workspace/codebase` tells agents to use `tod-overlay merge` from the
   checkout's Git directory. The shared `Workdir` Git entry point covers
   direct merges, rebases, and pulls, including commands in submodules.
10.8 **Checks ignore it.** `checks::fingerprint` leaves out overlay paths.
10.9 **Skills by name.** `tod-cli skills show <NAME>` looks in tod's skills,
   then the overlay for the node's project. `cli/intro` gains the one line.
   `skills_context` and guidance selection read project skills from the
   overlay, not the worktree, when the node uses it.
10.10 **The node setting.** Files capability setting `agent_docs: overlay |
   project` (inherited like the location). `project` skips `ensure`, lifts a
   worktree that had it applied, and stamps no overlay commit. Changing it
   on a made worktree shows the impact dialog. The next fresh session
   lifts or reapplies the cached overlay in place, so this setting can
   change without replacing the worktree or pushing its branch.
10.11 **The tod golden.** The golden's payload carries the rendered overlay
   and the script; its stamp includes the overlay commit, so
   `tod-sandbox golden refresh` and the app's own refresh rebuild when it
   changes. The workspace golden's code path is not touched; a test asserts
   the overlay is absent from its payload. The managed golden carries the
   deterministic render under tod's bundle directory. A fork applies that
   local copy after choosing its task branch, and uploads a new render only
   if the local overlay head has moved.

**Tests.** Apply on a fixture repository with a submodule leaves `git status`
clean and `git add -A` empty; `merge` of a base that changed `CLAUDE.md`
succeeds and ends applied; a killed merge is mended by the hook; a
dev-container run under `TOD_TEST_DEV_CONTAINER` and a sandbox run under
`TOD_TEST_SANDBOX`.

**Done when.** A mock node on a seeded project runs with the overlay's
`CLAUDE.md`, commits work without it, and its conversations are stamped with
the overlay commit.

## 11. Following the project

**Goal.** Project changes to agent docs reach the overlay, reviewed.
(Design: "Following the project".)

11.1 **The pass.** `tod-agentd` `overlay_follow_pass`, every
   `overlay.follow_every_hours`: fetch, diff the agent-doc paths from the
   reconciled commit to the default branch, per repository. Paths the
   overlay never changed are taken with no session. The follow pass uses
   the checkout recorded by seeding, keeps the reconciled commit until all
   conflicts in a repository are settled, and reports missing checkouts
   and new submodules with their paths.
11.2 **The merge.** For paths both changed, a process-review run node with
   one pattern-like item, "the project changed X", given the three versions.
   The ordinary process-review session records the decisions and pauses
   in review. The operator approves the local Git merge with
   `improve overlay accept <NODE>`, since the overlay repository has no pull
   requests. The merge advances the reconciled commit, records a ledger
   row for each choice, and moves the task to merged.
11.3 **Nodes set to the project's own docs** need nothing: their change
   arrives here when it merges. A fixture commits project docs on a task
   branch, verifies the pass ignores that branch, then verifies the default
   branch merge is taken. The Files mode column is checked idempotently
   when opening stores because another development branch also used v146.

**Done when.** A commit to a fixture project's `CLAUDE.md` appears in the
overlay after one pass, and a conflicting one opens a run node.

## 12. The watch

**Goal.** Each change gets a verdict. (Design: section 6, "Watch".)

12.1 **When.** `tod-agentd` `watch_pass`: for each ledger row with no
   verdict, count distinct nodes per platform with an agent response to a
   stamped opening in the phase at or after the recorded merge. Resolve the
   phase from an explicit phase target or consistent evidence attribution.
   Historical ledger entries and ambiguous phases stay out of the watch.
12.2 **The verdict.** `tod_core::watch::verdict(row)`: the pattern's cases
   per node and the row's expected measure, before against after, per
   platform. `confirmed`, `no_effect` or `regressed`, by fixed thresholds in
   settings, with the numbers stored on the row. Nodes with the overlay off
   are left out of overlay rows by checking Git ancestry. The pattern rate
   is the default numeric measure. A change can declare
   `--measure opening_tokens_down`; free-form expectations remain visible.
12.3 **What follows.** `regressed`: a lesson proposing the revert, urgent,
   with the row. `no_effect`: the row's size is marked reclaimable and listed
   in the next run's opening as the first place to consolidate, ordered by
   measured growth. `confirmed`:
   the pattern is `resolved`; a later case reopens it.
12.4 **Shared patterns.** One verdict per platform; the row is `confirmed`
   only where it was verified. Schema v148 saves the platform cohorts in
   the existing synced and journaled ledger row. All required platforms must
   agree to confirm, and a measured regression can raise an urgent lesson
   immediately. Live recurrence uses stamps to tie a later case to the change;
   for overlays it requires a revision observed in the verified cohort.

**Tests.** Fixture measures for each verdict; a row is not decided early; a
platform with too few nodes stays undecided.

## 13. Replay

**Goal.** A reviewer change is tested before it merges; any other change can
be tried on a finished node. (Design: section 6, "Replay".)

13.1 **Cases.** `improvement_cases`: repository, base and head commits per
   repository, the finding made later and where, the platform, and for clean
   cases none. Written from lessons whose miss is a reviewer (item 3) and
   imported from `improve-review`'s judged PRs (item 8.4). Schema v149
   stores node-owned cases. Live cases need the missed review's recorded
   revisions and branch bases. Incomplete evidence remains a lesson without
   a replay case.
13.2 **The checkout.** `tod_core::replay::prepare(case)`: port of
   `improve-review`'s `replay-prep`: a fresh clone in a container with no
   credentials, each repository's refs cut at the replayed point, the
   expected findings kept outside it. A test asserts the later fix commit is
   unreachable from every ref. The checkout imports a pack of only the
   recorded head and ancestors rather than borrowing the source object store.
   It uses a locally cached image with network disabled, and cannot resolve
   the later commit even by its raw object ID.
13.3 **Reviewer replay.** `replay::review(case, context)`: run the review
   protocol's two reviewers read-only against the case with the candidate
   context; judge each expected finding caught or missed by path and line
   proximity, then by one lowest-tier judging session for the rest; count
   findings on clean cases as noise. The two existing reviewer assignments
   receive a bounded patch from the isolated checkout through tool-free
   inference. Only the separate judge receives the expected findings.
   [Claude Messages](https://platform.claude.com/docs/en/api/messages/create)
   and [OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create)
   are supported.
13.4 **As a check.** Process-review nodes that change a review surface get
   the criterion `process-review.replay`: the cases of the patterns the
   change addresses plus a fixed number of clean ones; fails on a catch rate
   no better than before or on added noise. A lost catch on any individual
   case also blocks the gate. Schema v150 stores results and the replay
   fingerprint on the ledger row so unchanged gate retries reuse it.
   `process_review.replay_sources` maps repository names to local checkouts
   when the original Files checkout is gone; replay never fetches history.
13.5 **Lifecycle replay.** `tod-cli improve replay --change <ID> --node
   <NODE>...`: a scratch data root, the node's ticket text and obligations
   copied in, the checkout of 13.2 at the node's base, the phases under test
   run by the local autopilot with pushes, pull requests and Linear refused
   at the transport (an environment flag the GitHub and Linear clients
   check, tested). Compared with the original run's kickbacks. Also
   `--guidance half|without:<ITEM>` for the budget's tuning runs. User-run
   only. The CLI uses a fresh child data root and enables the replay
   transport guard before the child starts. Model actions are limited to
   lifecycle records and patches applied inside the network-disabled
   checkout; providers have no shell. Replay stops at the publishing phase.

**Done when.** A change to a review lens on a mock root is blocked by a
replay that shows a lost catch, and a lifecycle replay of one fixture node
ends with a comparison and no network write.

## 14. Reviewing the shepherds

**Goal.** Shepherd runs are reviewed by this process, and the old loops are
removed. (Design: "Reviewing the shepherds".)

14.1 **Shepherd sessions as sessions.** The manager's and each shepherd's
   transcript is registered with the daemon (`tod-cli improve session
   register --kind shepherd --path <FILE>`, called by the shepherd scripts
   at start), so items 1 and 5 profile, count and sample them. Their lessons
   have source `shepherd` and target the skill or agent file. Schema v151
   keeps live registrations local to the daemon and reuses the existing
   session profile rows for observations. The manager and worker startup
   helper uses Claude's current session ID and the ledger owner in the
   worker's first prompt. [Claude session environment](https://code.claude.com/docs/en/env-vars)
14.2 **Egregious checks.** `tod_core::egregious`: rules over a `Session` and
   the store, each mechanical: a write to the live root outside the ledger,
   a lifecycle move past a gate or into `pr_review`, a push or PR edit, a
   node touched that the ledger did not assign, a "verified" or "deployed"
   claim with no command after the change it names, cost or idle time past a
   multiple of the run's median, one failing command repeated. Run by the
   daemon on registered sessions as they grow, and on every lifecycle session
   at its end. Schema v152 stores local run measurements. Scope checks
   use the shepherd ledger's current and last recorded owner, and outliers
   require three other measured workers from the same manager run.
14.3 **Urgent lessons.** An urgent lesson files one pending request on the
   improvement node (protocol `urgent_lesson`, with the evidence; options to
   start a run on it now or dismiss). For a rule broken in a live shepherd
   run it also writes a pause for that shepherd to the shepherd ledger, which
   the manager's loop already reads. Schema v153 records one synced request
   and journals it with the improvement node. The existing ledger signal is
   idempotent per lesson, and starting a review settles the request in the
   same writer transaction.
14.4 **Gaps as lessons.** The shepherd skills record findings with
   `tod-cli lessons add --target` and a stable event key. The assignment
   ledger keeps the active gap ID and fix status used by `manager-wait`,
   `blocked_on_gap`, and the deploy wake. Existing assignments keep their IDs.
14.5 **Removal.** The manual `review-shepherd-runs` skill, its notes and
   transcript scripts, and `burn.py` are retired. The shepherd skills use
   native usage and burn reports and record guidance findings as lessons.
   The acceptance check is that the replacements work on controlled
   fixtures. Findings may change as the review improves. No historical
   shepherd run was reprocessed. The operational gap commands remain because
   the assignment ledger owns fix dispatch and deploy wakes.
14.6 **Batching.** Patterns whose target is a shepherd skill are taken
   together in one tod review, since deploying one retires running
   shepherds. Once ranking selects any shepherd pattern, all other eligible
   shepherd patterns join the same run even across the normal pattern limit.

**Done when.** A shepherd fixture with a planted rule break raises a request
within a minute and pauses that shepherd. Native usage and burn reports
provide the operator's role totals and thresholds. Reported findings appear
as lessons, and deploying a gap fix makes its blocked nodes due again.

## 15. Proposing changes back

**Goal.** Confirmed overlay changes are offered to the project, seldom.
(Design: "Proposing changes back".)

15.1 **The pass.** Every `overlay.upstream_review_days`: ledger rows on the
   overlay with verdict `confirmed`, not yet proposed, above an effect
   threshold. Schema v154 records proposals per project. Use the watch's
   measured reduction and a configurable 30% threshold; proposals are
   spaced independently for each project.
15.2 **The suggestion.** One suggestion (`tod_core::suggestions::file`) with
   the mapped diff against the project's layout and the measures. Accepting
   it creates a node set to the project's own agent docs that carries the
   change through the ordinary lifecycle to a pull request. Nothing is opened
   before that. Reuse the task panel's suggestion and approval path.
   The proposal includes a patch against the project default branch, and
   accepting creates a local Files task with Project agent docs. No tracker
   issue or PR is created by the acceptance transaction.
15.3 **`improve-review` retired.** Its repository is left alone; the README
   there says what replaced each command. Done only after items 8.4, 10.2
   and 13 have taken what it held.

## 16. The view and the `improve` skill

**Goal.** Everything above is visible and startable from the app.
(Design: "How the user reaches it"; update `doc/ui/self-improvement.md`.)

16.1 **Commands.** `tod-cli improve status|patterns|ledger|stats|review`
   complete, each printing a report that stands alone. The CLI and app share
   report projections; manual reviews use the same evidence and node
   creation as the scheduled pass without waiting for its interval.
16.2 **The dialog.** `views::self_improvement` gains tabs over
   `tod_core::self_improvement`: Patterns (rank, cases, status), Changes (the
   ledger with verdicts), Budget (each phase against its maximum, by part),
   Measures (by version and platform), Runs (mining runs with progress,
   **Mine a date range**, stop and resume). Every action records a
   `UserAction` with its `Presented` snapshot; dynamic text is selectable;
   lists use the item-list component. The Runs tab refreshes active passes
   and starts date ranges with a zero model budget; the CLI supports a
   caller-supplied paid budget. The dialog builds its date inputs with the
   window context, which the GPUI fixture passes through when opening it.
16.3 **The skill.** `assets/skills/improve.md`: which command answers which
   question. No logic.
16.4 **Docs.** `doc/architecture.md`, `.claude/CLAUDE.md` and
   `doc/lifecycle/self-improvement.md` brought in step; the design doc's
   "Design, not built" line replaced by what shipped.

---

## Risks to settle early

| Risk | Where it is met | What settles it |
|---|---|---|
| Codex's rollout format is undocumented and may change | 1.3 | Fixtures from real sessions; `FormatProblem` reporting; a test that fails on an unknown record kind |
| Rebuilding `improvement_lessons` on a synced table | 3.1 | A migration test from a copy of the live schema with the 126 live rows; sync of old and new rows between two test roots |
| `skip-worktree` with submodules, Treehouse leases and dev containers | 10.4 | The fixture test with a submodule first; the container and sandbox tests before 10.6 is wired in |
| The overlay hides a file an agent then cannot commit when it should | 10.10 | The node setting, and the Files section showing "Agent docs: overlay (commit)" |
| Blame attributes badly after a rebase or a squash | 3.3 | Fix commits identified by tod's own records, not by message; an unblamable finding is undecided, never guessed |
| The attribution session costs more than it saves | 4 | Its tokens are a measure of their own in 2.4; the audit's instability rate decides whether to raise or lower its tier |
| Token counts differ between counter and provider | 2.3 | The budget compares the counter with itself; the provider's count is shown beside it once per version |

## First steps

Items 1 and 2 have no dependency on each other and change nothing agents
see. Start with 1.1 to 1.5 and 2.1 to 2.5; the live root's first
`tod-cli stats context` output is the input to the one decision the design
deferred (the budget's maximums).
