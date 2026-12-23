# Supervising many tasks

Two panels for running many tasks at once. The **Shepherd** gets stalled tasks moving again. **Resolve blockers** takes the user through what only they can do. They replace running the [`shepherd-manager`](../../.agents/skills/shepherd-manager/SKILL.md) and [`resolve-blockers`](../../.agents/skills/resolve-blockers/SKILL.md) skills by hand.

Each takes its tasks from a [collection](collection-panel.md), chosen in its title bar. The collection sets the scope; the panel then takes only the tasks that qualify. Undo reverts the choice.

- **Resolve blockers:** the choice is saved with the view, per slot.
- **Shepherd:** there is one Shepherd, so it has one source, kept with its state (`tod-cli shepherd source`), or "Every stalled task". `tod-agentd` reads the saved collection from `tod.db` and evaluates it as the app does (`tod_core::collection`).

They are panels of their own. No view holding them is shipped: a user who wants a Resolve blockers or Shepherding view makes one, as any view.

## CON-SUPERVISE-01 · A task waits in one place

| Situation | Where |
|---|---|
| An agent could do the next step, and nothing is working on it: **Stalled** | Shepherd |
| Only the user can do the next step | Resolve blockers |
| An agent is working, or someone else's turn (a reviewer, a merge, a release) | Neither |

**Stalled** is a task status, so any collection can filter on it. It is worked out from who is next and whether anything is working now, never set by hand. The Shepherd never treats a task whose run is in progress as stalled.

`tod_core::supervision` works it out from "who is next" ([next-actor.md](../lifecycle/next-actor.md)), case by case:

