# tod-ui

The tod app's window: the command palette, collection panels, inspectors and the
agent chat, built on ZGX. `crates/tod` is the program that launches it.

```sh
cargo build -p tod -p tod-cli && cargo run -p tod
```

`cargo run` builds only `tod` itself, so build first: the app needs the
`tod-agentd` and `tod-cli` of the same source beside it, and says so when they are not.

It opens a tod data root, the one the app and `tod-cli` use. The root is
`--data-root <dir>`, else `TOD_DATA_ROOT`, else the one `install.toml` names.
With none of those a small window asks for a folder, saves the choice in `install.toml` and
opens the app on it (`src/first_run.rs`, [First run](../../doc/redesign/first-run.md)): set
`TOD_CONFIG_DIR` to a scratch directory before trying that. **That default is the real
data**: the app reads the outlines and nodes there as collection items, and starts
`tod-agentd` for the root if it is not running, as `tod` does, replacing one of an older build. A root that does not exist is created. For experiments, point
`--data-root` at a copy (`sqlite3 'file:<root>/tod.db?mode=ro' ".backup <copy>/tod.db"`).
Views and saved collections are configuration in the root's `tod.db`
(`tod_store::saved_views`, on this machine only), written off the UI thread. A root
with none gets the shipped ones (`defaults/views.json`, `defaults/collections.json`),
or what an older build kept in `zgx-views.json` and `zgx-collections.json`, written
once; then they are the user's to change or delete, and the old files are not read
again. `tod-cli collections` (list, show, create, rename, delete) and `tod-cli views` (list, show, delete) read and change them from outside; writes are the user's, refused in an agent session. The window reads them again on each change notice (`saved::follow`): the current view and its slots stay put, a current view deleted elsewhere is replaced with a toast, a collection deleted elsewhere leaves its slot showing an error. The app also keeps its own files there (`appearance.json`, `chat-panel/`). A node's status is the app's "who is next" answer (Working, Needs a decision, Failed,
Stopped, Paused, Not started, Waiting, Done). The collection panels, inspector and decision
cards follow the data: the app holds one store, as `tod` does, and reloads items,
statuses and waiting decisions on each of its change notices (`FleetStore::subscribe_changes`,
which also covers commits from the daemon and `tod-cli`), once a burst of writes
settles. Open items, cursors and folds stay put; an open item shows its new state,
or closes if it is gone. A failed reload is shown in the panel. The palette's items follow it too. The lifecycle panel shows its open node's new
state in place (selection and scroll stay; nothing changes while a save runs or a field
is being edited). An open workflow run follows on the same notices, as it did every
3 seconds before, and only while it has no form open. Without a daemon the
open store holds the data root's lock, so `tod-cli` waits for the app to close. `--smoke-test` with no data root makes a scratch data root, seeds a small outline into it
(`tod_store`: a parent with child and grandchild tasks in several lifecycle states, three
spec items, tags, and one pending decision with a brief), reads it back through the app's own
loaders (`live::Backend::open_scratch`, read-only: no daemon), and removes it when the run ends.
It touches no other data root.

The app logs to `log/tod.log` in the data root (`tod_core::logging::init_app`),
at the detail chosen in Settings or with `--log-level error|info|debug|trace` for one run.
`--read-only` and `--smoke-test` write no log. The Log panel (`src/log/`) shows it with the daemon's and the command-line tools' entries. The right
end of the status bar opens it in the log's own window (`src/log/window.rs`, one for the app), or goes to the slot that shows it.

**Incidents** (`src/collection/incidents.rs`, over `tod_core::incident::board`): the status bar counts the open ones, last among
the counts, and opens their panel; a parked task's inspector names its own.
**Report a problem…** (`src/report.rs`, over `tod_core::problem_report`), in the palette and the Log panel, saves a file the user
reviewed, with a picture of tod's own window if they ask (`src/report/capture.rs`, drawn by ZGX from what the window last showed: macOS only). It sends nothing.

Press **Cmd/Ctrl+K**, then try `p rn`, `nmd`, or `keyboard shortcuts`.
**Option/Alt+↑/↓** jumps between sections. **Shift+Enter** opens actions.
**Escape** returns to the previous palette page or workspace focus.

Without a data root the app asks for one; `--read-only` stops and says so instead, and `--smoke-test` runs on a scratch root it seeds and removes. That smoke test also runs the first-run window (`--smoke-first-run quit|<seeded root>`, refused unless `TOD_CONFIG_DIR` is set), with a scratch configuration directory. Command frequency is kept in the data root's `tod.db` (`tod_store::machine_settings`, table `command_uses`, machine-local like the command shortcuts), read when the app starts and added to off the UI thread as commands run (each window adds only what it counted). A `--state <file>` from an older build is taken in once on first open (marked in `machine_settings_imported`) and then never read; a window with no data root, and `--read-only`, keep their counts for the session only or in that file.

## Shell: slots and views

The window is a saved **view** of **slots** (`doc/ui/shell-redesign.md`), with the
look of `doc/redesign/visual-language.md` (Zeron tokens in `src/theme.rs`; dark by
default). The title bar has the view picker (**⌘⌥V**: switch, new copy, delete),
the **Layout** menu (**⌘⌥L**: split right or below, remove, set the panel,
undo, redo), **Search tod** (**⌘K**) and Settings. **⌘⌥←→↑↓** focuses a
neighbouring slot, **⌘⌥⇧ arrows** push its edge, **⌘P** sets the focused slot's
panel, **⌘Z / ⌘⇧Z** undo and redo the window's layout changes and, interleaved by
time, the user's data changes on `tod-agentd`'s undo stack (shared by every window
on the data root; the Layout menu names what is next; see
[undo-and-activity.md](../../doc/redesign/undo-and-activity.md)). Each stack keeps its last
512 steps, the data stack survives a `tod-agentd` restart (`undo_stack` in `tod.db`), and
undoing a data step goes to where it happened (the item's inspector, the settings page, the
notices). Links, settings pages (also from any other panel), Files locations, workflow runs a
person started and notices read are on the data stack. When an undo or redo meets a later change,
an in-window prompt names who changed what and when and offers Keep theirs, Take mine or Undo
both (↑ ↓ or 1–3, Enter; Esc leaves everything as it is). Undoing a workflow run that already
handed an action to an agent asks differently: it says it cannot reverse what the run did outside
tod and offers to leave the run as it is or restore its rows anyway (`ConflictKind::External`).
Undoing a link change opens the source item's inspector scrolled to its Links section. Every change saves itself to
the data root's `tod.db` (the smoke test keeps its views in memory). Opening Tasks,
Lifecycle, Workflows, or a chat from anywhere shows it in its slot.

