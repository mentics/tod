# PR readiness and the PR babysitter

Status: implemented, with the differences listed under "As built". Extends
the `pr` state in [phase-agents.md](phase-agents.md).

**Three states.** `pr` opens the draft; the babysitter runs in the other two:

- In `pr` the PR agent opens the draft pull request (or, when the node was
  moved back and one exists, reviews it and brings its description up to
  date) and certifies the `pr` phase (`tod-cli phase certify`). The gate,
  `pr → pr_draft`, asks that a PR is linked and open
  (`pr-pr_draft.pr-open`) and that the phase is certified in this stay
  (`pr-pr_draft.phase-certified`). A certificate counts only for the stay it
  was given in, so a move back always sends the agent round again.
- In `pr_draft` it gets the draft ready *before* a person looks: the PR
  agent takes at least one turn in every stay in `pr_draft` (so the skills
  configured for `pr_draft` apply, even when GitHub shows no work), then the
  same loop as `pr_review` clears checks, branch drift, threads, and bot scores. A
  wait for the human review ends the run's work there (it is the goal), and
  the gate asks that a person has been put on it. "Run with a new session"
  forces a fresh turn.
- In `pr_review` it answers the human reviewer's feedback.

The two states, as they were split:

- `pr`: the agent opens the pull request as a **draft** (`tod-cli pr open`;
  the project's own skill for it goes under the `pr` phase in Lifecycle
  config) and certifies it.
- `pr_draft`: the draft is worked on its automated feedback (the skill for
  that goes under the `pr_draft` phase). Its gate, `pr_draft → pr_review`
  (the one `pr` had before `pr_draft`), is app-checked: the PR is open and out
  of draft (`pr-pr_review.ready-for-review`) and a person is on it as
  reviewer, requested or already reviewed (`pr-pr_review.reviewer-assigned`).
  A person does both; the run waits at the gate until they have. These two
  are hardcoded. What "ready for human review" means will want to be
  scriptable per project; that is for later.
- `pr_review`: the babysitter. Its skills go under the `pr_review` phase,
  so responding to reviewers can use a skill of its own. Its gate,
  `pr_review → approved`, is the one `pr` had (the criteria below, which keep
  their `pr-approved.*` slugs so existing waivers still apply).
- Skill groups (`;` in a phase's skills, see `.claude/CLAUDE.md`, "Lifecycle
  config") work as in every phase: on entry the PR agent's session and then each
  later group run in order, once per stay, and the run then looks at the pull
  request. `pr_draft` always takes its entry turn; `pr_review` only when it has
  skills. Work on the pull request (a code review's threads, CI) sends the
  run round again from the agent's session and through every group; with no
  work the run waits for the person (woken by the webhook, else by polling) and
  nothing runs again on a restart in the same stay.
- A configured bot's findings it could not post inline (Greptile's
  "Comments Outside Diff" comment, whose lines are outside the diff) are work
  whatever its score: the comment's text goes to the agent as feedback, like a
  person's review comment, once per edit of it. Other comments by a bot are
  not feedback. Bots are set in Settings → Lifecycle, "Review bots to wait for".
- `approved` is unchanged: it waits for the merge.

**Merged pull requests.** A pull request merged on GitHub is a fact about the
node, whoever merged it. When every linked pull request is merged
(`tod_core::merged_prs::look`), `pr`, `pr_draft`, `pr_review` and `approved`
move on to `merged` with no agent, and need no Files:

- The run looks before anything else it would do in `pr`, `pr_draft` or
  `pr_review`. No entry turn, certificate, review, lost-work rebuild or
  configured check comes first, and a check that fails on a merged pull
  request is nobody's work. Each gate is still checked and recorded.
- One open pull request among several is not merged, and neither is a pushed
  branch that has no pull request: the node is worked on as before.
- In `pr` the merges must be from this stay. A node sent back after its pull
  request merged brings new work, so its agent looks again.
- An open request on the node still holds it, and GitHub failing to answer is
  reported, never read as "not merged".
- A run that is not awake is covered by the daemon, which looks at every
  local run stopped in these states on a growing gap
  (`run_state::stopped_pr_nodes`, `lifecycle::settle_merged_prs`). It then
  continues the run, unless the user paused or stopped it.

Below, "the `pr` state" means `pr_review` unless it is about opening the PR.

## Problem

A node in `pr` has a linked pull request. Today its only gate check is
`pr-approved-mergeable`: GitHub's `mergeable_state == "clean"`. That says
nothing about review comments, and nothing acts on them. The user reads the
feedback, asks an agent to fix it, replies, resolves threads, and asks the
review bot to look again. This is slow and takes hours of wall-clock time,
because reviewers and bots answer late.

The goal: once a PR is open, tod babysits it without the user. It reads
feedback, fixes what needs fixing, replies, resolves threads, keeps the branch
current with its base, and waits for bot reviews and CI, until the PR is **fully
mergeable except for the human review**. That review is the one thing it
cannot do; it waits for it (see the loop). It stops for the user only at a
blocker it cannot solve.

## The rule, applied

Gates are app checks; no agent evaluates one (see phase-agents.md). So:

- **Readiness is a list of criteria the app derives** from GitHub; the
  user can move a node past a failing one with the lifecycle dropdown.
- **The babysitter runs the PR agent.** The agent changes the world (code,
  replies, thread resolution, and review requests where the project's own
  skill says to make them) so the criteria become true. Neither decides
  readiness.

## Criteria

Derived in `tod_core::gate::derived` and read from GitHub through the same
client `pr_mergeable_outcome` uses. All apply to **every linked PR**.

| Slug | Passes when |
|---|---|
| `pr-approved-mergeable` (existing) | GitHub `mergeable_state` is `clean`, or the PR is merged. |
| `pr-up-to-date` | The PR's head contains the base branch's tip (GitHub `mergeable_state` is not `behind`), with no conflict (`mergeable_state` `dirty`, or GitHub's `mergeable` false, which a draft's `draft` state would otherwise hide). |
| `pr-threads-resolved` | Every review thread, human or bot, is resolved or outdated. |
| `pr-review-current` | For each configured review bot, a review exists **for the current head commit** (so a push makes the old review stale). See Bots. |
| `pr-review-score` | For each configured bot with a `min_score`, its latest review for the current head has a score at or above it. |
| `pr-approved.ci-obligations` | The node has no own obligation that acts in `pr`, or every check on the head completed and none fails (a waived one does not count). The babysitter records those obligations `verified` from an all-green head (`tod_core::ci_obligations`, `obligation-acts-in.md`). |

Each fails with a detail line naming the thread, bot, or score, so the
runner line's Check now result shows why. There is no waiver: the user moves the node on with the task panel's
lifecycle dropdown.

### Bots

A **review bot** is a configured GitHub author whose PR comment carries a
score. First supported: Greptile.

- Author: `greptile-apps`.
- Score: the comment starts with `Confidence Score: N/5`, N an integer 1–5.
  The parser reads only the first line of the newest such comment; a comment
  without it is not a review.
- Ownership of the review: Greptile edits or re-posts its summary per run,
  so "for the current head" is decided by comment `updated_at` being after
  the head commit's push time and, where the comment names a commit,
  matching it. If GitHub does not let us tie it to the head, treat as not
  current.
- **A head that only merges the base in is covered.** Greptile does not
  re-review a head whose own change is unchanged, so when the summary names a
  commit other than the head, `Github::same_change` compares
  `base...reviewed` with `base...head` (merge-base diffs, so what the merge
  brought in drops out). The review covers the head when the head's diff is a
  **subset** of the reviewed one: every file of the head's is in the reviewed
  one's with the same added and removed lines (hunk positions and context
  ignored). A file only the reviewed diff has (the base absorbed it) is fine;
  a file only the head has, or a differing one, is a real change and the
  review stays stale. Then the review is current, with the reviewed commit's
  score, and no `BotReviewMissing` is produced. A reviewed commit no longer in
  the repository (a force-push) is a real change. If the comparison cannot be
  made (GitHub failing, an unknown base or head, a binary file with no patch,
  a compare of 300 or more files, which GitHub cuts off) the assessment fails
  with that error, never a guess either way.