| Who is next | Where |
|---|---|
| Working (a live lease), or done | Neither |
| The user: a request or a permission, even when the run also ended | Resolve blockers |
| The user: the run failed, stopped, or was never started | Stalled |
| The user: a draft ready to be marked ready (`DraftReady`) | Resolve blockers (status **Ready for you**) |
| The user deferred it, until the deferral ends | Neither |
| Others: anything else (a person's review, a bot, checks, a merge, a release, a prerequisite) | Neither |

The Shepherd takes only work that should be moving and isn't. A draft waiting for the user isn't that, so the Shepherd never takes it.

Tasks are **deferred** for a while, never paused for good: a deferred task comes back by itself when the deferral ends, and is then in one panel or the other. This app offers Defer and no runner Pause. (The old app's Pause is still a "who is next" state, in neither panel.)

**Acceptance** — No task is stalled and waiting for the user at once. A task leaves one panel in the same moment it enters the other.

## CON-DRAFT-READY-01 · A draft reaches the user only when it is ready

A pull request draft is ready when all of these hold. Until then it is agent work, and stalled if no agent is on it.

- All required checks pass.
- No review comment is open, from a bot or a person.
- Each review bot's score for the latest commit is at least the [lowest passing score](settings.md#pull-requests).
- tod's own review of the latest commit has nothing left to fix, where that review is on.
- The branch is up to date with its base.
- Every task it depends on is released.

tod's draft phase decides this, not either panel, so every view agrees: once nothing is left for an agent or to wait for, it records the one wait only a person can end, and `tod_core::next_actor` answers that as the user's turn (`YouReason::DraftReady`), the one place in code the criteria meet. A new commit, comment, or failed check makes the draft not ready again. The inspector lists each condition with its current value.

**Acceptance** — Break any one condition on a ready draft. It leaves Resolve blockers, and the inspector names what is missing.

## REQ-SHEPHERD-01 · See and steer the shepherd

**Start** runs the shepherd on the stalled tasks. It picks up new ones as they appear, until **Pause** or **Stop**. Pausing lets each task finish its current step.

| Group | Tasks in it | Each row adds |
|---|---|---|
| Being shepherded | A shepherd has it | What is happening now, which shepherd, how long |
| Up next | Waiting for a free place, in order | Why it stalled, how long ago |
| Moving again | Working or waiting normally | What it is doing, when the shepherd looks again |
| Waiting for a fix to tod | tod itself is the cause | |
| Handed to you | Now in Resolve blockers | What is needed |
| Left to you | The user told the shepherd to leave it alone | |
| Finished | Done during this run | |
| Problems in tod | Problems a diagnosis put on tod itself, while they hold a task | Waiting for a new build, or trying the fix on 1 task; selected, the inspector shows the whole report. Nothing to press |

- A task stays with the shepherd until it finishes, is handed over, or is left to the user, even after it stops matching the collection.
- Each row has one status icon. Selecting a row shows the task in the inspector: why it stalled, every step so far with its time, and what comes next.
- The user can do a task next, leave one to themself, or give it back. These, and Start, Pause, and Stop, can be [undone](undo-and-activity.md).
- The panel also shows how long the run has lasted, how many tasks got moving, and what they spent. [Limits are in Settings](settings.md#shepherding).

**Acceptance** — Start with three stalled tasks and watch each go from Up next to Being shepherded to its result without touching the panel. At any moment, name what each shepherd is doing.

**Built** — `tod-agentd` runs the Shepherd (`tod_core::shepherd`), off until the user turns it on (the panel's **P**, Settings › Shepherding, or `tod-cli shepherd enable`); then it stays on until paused or turned off. Its state, the tasks it holds and each step are in `tod.db`, machine-local (`tod_store::shepherd`), readable and steerable with `tod-cli shepherd`. No model runs to decide: it starts a task never started and resumes a failed or stopped one through the runner menu's own actions, one try per hold. A task that stalls again is diagnosed, and what the diagnosis blames decides what happens; a spent budget or a refused action is handed to the user as one request (Resolve blockers). It never changes tod's code itself. Answering the request gives the task back or leaves it to the user.

It moves at most **Tasks at once** (default 3) and hands over a task that spent more than **Set aside a task over** in the last day (default $40); both are in Settings › Shepherding and `tod-cli shepherd limits`. The panel shows the run's totals (tasks moved, spend). ⌘Z undoes the user's actions in it.

A task that stalls again after the Shepherd moved it is diagnosed: the daemon owes a diagnosis and starts the task's run, whose first step is one read-only session (`ProtocolKind::Diagnose`, lifecycle config key `diagnosis`) that records the cause with `tod-cli shepherd diagnosis`; the run then ends with the reason it stalled for, not the diagnosis's.

| The diagnosis blames | What tod does | What the user does |
|---|---|---|
| tod (`--app`) | Records one lesson and holds the task, asking nobody. When the running build changes (`tod_core::shepherd::build`), it tries **one** waiting task per problem, never one over the day's limit. Past the failure (another lifecycle state, finished, or 30 minutes of work), it applies the lessons with that build and gives the rest back; stopped by the same failure, it waits for the next build | Nothing |
| Nothing found (`--unknown`, or no record) | Diagnoses once more; an unknown cause is never a problem in tod | Nothing, unless it fails again |
| Anything else | Files one request with why it stalled and the diagnosis | Answers it |

Tasks stopped by the same failure (`failure_signature`) are one problem. **Problems in tod** lists those holding a task; one that was fixed, or holds nothing, is read in [self-improvement](self-improvement.md), as are the notes shepherd agents make about their own instructions. Declining a problem's lesson there hands its tasks to the user. Docker, a dev container or a tool that is down is no problem in tod and no request per task: it is one [incident](../lifecycle/incidents.md#what-this-machine-provides), which tod recovers from itself. A diagnosis that takes over 30 minutes does not hold the hand-over up; a task run in a cloud sandbox, where the Shepherd's machine-local state cannot be seen, is handed over without one.

**Decided** — The Shepherd takes stalled tasks only; it does not try to catch a task before it stalls.

## REQ-BLOCKERS-01 · Clear what waits for me, one task at a time

A queue on the left, one brief on the right. In a narrow slot the queue moves to the top. Resolving one goes on to the next. **Skip** changes nothing and moves it to **Skipped for now**.

**A decision** shows, in this order:

1. The question and its numbered options. Each says what it changes and what follows. One is recommended, with the reason. The user can also answer in their own words.
2. A diagram of what is behind the question, with real values and the failing part marked.
3. The requirements it touches, what was found, and what else it affects.

**A credential an agent needs** shows its name, why the agent asks, and the hosts it is sent to. The user enters the value (typed hidden, saved to the credential store, never shown again and never seen by the agent), says they can't provide it, or, having set it in the task's environment, retries. A retry that finds nothing stored says so and leaves it waiting. Where the credential calls for a new sandbox that would lose work, it asks first: keep the sandbox or recreate it.

**A plan step handed back** shows the step, why it stopped and its answers: the choices it asked about, or **Retry** when it lacked access. The answer puts the step back to work.

Both show and are answered wherever a task's decisions are, the inspector included. Neither takes an answer in the user's own words.

**A draft** shows what changed, then any warnings, then a diagram of changed, affected, and unchanged parts. Selecting a part shows why it matters and its code. Below is why the draft is ready. The user either chooses a reviewer and a priority and marks it ready, or sends it back with a note.

A priority is one of the repository's priority labels: one that names "priority", or `P0` to `P4`. Marking ready opens the pull request, asks the reviewer and sets the label, and notes it in Activity. Sending back is the user's own move to implementation (`active`), with the note as its reason.

- The brief is built from what is stored, so it is there when the task arrives. Its diagram is triage's, drawn when it escalates the request; a draft's "what changed" is the pull request agent's, written once per head when only marking it ready is left.
- If an agent may be able to clear the blocker, it tries first. The task shows under **An agent is trying first** and reaches the user only if that fails. These are the requests [triage](../lifecycle/triage.md) is still handling (decision status `triage`).
- A draft appears as **Look it over** in the inspector and in conversations, which opens its brief. Any other decision can be answered wherever it appears.
- **Discuss** opens the conversation on the task.
- Skips can be undone. An answer can't, but it can be corrected. Marking a draft ready can't, because the reviewer has been asked.

**Built** — The brief is built from what is stored, with no model (`tod_core::blocker_brief`): the question (triage's brief when it escalated), what each option changes and the one recommended, who asked, what was found (the evidence cited), and the task's requirements. A draft's brief says why it is ready and what still argues against it. Free-text answers, **An agent is trying first**, skips (undoable with ⌘Z), and the draft actions are built.

A request's diagram (`decisions.brief_diagram`) shows each part with a real value and its state, the failing part marked; ←→ chooses a part to see why it matters and its code. A draft shows what changed (`draft_briefs`, `tod-cli pr brief`), then the warnings, then its diagram of changed, affected and unchanged parts, then why it is ready, and says when the draft has commits the brief does not cover.

An answer reaches the agent as soon as it is given, so it cannot be undone. **Correct it**, on an answered decision, takes what the agent should know now; it is recorded as a later answer on the same request, and the agent reads it with the option first picked.

Credentials and handed-back plan steps are built (`tod_core::stuck_request`). A cloud task is woken after the answer; if that fails, the panel says so until dismissed.

**Acceptance** — From the keyboard, answer a decision, give a credential, retry a plan step, skip one, send a draft back with a note, and mark another ready with a reviewer, without opening GitHub or the task.

## Keys

| Panel | Keys |
|---|---|
| Both | ↑↓ move |
| Shepherd | Enter opens the inspector, P starts, pauses, or resumes, F does the task next, L leaves it to me or gives it back, ←→ close or open a group |
| Resolve blockers, any | N skips, D discusses, Space scrolls the brief |
| Resolve blockers, a decision | 1–9 answer, Enter writes an answer |
| Resolve blockers, a credential | 1 or Enter types the value (Enter saves, Esc cancels), 2 can't provide it, 3 retries |
| Resolve blockers, a draft | 1 marks ready, 2 sends back, R reviewer, P priority, ←→ choose a part of the diagram |

An inspector or conversation can [follow](../ui/shell-redesign.md#req-follow-01--choose-what-a-panel-follows) either panel.

The status bar's counts open the two panels ([status bar](status-bar.md)).