The collection pane is virtual (it builds only the rows in view plus a margin: about 75 row nodes for 1,521 items, where 1,525 rows and 17,000 nodes were built before) and pins the heading of the group in view while it scrolls. Rows that share a name carry a muted qualifier, and rows name the item's real type and a phase label (`tod_core::collection::model::phase_label`, also used by the inspector and the lifecycle names). The palette lists the commands on an empty query and offers the shell's layout, Set Panel and view commands, the views and the Settings pages (`Shell::palette_offer`); commands, views and pages rank above items, and item rows are capped at 100 (`tod_palette::MAX_ITEM_ROWS`). The shipped Default view has the Tasks collection, the **Inspector** and the conversation.
Collections and inspectors have their own state in each slot, so a view can hold
several (`Body::PerSlot` in `shell/view.rs`, one instance per slot through zgx
`keyed`). Selecting is a click or Enter on a row; moving the cursor selects
nothing. Each inspector shows what its **pin** says (REQ-FOLLOW-01): **Any panel**
(the last selection anywhere), a panel in this view (**Collection 2**, numbered
when kinds repeat), or **Only this item**. **⌘⌥P**, the pin, or Layout › Follow…
opens the menu for the focused slot: ↑/↓ highlight (the followed slot is
outlined), Enter or 1-9 picks. A link stays when the followed collection is
swapped for another; if the followed slot is removed or no longer holds a panel
that can be followed, the inspector goes back to any panel and a toast says so.
An inspector following Resolve blockers or the Shepherd, or following any panel with nothing selected anywhere, shows the task under that
panel's cursor, even before anything was selected (right after a view switch, Set Panel or the status bar's count);
what a slot selected is dropped when the slot holds another kind of panel.
Links are saved with the view and undone with it. The rules are plain data with
tests in `shell/layout.rs` (`Follow`, loops, repair) and `shell/selection.rs`
(what each slot shows). The conversation has the same pin: it opens the chat of
the item it shows as that changes (`App::follow_chat`; an item with no record
keeps the chat open). Each slot has its own, and moving on leaves an agent
that is replying at work and an unsent message with its conversation. A pin that
follows a panel shows its name beside the pin when the slot is wide enough;
pointing at it outlines that panel. **Enter** on an item (`Shell::show_item`)
focuses the inspector that shows it, else the one that follows the source (the
detail target, `Layout::detail_target`), else opens a **floating inspector**
over the window (a peek, below: not saved or undone; Esc, its close button or
focusing a slot closes it, and focus returns where it was; its dock button keeps
it as an inspector slot pinned to the item). The floating inspector takes keyboard focus when it
opens, so 1-9 answer its decision. A link inside it opens in it; a link from an
inspector pinned to an item focuses the inspector already showing the target,
else opens the floating one (`Shell::link_item`, called from the inspector's
link click through `Panels::set_open_link`).