- Threshold: `min_score = 4` for this project (4 or 5 passes).
- Asking for a review: a bot that has not reviewed the current head
  `rerun_after_minutes` (default 10) after the head commit is **waited
  for**, never given to the agent as work: a turn can only ping, so it
  burned turns and counted toward the stuck limit. When the project sets the
  bot's `ask` text, tod posts it as a comment itself (see "A bot that stays
  silent"); the project's skill may still ask at other moments. Only a bot
  whose last score, on an earlier commit, is under the threshold is work
  (`Work::BotReviewMissing`, once per bot review: the agent fixes what it
  found, and does not ask).

The bot's specifics (author, score pattern) are data on a `ReviewBot`
definition in code (Greptile is the only built-in); the project config below
only selects and tunes bots.

## Project configuration

Per project, kept in the project's settings (no raw JSON in the UI; a
Settings section, autosaved). Nothing is required: with no configuration the
criteria are `pr-approved-mergeable` and `pr-threads-resolved`.

```
pr_readiness:
  bots:
    - name: greptile
      min_score: 4
      rerun_after_minutes: 10
      on_silence: proceed      # or `ask`: the request below (default: proceed)
  max_infra_reruns: 2          # reruns of a job the infrastructure lost, per check and head
  check_fixes:                 # CI checks tod fixes itself (see "Mechanical failures")
    - check: lint
      fix: cargo fmt --all
```

Only selecting and tuning built-in bots is supported at first. Arbitrary
user-defined checks (required label absent, named check green, specific
approver) are a later extension; GitHub branch protection already covers
most of them through `mergeable_state`, so they are not needed to ship this.

## The babysitter

The autopilot's loop for `pr_draft` and `pr_review` (`autopilot::babysit`,
run from the gate step of those states, which have no phase agent). It is
the only loop there: the PR agent (`ProtocolKind::Pr`) takes one turn each
time it is sent, and hands back. The role docs' **Done when**: every review
thread is answered and resolved, every bot review is current and at or above
its threshold, and the PR is mergeable. Nothing is certified: the gate
derives all of this.

### Loop

Each round reads every linked PR (`pr_readiness::Assessment`):

1. Unanswered decision → stop for the user.
2. **Work** (open threads, a failed check, a bot score under threshold not
   yet seen by the agent, an earlier low score of a bot that has not
   reviewed the head, the branch behind its base, a conflict, a person's review or comment since the agent's last turn) →
   one agent turn with the work, then read again.
3. **Waiting** (a bot has not reviewed the current head, checks still
   running, GitHub has not computed mergeability) → poll. No agent turn is
   used while waiting.
4. **Waiting on a person** → in `pr_draft`, tod's own review first (below),
   then the gate (a person on the draft is what it asks); in `pr_review`,
   end the run with a wait the review's webhook or the next scheduled look
   wakes.
5. **Clear** → in `pr_draft`, tod's own review first; then the gate.

### tod's own code review in `pr_draft`

The bots may be satisfied while the project's own review would not be. A
node whose lifecycle config has **Include review steps** on for `pr_draft`
(`lifecycle_config::resolve_pr_draft_review`, inherited like the rest of the
config, off by default; `tod-cli capabilities set <node> lifecycle-config
--pr-draft-review on`) runs it once nothing but a person is left on the pull
request (`tod_core::pr_draft_review`, `Autopilot::own_review`), and it
reviews every change the PR agent makes for feedback before that change is
pushed (`Autopilot::pr_change_reviewed`), so a person is troubled again only
with a change tod's review has cleared:

- **Change, review, then push.** A round of work is two turns of the PR
  agent in the stay's conversation. First it brings the branch up to date,
  fixes what the feedback needs, runs the tests and commits, without pushing
  or answering (`pr::change_message`). If the branch's change against its
  base then differs from before (`pr_draft_review::branch_change`: the
  `-U0` diff from the merge base of `origin/<base>` and `HEAD`, without hunk
  positions, so merging the base in alone does not count), the Review → Fix
  → Review loop of `review` runs on the local head (`Autopilot::review_change`,
  same `lifecycle.review_round_limit` and `ReviewNotConverging`), and the
  clean review records the local `HEAD` as the head it reviewed. A merge
  alone carries a clean review of the previous head over. Then the agent
  pushes and answers each thread (`pr::push_message`); `owed` finds the
  pushed head already reviewed. Where the round is is saved
  (`AutopilotState::pr_change`), and a git failure stops the run.

