# The self-improving lifecycle

The lifecycle runs the evidence, review, replay, overlay, watch, and reporting
workflow described here. The [implementation plan](self-improving-lifecycle-plan.md)
records the remaining rollout checks, including the real-run comparison
required before retiring the shepherd tools. This extends the
[lessons and process review](self-improvement.md) and the review loop in
[find-it-first.md](find-it-first.md).

## Goal

A task should go through each phase once. The implementation is built, the
review finds nothing, the pull request gets no comments. Every time that does
not happen (a review finding, a second review round, a send-back, a PR comment,
a session that wandered) is a **kickback**, and each kickback is evidence about
an earlier phase.

The process below turns kickbacks into changes to what agents are given, and
checks that each change helped. Three rules shape it:

1. **Attribute.** Every kickback names the phase that should have prevented it.
2. **Accumulate.** No single case changes anything. Changes come from patterns
   across many tasks, and every change is recorded where the next one can see
   it, so the process never undoes its own work one case at a time.
3. **Verify.** Every change states what it expects to improve, and that is
   measured before and after.

## What exists and what is missing

| Exists | Missing |
|---|---|
| Lessons (`improvement_lessons`) from triage, send-backs, disputes, quick-fix escalations, incidents, the user | Lessons from review findings, later-round findings, PR comments, transcripts |
| Process review: groups new lessons, drafts changes on a node that goes through the lifecycle | Patterns that persist across runs; a record of past changes; a size budget |
| `lesson_stats`, `shepherd_stats`, `outside_findings` | Outcomes compared by prompt version; a check that a change helped |
| Guidance selection by `applies_to` for tod's and the project's skills | Project agent docs tod can change quickly |
| `improve-review`, `review-shepherd-runs`, the shepherd ledger: three separate improvement loops | One process, one store (see "One process") |
| Eleven weeks of sessions, findings and transcripts | A tool to mine them (see "Mining") |

## The loop

Two kinds of evidence feed it. They are gathered by different processes and
meet at the lesson.

- **Kickbacks**: work that had to be redone or was caught late. Section 1.
- **Session efficiency**: a session that reached its result but wasted effort
  on the way. Nothing was kicked back, so nothing in section 1 sees it.
  Section 5.

```
phases run -> kickbacks ----------> attribution --\
     |                                             >-> lessons -> patterns
     +------> every session -> efficiency review -/                  |
     ^                                                               v
  measures by version <- merge <- replay <- process review (ledger, budget)
```

### 1. Kickbacks and attribution

Each kickback becomes one lesson with three fields:

- `origin_phase`: where the mistake was made. Every legitimate finding has
  one, always. The work should not have contained it.
- `missed_by`: every later step that looked at it and let it through. Zero or
  more.
- `cause`, from a fixed list, for the origin and for each miss.

So one finding can produce lessons for several phases at once. A flaw from the
design that implementation built, the first review round passed and Greptile
then caught is charged to `design` as origin, and to round 1's reviewer as a
miss.

| Kickback | Origin | Also missed by | How it is decided |
|---|---|---|---|
| Review finding, round 1 | `active`, `design` or `planning` | Verification, when it exercised that behavior | Attribution session |
| New finding in round 2 or later, on lines that predate the fix | `active`, `design` or `planning` | Every earlier review round, and the lens that covered those lines | Blame is mechanical; origin by the attribution session |
| New finding in round 2 or later, on lines the fix commit wrote | `fix` | Nobody yet: this is the first review of those lines | Mechanical: `git blame` against the fix commits |
| Finding the fixer rejected and the user or next round upheld | As the finding's own | `fix` | Mechanical |
| PR comment, bot or engineer (`outside_findings`) | `active`, `design` or `planning` | Our reviewers, always | Attribution session |
| Finding rejected as wrong | None: not legitimate | Charged to the reviewer as `noise` | Mechanical |
| Send-back, dispute, escalation, incident | As today | | As today |

Causes: `missing_context` (tod had the fact and did not give it),
`missing_rule`, `rule_ignored`, `wrong_design`, `plan_gap`, `lens_gap`,
`shallow_review`, `fixer_regression`, `noise`, `tool_friction`.

The **attribution session** is cheap and read-only. It is given the findings,
the design, the plan and the diff, and records origin, misses and causes with
`tod-cli lessons`. It writes no advice: what to change is decided later,
across cases.

- **When:** at the end of a review stay, not during it, because only then is
  it known which findings were legitimate (fixed) and which were rejected. It
  never delays the node. Outside findings are attributed in `learn`
  (find-it-first section 11 already gives `learn` this work).
- **Batching:** one session per review round, with at most ten findings; a
  round with more is split by file. A round's findings share one state of the
  diff, so the session reads it once. One batch for a whole stay was the first
  idea and is worse: a stay with many rounds mixes several states of the code,
  and a small model given thirty findings attributes the last ones badly.
- **Model:** the lowest tier at low effort by default, set like any other
  conversation's by the lifecycle config key `attribution`. Raise it if the
  audit (see "Mining a range again") shows attribution is unstable.

### 2. Patterns

A **pattern** is a persistent group of lessons with the same target and cause
(`improvement_patterns`). It carries:

- the lessons and the distinct nodes they came from,
- its cost: review rounds, sessions and tokens the kickbacks spent,
- its status: `open`, `addressed` (a change targets it), `resolved`, `declined`.

New lessons are matched to an existing pattern first. This is what replaces
grouping from scratch on every run: a problem seen once last month and once
this week is one pattern with two cases, not two unrelated groups.