**Shepherd** (Set Panel › Shepherd; REQ-SHEPHERD-01, `collection/shepherd.rs`)
shows what `tod-agentd`'s Shepherd (`tod_core::shepherd`) holds, by group, read
from `tod_store::shepherd` on every data change. **P** turns it on, then pauses
and resumes it; **F** puts a task Up next first; **L** leaves a task to you or
gives a left one back; ←/→ close or open a group; Enter focuses the inspector
that follows the panel (or adds one); ↑/↓ move, and the task under the cursor is
the selected one. It shows the run's totals and **Problems in tod** (those not yet fixed that hold up a task; arrow to one and the inspector shows it; **M** marks it fixed, **X** dismisses it). ⌘Z undoes the
user's actions. Settings › Shepherding turns it on and off and sets its limits
and **Let an agent try first** (tod's `lifecycle.triage`).

**Resolve blockers** (Set Panel › Resolve blockers; REQ-BLOCKERS-01,
`collection/blockers.rs`) queues the collection's tasks that wait on the user:
an unanswered decision, or the status **Ready for you** (a ready draft, from
`tod_core::supervision`). The task under the cursor is the selected one, so an
inspector can follow the panel. ↑/↓ move, 1-9 answer the decision (the task
then leaves the queue and the next one is under the cursor), **N** skips it to
**Skipped for now**, **D** opens the conversation on it. The collection **Status**
shows **Stalled** (failed, stopped, or never started) and **Ready for you**, by
the same rule. On a ready draft (`collection/draft.rs`, read off the UI thread through
`tod_core::pr_actions`), **R** and **P** step through the reviewers (GitHub's
suggestions first) and the repository's priority labels, **1** marks it ready
(`pr_actions::update`: opens it, asks the reviewer, sets the label; noted in
Activity; can't be undone), and **2** writes a note that Enter sends back to
implementation as the user's own move. Enter on a decision writes an answer in
the user's own words. Requests triage still handles show under **An agent is
trying first**. The brief (`tod_core::blocker_brief`, no model) shows who asked,
what each option changes and the one recommended, what was found and the
requirements; a draft's says why it is ready and any warnings. ⌘Z undoes a skip.
A request's diagram (triage's) and a draft's "what changed" with its diagram
(the pull request agent's) are shown; ←→ chooses a part. An answer can't be
undone (it has reached the agent); **Correct it** sends the agent what it
should know now. The source collection is chosen in the title bar and saved
with the view per slot (⌘Z undoes it). The Shepherd's title bar chooses its one
source the same way, or "Every stalled task"; `tod-agentd` honours it.

**Collection panel** (REQ-COLLECTION-01..04, `collection/mod.rs`). The list fills
its slot (Page Up/Down move by what shows). `/` or the header opens the config
widget: chips browse with ←/→/↑/↓ (↑/↓ go to the nearest chip in the adjacent
visual row; the strip scrolls after four rows), Enter edits, Space adds, Delete
removes. **New collection** starts `<unsaved>` (in memory; ids `unsaved-N`);
**Save collection** names it and binds the panel to the saved one; a saved one
offers **Save a copy**, **Rename collection** and **Delete collection** (it
says how many panels show it; those keep their definition as `<unsaved>`; the
store's refusal, such as the Shepherd's source, is shown). A save that fails
is shown with **Retry**. Column headers resize by dragging the right edge (or
←/→ on the focused handle, double click resets); widths are the slot's, saved
with the view (`Layout::set_column_width`), so two slots showing one collection
keep their own; a `Widths` chip in an older stored collection is dropped on read. ⌘Z undoes marks, chip edits, resizes and renames. **New collection**
and **Open collection** are in the Set Panel menu (⌘P) and the palette (they bind
the focused slot; the palette also opens a saved collection by searching its
name). Closing or replacing a panel whose collection is `<unsaved>` asks **Save**
(names it), **Discard** or **Cancel** (↑/↓ choose, Enter, Esc cancels): Remove
Slot, Set Panel, New/Open collection and switching or deleting a view
and Pop Out Panel (Save first: another window cannot read an `<unsaved>` collection) and a layout undo or redo that removes or replaces such a panel (`Shell::guarded`). A slot whose collection was deleted offers Open collection and New collection. A `GroupOrder` chip (data; the shipped Tasks collection puts "Needs a decision" first and "Done" last) names the groups that come first, the rest following alphabetically. **Manual lists**: Source
in the config widget switches Query / Manual list, a list's members are one
`Members` chip (`tod_core::collection::model`, saved like any chip in
`tod.db`'s collection, evaluated by `rows_in`, so `tod-agentd` and `tod-cli` read
it alike); Add items searches by name, type or tag (Enter adds the highlighted
result), **Remove from collection** (Delete) and **Move up/down** (Alt+↑/↓) act
on the marked items, else the focused one, a member no item has any more is
listed to be removed, and a list is in its own order unless a Sort chip says
otherwise. **Create from selection** (widget, Set Panel menu, palette) opens, in another slot (the next empty one, else a new one to the right; the source is untouched), an
`<unsaved>` manual list of the marked rows. A manual list takes no
criteria. **Nest by** and **Group by** are chips like the rest: `Nest by Part of`
follows the outline, `Nest by <relationship>` (any type's name or reverse label,
suggested from the data root's types; an unknown one is refused) puts an item
under the first item in the group it is that relationship to, a parent outside
the group leaves the child at the group's top level, and a cycle is entered at
its first member and never repeats a row (`tod_core::collection::model::rows_in`).
`Group by Lifecycle phase` joins Item type and Status, and items with no value
sit under **No value**. An item with several parents shows one row under each parent
(`RowKey::Placed` for every placement after the first, so a row's key and element id
are its own; marking marks the item, so it reads marked on each row). **Agent sessions** (`tod_core::collection::sessions`):
the type **Agent session** is opt-in like Activity; each live `chat` or
`protocol:*` activity lease is an item with Model, Running (time) and Task columns
and its cost so far; the shipped **Agent sessions running** collection lists them,
and the status bar's **N agents working** peeks at it (or the same query `<unsaved>`
when the root has deleted it). A count opens its panel as a **peek**
(`Shell::open_count`, `Layout::open_peek`): the panel floats over the slots,
rising from the status bar, takes focus, and is never saved or undone. The count
again, Esc, or focusing a slot closes it. Its dock button (`Layout::dock_float`,
one undo step) moves it, under the same slot id so its state goes with it, into
the next empty slot after the one it came from, else a new one to that one's
right. A count whose panel a slot shows is bold and focuses that slot. The running
time advances every second while a session is listed (`SavedCollection::clock`, a once-a-second
signal the Running cells read; no storage read). A session in a cloud sandbox is listed too,
from the node's synced `conversation_live` row (schema v166 adds the turn's start and the
conversation's cost so far, which the supervisor writes) while its `cloud_activity` beat is
fresh; the Model column says **cloud**, and it appears with the turn's first output.
**Blocked by** holds the item's next transition until each target is released or
done (`tod_core::relationship_hold`, a gate criterion on every move; rule from the
type's stored effect); the inspector shows the held transition, the rule and one
reason per link.

**Self-improvement** (REQ-IMPROVE/ANALYZE/MEASURE-01, `collection/improve.rs`,
`live/improve.rs`, `tod_core::self_improvement::{items,detail,analysis,metrics}`).
Lessons, patterns, changes, analyses, metrics and metric alerts are collection
items (kinds Lesson, Pattern, Change, Analysis, Metric, Alert; ids `lesson:<uuid>`
and so on), so "New lessons" is a saved collection, not code. A new data root
gets six (`defaults/collections.json`); an older one adds them with the
collection config. The inspector of one shows its **evidence**, each line a link
to the record it came from (the task, the request, the session, the pattern, the
process-review run, the commit and what it changed with git, the change's
measured before/after cohorts and other changes within 14 days), and its actions
(Decline/Reopen a lesson). **Improve this** is in the inspector of every item
and in the conversation's title bar: a short editor that records the words as a
lesson on the item's task (`lessons::Op::Add`) and where it was written
(`tod_store::improvement_local`: the chat's session and message with the agent's
words, or the item); following the lesson's "Captured in a conversation" line
reopens that session with a note naming the message (it does not scroll to it).
**Analyze** in a collection's title bar runs over the marked rows, else the whole
view, and makes an Analysis item recording its members, window and definitions;
**Repeat with a later window** keeps the scope and the earlier report, **Repeat on
fresh matches** re-reads the view, and a daily repeat runs in `tod-agentd`
(`tod_core::self_improvement::schedule`, each minute, no model), with the app
closed too; a repeat that fails is recorded on the analysis (its item reads
Failed, its detail names why) and is tried again an hour later. **Watch a metric for this change** (on a Change) picks a
measure (throughput, cycle time, rework, human interruptions, agent cost), a
saved view, an alert threshold and the comparison days; the Metric item shows the
group before and after the version took effect with each group's tasks and
window, and other changes nearby; a breach makes an Alert item linking the tasks
behind it (alerts are items, there is no attention queue). **Create an improvement
task** (on an analysis, one action per finding, and on a pattern) makes a task
beside the one the finding is about, with Spec and Lifecycle and the finding as
its details (`tod_core::self_improvement::detail::create_task`, no model); the
link is kept (`tod_store::improvement_local`, `improvement_tasks`) and the
finding lists the tasks made from it. A lesson's conversation link reopens its
session, scrolls the transcript to the message it was captured at and marks
it for three seconds (`tod.chat.focus`, answered in `chat/ds/transcript.luau`;
`--smoke-test` checks the scroll, `chat_focus_smoke_test`). Agent cost never adds
a turn with no known price to the total: it counts them and shows their tokens by
model.

**Shell extras.** No Resolve blockers or Shepherding view is shipped: the
user makes one (a view, then Set Panel), and an inspector can follow its panel.
**Layout › Resize Slot…** grows or
shrinks the focused slot at each edge that has a divider. The status bar counts tasks that need you and
tasks being shepherded; each count peeks at its panel. F1 (or the title bar's
keys button) peeks at the keys of the focused panel plus the Anywhere keys, under
the title bar at the right; it takes no focus, and F1 again or Esc closes it.
**⇧F1**, or the peek's dock button, keeps it as a **Keys** slot at the right edge
that lists the keys of the panel focused last (⇧F1 again, or its close button,
removes it).
**Layout** also has **Span Right/Left/Up/Down** (offered only where possible;
`Layout::span`, one undo step), dividers you drag with the mouse (one undo step
per drag, saved when it ends), **New Window** and **Pop Out Panel**. Every
window shows one view and saves into the data root's views one view at a time
(`PutView`, `DeleteView`, `RenameView`, `SetCurrent`), so two windows never put
back each other's changes: two windows on the same view both edit it and each
takes the other's layout through `saved::follow` (keeping its own focus). **New
Window** and **Pop Out Panel** make a new view ("View 2", and so on; empty, or
holding the popped-out panel) and open a window on it. A window reads its own
copy of the collections and has its own chat state under `chat-panel/windows/`.
Settings has the ⌘⌥P shortcut (**What a panel follows**): Change, then press the
new keys. Rows show a status icon beside the status word; **Stalled** is ◌!.

The inspector shows, in the mockup's order, the title, its slug, the
decision card, fields, description, relationships you can follow (both
directions), its effective obligations once each with every source (owned
directly, recorded on the item in any state, or a tag such as **Keyboard-first**;
nothing is inherited through the outline or a relationship), and Activity last (newest first across the
journal, timeline and sessions; relative within a week, a date after). **Agent
cost** is one line (`$17.17 + 24 unpriced`) whose Details opens the models with
unpriced turns. The pin's panel name ends in an ellipsis when the slot is narrow.
A decision about the item shows as a card at the top: numbered options (click, or
press 1-9 while focus is in the inspector), the answer once given, and **Change**
to reopen it. The decision list is shared state (`collection/decision.rs`); the
chat does not read it yet. A collection of items waiting on the user is saved
config, not code. Against a data root the card shows the requests waiting
on the user, and an answer is recorded in the root through the daemon (shown
only once recorded; a refusal shows under the card). An answered request cannot
be reopened.

**Settings** (⌘, or the title bar's Settings, Esc closes) opens **Appearance**: the
theme (Dark, Light, Monochrome) and the hover delay in ms (type digits, ↑/↓ step 1,
Shift 10, Enter commits, bad input is refused with a message). Both are saved next
to the views file (`appearance.json`); a file that cannot be read is reported,
not overwritten. The panels follow it too: their colours are zgx theme tokens (`tok::SURFACE_RAISED`,
`tok::BORDER`, …) and `theme::register` gives zgx the three themes, so a choice
restyles every view at once. The lifecycle graph's arrows are drawn on a canvas and
read the theme when drawn.

**Pages and sections.** The one list of every Settings page and its sections is the table in
`doc/redesign/settings.md` ("Pages and sections"); `--smoke-test` checks the window's pages against it
(`settings::smoke_index`) and `cargo test` checks the page order and the sections drawn from settings lists. A page lists its
section titles (`shell::settings::Page::sections`) and marks each heading with `shell::settings::section_block`
(or `anchored`). Every page and every section is a palette result (`Shell::palette_offer`; a section's id is
`settings:<page>#<section>`, `tod_palette::Kind::SettingsSection`, found by searching, not listed for an empty query):
choosing it runs `Shell::open_settings_section`, which opens Settings in the focused slot, shows the page, scrolls to the
section and focuses its first control (waiting for a page that is still loading its document).

**More Settings pages** (`src/settings/`, with a data root): General, Notifications,
Agents, Accounts, Locations, Databases and services, Cloud sandboxes, Environment presets, Reviews and
requests, Pull requests, Workflows (an entry point: the editor calls
`settings::provide_workflows_editor`), Data and privacy, and Changed from default
(each with a button that puts its default back). **Cloud sandboxes** also has the Blaxel **Connection** check, which runs by itself
(debounced, off the UI thread) after the workspace, the way to sign in or the API key changes
(`settings/blaxel_check.rs`), a **Golden sandboxes** Refresh button that runs `refresh_all_goldens` (what `tod-sandbox golden refresh`
runs) off the UI thread with each step shown and the real error on failure (`settings/golden_refresh.rs`), and **Commit as** /
**Commit email**, the author of sandbox commits kept in `tod.db` (`tod_store::git_identity`). Pages are lists of items
(`settings::model::Item`) over `tod.yml` (`tod_store::TodSettings`) or, for Cloud
sandboxes' workspace and image, `sandboxes.toml`. Each change saves at once off the
UI thread; a bad value is refused beside the field and the saved one stays; folded
**Advanced** sections say how many were changed. **Secret fields** (`settings/secrets.rs`: Linear, GitHub, Claude subscription, Codex subscription and API key on Accounts; Blaxel on Cloud sandboxes) show whether a key is set and where (system keychain, encrypted file, or the environment) and never the value: Add/Replace takes it through a masked field, Remove asks first, and everything goes through `tod_store::credentials::CredentialStore` off the UI thread, with errors under the field (a Codex change is also sent to the existing sandboxes, as the old app did). **List editors** (`settings/list_editor.rs`, an item of `Kind::List`: the entries are the item's value as JSON, so the model saves, refuses and resets them like any item) cover review bots (`pr_readiness.bots`, every field the old app's text list lacked), commands that fix a check, how repositories ship (ordered), replaced commands (`sandboxes.toml`) and databases (`[[database]]` in `sandboxes.toml`, checked by `Database::validate`); entries fold to a line, **Save list** writes them all and the store's refusal shows under the list. Also built (`settings/github_tokens.rs`, `cloudflare.rs`, `services.rs`, `presets.rs`, `blaxel_check.rs`, `dyn_secrets.rs`): a GitHub token for each repository or owner (`tod_store::orchestrator_github`; core picks the token, `tod_core::orchestrator_github::token_for`), Sites behind Cloudflare Access (`cloudflared` sign-in off the UI thread), Services (`[[service]]` in `sandboxes.toml`, each credential a masked row), Environment presets (`environment-presets.toml`), Blaxel **Sign in with** and a **Connection** check; every secret change is an Activity item of kind **Setting** (field only, never the value; `machine_settings::secret_changes`). **Locations** is a manager: list,
add, edit and delete `FilesPlace`s, picking a running container or a sandbox, with
what a change touches (tasks that picked it, worktrees and sandboxes to remove) shown
and confirmed first in the **files dialog** (`src/files_impact.rs`, one per window:
`FilesImpact::confirm(Ask, then)` lists the worktrees and sandboxes a change removes, offers
Commit, Retry, Shell and Discard on one with uncommitted work, removes them all, then runs `then`). **Notifications** keeps the doc's choices in `tod.db`
(`tod_store::machine_settings`, machine-local tables); `tod-agentd` delivers the
Desktop kinds as macOS system notifications (`tod_core::notifications`, once per
event, quiet hours and grouping honored; see `doc/redesign/settings.md`). Every
event of a kind that is not Off is also a **notice** the status bar lists at its right
(**Notifications**, with an unread count; `Menu::Notices`): each row opens its task in an
inspector and marks it read, **Mark all read** clears the count, and one whose matter is settled
(a decision answered, a metric back in range) turns grey and "(settled)" while the daemon
removes it from Notification Center. A click on a desktop notification opens the task when
`terminal-notifier` is installed (`brew install terminal-notifier`; the `osascript` fallback has
no click action and cannot clear one). "Only when tod isn’t in front" (on by default) holds the
desktop notification while a tod window is the front application. The inspector of any task
has a **Notifications** row: **Mute** stops every kind for it, **Unmute** turns them back
(also `tod-cli notices mute|unmute|muted|list|read`). The notices are read again on each change
notice, as the Shepherd is.
**Keyboard shortcuts** lists the commands that have no key, each with a field
(also in `tod.db`): Change, press the keys, Esc keeps the old, Delete removes,
a combination in use names its owner. The palette runs those keys, and Shift+Enter on a palette command gives it one. A data root that
has `zgx-notifications.json` or `zgx-command-keys.json` from an older build has each
taken in once on first open (marked in `machine_settings_imported`); the file is left
in place and never read again.
Settings search lists each match as the control itself, operable in place. Provider order
is an ordered list (drag, or Shift+arrows), journey milestones are toggle tags (keys
too), and Notifications has Test sending (through the daemon), the adapters (desktop;
Slack later, no phone) and Permission (opens the system settings); "tod is in front" is
the daemon's.

The Views, Layout and Set Panel menus work by keys too (↑/↓, Enter, Esc); **New
View…** and **Rename View…** ask for a name in place. F1's peek lists keycaps
by section: the focused panel's, Slots, Anywhere.

**Tag check** (`collection/inspect_more.rs`, `tag_check_section`, under the Tags row). A tagged
task reads its tags live, so a change to a tag's description or obligations is in effect for
it at once, wherever it runs. The section says whether the task has looked at the change: the
differences since it last checked, one line each, and the last check's answer (no action
needed, re-verify some obligations, sent back to a phase, or the check failed) with its
reason and when. It is read with the rest of the item's history (`tod_core::collection::detail`,
`tod_store::tag_checks`), so it is empty for an item with neither.

**Setup in the inspector** (`src/task_setup/`; rules in `tod_core::task_setup`; design in
[task-setup.md](../../doc/redesign/task-setup.md)): a task's lifecycle state, capabilities and
their settings, Files location, branch and environment. Controls carry ids such as
`s1-setup-branch`. A change that removes made worktrees or sandboxes opens `src/files_impact.rs`.

**Tags, relationships and history in the inspector** (`collection/inspect_more.rs`).
**E** (or Tags › Edit) edits the tags as comma-separated text; the preview lists the
obligations the change adds or removes (and the tasks that exercise the item),
before **Apply** (Enter) saves them through the data root. What a tag carries is
data (`tod_store::relationships::tag_effects`, seeded once with Keyboard-first →
CON-KEYBOARD-01), not code. **L** (or Link…) links the item to others, by names
or ids separated by commas: type the relationship by either label
(`Exercised by` or `Exercises`); an unknown label is a new type and asks for its
reverse label (and whether it blocks until done), all from the keyboard (Enter
applies, Esc cancels). Links show from both ends, each followable, with Remove;
a collection criterion **Relationship is `Exercised by: Query bar`** (either end;
`any` for any item) selects through them. Types, links and tag effects are synced like the outline (schema v161; a link goes with the item it starts from; starters ship in
`crates/tod-store/defaults/relationships.json`; `tod_store::relationships`; links journaled). The Activity section is the item's
own changes (journal, timeline, agent sessions), newest first; **Agent cost** is
the item's sessions priced at list prices from the recorded usage, left blank when
none was recorded. `tod-cli relationships` gives agents the same types and links.
A `Blocked by` link shows whether its target is done; it does not yet hold a
lifecycle transition.

Activity is a collection, not a panel type (decided in `doc/redesign/undo-and-activity.md`): the
shipped **Activity** collection lists the data root's Edit, Event and Session items, and the
inspector's Activity section opens it filtered to the item. Activity is a record: ⌘Z is
the way back (no reverse-from-Activity or undo-to-here, by decision).

## Links

`tod://node/<id, slug or Linear ID>` opens that item in this app, from any
document, chat or ticket. The OS needs the app bundle's `Info.plist` to claim
the scheme: `scripts/install.sh` installs `tod.app`, which does, and makes it the
one that opens them ([Installation](../../README.md#on-macos)); `scripts/macos-app.sh`
only builds and registers it. An app macOS starts itself has the system's short
`PATH`, so it takes the one the user's shell sets (`src/login_path.rs`), for the
daemon and the agents it starts. Test with `open tod://node/<slug>` against a data root.

**Settings → Links** shows which app opens `tod://` links and has a button that
makes the running app the one (`--register-links` does the same from a script).
macOS keeps the choice by bundle identifier, so a second registered copy of the
app (another worktree's build) keeps the links; the button then names it and
the `lsregister -u` command that removes it. macOS ignores bundles under
`/tmp`, and only bundles can take links, so a plain `cargo run` is refused with
an error that says so. Windows (current-user registry) and Linux (`.desktop`
file plus `xdg-mime`) are written but untested; they deliver the link to a new
process (no single-instance forwarding yet).

## Collection panels

Open **Collection panels** from the window header or find **Design work** in the
command palette. The palette can open the collection, run **Edit collection**
for it, and open the requirements shown in the collection pane.

The two slots share the saved config and keep their own cursor, scroll position,
marks, and collapsed groups. In either slot, click the config name or press
`/` to open its chips. Try `Show it, co, ph` to set the visible columns. Comma
completes a unique field match, and Enter applies the chip or returns to an
unresolved field. Changes to the named config save immediately and appear in
both panels.

### Implements (REQ-PRODUCT-02)

The inspector of a task linked to a product definition shows **Implements <product>**: the product's obligations as *Not implemented*, *Changed* (with the words removed and added since the verified revision) and *Current* (collapsed, **Show** to choose one for rework). Each row is a button (Tab, Enter) that chooses or drops the obligation; **Take the change set** (`T`) chooses every not-implemented and changed one. A choice is a link by id at the current revision. The product's inspector lists each obligation's standing, the open tasks that chose it, and those no open task has chosen. Link a task to a product first (`L`). A task's lifecycle baseline counts what it chose, like its own obligations (choosing or dropping one after `ready` sends it back to design). The [mockup](../../doc/redesign/mockup/README.md#demo-paths) shows the same picker and both conflict prompts. Smoke: `smoke_product` walks the acceptance steps.

### Visual design

**Design**, under a task's own obligation in the inspector, opens the obligation's
visual-design conversation: say what to design, and the page opens in a browser
window beside this one once there is a draft. What you pick or write in the page
goes to the agent as its next message, with a screenshot; Accept saves the draft as
the obligation's mockup, End design closes the window. One design runs at a time,
whichever window it was started from, and quitting the app ends it.
`TOD_ZGX_AGENT=mock` uses the in-process fake agent (`draft <html>` writes the draft).
See `doc/ui/visual-design-browser.md`.

## Existing TOD workspace

**Tasks** shows a flat catalog from TOD's existing store. Search the command
palette by task title, slug, or linked Linear ticket ID.

### The daemon, and read-only mode

The window is a client of `tod-agentd`: it reads on its own connection and its
writes go to the daemon. `tod-agentd` is started at launch and again whenever a
write or a daemon-backed read finds it not running (it stopped or crashed after
launch): the store's writer and the runner calls run the same `ensure_running`
off the UI thread and try once more; a restart that fails is shown where the
action was taken, with **Try again** on the pages that load (Settings pages never
sit on "Loading…" after an error).

`--read-only` (or `TOD_READ_ONLY=1`) opens the data root for reading only,
for inspecting a copy of real data: no daemon is started or contacted (the
store is opened with no lock, as a client whose every write is refused), the
title bar says **Read-only**, and every write path (answers, the Shepherd,
settings, saved views and collections, tags, links, locations, chats with an
agent) is refused with a message instead of attempted. Views and appearance are
kept for the session only. With no daemon there are no change notices, so the window
watches `tod.db` and `tod.db-wal` (`live::watch_files`: looks at their modified time and
size every 400 ms, one message once a burst has settled) and reloads through the same
refresh path as the live mode; it only looks and never writes. It never migrates: a root whose schema is older than this build's (or that lacks a table the build reads) is refused at launch with "This data root is at schema N; this build reads M. Open it once without --read-only (or restart tod-agentd) to upgrade it." (`tod_store::fleet::schema::check_readable_as_is`). `--smoke-test` checks the refusals (`live::read_only_smoke_check`).

### Linear tickets

The Linear ticket collection panel (assigned-to-me, Accept ticket) was removed:
a ticket list is a collection source for the collection panel, not a panel of its
own, and none is built yet. A task already linked to a Linear issue still shows it in
its workflow run, and `tod://` links and the palette still find it by ticket ID.

## Agent chat

The outline is edited where it is listed (`collection::outline_edit` is the dialog,
`live_outline` its store, `tod_core::outline_edit` the rules): `N` and `⇧N` make an
item after or in the row, `F2` renames, `D` in the inspector edits the description,
`M` moves, `⌥` with an arrow reorders, `⌘⌫` deletes after showing what goes.

Choose **Chat with an agent about this** from item details or a live outline.
For tasks, the command is also in the palette. The source panel stays open
and the item's chat appears in a conversation slot. Each slot is a panel of
its own (`chat::Panel`). The clock lists the item's conversations with their
marks, and **New conversation** starts another, at any time.

A message sent while the agent replies is queued in `tod.db` and goes when the
reply ends, one at a time, whether or not a window is open. The queue sits above
the composer: drag to reorder, edit, remove, or **Send now**, which stops the
reply. A reply that failed or was stopped holds the queue until the user sends
something in that conversation. A message being edited is not sent meanwhile.

The panel only shows core's data: it reads `tod_core::chat::page` through
`chat::Source`, and sends, stops and answers through `tod-agentd`, which runs
every conversation and keeps running them after the window closes. Point a
panel at another `Source` (or give it a page with `show_page`) to show another
transcript. The agent, model and effort are picked above the transcript; no
agent starts before the first message.

Conversations are in the data root's `tod.db`. Those the app once kept as JSON
in `zgx-chats` are imported by the daemon when it starts. `--chat-state
<directory>` only moves where a window keeps its panels' own state.

The bundled Luau chat view and design system come from Zeron (MIT). See
[LICENSE-zeron](chat/LICENSE-zeron) and the font licenses under
[chat/fonts](chat/fonts/).

## Lifecycle

**Settings › Process** holds **Workflows** (the editor below) and **Lifecycle** (the task in focus); neither is a Set Panel entry or a slot panel (`src/lifecycle_settings.rs`). Under the editor, **Improvement proposals** cite the lessons recorded against the open workflow, take a reason, replay the draft over a recorded run, and close when a revision is published (`tod_core::lifecycle::workflow::proposal`, machine-local `workflow_proposals`). A published proposal shows its **measurement against its cohort** (`proposal::measure`, no model): the runs of the revision it was published as next to the runs of the revision it was based on, each side with its run and task counts and window, revisits, visits, elapsed and waiting time and reported cost per run, and the other proposals and revisions published meanwhile; a side with no runs says it is not comparable.

Open **Lifecycle** in Settings. The diagram shows the Default
lifecycle, including review and fix work and the paths that send a task back.
Select a phase, gate, or return arrow to see its details beside the diagram.
In a live workspace, the tab uses the task open in **Tasks**. If the task
has **Lifecycle config** enabled, **Edit** on a phase
saves its skills, provider, model, effort and checks (`src/lifecycle_form.rs`),
and **Checks as YAML** edits all of its checks as text.

Open **Workflows** in Settings to build a draft, load **Review and fix**, or copy the
operator-driven **Default phases**. Default phases maps the existing phase order
and shows rework and redesign as explicit routes. Most steps take operator
confirmation. Its review gate reads the task checkout. Its merge and release
gates use linked GitHub pull requests and their repository policy.
The graph is edited in place (`src/lifecycle_editor/graph.rs`; design in
`doc/redesign/lifecycles.md`, "Editing the graph in place"). Click a step or an
arrow, or move with the arrow keys, then act on it: **A** adds a step after it
and opens its name, **C** connects it to another (arrows choose, Enter
connects), **Enter** renames a step or types an arrow's condition as one line
(`findings > 0 and approved = false`, or `otherwise`), **O** toggles otherwise,
**I** inserts a step in an arrow, **E** makes a step the start, **Delete**
removes a step with its arrows or an arrow, **N** jumps to the next problem,
**⌘Z** undoes the draft's last edit (one per edit). A small toolbar under the
selection does the same by pointer, and the handle under a selected step draws
an arrow: drag it onto another step (a dashed line follows, the step under it is
ringed; a click on the handle starts connecting by key instead). The graph sits
in `graph_view::GraphView` (also the run view's diagram): drag the background or
scroll to pan, pinch or Ctrl and the wheel to zoom, **F** fits the whole graph (a small overview in the corner shows the whole graph and the visible part while some is out of view; press or drag in it to move the view),
**0** is 100%, **+** **-** zoom, corner buttons do the same; selecting keeps the
step in view, and a graph wider than the window is never clipped. Esc leaves a
name, condition or arrow in progress before it closes Settings. **⇧⌘Z** (Ctrl+Y) redoes what undo took back (the same 512 steps; a new edit clears it), and the toolbar has Undo and Redo. `GraphView` and the graph editing here are deliberately small: they are expected to be replaced by a real graph editor component when one is adopted (steps do not slide when an edit moves them, for one). What blocks publishing (a step off the
start, with no way out, only looping, an arrow without a destination or a
condition) is outlined on the graph with its reason under it, and Publish
refuses with the first reason. The operations, problems, layout and navigation
are `tod_core::lifecycle::workflow::edit`.

**Try automated Default** opens the candidate with native task actions and
phase mappings. In **Task workflow run**, select a mapped workflow to preview
adoption at the task's current phase. **Preview return to legacy runner**
shows what will be preserved before detaching.
Workflow execution targets local devcontainers. Tasks with a cloud sandbox
location continue to use their legacy runner.
The [parity matrix](../../doc/redesign/lifecycle-parity.md) tracks cutover evidence.
Select an arrow to edit its typed condition. **Data sources** binds declared
step outputs, current-task fields, linked GitHub pull requests, or typed
operator observations. Preview walks the graph on supplied values.

In a live data root, save a draft and publish a revision. Use **Agent actions**
to publish versioned prompts, skill instructions, context, and model settings.
An action node pins the revision you select. An agent action uses the task's
configured runner and working files. Add **Runtime context sources** to resolve
task data, current workflow records, inherited settings, or prior outputs at
launch. **View recorded context** on the run shows the saved launch input.

Open a task, enter **Lifecycle → Task workflow run**, and assign a published
revision. Record manual action results or start the configured task runner
when an agent action is ready. The run view highlights its current node,
records the observations and route decisions, and supports replay against
the current draft, metrics by revision, and lessons linked to specific steps,
rules, sources, prompts, skills, or context. Migration previews a
restart at the new revision's entry and preserves the old run history.

If the runner stops for input, open its workflow run and choose **Refresh**.
**Needs your decision** appears below the task title. Choose an option or
submit an answer when the request asks for text, then select **Start or resume
agent**. If Codex asks to retry a `tod-cli` command after a relay socket denial,
the same panel shows the command for approval before the runner retries it.

Choose **Discuss with an agent** on a decision to open its chat alongside the
workflow. The discussion starts with the question, its options, the task
context, and recent turns from the asking session when available. You can
return to the decision card to record your answer.

## Boundaries

- [tod-palette](../../crates/tod-palette/src/lib.rs) owns targets, ranking,
  grouping, result navigation, and transitions between palette pages.
- [workspace.rs](src/workspace.rs) supplies the palette's commands and applies their
  effects. [live.rs](src/live.rs) connects the existing TOD APIs.
- [lib.rs](src/lib.rs) renders the model with ZGX and translates native
  input into model calls. The framework is absent from the model crate.
- [collection](src/collection/) owns the collection panel views, shared saved
  config, and per-slot navigation state.

Run the native smoke test with `ZGX_OFFSCREEN=1 cargo run -p tod -- --smoke-test`
(on screen, the real mouse and focus can reach its window and fail a click); it prints
"Native ZGX palette and collection checks passed". Its writes never reach a store:
the saved collections' writer, the inspector's tags and links, and the improvement,
draft and Shepherd ops are in-memory recorders ([smoke_support.rs](src/smoke_support.rs)).
The checks that need a data root (Settings' provider order list and journey milestone
tags, and giving a palette command a key with Shift+Enter, then running it by that key) run in the
same command: when it ends, it seeds a second scratch root (`--seed-smoke-root`) and runs
`--smoke-test --data-root <it> --read-only` in a new process, removing the root afterwards. To check a data root's catalog search and navigation instead, make a seeded one with
`tod --seed-smoke-root <new empty dir>` and run
`tod --smoke-test --data-root <dir> --read-only` (prints "Native ZGX live palette checks passed"; a root made this way also holds a long conversation on Child task A and a lesson captured at its message 31, to try the conversation link by hand in a window that is not read-only). The [design doc](../../doc/ui/command-palette.md)
defines the agreed interaction.

## ZGX inspection socket

```sh
ZGX_INSPECT_SOCKET=1 cargo run -p tod -- --data-root <dir> --state <file>
```

The app prints the path of its user-local socket. Release builds (`--no-default-features`) have none. `ZGX_OFFSCREEN=1` keeps every window from showing (macOS), so a test never takes the focus. It accepts one JSON request
per line. Send `{"cmd":"help"}` for the protocol. Use a separate `--state` file and `--data-root` for a disposable test profile.

To try what talks to Blaxel without an account, run a debug build with `TOD_BLAXEL_API=http://127.0.0.1:<port>` and a fake API there
(`tod_sandbox::blaxel`: only debug builds read it, and only a loopback address is accepted). Point `TOD_PROGRAM_DIR` at a debug
`tod-agentd` too: a release-profile daemon ignores the variable and asks the real API.
Text typed in a masked field (a credential's value) reads as `•••` in every reply (`src/driver/masked.rs`).

### Sharing the window with an agent (driven and user mode)

With `agent-socket`, the app serves the socket itself (`src/driver.rs`), not
through the framework's `inspect::serve`, so it can hold a command back. The
rules are `tod_core::driver_mode`'s: an agent's first input
command starts **driving** and tints the title bar with "Shepherd driving"; the
user's first key, click, scroll or pointer move takes the window back (a key or
click is consumed, so it never lands in a field the agent focused). Their view
is put back (current view and layout, Settings, each slot's selection); agent
input commands (`click`, `key`, `type`, ...) and tree reads (`tree`, `find`,
`wait`, ...) wait until they leave (window blurred or pointer out, 0.3 s) or
stop for 5 s, then the agent's view returns and a command whose items changed
meanwhile answers `user-conflict: ...`. A wait past 60 s answers `user-mode`,
and `snapshot` is refused while the user has the window. `{"cmd":"mode"}`
answers `idle`, `driven` or `user`; `{"cmd":"test-user","action":"key|click|move|scroll|leave|blur|focus|peek"}`
plays the user's input for tests. An agent's input is told from the user's by
a guard held around the framework's `Session::answer`; every input event the
window sees with no guard held is the user's.