The steps below are for a head that reaches the pull request without that
loop (the stay's first turn, or a push from outside):

- **Review.** The Review protocol, with the `review` phase's skills in every
  group, on the current head. Its opening (`REVIEW_ON_PR_SESSION`,
  `surface/review-on-pr`) says it is reviewing the branch's local head; it records
  findings through `tod-cli review` as in `review` and never posts itself.
  The app records the heads it reviewed on the review's report (`pr_heads`).
- **Post.** The app posts the findings as one review: on a changed line,
  else on the file (a path from a parent folder, such as a submodule's
  `flagship/flagship/settings.py`, is matched to the changed `flagship/settings.py`;
  a file the change does not touch goes on the nearest changed file, its body
  naming the real location), and a finding with no file goes on the file with the most changed lines. Only a
  pull request with no changed files gets the review's text, since only a thread
  can be replied to and resolved. Each finding records its
  thread (`review_findings.pr_thread`), found by a marker in the comment.
  A failure to post stops the run (`PrBlocked`).
- **Fix.** An open thread is work for the PR agent, whose opening adds the
  `fix` phase's skills; `tod-cli pr threads answer` answers the thread's
  finding too. A finding no open thread carries is sent to the agent by id,
  answered through the `review` noun (fixed or rejected); the same ones left
  unanswered twice stop the run (`PrStuck`). A thread a person resolves
  without an answer declines its finding.
- **Again.** As in `review`, only a review clears the change: the new head
  is reviewed again until a review records nothing that stands. More than
  `REVIEW_ROUND_LIMIT` reviews in one stay stops the run
  (`ReviewNotConverging`).

The `pr_draft → pr_review` gate checks the same thing
(`pr-pr_review.own-review`): it passes when the steps are off, else needs
the latest own review to cover every linked PR's current head, a clean round,
and no open finding.

After a push the sequence is: the agent's fixes are pushed and its replies
posted **at once** in its turn (and, where the project's skill says so, it
asks the bot to review), and the node waits on `bot review`. When the review
lands, the loop starts again. That may repeat several times; the limits are
under "Guards against loops".

Waiting is the point of the design. It is not an agent sitting in a turn:

- The runner records a `WaitingOn` for the node (`bot review`, `checks`,
  `human review`), with the time it began, so the task panel says what the
  node waits on and for how long, and it counts as neither "blocked" nor
  "running" for Alt+Q.
- A **PR poller** in the app re-reads each waiting node's PRs on an interval
  (default 60 s while anything waits; 5 min after 1 h). It is off the UI
  thread, like `views::incoming_check`, and pushes a change event only when
  the PR's observed state changed (new comment, new review, check result,
  head moved), which wakes the runner. Views react to the event, not to the
  timer.
- The wait has no time limit while the node is otherwise healthy. It is
  shown, not treated as a failure. The user may pause the runner.

### A turn

The agent is given, by the app (`conversation::pr::work_message`; it
fetches the details with `tod-cli pr`), what needs doing on the PR:

- unresolved threads: id, file and line, every comment, diff hunk;
- top-level PR comments and reviews since its last turn, bot summaries
  included with their scores;
- failing checks with the tail of their logs;
- whether the branch is behind the base, and any conflicts.

**Keeping current with the base.** When the branch is behind, the agent merges
the base branch into it (a merge, never a rebase or force-push, so review
history stays intact), resolves conflicts, and leaves the recorded test run
green before it pushes. This is ordinary babysitter work, not a stop.
Conflicts it cannot resolve confidently are `needs-user`.

**Scope.** Feedback is judged against the node's intended scope (its
obligations and plan), and the agent must not grow the PR to satisfy it. For
each piece of feedback it asks:

- *Does this change introduce the problem?* Then it is in scope: fix it. No
  exceptions.
- *Is the problem pre-existing and not something this node is meant to fix?*
  Then it is normally out of scope: answer `rejected`, say it predates the
  change, and, where it is worth keeping, record it as a new item outside
  this node (a task under the project, via `tod-cli node create`) so it is
  not lost.
- *Would fixing it enlarge what the node set out to do* (new behaviour, a
  refactor beyond what the change touches)? Out of scope, same handling.
- A legitimate concern (correctness, security, data loss) is never rejected
  for scope alone; if a pre-existing problem makes this change unsafe, fixing
  it is in scope.

The reply always gives the reason, so the reviewer can disagree. When the
agent cannot tell whether something is in scope, that is `needs-user`.

It records how it answered each thread through `tod-cli` (`pr threads`,
in the manner of `review` findings; `tod-cli` refuses a status only the
user may set):

- `fixed`: it changed code; the reply says what.
- `rejected`: it disagrees or the suggestion is out of scope; the reply says
  why. A comment that is only praise or a question already answered counts
  as `rejected` with a short reply.
- `needs-user`: it cannot decide (product intent, a demand that conflicts
  with an obligation, access it lacks). This raises a decision
  (`tod-cli decisions ask`) and stops the runner. This is the only outcome
  that stops for the user.

The agent commits and pushes, then answers each thread with `tod-cli pr
threads answer`, which posts the reply and resolves the thread, so replies
can cite the pushed commit. Asking a bot for a review, where it is needed, is
the agent's too, as the project's skill says.

**Replies and resolving are autonomous.** This is what the user asked for and
it is outward-facing, so it is bounded:

- Replies are posted as the user's GitHub identity, by the same credentials
  the app already uses for PR reads. They carry no marker.
- Human reviewers' threads are handled exactly like a bot's. When the agent
  judges it has addressed a thread, or has a justification for not acting,
  it posts an appropriate reply and resolves the thread, autonomously. A
  reviewer who disagrees can reopen it, which counts as a new round.
- Code changes go through the node's ordinary review-state tests: a turn that
  changes code must leave the recorded test run green, as Fix does, or the
  fix is not pushed and the turn is reopened.
- Every posted reply, push, and resolve is recorded as a `UserAction`-style
  journey event with what it did, so a wrong autonomous action is
  traceable.

### Guards against loops

- A thread answered `fixed` that the reviewer reopens or answers again is
  handled as new feedback. After **3 rounds on one thread** the agent
  must answer `needs-user`.
- A **round** overall is one cycle of: a review (bot or human) finds
  something, the babysitter fixes and pushes. After **4 rounds** on the PR
  the run stops for the user (`NeedsHuman::PrStuck`, saying what keeps
  coming back), since something unusual is going on. Both limits are
  settings (`pr_readiness.max_thread_rounds`, `max_rounds`); merging the base
  branch and fixing a failed check do not count as rounds.
- A bot score under threshold is work once: the agent's next turn sees it.
  If that turn pushes nothing (the agent judges the remaining findings
  wrong), the score is left to the gate, which stops for the user, who
  decides whether to move the node on with the lifecycle dropdown.
- A turn that changes nothing, replies to nothing, and leaves the gate
  unchanged twice in a row stops the run (`NeedsHuman::PrStuck`), like
  `EvaluationStuck`. Only a turn the agent could have acted on counts:
  work it cannot fix (`Work::agent_can_fix` is false: a bot that has not
  reviewed and has no findings) never does.

## A branch the node pushed with no pull request

A node can push more than its main branch: a prerequisite change its pull
request depends on (a workflow that has to land first) goes on a branch of its
own. A branch with no pull request is invisible to everything here: its
failures read as the main pull request's, and the user is asked to "carry on"
about what is really "the other change has to land first" (ENG-3129).

