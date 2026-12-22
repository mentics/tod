# Who is next: the one answer to "what is this node waiting on?"

Status: built, apart from the parts listed under "Build order".

Every node that is not `done` is in the same position: **something has to
happen before it moves, and some actor has to make it happen.** The app must
answer that for every node, in every phase, in one place, and show it so the
user can tell at a glance:

- what is waiting on **me** (what I do next),
- what is waiting on **others** (who, and for how long, so I can go ask),
- what is **being worked** right now (nothing for me to do),
- what is **done**.

This is orthogonal to the lifecycle phase. `pr_review` can be on the agent
(fixing a thread), on others (a reviewer has not looked), or on me (the
agent gave up); so can `merged` → `released`, `planning`, and the rest.

## The model

```rust
/// Who has to act for the node to move. Derived, never stored.
pub enum NextActor {
    /// Automated processing for the node is in progress (an agent turn, a gate check, a runner step). Nothing for the user to do.
    Working { what: WorkKind, since: i64 },
    /// The user has to do something; the node will not move until they do.
    You { why: YouReason, since: i64 },
    /// Someone or something else has to act. Resolves without the user.
    Others { wait: ExternalWait },
    /// Terminal. The `done` phase has this one state.
    Done,
}
```

Four actors, no fifth. Anything that needs the user is `You`, whatever the
cause; the cause is a sub-state (`why`), not another actor.

### `You`: the user must act (sub-states)