**Lessons are not used once and dropped.** Today the process review marks a
lesson `grouped` and never looks at it again. Here a lesson stays attached to
its pattern, and every run looks at each open pattern's whole case history
through a rolling window (`pattern_window_days`, default 90): cases inside the
window set its cost and rank, older ones stay as history. A pattern passed
over this run competes again in the next. A pattern that a change addressed
keeps collecting cases, which is how the watch (section 6) sees whether the
change held.

A pattern is eligible for a change only when it spans at least
`min_nodes` nodes (default 3) or its cost reaches `pattern_min_cost_tokens` (default 10,000). The process
review takes the costliest eligible patterns, not the newest lessons.

### 3. The change ledger

Every change the process review makes is a row in `improvement_changes`:

- the target (a context fragment, a role doc, a skill, an overlay file, a
  check, code),
- the pattern it addresses and the cases that were its evidence,
- the mechanism (below),
- what it expects to move, and by how much,
- the size it added or removed,
- its commit, the context version it produced, and later its verdict.

Before editing a target the review session is given that target's ledger. A
change that would contradict an earlier one must cite both sets of evidence and
reconcile them, usually as a rule with a condition. It may not simply flip the
earlier text. The session's opening states this, and the node's evaluator
checks it against the ledger.

**Mechanism order.** The review must pick the strongest mechanism that fits and
say why a stronger one does not:

1. A check tod runs (never forgotten, costs no prompt).
2. Context tod supplies in the opening (the fact itself, not an instruction to
   go find it).
3. A sharper `applies_to` trigger, so existing guidance reaches the sessions
   that need it.
4. A rule in a prompt or skill.

### 4. The size budget

What an agent is given can grow without limit one helpful sentence at a time.
The budget is a ratchet tod enforces.

- **What is measured:** tokens inlined into an opening, per phase and per
  target document. Not file sizes on disk.
- **Baseline:** today's size, recorded when this ships.
- **Step:** each process-review run may grow a target by at most
  `budget.step_percent` (default 5) of its current size.
- **Maximum:** `budget.max_tokens` per phase, for the grown guidance (see
  "Where the maximum comes from"). At the maximum the
  allowance is zero: an addition must be paid for by consolidation.
- **No carry-over.** Allowance a run does not use is gone.
- **Charged to a pattern.** Each addition's size is on its ledger row, so a
  later run can remove additions whose pattern never shrank.
- **Enforced as a check** on the process-review node: tod counts the change
  and the gate fails when it is over. The prompt only tells the session its
  allowance.

Consolidation that lowers a target's size is always allowed and is itself a
ledger row, verified like any other change.

#### Where the maximum comes from

Research on 2026-12-09 found no controlled study of opening size in long,
tool-heavy coding sessions, and no threshold in tokens. What exists gives a
direction and one soft number:

- **Instruction files can hurt.** A study of `AGENTS.md` files (Gloaguen et
  al., arXiv 2602.11988, 2026) found generated context files tended to lower
  task success and raised cost by over 20 percent, while developer-written
  ones helped slightly. Guidance grown by a process is closer to the first
  kind, which is the case for every safeguard in this document.
- **Adherence falls with the number of rules.** IFScale (arXiv 2507.11538,
  2025): strong models followed about 100 simple instructions almost
  perfectly and declined from there, with later instructions missed more. The
  instructions were trivial and the models are a year old.
- **Irrelevant text is not neutral.** Chroma's context-rot report (2025):
  performance falls as input grows, and text on a similar topic distracts
  most. Guidance for another phase or another kind of change is that text.
- **Vendors say the same without numbers.** Anthropic: the smallest set of
  high-signal tokens, added from observed failures, loaded just in time;
  under 200 lines per `CLAUDE.md`. Codex caps project docs at 32 KiB.
- **Caching makes size cheap, not free.** Cached reads cost 5 to 10 percent
  of input price, so size matters less for cost than for adherence; an edit
  to the opening also rewrites the cache.

So the budget is set as follows, as starting values to be tuned by the
measures, not as established limits:

- **It covers the grown guidance only**: skills, project docs, lessons and
  rules inlined into the opening. The fixed core (stance, role doc, CLI
  fragments, the node's own data) is measured but is not what the process
  grows.
- **Tokens, by phase:** design 12,000, implementation 8,000, both review
  lanes 16,000, and fix 12,000. Both platforms use the same values.
- **Rules, as well as tokens:** distinct imperative rules in the grown
  guidance are counted; the process review is warned at 100 and refused past
  150.
- **Tuning.** The measures already planned (kickbacks and efficiency by
  context version) show whether a size change helped. Two more make the
  budget itself testable through lifecycle replay: the same nodes replayed
  with the guidance at half and at full size, and with one item removed, to
  find guidance that does nothing.

#### Guidance sample for the enforced limits

On December 9, 2026, 41 recent archived openings from December 4–8 were
sampled, with up to five distinct tasks per phase and platform in the
preceding seven days. The sample matched 25 Claude openings to their local
provider transcript. The other 16 were Codex openings measured from their
archived first user turns because no matching local rollout was available.
The estimates count inlined project guidance, skills, and codebase rules at
one token per four Unicode characters, rounded down per measured part.
Fixed prompt layers, task data, and provider-native context are outside
these totals.

| Phase | Openings | Minimum | Median | Maximum | Above draft limit | Above enforced limit |
|---|---:|---:|---:|---:|---:|---:|
| Design | 10 | 1,173 | 1,173 | 1,173 | 0 | 0 |
| Implementation | 10 | 1,173 | 5,032 | 19,997 | 2 | 2 |
| Main review | 7 | 6,494 | 13,683 | 26,193 | 6 | 3 |
| Risk review | 8 | 6,494 | 16,608 | 26,193 | 7 | 4 |
| Fix | 6 | 8,137 | 10,039 | 18,391 | 6 | 2 |

The draft review cap exceeded the measured size of only two of 15 review
openings, and all six fix openings exceeded the draft fix cap. The defaults
raise review from 10,000 to 16,000 and fix from 8,000 to 12,000. Where
existing guidance exceeds a cap, a change may hold it steady or reduce it
toward the cap. The 5% limit on growth at each target still applies.

#### Opening baseline on 2026-12-09

`tod-cli stats context` measured the latest archived opening for each
phase, protocol, and platform from a scratch snapshot of the live database.
The live database was opened with SQLite in read-only mode for the snapshot.
Sizes use one token per four Unicode characters, rounded down. The report
prefers the recorded first-turn sent context where it exists and uses the
archived opening otherwise.

These are whole-opening estimates. The live data predates version stamps,
so the part sizes and grown-guidance totals are unavailable for these
samples. The report includes those figures for newly stamped openings.
A dash means no archived sample for that platform.

| Phase | Protocol | Claude tokens | Codex tokens |
| --- | --- | ---: | ---: |
| `active` | `implementation` | 29,128 | 46,383 |
| `approved` | `on_entry` | 7,791* | — |
| `chat` | `chat` | 6,662* | — |
| `design` | `evaluate` | 32,407 | 67,772 |
| `design` | `gate_check` | 6,957* | — |
| `design` | `on_entry` | 8,248* | — |
| `design` | `phase` | 32,381 | 22,403 |
| `fix` | `fix` | 35,906 | 37,952 |
| `guidance` | `guidance` | 20,004 | 17,487 |
| `incident` | `incident` | 4,324 | — |
| `learn` | `phase` | 23,562 | 32,409 |
| `merged` | `evaluate` | 18,858 | 23,970 |
| `merged` | `phase` | 19,414 | 19,023* |
| `outline` | `outline` | 12,236 | 12,879 |
| `planning` | `evaluate` | 29,501 | 20,622 |
| `planning` | `gate_check` | 9,343* | — |
| `planning` | `on_entry` | 9,039* | — |
| `planning` | `phase` | 26,522 | 21,209 |
| `pr` | `on_entry` | 8,939* | — |
| `pr` | `pr` | 22,089 | 20,161 |
| `pr_draft` | `pr` | 27,090 | 31,157 |
| `pr_draft` | `review` | 47,258 | 33,983 |
| `pr_review` | `pr` | 22,949 | 24,907 |
| `pr_review` | `review` | 33,051 | 39,111 |
| `proposed` | `evaluate` | 26,612 | 19,049 |
| `proposed` | `gate_check` | 6,479* | — |
| `proposed` | `phase` | 27,275 | 19,061 |
| `quick_fix` | `quick_fix` | 2,149 | 2,280 |
| `released` | `evaluate` | 19,081 | 26,006 |
| `released` | `phase` | 20,453 | 25,137 |
| `review` | `review` | 42,765 | 85,920 |
| `review_risk` | `review` | 47,241 | 85,886 |
| `small_review` | `small_review` | 3,977 | 4,380 |
| `triage` | `triage` | 6,956 | 7,545 |
| `verifying` | `evaluate` | 23,852 | 27,167 |
| `verifying` | `gate_check` | 9,418* | — |
| `verifying` | `verification` | 32,015 | 33,369 |

An asterisk marks a sample from the archived opening. The report also
found one triage sample without a recorded platform, at 7,349 tokens.
The proposed maxima still apply only to grown guidance and remain a
decision before enforcement in item 7.

### 5. Session efficiency review

A process of its own, beside kickbacks. It asks of every session, whatever its
outcome: did the agent get there directly? It runs live on every session of
both platforms, and it is what covers the shepherds' sessions too.

What it looks for:

| Kind | What it is | Signs |
|---|---|---|
| `goose_chase` | A stretch of work that led nowhere | Tool calls whose results nothing later used; edits later reverted; a long run before the first useful action |
| `stumble` | Several tries to work out how to do something | A command failing and retried with variations; error then retry loops; `tod-cli help` and `--help` lookups; a refused action repeated |
| `avoidable_research` | Looking up what tod could have supplied | Searches and reads for a file's location, a command, a convention, a fact already in the database; the same lookup in other sessions |
| `redundant_work` | Doing again what was done | The same file read repeatedly; a test run repeated with no change between; work an earlier session of the node already did |

Three steps:

1. **Profile, every session, no model.** From the normalized session (see
   "Agent platforms"): turns, tokens, failed calls, retried calls, repeated
   reads, searches before the first edit, help lookups, time to first write,
   turns after the last change.
2. **Across sessions, no model.** The strongest signal is not inside one
   session. When sessions of different nodes look up the same thing (the same
   file, the same search, the same failing command), that lookup is a fact tod
   should supply. tod counts these directly. A waste that happens in every
   session is never an outlier, so step 3 alone would miss it.
3. **Read, sampled, with a model.** An analysis session reads a transcript
   turn by turn and records each stretch of waste: its kind, what it cost in
   turns and tokens, and what would have prevented it (a fact in the opening,
   a command in the usual actions, a rule, a tool fix). It reads the outliers
   of step 1 and a small random sample of ordinary sessions
   (`efficiency.sample_percent`), so systematic waste is seen as well as
   extreme waste. Lifecycle config key `efficiency`; lowest tier by default.

Each record is a lesson (`source: efficiency`) whose target is the opening or
tool that should have prevented it. It joins patterns with its cost, like any
other. The usual preferred fix is mechanism 2: supply the fact.

Steps 1 and 2 run as each session ends. Step 3 runs in daily batches under the
daemon, within `efficiency.daily_budget`.

### 6. Verification

**Version stamp.** Every conversation records a `context_version`: a hash of
the fragments, role doc, skills, guidance and overlay commit in its opening. A
`context_versions` table lists what each hash contained. Without this nothing
else here can be checked.

**Measures**, per phase, per context version:

- first-pass clean review rate (the headline number),
- new findings in round 2 or later, split fixer-introduced and reviewer-missed,
- reviewer noise (findings rejected as wrong),
- outside findings per PR, by origin phase,
- send-backs by target phase,
- tokens and turns per phase.

**Replay, before merging.** A corpus of past misses (`improvement_cases`): the
repository, the base and head commits, and the finding made later. A change to
a reviewer is replayed against the relevant cases in a detached checkout: does
the new reviewer catch the miss, and does it add noise on cases that were
clean? Reviewers are read-only, so this is cheap. It runs as a check on the
process-review node. Implementation and design changes cannot be replayed
cheaply; they rely on the watch.

**Lifecycle replay, for changes replay of a reviewer cannot test.** A change
to design, planning, implementation or fix guidance is tried by running a
finished node again: the same ticket and obligations, a detached checkout at
the node's original base commit, the phases under test with the candidate
context, and no pull request, no push and no ticket. Nothing reaches GitHub or
Linear. The result is compared with what the original run produced and with
the kickbacks it later received: does the new run avoid them?

A replay must not be able to see the answer. `improve-review` solved this and
its method is the one to use (its `replay-prep` and `replay-run`): the
checkout is built so that every repository's refs reach only the point in time
being replayed (the superproject, the submodule under review at the reviewed
commit with `origin/main` at its merge base, the other submodules at their
`main` as of that commit), so the agent has real history but the later fix
does not exist for it; the expected findings are kept outside the checkout;
and the run happens in a container with none of the user's credentials or
other checkouts, so it cannot fetch what was withheld. Lifecycle replay costs
a real run per node, so it is started by the user for a chosen change
(`tod-cli improve replay`), not on every change.

**Watch, after merging.** Once `watch_nodes` nodes (default 10) have run on the
new version, tod compares the pattern's rate and the measures to the version
before, and writes the verdict on the ledger row: `confirmed`, `no_effect` or
`regressed`. `regressed` files a lesson that proposes the revert, with the row
attached. `no_effect` leaves the text in place but marks its size as
reclaimable.

Volume is low, so verdicts are directional, not statistical. That is one more
reason changes are gated on patterns and not single cases.

## Five targets

A pattern's target decides where its change lands:

1. **tod's code**: a check, a mechanical step, context tod supplies.
2. **tod's own context and prompts**: `media/context/`, `assets/process/`,
   `assets/skills/`.
3. **The project's agent docs**: the overlay, below.
4. **The operator skills**: the shepherd skills and agents in `.claude/`.
5. **The improvement process itself**: its attribution and analysis prompts,
   pattern matching and thresholds, from what a re-mine finds (see "Mining a
   range again, as an audit").

All five use the same patterns, ledger, budget and verification.

## The project overlay

tod keeps its own copy of each project's agent documentation, changes it
freely, and puts it into every worktree it makes. Nothing is pushed to the
project to make a change.

### Storage

`<data root>/agent-docs/<owner>-<repo>/`, a local git repository that holds
only agent docs. Its layout mirrors the project's:

```
CLAUDE.md
.claude/skills/<name>/SKILL.md
flagship/CLAUDE.md              # a submodule, as a plain directory
flagship/.claude/skills/...
overlay.toml
```

`overlay.toml` records, per repository (the superproject and each submodule),
the project commit the overlay was last reconciled with, the paths tod removed,
and which paths count as agent docs (default: `CLAUDE.md`, `AGENTS.md`,
`REVIEW.md`, `.claude/skills/**`, `.claude/agents/**`).

It is git because git gives history, revert, a commit id for the version stamp,
and three-way merges with the project.

### Structure

Overlay skills take the same shape as tod's own guidance: one file per lens or
topic, each with `applies_to {paths, terms}`, so guidance selection inlines
only what a change needs. The project's one large skill is split along the
category list it already has. The triggers are themselves a target the
improvement process tunes (mechanism 3).

### Seeding

Once per project: copy the agent docs from the project's default branch into
the overlay, record the commit, then split by lens as the first process-review
change, with no change in content so the measures have a clean baseline.

### Applying it to a worktree

When tod makes a worktree, and at the start of a session when the overlay's
commit has changed since it was last applied (never during a session):

1. Copy the overlay's files over the worktree's, in the superproject and each
   submodule. Delete the paths `overlay.toml` lists as removed.
2. Mark every tracked path touched as `skip-worktree` in that worktree's index,
   so `git status`, `git add -A` and `commit -a` leave it alone.
3. Add the new, untracked paths to the repository's `info/exclude`.

This runs through `Workdir`, so it is the same on this machine, in a dev
container and in a cloud sandbox. The checks' files fingerprint leaves overlay
paths out, so an overlay update does not make every check stale.

There is no further guard. If an overlay file reaches a pull request, the user
sees it and has it removed.

### Skills, shown only when expected to be needed

An agent's context never carries a list of the skills that exist. Claude Code
and Codex put each skill's description in every session unless the skill opts
out, and Claude's opt-out (`disable-model-invocation`) also stops the agent
from running it. The overlay takes control of both halves:

- **Never listed.** Every overlay skill is written with the opt-out. There is
  no always-visible set and no index of names in the opening.
- **Given when expected to be needed.** A session is given a skill in two
  ways only: its phase's lifecycle config names it, or guidance selection
  picks it for this change from its `applies_to` paths and terms. Either way
  the session gets the skill's text, not a description of it.
- **Runnable when something asks.** When a prompt, another skill or the user
  says "run the X skill", the agent runs `tod-cli skills show X`, which prints
  the text to follow. This does not go through the agent CLI's own skill tool,
  so the opt-out does not block it, and it is the same on Claude and Codex.
  `cli/intro` gains one line saying so.
- **Still the user's.** The user can invoke any of them by name in a
  terminal handoff.

A session that needed a skill it was not given shows up in the efficiency
review as `avoidable_research` (it went looking) or as a kickback (it did
without). That is the evidence that tunes the triggers; a skill given and
never used is the evidence for removing it from a phase. The budget counts
what is given.

### How it travels

One function, `overlay::ensure`, brings a place up to date. It compares the
overlay commit recorded in the worktree with the current one and, when they
differ, copies the difference and applies it (the three steps above). It works
through `Workdir`, so it is the same for this machine, a dev container and a
cloud sandbox. It is called from:

- making a worktree;
- the environment actions of a location (the runner menu's **Sync now** and
  **Reset environment**), which is where an out-of-date place is brought
  current on request;
- the start of a session, where it is only the commit comparison unless
  something changed. Without this a long-lived worktree would keep running
  old docs until someone thought to sync it, and the version stamp would have
  to record docs that differ from the current ones.

The version stamp always records the overlay commit actually in the worktree,
never the one that should be there.

For cloud sandboxes the overlay and the `tod-overlay` script are also baked
into the **tod golden** (the tod-specific golden, not the workspace golden
other people fork). A change to the overlay starts a rebuild and redeploy of
the tod golden, so a new fork normally already holds the current overlay and
`ensure` finds nothing to do. A fork made while a rebuild is in progress is
brought current by the same `ensure`. The workspace golden is never touched.

The overlay repository itself lives in the data root and is copied wherever
the data root's other files are copied; it needs no syncing of its own.

### Merges

A merge of the base that changes an overlaid file fails on a `skip-worktree`
path. tod writes one script beside the overlay in each worktree's git
directory, `tod-overlay`, with three commands:

- `lift`: clear `skip-worktree` and restore the project's own files,
- `apply`: the three steps above,
- `merge <ref>`: lift, merge, apply.

tod's own merges call `merge`. The codebase rules given to every agent say to
use it instead of `git merge`. A `post-merge` and `post-checkout` hook runs
`apply` when a worktree is found lifted, so a crash between the steps mends
itself.

### Tasks that edit the project's agent docs

A node setting, **Agent docs: project's own**, turns the overlay off for that
node. Its worktree holds the project's files, the agent edits and commits them
as normal work, and the pull request carries them.

So this does not confuse the measures: that node's sessions are stamped with
no overlay and are left out of overlay comparisons, and when the change merges
it reaches the overlay the same way any project change does, below.

### Following the project

A periodic pass fetches the project and diffs the agent-doc paths between the
commit in `overlay.toml` and the default branch. When something changed, a
session merges it into the overlay with three versions in hand (the reconciled
commit's, the project's, the overlay's), writes a ledger row for what it took
or declined and why, and advances the recorded commit.

### Proposing changes back

Seldom, and periodic. A review looks at overlay changes whose ledger verdict is
`confirmed` and whose improvement is large enough to show. When there are some,
it files one suggestion: a pull request against the project that maps those
changes back to the project's layout, with the measures as its case. Nothing is
opened until the user accepts it.

## One process

Three improvement efforts exist already, each with its own store, its own
loop and its own idea of a version. This replaces all of them. When it is
built they are gone, and their work happens automatically.

| Today | What it has | Replaced by |
|---|---|---|
| `improve-review` (its own repository, `~/dev/tools/improve-review`) | Mines Greptile findings the team acted on, replays PRs through the reviewer in a container without letting it see the fix, judges catches and misses, a `candidate/` mirror of the review files, a surface hash, a repeat-miss queue, `promote` | Outside findings captured live; **replay** (section 6), with its method kept; the overlay (`candidate/` is its seed); the context version; the watch; proposing changes back |
| `review-shepherd-runs` (`.claude/skills`) | Finds shepherd transcripts, profiles them with `digest.py`, `reviews.md` of open findings, `history.md` | **Reviewing the shepherds** (below): every run reviewed with no one asking, egregious behavior flagged at once, the rest into patterns |
| The shepherd ledger's gap list (`<root>/shepherd/ledger.db`) | Gaps in tod itself, found by shepherds | Lessons whose target is tod's code, filed by the shepherd with `tod-cli lessons add` |
| `usage.py`, `usage_all.py`, `burn.py`, `tod-cli stats`, `lesson_stats` | Token and cost figures, computed five ways | One measures module, by phase, platform and context version |
| `improvement-log.md` (frozen), `shepherding-learnings.md` | Prose findings | Nothing; a mining run may import them |
| Lessons and the process review (in tod) | 126 lessons, all still `new`: the review has never run on the live root | Kept: the spine everything attaches to |

**The shepherd stays, as one function of this system.** `shepherd-manager`
remains a skill the user starts and stops to move nodes along. Its review does
not go away; it stops being a separate skill someone has to remember to run
and becomes part of this process (next section).

### Reviewing the shepherds

Every shepherd run is reviewed: the manager's session and each `cli-shepherd`
and `ui-shepherd` it started. The questions are the ones
`review-shepherd-runs` asked (accuracy, efficiency, robustness), answered by
the same machinery as everything else, at two speeds.

**Right away: egregious behavior.** Some things must not wait for a pattern.
tod checks each shepherd session as it runs and when it ends, mechanically
where it can:

- a hard rule broken (`shepherd-common/hard-rules.md`): a write to the live
  root outside the ledger, a node moved past a gate or to `pr_review`, a push
  or PR edit by the shepherd itself, a node touched that it did not hold;
- a claim not backed by a check (a fix reported deployed or verified with no
  command that verified it);
- runaway cost: tokens or wall time far past the run's norm, a long idle gap
  with nodes open, the same failing command repeated;
- an action the user reversed or corrected.

Each is a lesson marked `urgent`. An urgent lesson skips the pattern
threshold: it is shown to the user at once as a request on the improvement
node, with the evidence, and for a rule broken in a run still going the
manager is signalled through the ledger to pause that shepherd. The fix is
still a ledger change, reviewed like any other; what is immediate is that the
user knows and the damage stops.

Urgent is not only for shepherds. The same mark applies to any session: a
lifecycle agent that pushes unreviewed work or burns through a budget is the
same kind of event.

**Over time: patterns.** Everything else a shepherd session shows goes the
ordinary way: the efficiency review (section 5) profiles and samples it, its
corrections by the user and its self-corrections are lessons, its empty
visits and churn are measures, and all of it accumulates into patterns whose
target is the shepherd skills and agents. Those change through the process
review, with the ledger, the budget and a verdict. Changing a shepherd skill
retires running shepherds when deployed, so their changes are batched into
one per review, as `review-shepherd-runs` already required.

The gaps a shepherd finds in tod itself are lessons whose target is tod's
code, filed with `tod-cli lessons add`. The assignment ledger keeps active
gap IDs and fix status to dispatch fixers and wake blocked nodes on deploy.

### How the user reaches it

This is a part of the application, with the usual three kinds of touch point.
Each capability is a command first; a skill, where there is one, is a thin
wrapper that runs the command and then talks about the result.

| Capability | Command (runs alone, prints a report) | Skill (an agent runs it, then discusses) | App |
|---|---|---|---|
| Mine a date range | `tod-cli improve mine` | `improve-mine` | Lessons dialog, **Mine a date range** |
| See patterns, the ledger, measures | `tod-cli improve status`, `patterns`, `ledger`, `stats` | `improve` | Lessons dialog |
| Start a process review now | `tod-cli improve review` | `improve` | The run node |
| Replay a change | `tod-cli improve replay` | `improve` | |
| Shepherd nodes | (the shepherd's own scripts) | `shepherd-manager` | |

A skill holds no logic the command lacks. The user who wants only the report
runs the command; the user who wants to ask questions about the result runs
the skill, and the agent answers from the same data with the same commands.

What runs with nobody asking: capture and attribution of kickbacks, the
session efficiency review, pattern matching, the process review when due, the
watch, following the project. What runs only when the user starts it: mining,
lifecycle replay, proposing changes back.

## Mining

Mining runs the same analysis over a past date range: the kickback
attribution and the session efficiency review, on data already on disk.

**It runs only when the user starts it.** Nothing mines, re-mines or
reprocesses old data by itself, on a schedule or otherwise. What is built is
the tool; running it over the history is the user's choice, and so is how
much to spend (`--budget` on each run).

What is on the live root to mine, read on 2026-12-09:

| What | How much |
|---|---|
| Nodes with lifecycle sessions (since 2026-09-22) | 82 |
| Conversations | 4,045 (review 1,346; evaluate 588; phase 466; fix 321; implementation 275; verification 257; pr 254) |
| Review findings | 1,035 (742 fixed, 183 left, 64 rejected, 45 open) |
| Send-backs | 59 |
| Sandbox session transcripts kept (`sandbox-sessions/`) | 2,096 files, 2.0 GB |
| Host session transcripts (`~/.claude/projects`) | 3.1 GB, all projects |
| Greptile findings mined by `improve-review` | 253 on 210 PRs, 40 judged in replay |
| Shepherd ledger history | 1,901 records |

Two numbers already say where a first run would look. Of the token usage tod
recorded, review sessions read about 3.2 billion cached tokens, more than
every other protocol together (about 1.9 billion). And of 77 nodes that were
reviewed, 25 had a single lead review session; twelve had more than thirty.

### What is missing from old data, and what stands in

| Missing | Stand-in |
|---|---|
| Context version on each conversation | An **era**: the tod commit deployed when the conversation started, from its date and `main`'s history. Coarser, enough for before and after |
| Usage on every conversation (2,171 rows for 4,045 conversations) | Token counts read from the transcript where one exists |
| Stay boundaries for early review rounds | `node_timeline` where it has them, else gaps between sessions |
| Finding scores before schema v117, the reviewer before v105 | Left empty; those findings still count for fault and cause |
| Commits of branches that were never pushed | Blame is skipped; the finding goes to the attribution session |
| Transcripts of sandboxes deleted before collection | Nothing; the conversation's turns in `tod.db` are used for what they hold |

Every backfilled lesson is marked `backfill` with its era, so it is never
mistaken for a measured, versioned one.

### The passes

1. **Mechanical, the whole range, no model.** For every node: review sessions
   per stay, later-round findings blamed against fix commits, rejected
   findings, findings by lens, rule and root cause, send-backs, quick fixes
   that escalated, tokens and turns per session. For every transcript: the
   `digest.py --stats` profile. This yields the baseline measures by era and a
   ranking of where the cost went. It is cheap and runs first.
2. **Import.** The 126 lessons already recorded, `improve-review`'s findings,
   verdicts and analyses, the open findings in `reviews.md`, the shepherd
   ledger's open gaps, and the two prose logs.
3. **Attribution, sampled.** The same sessions as live (section 1),
   costliest nodes first, until the run's budget is spent.
4. **Session efficiency, sampled.** Section 5's three steps over the range:
   profiles and cross-session counts for every session, the reading step on
   the worst outliers and a random sample.
5. **Patterns, over everything at once.** This is what history gives that
   day-one running cannot: patterns arrive with many cases already.

### Old evidence about text that has since changed

A lesson from October may describe a prompt that was rewritten in November.
For each pattern a mining run checks whether its target changed after its
latest case (`git log` on the target). If it did and no case follows the
change, the pattern is recorded `resolved` with that commit as its ledger row,
which also seeds the ledger with what was already tried. If cases continue
after the change, that earlier change is recorded as `no_effect`. Both keep
the first process review from repeating or reversing past work.

### Mining runs

The command, which the user can start at any time, over any date range, as
often as wanted:

```
tod-cli improve mine --from 2026-09-22 --to 2026-12-09
    [--node <slug>]... [--under <parent>] [--platform claude|codex]
    [--passes mechanical,import,attribute,transcripts,patterns]
    [--budget <dollars>] [--then review] [--dry-run]
```

The `improve-mine` skill wraps it for when the user wants to discuss the
result, and the Lessons dialog has it as **Mine a date range**. A run is a
row in `improvement_runs` (kind `mine`; what the live process captures is kind
`live`): its range, scope, passes, spending cap, miner version, what it
spent, and its counts. It runs under `tod-agentd`, so it goes on with the app
closed, shows its progress in the dialog, and can be stopped and resumed.
`--then review` hands the eligible patterns straight to a process review;
without it the run ends at its report and the user decides.

**A run never duplicates.** Every kickback has an identity (`event_key`: the
finding, the send-back, the session and what was noticed in it). A run that
derives a kickback already recorded compares the two; it does not write a
second lesson. So the same range can be mined any number of times.

**Each run's report** says, per pass, what it derived and how each item
compares with what was already known (next section), then the patterns that
are new or changed, ranked by cost.

### Mining a range again, as an audit

Mine a range the live process already covered (the user's choice, like any
run), and it should find nothing new: everything in it was captured, attributed, matched to a pattern and,
where it mattered, acted on. Whatever a re-run does find is a defect in the
improvement process itself.

| The re-run derives | It means | What happens |
|---|---|---|
| A kickback already recorded, same fault and cause | Nothing | Counted as `known` |
| A kickback never recorded | Live capture leaked | A lesson against the improvement process, cause `capture_gap` |
| A recorded kickback, different fault or cause | Attribution is unstable | Counted; a high rate is a lesson against the attribution prompt |
| A case of a pattern that a `confirmed` change addressed, dated after that change | The change did not hold | The pattern reopens; the ledger verdict drops to `no_effect` |
| An eligible pattern the live process never formed | Pattern matching missed it | A lesson, cause `pattern_gap` |
| A pattern eligible for a change that the live review passed over | Prioritising missed it | A lesson, cause `passed_over` |

The run's headline is its **audit count**: items in every row but the first.
The target is zero.

This makes the improvement process a fifth target. Its attribution prompt,
its transcript analyzer, its pattern matching and its thresholds are changed
through the same ledger, by the same process review, from these lessons.

Two things keep the audit honest:

- **Model passes vary from run to run.** The mechanical pass must reproduce
  exactly; any difference there is a bug. The model passes are compared at the
  level of fault, cause and pattern, never wording, and the instability rate
  is reported so a noisy attributor is seen as noise and not as findings.
- **A better miner finds more.** Each run records its miner version. The
  report separates what is new with the same miner (a real leak) from what is
  new because the miner improved (expected, and worth a wider re-mine).

### What a mined range leads to

A run ends at its report and its patterns. From there the ordinary process
takes over: the patterns are in the one store, and the next process review
(or one started with `--then review`) ranks them with everything else. A
first review after mining a long range will have many eligible patterns at
once; it takes them in cost order over several runs, within the budget, and
the user approves each run's node as always.

## Agent platforms: Claude and Codex

tod runs both every day (on the live root: 3,737 Claude conversations and 307
Codex ones, Codex since 2026-11-14). Everything above applies to both, which
needs four things.

**One session model, a reader per platform.** The efficiency review, the
mechanical profile and the miner never read a transcript file directly. They
read a normalized session: messages, reasoning, tool calls and their results
(ok or error, size), usage, compactions, timestamps. `tod-agent` holds one
reader per platform, chosen by `conversations.platform`:

| Platform | Transcript | Found by |
|---|---|---|
| Claude | `~/.claude/projects/<cwd>/<session>.jsonl` | `conversations.agent_session_id` |
| Codex | `~/.codex/sessions/<date>/rollout-*.jsonl` | the session id in its `session_meta` record |

A new platform (Cursor, when wanted) is a new reader and nothing else.
`digest.py` reads only Claude today; its profile moves onto the session model.

**Tool calls in common terms.** Each platform names its tools differently.
The reader maps them to classes (read, search, edit, shell, `tod-cli`,
subagent, other) so "searches before the first edit" means the same thing on
both.

**Where the files are.** On this machine they are in the agent's own
directory. From a container or sandbox they must be collected before the
place is removed: `sandbox-sessions/` does this today, and collection must
cover Codex's directory as well as Claude's (it may cover only Claude's now; tod's Codex support is
being completed separately and this depends on it). A transcript that was never collected is recorded as missing on
its conversation, not skipped silently.

**Platform on every record.** A lesson carries the platform and model of the
session it came from. The context version includes them. Then:

- a pattern is **shared** when its cases come from both platforms, or
  **platform-specific** when they come from one. A shared pattern's change is
  verified on each platform separately, since a rule that helps one may not
  help the other;
- measures, budgets and verdicts are kept per platform. The two are never
  pooled into one before-and-after;
- replay runs the reviewer on the platform the change is for;
- the same phase on the same kind of task, compared across platforms, is a
  measure of its own, and feeds the lifecycle config's choice of model per
  phase, which is one of the things the process may propose changing.

**The overlay serves both.** Claude reads `CLAUDE.md`, Codex reads
`AGENTS.md`, and each has its own skills directory. The overlay keeps one
source for content both should have and writes both files from it when it is
applied, so the two never drift; text only one platform needs is marked as
such in the source. The budget counts each platform's opening on its own.

## Settings

Every choice that might be revisited is a setting, not a constant.

Under `process_review` in the settings file:

```yaml
process_review:
  parent: <node>
  min_nodes: 3              # a pattern must span this many nodes
  pattern_window_days: 90   # cases inside it set a pattern's rank
  pattern_min_cost_tokens: 10000
  max_patterns: 4
  watch_nodes: 10           # distinct nodes on each side, per platform
  watch_change_percent: 20  # directional relative change for a verdict
  attribution:
    max_findings: 10        # per attribution session
  efficiency:
    sample_percent: 5       # ordinary sessions read, besides outliers
    daily_budget: 5.00      # dollars, for the reading step
  budget:
    step_percent: 5         # growth allowed per run, per target
    max_tokens:             # grown guidance per phase opening
      design: 12000
      review: 16000
      active: 8000
      fix: 12000
    max_rules: 150          # distinct rules in the grown guidance; warn at 100
  overlay:
    follow_every_hours: 24
    upstream_review_days: 30
    upstream_min_effect_percent: 30
```

Models and effort are in the lifecycle config, like every other session's:
keys `attribution` and `efficiency` (lowest tier, low effort by default) and
`process_review` (as today).

## Work items

In build order. Each is useful alone. Running a mining pass over the real
history is not a work item: the tool is built and tested on a small range,
and the user runs it.

1. **Session readers.** The normalized session model in `tod-agent` with the
   Claude and Codex readers, tool classes, and the locator for host, container
   and collected sandbox transcripts. Collection covers both platforms.
2. **Version stamp and measures.** `conversations.context_version`, the
   `context_versions` table, one measures module by phase, platform and
   version (replacing the usage scripts), the baseline sizes.
3. **Kickback capture and mechanical attribution.** Lesson fields
   (`origin_phase`, `missed_by`, `cause`, `platform`); later-round findings
   blamed against fix commits; rejected and upheld findings; outside findings.
4. **The attribution session.** Per review round at the end of a stay;
   outside findings in `learn`; lifecycle config key `attribution`.
5. **Session efficiency review.** The profile and cross-session counts on
   every session; the sampled reading step; lessons of source `efficiency`.
6. **Patterns.** `improvement_patterns`, matching, cost, the rolling window,
   the threshold; the process review takes patterns in place of fresh groups.
7. **Ledger and budget.** `improvement_changes`, the ledger in the review
   session's opening, mechanism order, the budget check on the node.
8. **Mining.** `tod-cli improve mine` over a range and scope,
   `improvement_runs`, resumable under the daemon, eras for unversioned data,
   the changed-since check, the report; the `improve-mine` skill.
9. **The audit comparison.** Re-mining a covered range; the audit count; the
   improvement process as a target.
10. **The overlay.** Storage and seeding from `improve-review`'s candidate
    mirror; `overlay::ensure` and the `tod-overlay` script; unlisted skills
    and `tod-cli skills show`; both platforms' files from one source; the
    node setting; the tod golden rebuild on change.
11. **Following the project.** The periodic diff and merge session.
12. **The watch.** Verdicts on ledger rows, revert proposals, reclaimable
    size.
13. **Replay.** `improvement_cases`; `improve-review`'s replay method moved
    into tod as the reviewer replay check and as lifecycle replay.
14. **Reviewing the shepherds.** The hard-rule and runaway checks, urgent
    lessons and the pause signal; shepherd sessions in the efficiency review;
    gaps and guidance findings as lessons; manual review and usage scripts
    retired. The assignment ledger still coordinates active gap fixes.
15. **Proposing changes back.** The periodic review and its suggestion;
    `improve-review` retired.
16. **The view and the `improve` skill.** Mining runs, patterns, the ledger,
    the budget and the measures in the Lessons dialog
    (`doc/ui/self-improvement.md`).

## Decided

- Mining and re-mining run only when the user starts them. No jump start is
  part of this work.
- Lifecycle replay reruns finished nodes from their base commit. No new
  tickets or pull requests are made for testing.
- Cloud sandboxes get the overlay from the tod golden, rebuilt when the
  overlay changes.
- Attribution runs on the lowest model tier by default, per review round, ten
  findings at most; all of it in settings.
- Transcript collection must cover Codex as well as Claude.
- The overlay is kept current in a place by one function, called when a
  worktree is made, from the location's environment actions and at session
  start. Its repository is copied with the data root's other files.
- Agents are never given a list of skills: only the text of those expected to
  be needed, and any other by name on request.
- Shepherd runs are reviewed by this process: egregious behavior at once,
  the rest through patterns.
- One overlay file reaching a pull request by mistake is acceptable; there is
  no push guard.

## Open questions

- None open. The budget's starting values are judgment from thin evidence;
  the first measured baseline (work item 2) is the moment to revisit them.