The node's pushed branches are those of each repository it has a linked pull
request in that start with the node's branch up to and including its ticket
(`task/ENG-3129` of `task/ENG-3129-...`; the whole branch when it has no
ticket): `pr_readiness::pushed_branch_prefix`, listed through
`PrFeed::branches_without_pr`. One with no pull request in any state is

- a failure of `pr -> pr_draft` (`pr-open`) and `pr_draft -> pr_review`
  (`pr-ready`), naming `owner/repo:branch`, and
- agent work in the babysitter (`Work::BranchesWithoutPr`, on the first pull
  request of its repository, never feedback): the agent opens each as a draft
  and links it (`pr open` links several per repository), or deletes the branch.

Once linked, the prerequisite is an ordinary pull request of the node: its
merge is waited on like the others'. A failed listing is a failed look at
GitHub, never "no branches".

## A bot that stays silent

Seen 2026-11-11/12: a review bot stopped answering on every pull request (an
outage or quota on the GitHub App's side, which no node can fix). Nodes
re-asked it turn after turn, stopped `pr_stuck`, or each asked the user in
its own words. Now:

1. **Waiting.** An overdue review is a `Wait::BotReview`, polled. Each
   bot's `pr_readiness.bots` entry takes `ask` (the comment that asks it,
   e.g. `"@somebot please review"`; unset, tod asks nobody), `ask_every_minutes`
   (default 30) and `max_asks` (default 3).
2. **Asking is tod's, bounded and deduplicated.** `Assessment::asks_due`: the
   review is overdue, fewer than `max_asks` comments holding the `ask` text
   (any author, case-insensitive) were posted since the head commit, and
   the last was at least `ask_every_minutes` ago. `Autopilot::bot_waiting`
   posts it through `PrFeed::post_comment` and remembers the head and count
   so a read that has not caught up cannot post it twice. Asks come from the
   comments themselves, so nothing extra is stored and the agent's pings
   count. A comment holding an `ask` text is never feedback
   (`Work::ReviewComments`), even after the bot is waived.