| `YouReason` | Today's source |
|---|---|
| `Request` | `attention` items: decisions, blocked/partial plan steps (never findings: tod and the agents settle those) |
| `Permission` | pending permission (`NeedsHuman::Permission`, the conversation's pending permission) |
| `Failed { error }` | agent turn failed, the runner failed, **or a transient wait ran out of retries**; also anything broken that retrying cannot fix (GitHub auth failed, sandbox gone) |
| `Stopped { reason }` | `NeedsHuman::{NoPlan, NoProgress, EvaluationStuck, PrStuck, PrBlocked}`, budget spent |
| `Paused` | the user paused the runner |
| `NotStarted` | work remains, nothing running and nothing asked: the node needs someone to start it |
| `DraftReady { detail }` | the draft meets every ready criterion: nothing left for an agent, every check clear, every bot satisfied, every prerequisite released, and no look at GitHub failing. `pr_draft` records the wait `github:pr:<n>:ready_for_review` (or `:review_requested` once open, for a reviewer); `next_actor::is_draft_ready_spec` reads it. Only the user marks it ready and asks a reviewer |

`Failed`, `Stopped`, `Paused` and `NotStarted` are all "the user has to take
an action to move it", so they are `You`, and they count everywhere `Request`
counts (the tree badge, the filter, Alt+Q). Today they do not: `attention`
covers only requests, so a failed or stopped node is invisible to Alt+Q.

### `Others`: someone or something else must act

```rust
pub struct ExternalWait {
    pub kind: WaitKind,
    /// Who, when known: a reviewer's login, the checks' name, the
    /// dependency's title. Shown so the user can go and ask.
    pub who: Option<String>,
    pub detail: Option<String>,
    pub since: i64,
    /// When the app looks again, when it polls.
    pub next_check_ms: Option<i64>,
}

pub enum WaitKind {
    HumanReview,
    BotReview,
    Checks,
    Merge,
    Release,
    // `Dependency { node }` (another node must finish first) is not built:
    // the outline has no node-to-node edge yet. See "What the code says".
    /// A service could not be reached and the next look is expected to
    /// work: a short, bounded retry. Not a state of the process: it exists
    /// only until the retries run out.
    Retrying { service: String, attempt: u32, max: u32, error: String },
}
```

- **Retrying** is the "temporarily unavailable" case. It covers errors the
  caller classifies as transient (timeout, 5xx, rate limit, connection
  refused) and nothing else. Broken things (auth failed, 404, a
  sandbox that no longer exists) are never retried: they are `You::Failed`
  at once, naming what failed and why ("Errors are never hidden"). After
  `max` attempts a retrying wait becomes `You::Failed` carrying the last
  error. The retry count and next try live on the wait row, so a restart
  does not reset them.
- **Dependency** needs the outline to know that node A waits for node B.
  Whether that edge exists today is unchecked; see the open questions.
- **Scheduled** and **stale** are not states. Scheduled GitHub looks are
  just `next_check_ms` on an `Others` wait. Staleness is an age threshold
  applied when drawing (see "Showing it"), with nothing recorded.

### A `done` node whose sandbox could not be deleted

`done` is `Done` except while the daemon's automatic delete of the node's
sandbox has failed (`tod_store::node_problems`, kind `sandbox_retire`). A
failure that looks temporary (Blaxel not ready or unavailable, a timeout, no
network: `tod_sandbox::blaxel::error_is_transient`) is `transient`: the node
is `Others` with the error (it needs nobody, since the daemon's next pass, every
minute, tries again, but a running sandbox must not read as finished). Any
other failure (the checkpoint refused, a 4xx, a lost sandbox) is not retried:
the node is `You::Failed` with the error, once (the record does not change
again until something does, so a deferral holds). Deleting the sandbox from the
menu clears it.

### `Working`, `Done`

`Working` is a conversation running or an autopilot run in an agent turn.
A run that is only polling GitHub for a bot or CI is **not** `Working`: it is
`Others` (the agent is not working, the bot is). That fixes a wrinkle in
`RunnerStatus::Running { next_poll_ms }`, which today shows a polling run
as running.

### Precedence

When more than one holds, the first of these wins (as built in
`tod_core::next_actor`, `derive`):

1. `lifecycle == done` → `Done`.
2. A permission is pending → `You` (a running agent behind it is stuck on it).
3. Automated processing is live (it holds a fresh activity lease) → `Working`.
   Processing wins over open requests and a stale outcome, as `RunnerStatus`
   already did: the node is moving, and the run's own result replaces them.
4. A request is open → `You`.
5. The last run failed, stopped, or was paused → `You`: the run state's
   `stopped` row, else the heartbeat's reason or the saved run. This beats a
   pending wait, so a failure is never hidden behind one. (A `starting` row
   sits here too: `Working` for 150 s, then a failure.)
5a. Parked on an open incident (`tod_store::incidents`, `doc/lifecycle/incidents.md`)
   → `Others`, `who` = the incident and its node count ("GitHub auth failing,
   12 nodes"), the next probe as the next check. After the run-end check,
   before the waits: a shared cause is not the node's own failure.
6. A pending external wait → `Others`.
7. Otherwise → `You::NotStarted`. Nothing is ever "idle": a node with no
   actor is a node nobody has been told to move.

## One implementation

There are three overlapping answers today. They collapse into one.

| Today | Becomes |
|---|---|
| `tod_core::attention` (user-only, batched, durable) | stays as the **detail** of `You::Request` (the items to answer). It is no longer the "is it waiting" test. |
| `tod_core::runner_status::RunnerStatus` (one node, part in-memory, part derived) | **replaced** by `NextActor` for "who". What remains of it is runner controls only: is there a runner, is it paused, what the split button does. `or_scheduled`, `github_wait` and the `Awaiting` variant go into `Others`. |
| `NeedsHuman` / `Outcome::{Waiting, Stopped, ...}` (a run's outcome) | stays as the run's own report. It is **mapped** into `NextActor` in one place, not re-mapped by each view. |
| `tod_store::waits` (`github:*` rows, `due_at`, `detail`) | the durable record of every `Others` wait, including `Retrying` (attempt, max, last error) and `Dependency`. |
| `cloud_sync`'s "attention or pending waits" check | asks `NextActor` |

The module: `tod_core::next_actor`, with

```rust
pub fn for_nodes(conn: &Connection, ids: &[Uuid], runs: &RunSnapshot)
    -> Result<HashMap<Uuid, NextActor>>
```

batched like `attention::for_nodes` (no per-node round trip), computed off
the UI thread on every store change by what is now `unified/attention_feed.rs`,
and read by every view. The single-node task panel calls the same function
with one id.

**It must not depend on what is in this process's memory.** Runs are hosted
by `tod-agentd`, on other machines, or in the cloud, and the app restarts, so
an outcome that lives only in `Live` is lost. The last run outcome per node
(or what it implies: the failure, the stop reason, the wait) needs to be
read from the store or from agentd's persisted state. To confirm which of
those already persist before building (open question 2).

## Showing it

The point of the feature. Everything below reads `NextActor`; no view
derives its own.

1. **Tree row badge**, one per row, colored by actor and always present
   (a row with no badge means "done"):
   - `You`: the accent color, with the reason and the age ("needs answer ·
     2h", "failed · 14m", "stopped · budget", "not started").
   - `Others`: muted, with who and age ("Maria's review · 2d", "checks ·
     6m", "retrying GitHub 2/5").
   - `Working`: the working indicator and activity ("verifying · 6/7").
   - `Done`: nothing, or a check.
2. **Summary strip** above the tree: `3 on you · 5 on others · 2 running`.
   Each count is a filter button. Counts roll up: a parent shows its
   subtree's counts, so a collapsed branch still says whether anything in it
   is on me.
3. **Filters and sort**: "On me", "On others", "Running". Sort "waiting
   longest" works within each. Today's "needs you" filter becomes "On me".
4. **Alt+Q** walks nodes whose actor is `You`, longest first, as before, now
   including failed, stopped and not-started nodes.
5. **The "On others" list** groups by `who` (a person, "checks", a
   service) with the age, in selectable text, so the user can see "two
   things are waiting on Maria, the oldest 3 days" and go and ask. This is
   the second half of the goal.
6. **Task panel runner line** renders the same value with its detail
   (`next_check`, the retry count, the error), then the controls: Resume for
   `You::{Paused, Stopped, Failed}`, Check now for `Others`.
7. **Age emphasis**: an `Others` wait older than a threshold (a setting,
   default 24 h) draws its age in the warning color. Nothing is stored and
   there is no stale state.
8. The style guide (`doc/redesign/visual-language.md`) gets one entry per actor
   badge; views use those, never raw colors. Reasons, errors and `who` are
   dynamic text and use `selectable_text`.

## Per phase

The same four actors apply in every phase; what differs is what produces
them:

| Phase | `You` comes from | `Others` comes from |
|---|---|---|
| proposed, design, planning | requests, phase agent asked the user, evaluation stuck | |
| active | blocked or partial steps, no plan, budget | |
| verifying, review | failures to answer, stuck run | |
| pr | PR not ready; the agent handed back | |
| pr_draft | automatic until the ready criteria pass (checks, bots, fixes); then `DraftReady`, the user's turn | checks, bot reviews, while they run |
| pr_review | `PrStuck`/`PrBlocked`, a permission, a thread the agent may not answer | human review, bot review, checks |
| approved, merged, released | failed run, auth broken | merge, release, deploy |
| learn | requests | |
| done | | |

Every phase can additionally be `Retrying` (any service call) and
`Dependency`.

## Build order

**Status: steps 1–6 are built** (step 1 and 2 below, then): the daemon tick
reconciles desired state against leases and clears spent deferrals
(`tod-agentd/src/runners.rs`); `cloud_sync` asks `next_actor`; `NextActorChanged`
is a journey event (`tod-agentd/src/actor_journey.rs`, `doc/journeys/spec.md`);
the tree, summary strip, filters, Alt+Q, defer menu, "On others" panel, chat
decorator and the task panel's runner line read `NodeStanding`
(`tod-ui`: `views/task_list/{actor,standing}.rs`, `unified/attention_feed.rs`,
`unified/panels/on_others.rs`); `RunnerStatus` is gone: what is left of
`runner_status.rs` is `LiveTurn`. The strip's filter is persisted
(`ListWorkingSet::actor_filter`) and the old who-model fields are gone. A human
review's wait names who was asked (`github:pr:<n>:review:<login,team:slug>`,
from the pull request's `requested_reviewers` / `requested_teams`, whose field
names were not checked against a live call), and a pending permission is
`YouReason::Permission`. Not built: a custom date for a deferral (there is no
date input in the app yet).

Step 1 is built: `crates/tod-core/src/next_actor.rs` (types, `derive`, batched
`for_nodes`, tests), with `WaitRepo::list_pending_for_nodes` and
`NodeRepo::get_lifecycle_entered_for_nodes`. Nothing reads it yet.

Step 2 is built in part. Done:

- **Retry fields on waits** (`waits.attempt`, `.max_attempts`, `.last_error`,
  `WaitRepo::record_failure`, `InterviewCommand::WaitFailed`). `Wait::exhausted()`
  is "the user must act". `Retrying` is not a `WaitKind` but a `retry` field on
  `ExternalWait` (the wait still has its kind); a wait whose retries are spent
  or whose error cannot be retried is `You::Failed` with the error.
- **Transient errors are classified** where GitHub errors are made
  (`GithubError::Unavailable` for 429/5xx, `is_transient`, and
  `is_transient_message` for the `String`s `PrFeed` returns, pinned to the
  variants by a test).
- **No swallowed GitHub reads.** The babysitter's two silent paths
  ("pull request not readable; leaving it to the gate", missing credentials) and
  `hold_for_github`'s `Unreadable` now go through
  `autopilot::github_look_failed`, which records the failure on a
  `github:pr:read` (or `github:release:read`) wait and ends the run waiting to
  retry (30 s, doubling, to 10 min; five attempts) or failed with the error.
  A look that reads GitHub again cancels it. `check_now` already reports its
  error to the user at once and is unchanged. Tests that relied on the old
  leniency now use a feed that reads a finished pull request
  (`FinishedGithub`); a run's thread inherits the feed override of the thread
  that started it.
- **Activity leases** (`tod_store::activity`: `node_activity`, `ActivityRepo`,
  `ActivityGuard` with a heartbeat thread, `FleetMutation::Activity*`).
  `next_actor::for_nodes` reads them: a live lifecycle lease is `Working`; a
  lifecycle lease that stopped beating is `You::Failed("processing was lost…")`
  until new work on the node clears it. A chat lease never counts for the
  actor. The local run (`autopilot::local`'s hook) holds a `run` lease while it
  works and lets it go while it waits on GitHub or a person.

Step 2b is built:

- Leases for the other processors: every turn a `ConversationDriver` starts
  holds a passive lease (`ActivityLease`, refreshed from `tick`, ended on every
  path out) of its protocol's kind on the focus node, or a `chat` lease for the
  plain chats (outline chat, chat panel, visual design); `settle_gate` runs
  under `activity::with_lease`. The incoming-changes check is a driver turn, so
  it is covered. If a lease cannot be recorded or ended, the user gets a
  notice in the transcript.
- A run polling GitHub in place (bot review, checks, mergeability) records the
  wait it is polling (`github:pr:<n>:bot-review:<bot>`, `:checks`, `:github`),
  rescheduled each poll and cancelled when the run has work or nothing left to
  wait for. `WaitKind::BotReview` / `Checks`, and `who` = the bot's name.
- Stored deferrals (`node_deferrals`, `tod_core::defer`), the `compute` entry
  point both the app and the daemon read, and `spent_deferrals`.

Not done: `who` for a human review (the requested reviewer's login is not read
from GitHub yet); a pending permission as its own `YouReason::Permission` (it is
a request with reason `access` today).

1. `tod_core::next_actor`: the types and `for_nodes`, with tests per row of
   the precedence list and per `YouReason`/`WaitKind`. Nothing uses it yet.
2. Make the sources durable where they are not (the last run outcome; the
   retry fields on a wait).
3. Switch the task panel's runner line from `RunnerStatus` to `NextActor`;
   delete `RunnerStatus`'s who-variants, `or_scheduled`, and `github_wait`'s
   duplicate.
4. Tree badge, summary strip, filters, Alt+Q, "On others" list, style-guide
   entries.
5. `cloud_sync` and `tod-agentd` read `NextActor` instead of their own
   attention-plus-waits checks.
6. Journeys: record a `NextActor` change per node (a node-scoped table needs
   a `journey_changes` trigger, or a documented reason it has none).

## What the code says (the four open questions, checked)

1. **No node-level dependency edge exists.** The only dependencies are
   between plan steps (`node_plan_step_deps`), inside one node. There is no
   "node A waits for node B", so **`WaitKind::Dependency` is dropped from the
   first version.** A plan step's dependency is the node's own work order,
   not an actor. Add the variant when the outline gets a node edge.
2. **Run state is only partly durable.**
   - Durable: `AutopilotState` in `autopilot/<node>.json` (the last
     `outcome`, the current conversation, the steps), and the `waits` table.
   - Not durable: `RunnerState` (`running`, `pausing`, `live`, the
     in-memory `outcome`) lives in `tod_agentd::runners` and is pushed to
     apps as `Event::Runner`. A late subscriber gets the latest; nothing
     else sees it, and the cloud supervisor keeps its own store.
   - `doc/agentd.md` already plans "desired-state rows" (run / pause / stop)
     to replace inferring "was running" from `outcome: None`. `NextActor`
     should read those rows plus the saved outcome, not `Live`. Until the
     rows exist, `next_actor` reads `autopilot/<node>.json`'s `outcome` (the
     daemon and the app share the data root) and takes `Working`/`Paused` from
     the daemon's `RunnerState` when connected.
3. **There is no retry mechanism, and one place hides errors.**
   - `waits` has `due_at` and `reschedule` ("a poll's next check, with
     backoff") but no attempt count or last error.
   - A GitHub read that fails is swallowed in two places:
     `autopilot/mod.rs` logs "pull request not readable; leaving it to the
     gate" at `info` and returns `Ok(None)`, and `hold_for_github` does the
     same with `GithubCheck::Unreadable`. Neither is shown to the user, and
     neither is counted. That breaks "Errors are never hidden" and is the
     gap `Retrying` closes.
   - Decision: the retry state goes on the **wait row** (`attempt`, `max`,
     `last_error`, schema change), and the one place that reads GitHub
     (`pr_readiness::live` and `check_github`) classifies the error as
     transient or broken. Transient → reschedule with backoff and bump
     `attempt`; broken, or `attempt == max` → the run ends `Failed` with that
     error, which is `You::Failed`. `check_now` already bails with the
     reason instead of hiding it, so it needs no change.
4. **`NotStarted` applies only to nodes with the Lifecycle capability.**
   Lifecycle states exist only on those nodes (`node_lifecycle`); every other
   node has no state to move, so it is never waiting. Among nodes with
   Lifecycle, a new one starts in `proposed` and has a phase agent whose first
   move is to ask what the node is for, so it is legitimately on the user.
   Rule: **`NotStarted` = has Lifecycle, is not `done`, and has no runner
   desired to run and no pending wait.** Make this visible but quiet: it
   counts in "On me" but not in the summary strip's alert count, and a node
   the user parked can be paused (`You::Paused`) to say "not now."
   Whether parked nodes should drop out of "On me" entirely is a product
   call (open).

### What changes in the design above

- Drop `WaitKind::Dependency` (question 1).
- Add `attempt`, `max_attempts`, `last_error` to `waits` (question 3).
- Fix the two swallowed GitHub errors as part of step 2 of the build order
  (question 3).
- Source `Paused`, `Stopped` and `Failed` from the saved outcome and the
  desired-state rows, not from `Live` (question 2).
- `NotStarted` is limited to Lifecycle nodes and quieter in the counts
  (question 4).

## Revisions after review

These supersede anything above that disagrees.

### Scope

Only nodes with the **Lifecycle** capability have a `NextActor`. Other nodes
have none and show nothing in the actor column.

### Naming: `Working`, not "agent"

The actor is the **automated processing** of the node, which is often not an
agent: a gate check (`settle_gate`), an incoming-changes check, a runner step,
a protocol turn. All of them are `Working`. `WorkKind` says which
(`Phase`, `Implement`, `Verify`, `Review`, `Fix`, `Pr`, `Evaluate`,
`GateCheck`, `IncomingCheck`), for the tooltip and the task panel.

### Persistence: push-first, observations carry their age

Two kinds of fact, treated differently:

- **Our own state** (requests, desired runner state, outcomes, deferrals) is
  authoritative and persisted. It is read, not rechecked.
- **Observations of the outside** (a PR's reviews and checks, a release) are
  persisted with `observed_at` and `source` (`push` or `poll`). A restart
  shows them at once, as of that time. The app rechecks on startup only an
  observation that has no live push source or is older than its TTL; with a
  working webhook/orchestrator feed it does not poll at all. Whatever
  receives the push (the daemon, the orchestrator, a separate session) writes
  through the same store path, and the store-change event recomputes
  `NextActor`, so it does not matter where the work ran.

`waits.detail` already holds an as-of description; `observed_at` and `source`
are added beside it.

### Errors are always visible

The rule, from "Errors are never hidden", made structural: **every failure of
anything the node waits on ends in exactly one of two visible states.**

- `Others::Retrying { service, attempt, max, error }`: the error text is on
  the badge's tooltip, in the task panel, and in the "On others" list.
- `You::Failed { error }`: the node is on the user's list, in the failure
  color, with the error.

There is no third outcome. Concretely:

- The two swallowed GitHub reads (`autopilot/mod.rs` "pull request not
  readable; leaving it to the gate" and `hold_for_github`'s `Unreadable`)
  are replaced by recording the failure on the wait. A test fails if
  `GithubCheck::Unreadable` can reach `Ok(None)`.
- **Overdue is derived, not stored.** An `Others` wait whose `next_check_ms`
  passed by more than two intervals with no new `observed_at` (the poller
  itself is dead or stuck) draws "check overdue" in the failure color. That
  catches the silent case where nothing errors because nothing runs.
- The summary strip counts failures separately from requests, so one cannot
  hide among the others.

### `Working` must be proved, not claimed

Today the tree's `lifecycle_running` comes from an in-memory set
(`feed.lifecycle`), and the daemon's "lease" is only a one-run-per-node check
in memory (`runners.rs`); I found no heartbeat. So a node can claim to be
running when nothing is. The fix is to make `Working` **unrepresentable
without evidence**:

- **Activity lease.** Everything that processes a node (an autopilot step, a
  conversation turn, a gate check, an incoming check, a chat turn) takes a
  row `node_activity(node_id, kind, owner, started_at, heartbeat_at)` and
  refreshes `heartbeat_at` every few seconds, from a guard that deletes the
  row on drop. `owner` is the process (app instance, daemon, supervisor).
- **`Working` iff a lifecycle-kind lease has a fresh heartbeat** (three
  missed beats is stale). `NextActor` never reads `Live`, a flag, or a set.
  A node cannot say Working without a lease, because that is where Working
  comes from.
- **Stale leases are reaped into a visible state.** A lease past its
  deadline is deleted and recorded as an event; the node becomes
  `You::Failed { error: "processing lost: <owner> stopped at <time>" }`, or
  is restarted by the daemon if its desired state is `run` (the restart is
  recorded too, so a flapping node shows up).
- **A reconciler** (the daemon's existing 5 s tick) checks desired state
  against evidence: desired `run`, nothing live, no pending wait, no request →
  start it; if that fails, `You::Failed` with the reason. This is the
  "supposed to be running, is not" case.
- The converse (processing with nothing recorded) is caught the same way: a
  lease for a node whose desired state is `stop` is shown and stopped.
- Chat leases (`kind = Chat`) feed only the chat decorator below, never the
  lifecycle actor.

Tests: a node with a stale lease is never `Working`; killing the owner
mid-step produces `You::Failed` within the deadline; a desired-`run` node with
no lease is restarted or fails visibly.

### A node in the cloud: the supervisor's heartbeat, and the click

A node's leases are machine-local, so the app never sees the ones its
supervisor holds in a sandbox. `Working` for a cloud node is proved the same
way, by a synced counterpart: the `cloud_activity` row
(`tod_store::cloud_activity`), one per node, written only by that node's
supervisor. It is made when the autopilot starts, refreshed every 15 s, and
deleted when the run stops, and each write is pushed at once
(`tod_supervisor::beat`). The app derives:

- a row beating within 60 s: `Working { what: Cloud }`;
- a row that stopped beating and was never deleted: `You::Failed`, "the cloud
  supervisor stopped responding" (the sandbox or process died mid-run), the
  analogue of a lost lease;
- an idle row (the wake ended; the row is kept, not deleted) with a `stopped`
  reason: `You::Stopped { reason }`. The supervisor writes the reason in the
  idle beat at the end of every wake (`tod_supervisor::stop_reason`: a stuck
  pull request, a spent budget, an evaluator that was stuck, a permission, a
  stop question answered "Leave it stopped" (`left stopped: ...`), a failed
  supervisor), in plain words with what the user can do. It is cleared by the
  next beat. A wake that finished, only waited, or stopped for a request
  leaves none (the wait row, or the request, says it);
- the node's latest stop question (`tod_core::stop_questions`) answered
  "leave it": `You::Stopped`, naming the question and the answer that resumes
  it (the task panel offers **Resume**, which answers it to continue and
  wakes the supervisor);
- the node's sandbox gone (`cloud_nodes.lost_at`): `You::Stopped`, "its sandbox
  was deleted; Start makes a new one" (or "is gone; a new one is
  made when the node next has work, or Start makes one now");
- an idle row with none of these, or no row: whatever the node's waits,
  requests and last outcome say, as before (a node that finished or waits on
  GitHub is `Others`, not `Working`).

The first word of a wake is a row with `what = "starting"`, sent straight to
the orchestrator before the supervisor seeds its local copy
(`Orchestrator::push_starting_beat`), so the app hears from it within seconds
instead of after a slow seed. The heartbeat thread records each beat on a
connection of its own and pushes only when no sync holds the replica; the
sync's own push carries a skipped beat. "Running in the cloud" in the tree and
the quit dialog (`cloud_sync::working_in_cloud`) is `Working` and nothing else:
being assigned to the cloud, or having no wait or request, proves nothing.

The app also takes a lease of its own, `cloud_start`
(`Work::CloudStart`, "starting in the cloud"), the moment the user clicks Start,
Resume, or Migrate to… on a node whose runner is a supervisor, so the node never reads as waiting on the user while their request
is carried out. It holds it until the supervisor is heard from (a heartbeat,
or any change to the node coming down the feed), pulling every few seconds
meanwhile. If nothing comes within 150 s the click ends in an error saying so;
silence is never taken for success (`cloud_sync::start_in_cloud`).

When the app itself replaces a node's lost sandbox or reinstalls one left on
an older build (at launch, or after a sync brings a lost mark;
`cloud_sync::lost`), it holds a `cloud_repair` lease on that node
(`Work::CloudRepair`, "repairing its cloud sandbox") for as long as the work
takes. Every node's repair runs at once, each on its own thread, so none
waits behind another's.

A supervisor older than this does not beat: its nodes read as before until
"Reinstall and restart" gives them the new one. The orchestrator must be
deployed first (`scripts/deploy.sh`): it refuses a push
carrying a table it does not know, and an app older than the orchestrator
refuses a feed carrying `cloud_activity`.

### The run state: one synced row per node

Beside the heartbeat, whoever runs a node says what it is doing and why in one
synced row, `run_state` (`tod_store::run_state`, schema v91, robustness plan
3.1): `{phase: starting|working|waiting|stopped|done, reason_kind,
reason_text, since, resumable_by, updated_at, writer}`. It is written at every
transition by the cloud supervisor (`tod_supervisor`: `working` with each
beat, then the run's end in the same write as its idle beat), the local
autopilot runner (`autopilot::local`: `working`, `waiting` while it polls
something outside, the run's end), and the app (`starting`, written by
`cloud_sync::record_starting` before anything is sent or seeded, so the node
reads as being started from the click and the 150 s silence is gone). A write
that repeats the same state leaves the row alone, so `since` is when the state
began.

`tod_core::run_state::for_outcome` is the one map from how a run ended to the
row, exhaustive over `Outcome` and every `NeedsHuman` (no wildcard arm: a new
one does not compile until it has a kind, a phase and words). `stopped` rows
carry `resumable_by = you`; `waiting` rows are a request (`attention` shows
it), something outside (the wait row shows it) or a retry time, and `done` is
the lifecycle's. `next_actor` reads the row for cloud and local alike:

- `starting`: `Working { CloudStart }` for 150 s from the write, then
  `You::Failed` ("the cloud supervisor has not reported in ... Start
  sends it again"). Ignored once a heartbeat newer than the row exists.
- `stopped`: `You::Stopped { reason_text }`, `You::Failed { error }`
  (`failed`) or `You::Paused` (`paused`, `stopped_now`), since `since`.
  Ignored when a later word exists: a heartbeat or a saved local run dated
  more than 5 s after the row.
- `working`, `waiting`, `done`: nothing of their own. `Working` is still only
  proved by a live lease or heartbeat, a wait is the wait row's, `done` the
  lifecycle's.

The row is the preferred word and the older evidence stays as the fallback:
a supervisor built before the table writes no row, so its `cloud_activity`
beat (live, stale, idle with a `stopped` reason) and the app's saved local run
speak exactly as above. Both directions are compatible: a new supervisor still
writes the heartbeat and `stopped` reason an old app reads, and an old app
ignores the row. Not done yet: the orchestrator does not stamp the row (the
writer's clock is used), and a runner that dies without a final write leaves
its last row until the heartbeat goes stale.

### Deferring a node

There is no park/defer concept today. (There is a runner **pause**, which
stops the autopilot; the node then shows `You::Paused`, and still sits on the
user's list.) Deferral is different and new: **the user's choice to take a
node off their list for a while.**

- It is not an actor. The node stays `You`; a separate `deferred_until`
  (nullable, `None` = until the user brings it back) sits beside it:
  `NodeStanding { actor: NextActor, deferred: Option<Deferral> }`.
- Stored in a table of its own (`node_deferrals`: node, `until`, created),
  written as an ordinary outline mutation, not part of a conversation's
  change set.
- Only a `You` node can be deferred. A deferred node: leaves "On me", the
  Alt+Q walk, and the alert count; draws its glyph muted with a small clock;
  shows in a "Deferred (n)" filter with its return time.
- It returns by itself at `until` (the daemon's tick, or the next recompute,
  clears the row and sends the change event) or when the user brings it back.
- Presets: 1 hour, this afternoon, tomorrow morning, 24 hours, 3 days, a week,
  a date, until I bring it back. Offered from the row's menu, the task panel,
  and the keyboard.
- A **new** failure or request arriving while deferred **wakes** the node:
  the deferral row is cleared and the node returns to "On me" with its new
  item. "New" means an item that did not exist when the user deferred it
  (compared by id and `since`), so the items the user already saw and
  deferred do not wake it. An `Others` wait that settles into `You` wakes it
  the same way.

### The status cell: one glyph per actor, a PR column, a chat decorator

What exists: one 16 px cell that **nests** a circle (lifecycle running), a
triangle (needs you) and a square (chat) so combinations fit, a ringed icon for
"a run stopped since you last selected", an incoming-changes dot, and a
separate PR cell (`status_icon_cell`, `nested_status_glyph`, `pr_icon_cell`
in `views/task_list/delegate.rs`). Nesting existed because those states
could hold together. The actor is now exclusive, so:

| Column | Shows | Notes |
|---|---|---|
| 1 Actor | one glyph: `Working` ring (today's circle), `You` triangle (today's), `Others` outlined diamond (new, muted), done: check or nothing | `You::Failed` = the triangle in the failure color with a mark; `Retrying` = the diamond in the warning color; deferred = muted triangle with a clock; unreadable/overdue = failure color. Static, as today. |
| 2 PR | as today (`pr_icon_cell`) | unchanged |
| trailing | chat decorator, below | does not reserve a column |

Reuse the existing paths (cell width, `hover_lines` tooltip, style-guide
colors); add one style-guide entry per glyph, and retire `nested_status_glyph`
and the "finished since last selected" ring for the lifecycle half (its job is
now the actor). The hover lists the actor, the reason, who, and the age, in
words.

**Chat decorator** (the chat panel is rarer and more transient, so it gets no
column). At the row's trailing edge, only when there is something to show:

- chat agent working: a spinner (the one animated element, which is fine
  because it is rare and brief);
- chat finished, or waiting on the user, and unseen: a small "new" mark;
- seen (the row selected, or the chat opened): nothing.

Most rows show nothing. It reads the chat lease for "working" and the existing
"since you last selected" bookkeeping (`finished_run`, `RunSource::Chat`) for
"unseen".