3. **Silent.** Asked `max_asks` times, the last one `ask_every_minutes` ago,
   and still no review: the node's one request is raised
   (`tod_core::bot_silence`; pending decision on the node, protocol
   `bot_silence`, reason `broken`, so it shows with the other requests). The
   run does not stop on it and does not poll GitHub for the bot: while every
   bot still waited on is silent with its question pending, it parks on an
   `event` wait per pull request (`github:pr:<n>:bot-review`,
   `next_actor::bot_review_wake_spec`), due at the next scheduled look. Any
   review, review comment or comment on the pull request satisfies it sooner:
   the orchestrator's webhook adds the key `github:pr:<n>:bot-review:<login>` to
   those events (`webhooks::bot_review_key`); the woken run reads GitHub and
   parks again if the bot has still not reviewed
   (`Autopilot::park_for_silent_bots`; it parks while the question is pending
   or answered "Keep waiting"), using no turns or budget. Answering the
   question releases the wait (`bot_silence::release_parked_wait`, from
   `send_back::answer_decision`): the cloud supervisor's "check now" then finds
   nothing pending and runs, and the local daemon starts a parked run when an
   answer is newer than its start (`bot_silence::answered_since`, in
   `runners::start_due`). A bot that comes withdraws the question with a note
   (`tend_silence_questions`). An ask is any comment from someone but the bot
   that mentions the bot's `@handle` (the handle words of its `ask` text), on
   the current head: asks on an earlier head do not count, since a new head
   restarts the bot's work and has its own `max_asks`. A bot silent on every
   repository of the owner is never taken to skip drafts
   (`reviews_drafts` needs ready-PR activity to call it blind), so a draft
   goes through this same question and park. With no `ask` text the same patience is measured
   from the later of the head commit and the agent's last turn
   (`rerun_after_minutes + max_asks * ask_every_minutes`). The wording is
   fixed, with what was tried:

   > {bot} has not reviewed {pull requests} after {n} asks for a review (last asked {time}; its last activity {time or "none seen"}). It may be down or out of quota, which this node cannot fix. Proceed without {bot}, or keep waiting?

   Options: `Proceed without {bot}` and `Keep waiting`. At most one is
   pending or answered per bot per node; "Keep waiting" holds the question
   back for six hours.

   **By default nobody is asked** (`on_silence`, per bot in
   `pr_readiness.bots[]`, default `proceed`; schema v106). Once the bot is
   asked `max_asks` times and is still silent, tod itself goes on without it:
   it records the same decision, answered at once **by tod**
   (`InterviewCommand::SettleDecision`, `decision_answers.decided_by = 'tod'`,
   no `conversation_id`, and a `rationale` saying what was tried: the asks, when
   the last was, the bot's last activity), and the standing in item 4 applies
   unchanged. The task panel's Answered drawer shows it as "decided by tod"
   with the rationale. `on_silence: ask` keeps today's request, with the
   fixed wording above. A silent bot is never settled by a decision tod did not
   make: `SettleDecision` is refused to agent sessions and to every protocol
   but `bot_silence` and `check_unrelated`.
4. **Proceed without** is a standing answer on the node: the bot is left out
   of `pr_readiness::settings_for_node`, which the babysitter, the gate's
   criteria (`pr-approved.review-current`, `.review-score`, `pr-pr_review`)
   and the waits all read, so nothing waits for, asks, or requires it. It
   holds for the node's later heads too; there is no undo in the app yet.
5. **Transient GitHub errors are retried.** `tod_store::github` retries a
   GraphQL call and a comment post that failed transiently (HTTP 5xx/429
   for both; "Something went wrong while executing your query" for GraphQL)
   after 2, 6 and 15 seconds before the error is returned
   (`is_transient`); a dropped connection is not retried for a post (it may
   have gone through). An error that remains goes to
   `github_wait::github_look_failed`: retried with backoff on the node's
   wait while transient, a failure naming the error only when it is not or
   the retries are spent. A post that fails never becomes a request to the
   user to "fix GitHub" on the first hiccup.

6. **A bot is asked once, on the final head.** With **Include review steps**
   on for `pr_draft`, tod does not ask a bot for a head until its own
   Review -> Fix -> Review of that head is clean (`OwnReviewState::ask_allowed`,
   read per node by `bot_silence::settings_for_node`), so a bot's review
   credits are spent on the head that will be merged and never on one a later
   push supersedes. Until then the wait is `Wait::OwnReview` and
   `Autopilot::babysit` runs the review first. The PR agent never asks a bot
   and no tod prompt names one; tod sends the agent what the bot finds. With
   the review steps off, asking is as in item 2. In `pr_review` no own review
   runs, so only the heads the review that cleared the `pr_draft` gate covered
   count as cleared (`pr_draft_review::cleared_shas`, read from that review's
   recorded heads): a head pushed in `pr_review` (the agent fixing a person's
   feedback, or a person) is not asked and not waived, and a silent bot then
   raises the question of item 3. A settings file that fails validation (or
   cannot be read) is an error naming it (the babysitter waits as a failed
   look, the gate criteria fail), never "no bots"; a pull request with no
   head commit from GitHub is likewise an error while a bot and the own
   review are in play. An `exhausted_pattern` that is not a regular
   expression, or is empty, fails the settings load.
7. **Fallback: rely on the own review.** A bot entry may set
   `fallback: own_review`, with optional `silent_after_minutes`, and
   optional `exhausted_pattern` (all unset by default; `silent_after_minutes`
   without `fallback` is refused when the settings load):

   ```yaml
   pr_readiness:
     bots:
       - name: greptile
         ask: "@greptileai please review"
         silent_after_minutes: 60      # from the first ask on this head
         fallback: own_review
         exhausted_pattern: "run out of review credits"
   ```

   Once the bot is silent for that long (default: when the question in item 3
   would be raised) or its latest comment since the head matches
   `exhausted_pattern`, and tod's own review of **that head** is clean, the
   bot is waived for that head: it is no longer waited for, asked, or
   required by `pr-approved.review-current` / `.review-score`, and the user
   is not asked. The waiver is per head and per node (a later push starts
   again; nothing is stored beyond the review's own record), without the
   decision. It is visible: a node-timeline note ("greptile did not review
   after N asks over M minutes; relying on tod's own review of abcdef1") and
   the same text in the task panel's status line. A bot without `fallback`
   keeps item 3. The fallback needs the review steps on: with them off it is
   ignored and the user is asked. If the own review is not clean, the bot
   is neither waived nor asked again, and no question is raised: the review
   goes first.
8. **Out of credits is observable.** Greptile answers an ask when out of
   credits with a comment (seen on Cofactr/kb#2881: "Your organization has
   run out of review credits. Add credits to resume code reviews."), which
   `gh` shows read-only. There is no built-in pattern (tod names no bot's
   wording); set `exhausted_pattern` (a regex) and the bot counts as
   exhausted at once: no more asks, and the question (or the fallback) comes
   immediately, with wording that says it will not review. On
   Cofactr/flagship#6640 the bot only went silent, so `silent_after_minutes`
   covers that. A bot's own review on push is outside tod's control.

9. **A bot that does not review drafts is not part of a draft.** While the
   pull request is a draft, a bot that does not review drafts is left out
   of its assessment (`Assessment::of_with`, the one point every reader
   uses): it is not waited for, asked, or raised as a silence question,
   `Work::BotReviewMissing` is not produced, and `pr-approved.review-current`
   / `.review-score` do not count it. Nothing a person does not do (marking
   the PR ready) can make it review, so waiting would never end. The status
   line says it ("greptile reviews only ready pull requests; its review is
   required after you mark the pull request ready") and a note on the node's
   activity records it once. Once the PR is ready the bot is waited for,
   asked and required as in items 1-8. How tod knows, per bot:

   ```yaml
   pr_readiness:
     bots:
       - name: greptile
         reviews_drafts: false   # true: always on drafts; unset: detect
   ```

   Unset, `pr_readiness::reviews_drafts` reads recent pull requests (the last
   40 of a repository, one GraphQL query each, cached 30 minutes; a failed
   read is the assessment's error, never a guess). A review bot is one GitHub
   App with one configuration per owner, so the history is **pooled**: the
   pull request's repository plus every other repository of the same owner
   that tod has a linked pull request in (`PrReadinessSettings::known_repos`).
   A low-volume repository therefore borrows the evidence of a busy sibling.
   Let D be the last time the bot spoke (review or comment) on a pull request
   **while it was a draft**, judged from the pull request's ready-for-review
   and convert-to-draft events (a PR that is ready now but was a draft when
   the bot spoke counts as a draft then; with no such events its state now
   is used). The bot is taken not to review drafts when **at least 3** pull
   requests that are drafts now, opened after D within the last 14 days, got
   nothing from it (and are over 2 hours old, except the pull request being
   assessed, which also counts once the bot was first asked for a review of
   it at least 2 hours ago), **and** it has spoken on a ready pull request
   after D and within the last 14 days (so it is alive and only drafts are
   skipped). Fewer drafts, a bot silent everywhere or for over 14 days, or a
   draft it reviewed since leave it as reviewing drafts, so a bot is not
   dropped on thin evidence. Not handled: a draft that was marked ready
   before the bot ever got to it is not counted as passed over.

   A request already pending about such a bot (protocol `pr` or `bot_silence`,
   reason `broken`) is withdrawn by the autopilot with a note on the node's
   activity (`Autopilot::withdraw_draft_bot_requests`), and the node goes on,
   only when it **names one of the node's pull requests by number** (`#6680`,
   `owner/repo#6680`, `pull request 6680`, `PR 6680`; `#66` is not `#6680`)
   and that pull request is a draft the bot is skipped on, and it is about the
   bot: it names the bot, or it is a failed attempt to post a comment on that
   draft (how an ask to the bot fails, read as "comment" with "post" or "add";
   documented, not a bot-free match otherwise). A request naming the bot
   alone (a rejected token) or an unrelated request about the draft is never
   withdrawn. No prompt or code names a bot: it comes from the configuration.

## A failing check that is not the change's

Seen 2026-11-14 (ENG-2504, infra#551): a "Kasm offline validation and tests"
check failed on a lock-file error in a root the change does not touch (it ran
only because `atlantis.yaml` changed, and failed the same on an unrelated
branch). The babysitter sent it to the agent as work; the agent, rightly,
changed nothing; two quiet turns stopped the run with "the pull request keeps
needing work".

A failing check is agent work (`Work::FailingChecks(names)`, from
`PrStatus::failing_checks`), but not every failure is the change's. The agent
records that it is not with `tod-cli pr checks unrelated <check> --reason
<evidence>` (`tod_core::check_unrelated`; the surface doc says when: the
failure is in code or configuration the change does not touch, or the check
fails on the base or other branches; and that unrelated breakage is not fixed
in this pull request unless trivial and clearly in scope). The verb refuses a
check that is not failing, and raises **one** pending decision on the node
(protocol `check_unrelated`, reason `broken`; none if one is pending or
answered): "Decide whether the failing check ... is fixed in that pull request
or carried on without", with the agent's evidence and the options *It's not
this change's: carry on without "<check>" (<pr>)* and *Fix it in this pull
request*.

- While it is pending the check is not work (`Assessment::checks_to_fix`
  leaves it out), so no turn is spent on it, and a turn that raised a
  question is never counted as a quiet one. The run stops for the user like
  for any decision.
- **Carry on** is a standing answer for that check on that pull request
  (`check_unrelated::standings`, read by `bot_silence::settings_for_node`
  into `PrReadinessSettings::unrelated_checks`, the same hook the waived bots
  use): not work, not a failure for the babysitter, and the gate's
  `pr-approved.mergeable` accepts GitHub's `unstable` when every failing
  check is waived and none is running. A check still running while only
  waived ones fail is still waited for (`PrStatus::checks_running`).
- **One carry-on covers every node's pull request in the repository** that
  has the same check failing with the same, known signature
  (`check_unrelated::carried_on_elsewhere`): a pending request on another
  node is answered by it on that node's next tick (`tend_unrelated_check_questions`),
  and one not yet raised is raised already answered
  (`Autopilot::inherit_carried_on`). Each node's answer text and timeline
  note name the node and request where it was given. *Fix it here* never
  spreads; a changed signature, or an unknown one, asks again.
- **Fix it here** makes the check work again, tells the agent the user
  decided so, and `checks unrelated` is refused for it afterwards.
- A pending question excludes only its own check from the agent's work. Other
  failing checks, threads and a moved base still go to the agent (both the
  run loop and `babysit` leave the open question out of the pending count);
  the run waits on the user only when nothing else is left. A turn is excused
  as "asked" only by a question that turn raised, not by one already pending.
- tod keeps checking while it waits for an answer about CI. The local daemon
  checks at most once every five minutes. Cloud runs schedule a five-minute
  check, with GitHub events prompting an earlier look. If the check clears
  or its pull request is merged or unlinked, tod withdraws the request with
  a note and logs its age. Other questions stay open.
- A standing is keyed by check, pull request and **failure signature**
  (`github::failure_signature`: the conclusion, the failing Actions step, and
  the failure text itself: all of the check run's annotations (paged), else
  every error line of the failing step's log section, else a non-Actions
  check's output body; never a status description or a title and summary).
  The rule is that a false waiver is a blocker and an extra question is not:
  everything is kept except precisely-recognized volatile tokens (timestamps,
  UUIDs, 12+ character hashes and lock-file digests, `/tmp`/`_temp`/
  `/var/folders` segments, GitHub run and job ids in URLs, the line and column
  after a file name, ANSI codes); versions, durations, numbers, case and long
  paths stay, so a changed message asks again. The set of lines is sorted and
  de-duplicated, never truncated (too much evidence gives no signature). A
  step name alone never makes one. Each run is read once and cached. A check
  whose failure text cannot be had (a refused annotations or log request, a
  commit status) has no signature and a note saying why (logged; shown on
  `tod-cli pr checks` and to the agent): its answer stays with its head, and
  the look as a whole still succeeds. Carried in the carry-on option
  as `(<pr> @ <head> ~ <signature>)`. The latest answer about one failure wins
  across heads). A
  carry-on, or a question not yet answered, holds for every later head while
  the check fails the same way (`settings::unrelated_standing`), so a push
  neither re-asks nor withdraws it (seen ENG-2504, gap 48: the same lock-file
  failure was asked five times, once per head). When the signature changes the
  check is agent work again and a new question is raised. "Fix it here" and
  any standing recorded without a signature hold for their head only: there a
  new head that still fails is work for one look, a question for an older head
  is withdrawn, and a carry-on is applied to the new head only when the agent
  re-attests (a timeline note says so). Not done: telling that it starts failing on a
  file the change touches (only a different signature re-asks). The base
  branch's latest run is compared by tod itself (below).
  Only this node's own pr conversation may record one.

**Pre-existing failures are waived by tod, not asked about** (schema v106,
`doc/requests/design.md` 4.2.2). `PrStatus::base_failures` compares each failing
check with the base branch's latest run of the same check (same failure
signature). When it matches, tod itself records the `check_unrelated` decision
answered **by tod** (option 1, *carry on without*, `decided_by = 'tod'`, the
comparison as rationale: `Autopilot::waive_base_failures`), notes it in the
node's Activity, and files a suggestion for a ticket (`check_unrelated::file_pre_existing_suggestion`:
for now an Activity note, step 4 wires it to `tod_store::suggestions`). Gate
and babysit then treat the check as not the change's, exactly as for a
user's carry-on.

The agent's claim (`tod-cli pr checks unrelated`) no longer raises a request
to the user: the verb runs the same comparison. A confirmed claim is waived by
tod on its next read, and says so. An unconfirmed one is refused back to the
agent as work, naming the comparison's outcome (or why none could be made),
with no request: the agent fixes the failure or gives better evidence. The
user is still asked in one case: two quiet turns on a failing check
(`Raised::QuietTurns`, triage's to take over later).

### Mechanical failures

Two failures of a CI check are not the change's and not an agent's to fix, and
tod handles them before any agent turn (`Autopilot::rerun_infra_failures`,
`run_ci_fixers`, in `babysit` after the base comparison):

- **Infrastructure** (`github::infra_kind`): a job that was cancelled, timed
  out, or lost its runner ("The runner has received a shutdown signal", "lost
  communication with the server", "runner ... offline"), or whose failing
  step's log (or annotations) shows a transient download or network error
  rather than a verdict, or a container image that could not be pulled
  ("manifest for ... not found", `manifest unknown`, `pull access denied`; kind
  `image pull failed`, gap 159: the prerequisite PR that mirrors the image had
  not merged yet; its reruns are spaced ten minutes apart, `infra_settle_ms`,
  so a mirror can publish) (git-lfs "Error downloading object" / "smudge filter
  lfs failed", "Could not resolve host", "Connection reset by peer", "RPC
  failed; curl", "The requested URL returned error: 5xx"; kind `download
  failed`, gap 124: "Fetch the live tip of the base branch" failed twice on
  an LFS download and went to the user as `check_unrelated`). The one
  classifier, `infra_kind`, is shared by the babysitter, the gate's
  assessment and the incident classifier (`incident_class`: `ci_infra`). A log
  that cannot be read leaves the check as work, and the reason is kept in the
  signature notes. tod asks GitHub to
  run the job again (`PrFeed::rerun_job`, `POST /actions/jobs/{id}/rerun`; no
  agent turn), at most `max_infra_reruns` (default 2) per check and head, only
  while no check is running (GitHub reruns a finished run only), and notes
  each rerun in the Activity. A check that passes after a rerun is noted as a
  **flake** of that check (`Flake: ...`). Reruns spent, or refused by GitHub
  (noted, counted), leave the failure to the agent as any other. Kept in the
  run state (`AutopilotState::infra_reruns`).
- **The flake probe** (gap 126: one test of 12,255 failed in a workflow that
  never runs on the base branch, so there was nothing to compare, and a plain
  rerun passed). When the agent's turns have changed nothing twice (or the
  agent has claimed a failing check is not the change's), and before anyone is
  asked, tod reruns that check's failed Actions job once (`PrStatus::failed_jobs`,
  `Autopilot::probe_flakes`, `api_work::probe_flakes`), no agent turn, for each
  failing check nobody has ruled on and the base branch is not known to fail.
  It is once per check and head, shares the infrastructure reruns' ledger
  (`InfraRerun::probe`), settle wait and `max_infra_reruns` switch (0 turns
  reruns off), and the loop reads again instead of taking another turn while
  it is in flight. A pass is a **flake** (`Flake: ...`) and the pending
  question, if any, is withdrawn; a failure the same way is asked about as
  before (the check-unrelated request, `Raised::QuietTurns`). A refused
  rerun is noted and the check asked about. A check that is a commit status
  has no job to rerun and is asked about at once. The supervisor in a sandbox
  runs the same code; the sandbox-free GitHub look files no request (it only
  wakes the agent), so it needs no probe of its own.
- **A configured fix** (`pr_readiness.check_fixes`, `check` and `fix`): on a
  failing check with an entry, tod runs the fix in the node's checkout
  (`tod_core::fixer`), commits the result as its own mechanical commit,
  pushes it, and reads the pull request again: if the check then passes there
  was no agent turn and no round of review. Only when the checkout is at the
  pull request's head and no change awaits review; at most 2 attempts per
  check and pull request (`AutopilotState::ci_fix_attempts`); a fix that fails or
  changes nothing is noted and the check is the agent's as before. A CI fix
  reruns every check of the pull request, not only the fixed one (GitHub
  decides that). tod's own checks have the same in `lifecycle_config`
  (`doc/lifecycle/checks.md`, "Fix").
- **No review of a mechanical head.** The push is recorded as
  `tod_store::pr_pushes::VERDICT_MECHANICAL` (schema v106): not unreviewed
  (`tod_core::pr_pushes`), and a review that covered the head before it covers
  it (`PrPushRepo::only_mechanical_since`, read by `pr_draft_review::owed`).
  A head with any other push after the reviewed one is compared as before.

If the agent records nothing and changes nothing twice, the stop
(`NeedsHuman::PrStuck`) names what is outstanding on which pull request
(`pr_readiness::outstanding`: the failing checks by name, thread counts, ...)
and, for a check, what the user can decide (`stuck_advice`).

## What is built where

- `tod-store`: PR thread, review, check and comment reads (GraphQL for
  threads: REST does not expose resolved state) with an observed-state
  digest for the poller; post reply, resolve thread, post comment; the
  per-thread answer table (`pr_thread_answers`, node-scoped, so with a
  `journey_changes` trigger).
- `tod-core`: the criteria above in `gate::derived`; `ReviewBot`; the
  babysitter protocol and its dynamic block; the `pr` step of the autopilot,
  `WaitingOn`, `NeedsHuman::PrStuck`.
- `tod-cli`: noun `pr threads` (list, answer), documented in
  `media/context/cli/`, with `doc_sync` coverage.
- `assets/process/`: the `pr` role doc's **Done when**; a
  `surface/` fragment and `ContextRecipe` for the babysitter.
- `tod-ui`: the poller feeding the runner (`unified/`), the wait line in the
  task panel runner line (its Check now result lists the failing criteria),
  and the Settings section for bots.

## Build order

1. Read side: PR threads/reviews/comments client, `pr-threads-resolved`
   criterion, Greptile parser with tests on real comment text.
2. `pr-review-current` and `pr-review-score`; project settings for bots.
3. `tod-cli pr threads` and thread-answer storage.
4. Babysitter protocol with post/resolve/push by the app, against a fake
   GitHub client (`--agent mock` directive support included).
5. Poller, `WaitingOn`, autopilot wiring, task panel line.
6. Re-review requests and the loop guards.

## Decided

- Posting and resolving use the same GitHub credentials the app uses to
  read the PR (the engineer's own).
- Human and bot threads are treated alike; the agent replies and resolves.
- Fixes are pushed and replies posted immediately; only the bot review is
  waited on, by polling.
- The app names no bot in code or prompts: how to ask a bot is the `ask`
  text in the project's `pr_readiness` settings, and tod only posts it
  (bounded, see "A bot that stays silent"). A tod skill (`tod-fix-ci`) names
  no bot, and says nothing about asking one, so it cannot contradict the
  project's skill run beside it.

## Open questions

- Whether the stored credentials' scopes allow posting and resolving; a
  check at the first post should fail with a clear message, not silently.

## As built

Where the code differs from the design above:

- **Answering a thread is one CLI call, not a stored answer.** `tod-cli pr
  threads answer` posts the reply, resolves the
  thread, and returns; there is no `pr_thread_answers` table and the app does
  not post after the push. The agent pushes first, as its instructions say.
  A thread it cannot decide is a decision (`tod-cli decisions ask`); there is
  no `needs-user` status.
- **Rounds are approximate.** Replies carry no marker, so rounds on a thread
  are estimated as its comments divided by two (`pr_readiness::rounds`); the
  aim is only to stop a loop that never settles. Rounds on
  the PR are consecutive agent turns on feedback about the change itself (open
  threads, failing checks, a low score, requested changes, review comments:
  `Work::is_feedback`); merging the base in or asking a bot to review the new
  head is housekeeping and not a round. The count
  (`AutopilotState::loops.pr_rounds`) starts over when the PR is clear or
  waits for a person's review, and when the budget is renewed. Both limits
  are `pr_readiness.max_thread_rounds` / `max_rounds`.
- **One loop.** The pull request protocol (`conversation::pr`) loops only
  in `pr`, until the draft is certified; in `pr_draft` and `pr_review` it
  hands back after every turn. The autopilot's `babysit`
  (`autopilot/mod.rs`) is the loop there: it reads the PR, runs the agent
  while there is work, and polls GitHub while it waits. It runs on the run's
  own thread and sleeps in half-second slices so Pause is heard, and time
  asleep is not time worked. It does not push a store event; the task
  panel's runner line shows "waiting for greptile review" through
  `StepHook::waiting`.
- **The poll is fixed at 60 s, then 5 min after an hour**, not configurable.
- **Not built:** the Settings UI for bots (edit `pr_readiness` in `tod.yml`);
  `WaitingOn` in the task panel beyond the runner line; the `--agent mock`
  directive support for a fake babysat PR (autopilot tests use a fake
  `PrFeed`).
- The gate criteria are `pr-approved.up-to-date`, `.threads-resolved`,
  `.review-current`, `.review-score`, beside `.mergeable`. The two review
  criteria pass when no bot is configured. A criterion cannot be waived; the user moves the node on with the lifecycle
  dropdown.

## Waiting on GitHub after the review: the merge, then the release

`autopilot/github_wait.rs`. Once the gate lets a node into `approved`, a
person merges the pull request, and some time after that a release carries
it. Neither is agent work, so the run waits, the same way it waits for a
person's review:

- **`approved`** — until every linked pull request is merged. The run ends as
  `Outcome::Waiting` with an `event` wait on `github:pr:<n>:merged`.
- **`merged`** — before the phase agent runs, until each linked pull request
  meets its [repository's shipping policy](repo-profiles.md). For a published
  release, TOD looks for the PR's title, link, or number in notes published
  after the merge. For a deploy, TOD checks the actual checkout of a successful
  production workflow run for the PR's merge commit. The phase agent then
  records the evidence. With no linked PR, the phase agent drives the release.

When a node has several pull requests the wait lists where each stands
(`acme/app#42 released in v1.4.2; acme/infra#7 merged, no release names it
yet`; in `pr`, `approved` / `awaiting review` / `changes requested`), so the
person can see what holds the node up. A repository whose profile is `merge`
(`doc/lifecycle/repo-profiles.md`) publishes no releases and is never waited
on for one.

The deadline of each wait is the next scheduled look (`review_schedule`), at
which the scheduler wakes the node; a GitHub webhook for the merge, or for a
published release (subscribe the webhook to *Releases*), satisfies the wait
sooner. Waking runs the autopilot again, which reads GitHub afresh, so a late
or duplicate wake is harmless. A pull request that cannot be read (no
credentials, GitHub down) is not waited on: the run goes to the gate, which
says why it fails.

## Looking again while waiting on a person

A pull request waiting for a person (a draft to be marked ready, a reviewer)
is read again every `pr_readiness.review_schedule.interval_minutes`
(default 5 in the working day; `off_hours_interval_minutes`, default 240,
caps the gap at night and at weekends). Each look, in the app's `Check now`
and in the orchestrator's gate (which absorbs the `pr_review` wait too, so a
pull request waiting for a person does not wake the sandbox), has three
outcomes:

1. Nothing changed: the next look is recorded and the sandbox stays asleep.
2. Ready for review and reviewed: the wait ends and the gate can pass.
3. Feedback: a person asked for changes, review threads are open, a check
   failed, the branch is behind, a bot scored under its threshold, a bot's
   review of the head is overdue, or a person
   left a review with text and no verdict (`Work::ReviewComments`) since the
   head commit and since the pull request agent's last turn. The wait is
   cancelled, the node's supervisor is woken, and the `pr` agent runs with
   the feedback text. A bot's report above its threshold, and reviews that
   say nothing, are not feedback.

The agent's own turn answers the reviews before it, so one review is acted on
once; a new push or a newer review reopens it.

### Quick fix of a CI check and the small review

After the configured fixer (above) and before the pull request agent, a failing
CI check gets one **quick fix** (`Autopilot::run_ci_quick_fixes`; see
`doc/lifecycle/checks.md`, "Quick fix"): one turn in the node's checkout, only
on the pull request's own head, once per check and head, never again for a
check whose quick fix escalated in this stay, and never for a check named in
`pr_readiness.skip_quick_fix`. Its outcome is read from the pull request on a
later look (`resolve_ci_quick_fixes`): the check no longer failing on the
commit's head is `succeeded`; still failing, or no commit, is `escalated`, and
the pull request agent's next message carries the quick fix's notes
(`quick_fix_addendum`).

In `pr_draft` the quick fix's commit gets the **small review**
(`small_review_and_push`, protocol `small_review`): one reviewer, Haiku at low
effort (lifecycle config key `small_review`), reading the commit's diff only.
No finding: tod pushes the commit itself and records its head as a mechanical
push whose protocol is `small_review`
(`pr_pushes::record_small_reviewed`), so `pr_draft_review::owed` asks for no
further review. A finding: the commit stays unpushed and its findings stay
open, and the full review takes it as any unpushed commit of a conversation
(`pr_pushes::held_for`). In `pr_review` nothing is pushed by the quick fix.

## Who does the work: API, agent, or wait

A node's sandbox is billed while it exists awake, so it is made or woken only
for established agent work, or work only it can do. Anything tod can do through
the API runs where the look at GitHub happens, with no sandbox: the
orchestrator's gate (`github_gate.rs`, for a due wait and for a webhook's wake),
the app's look for a node whose sandbox is gone (`cloud_sync::lost`), and the
supervisor when it is awake anyway.

`tod_core::autopilot::api_work::classify` is the one place that sorts an
`Assessment` into a `Classification`:

| Found | Class | Who acts |
|---|---|---|
| a job lost to infrastructure or cancelled (`infra_failures`, `hidden_cancelled_jobs`), reruns left, nothing running | `ApiOnly(RerunInfra)` | tod, API |
| the branch behind its base, no conflict (when other work, or the housekeeping gap is due in `pr_draft` or once approved) | `ApiOnly(UpdateBranch)` | tod, API (head polled, recorded as a mechanical push) |
| a review bot that owes its answer and is asked again | `ApiOnly(AskBot)` | tod, API |
| failing checks that are not infrastructure and not waived as pre-existing, unanswered threads, changes requested, a person's comment, a conflict, a low bot score, tod's own review owed | `AgentWork` | the agent, one wake |
| checks running, a bot or tod's review being waited for, a rerun settling | `Wait` | nobody: a short poll |
| the PR is clear (or merged) | `Clear` | the gate advances it |

A cancelled job beside a real failure: the rerun is done now; the agent is
woken only when nothing is still running, once, with every failure and thread
together (`Ctx::batch`, set for a look that acts; `Classification::Wait { held }`
says the agent work is being held). A rerun still settling counts as running.
GitHub refuses a job rerun while the workflow run goes, so a rerun is never
tried then.

Two looks read the same PR (`autopilot::Look`): `Observe` (the supervisor's
babysit loop and Check now) does nothing itself and leaves the API work to the
supervisor's own steps; `Act` (the gate, the webhook, the app) does it, then
reads again. The reruns tod made for a head are bounded by `max_infra_reruns` in
a small ledger beside the node's other state (`<data root>/github-api/<node>.json`,
`api_work::Ledger`) that every actor reads, so the supervisor and the gate never
rerun the same job twice; the supervisor's own `rerun_infra_failures` is the same
code (`api_work::rerun_infra_failures`) and its notes read as before.

A node's pull request whose link never reached the app (a supervisor failed
before syncing what the agent recorded with `tod-cli pr link`) is found on
GitHub by the node's repository and branch (`pr_discovery`, one API call at most
every two minutes, the open one preferred) and linked, with a note on the
Activity. A clear pull request advances through `lifecycle::check_now` from
the app when its state has no configured checks (they run in the node's files);
the orchestrator's gate still pokes for it.
