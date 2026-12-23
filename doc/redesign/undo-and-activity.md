# Undo, saving, and activity

One record of actions drives undo, redo, and the activity trail. Everything is saved as it happens, so there is no Save command to forget.

## REQ-UNDO-01 · Undo and redo every action

⌘Z undoes the latest action and ⌘⇧Z redoes it, from anywhere in the window. In a text box they undo and redo only that box's edits, even when it has none left. Both name what they did ("Undid: Removed slot · Inspector"). A new action ends the redo chain.

| Kind | Examples |
|---|---|
| Undoable | Splitting, resizing, spanning, or removing a slot; setting its panel or what it follows; creating, renaming, or deleting a view; collection criteria; marks; item edits, tags, links, and decisions; workflows; settings |
| Recorded, not undoable | Effects that have left tod, such as a message sent to an agent, a comment posted, or a pull request merged. Activity says so, and offers a compensating action where one exists |
| Navigation | Cursor, focus, scroll, and which view is open. Kept across restarts, never a step in undo |

- Undoing a removal restores what was inside: a slot comes back with its panel, position, size, cursor, and marks.
- Undo goes to where the action happened, opening its view if another is showing.
- One gesture is one step: a whole drag, one hold of a resize key, or a run of marks.
- In a text field, ⌘Z belongs to the text until the edit is applied.
- Only the user's own actions are on this stack. An agent's changes are reversed from its change set ([REQ-CHAT-01](conversation.md#req-chat-01--converse-and-act-in-the-same-interface)).
- If something else has changed the same thing since, undo shows the conflict and asks. It never overwrites silently.
- The stack survives a restart.

**Acceptance** — Remove a slot, undo, and see its panel, size, and marks return. Redo, and it goes again. Delete a view, edit a collection, switch views, then undo twice and see both restored.

**Built: one history over two stacks.** ⌘Z and ⌘⇧Z interleave, by time, the window's own steps (layout, views, collection chips, marks, Shepherd changes: `shell::layout::History`, in the window's memory) with the user's data changes on `tod-agentd`'s undo stack (the existing app's [command log](../../crates/tod-store/src/fleet/command_log.rs), which every window and the existing app on the data root share). Each undo takes the newer of the two; each redo takes the one undone last (`shell::layout::next_step`). A new step of either kind ends the redo chain for both. The Layout menu names what Undo and Redo would do.

- The command log has redo: an undo captures the inverse of what it applied, the entry moves to a redo stack under the same id, and a new change of the user's clears that stack (`FleetStore::redo_last`, `undo_entry`, `redo_entry`, `step_entry`, served by `tod-agentd`).
- **Outline edits** ([REQ-COLLECTION-05](collection-panel.md#req-collection-05--edit-the-outline)): each create, rename, description, move and delete is one step. Undoing a delete brings the items back; a worktree or sandbox it removed is not remade.
- On the data stack: every queued outline or task write of the user's, the user's own outline writes through the interview path (the inspector's tags, obligations, plan steps and review findings), and the writes below, each captured as the rows or file it changed (`tod_store::fleet::row_undo`: the writer reads the tables a write touches before and after it, and the difference is the inverse, so only rows that changed are put back and a later change to another row is never overwritten). An agent's writes, `tod-cli`'s (an agent's unless it says otherwise) and the app's own batched writes are never on it.
  - **Links and tags** (relationship types, links, tag effects and descriptions: `relationships::Op`); undo goes to the item the link is from, at its links: a link made or removed is recorded with both endpoints (`Target` kind `links`, `id` the source, `also` the other end, read from the removed row for an unlink), and the window opens that item's inspector scrolled to its Links section.
  - **Settings pages**: Notifications and Keyboard shortcuts (rows in `tod.db`) and the pages kept in files (`tod.yml`, `sandboxes.toml`: the page records the file's text before and after through `record_undo`). A setting is on the data stack, so ⌘Z anywhere in the window undoes it, and goes to its page.
  - **Files locations** (save, delete).
  - **Workflow runs**, only what a person does to one (start on a task, adopt, detach, cancel); the engine's own steps have effects outside the database and are never undone. When the run already handed an action to an agent (it may have pushed, posted or run a command with effects: `workflow_run::external_effects`), the undo restores nothing yet: it answers with a conflict of kind `External` that says plainly what it cannot reverse and offers two choices, **leave the run as it is** (keep theirs) or **restore the database rows anyway** (take mine). A run that did nothing outside the database is just restored. The quick undo that cannot ask (`undo_last`) refuses with the same words.
  - **Notices** (mark read, mark all read) and muting a task.
  - A tag added to an item without Tags is two steps (enable Tags, set the tags). Recorded, not undoable by design: answers to requests, a draft marked ready or sent back, secrets (kept in the keychain), and the engine's own workflow steps.
- **Undo goes to where the action happened.** Every entry records where (`Target`: an item, a link's item, a settings page, a location, the notices; for an outline write, the first item an inverse names). After a data step runs, the window opens that item's inspector, the settings page, or the notices list. A step whose place cannot be shown (a workflow run) only toasts.
- **The stack survives a restart.** The daemon keeps both stacks in `undo_stack` in `tod.db` (machine-local, no schema version, like `saved_views`), loads them when it starts and rewrites them after each change from a thread of its own, and once more as it quits (`command_log::persist`). The window's own steps (layout, views, collection chips, marks) are the window's and are lost when it closes.
- **Conflicts are asked.** An undo or redo that meets a later change (it is not the newest on its stack, or its inverse no longer applies) changes nothing and answers with a `Conflict`: who made each later change, when, its label, what this step would put back and what is there now. The caller settles it with a `Resolution` (`StepEntry` in the daemon's protocol, `FleetStore::step_entry`): **keep theirs** (the later change stays; this step leaves the stack), **take mine** (do it anyway, out of order, overwriting) or **both** (undo, or redo, the later changes as well, then this one). A step whose inverse cannot apply offers only keep theirs. ZGX shows it as an in-window prompt over everything, not an OS dialog: ↑ ↓ or 1–3 choose, Enter, Esc keeps everything as it is; ⌘Z does not stack a second question.

**The workflow graph keeps its own steps.** While a workflow draft is open in Settings, each edit of its graph is one step on the editor's own stack (512, kept in the window's memory, gone once the draft is saved and reopened), and ⌘Z with the keyboard in the graph undoes the draft's last edit rather than the window's history (`undo_scope`). Saving and publishing are on the data stack like the other workflow actions.

**Decided: depth and scopes (built).** Each stack keeps the last **512** actions (`command_log::MAX_ENTRIES`, `layout::History::LIMIT`). Each separate scope keeps its own steps, so an undo never reaches into a scope the user is not looking at: a window's layout steps are that window's, and the data stack is the data root's, shared by every window on it.

**Decided: conflicts — ask per conflict (built, above).** When an undo or redo meets a change made since (its inverse no longer applies, or it is not the newest), tod shows what changed since (who, when, before and after) and offers, for that conflict: **keep theirs** (skip this undo), **take mine** (undo anyway, overwriting), or **undo both**. Nothing is overwritten without that choice.

## REQ-SAVE-01 · Save every action automatically

Views, collections, settings, and items save on each change. Nothing is marked edited or unsaved, and nothing asks to be saved. Undo is the safety net, so deleting needs no confirmation when undo can restore it.

**Acceptance** — Change a layout, quit without saving, and reopen to the same layout.

## REQ-ACTIVITY-01 · See what was done

An **Activity** panel lists the user's actions, newest first, including undone ones. Choose one to undo it and everything after it, or to redo up to it. The list stays open even when that undoes opening it. The same actions feed the journey record ([journeys](../journeys/spec.md)), which is append-only: an undo is recorded as an action of its own and erases nothing.

**Decided: the record of what was done is a collection, not a panel type.** The data root's activity is three item kinds, **Edit** (one recorded outline change, with its before and after, who made it and whether it was reversed), **Event** (one timeline entry: a phase change, a gate or command check, a send-back, a note) and **Session** (one conversation an agent held: a chat, or a lifecycle session such as implement, verify, review, fix or a phase agent; its edits nest under it with **Nest by Part of**). A shipped **Activity** collection (`crates/tod-ui/defaults/collections.json`: `Item type is Edit, Event, Session, Setting`, `Show When, Tags, Phase`, `Sort by When descending`) lists them, and the same chips search (`Text contains`, a node's id finds its activity), filter (`Tag is Agent`, `Status is Reversed`, `Lifecycle phase is Review`) and sort. They are opt-in: a collection lists them only when an Item type criterion names one, so they never crowd All items. Selecting an entry opens its inspector, which shows who, when, what and the item (a link), the item before and after, and **Reverse this change** where reversal exists (through the daemon, the same `ReverseConversationActions` as a chat's change set; it refuses and names what changed since, and the reversal is an entry of its own). New entries arrive live with the rest of the data. Built in `tod_core::collection::activity`; the model gained `Item::at`, **Sort by When** and a **When** column.

What fits and what does not:

| Record | In the collection? |
|---|---|
| `conversation_actions` (every outline change, an agent's in a conversation and a direct edit's, with before and after and the reversal chain) | Yes, as Edit. Reversible only when made in a conversation; a direct edit has no conversation to reverse through |
| `node_timeline` (phase changes, gates, checks, send-backs, notes) | Yes, as Event. Recorded, not reversible (a send-back is moved forward again, not undone) |
| Conversations | Yes, as Session: its status (Working, Finished, Failed, Stopped), phase, what it ran on and its cost, and a link to its transcript in the conversation panel, which streams while the session runs. Read-only there: only the runner continues a lifecycle session |
| `journey_changes` (raw row feed, about 3 rows per Edit) | No: unreadable without per-table text and not reversible; stays merged into the inspector's own history |
| The user's undo stack (`CommandLog`) | No: it is the stack ⌘Z reaches (REQ-UNDO-01), 512 entries and a redo stack, kept in `tod.db` across restarts. Listing it in Activity needs the window's own steps persisted too |
| ZGX layout, view and collection edits (the shell's own undo) | No: in-memory in the window, not in the data root. Needs persisting before any list can show it |

**Decided** — Kept simple: Activity is a record, not a second undo. A row opens the item or setting it names; ⌘Z and ⇧⌘Z are the only way back, and there is no reverse-from-Activity or undo-to-here. A conversation's changes stay reversible from the conversation.

**Decided, for now:** the inspector's Activity section links to this collection filtered to the item. **Show all** (or **A** in the inspector) opens the data root's **Activity** collection (id `activity`) with one more criterion, `Text contains <the item's id>` (an Edit's and an Event's id holds its item's), as an `<unsaved>` collection in the next slot, the way Create from selection opens a list. A data root without that collection says so and opens nothing. Revisit if this proves awkward.

**Acceptance** — Make five changes, choose the third in Activity, and return to that point in one step. Redo to the latest.

## CON-RESPONSIVE-01 · Never block the UI

The UI thread only handles input and draws. Every action shows its result at once and hands the work (storage, git, network, agents, search) to another thread. Saving and undoing work the same way.

- Show the expected result immediately. If the work fails, restore the real state and say what failed.
- Work that takes noticeable time shows a spinner where its result will appear. The rest of the window stays usable.
- Actions on the same thing apply in the order they were made, including undo of one still being saved: a second ⌘Z pressed while the first is being applied waits and then undoes the next change. A conflict or a failure drops what waits, and a held key never queues.

**Acceptance** — With storage delayed by five seconds, every keystroke, layout change, and undo still responds in the next frame.

## What the existing app has

| | Existing app | Redesign |
|---|---|---|
| Undo | Ctrl+Z, off the UI thread | ⌘Z |
| Redo | None (core has it now: the command log's redo stack) | ⌘⇧Z |
| Covers | Outline and task data | Also layout, views, collections, marks, settings |
| Kept | Latest 50, in memory | Latest 512, across restarts (data steps) |
| List | Command history window, undo through an entry | Activity panel, undo or redo to an entry |

Reuse its approach of capturing the inverse with each change. [Command log](../../crates/tod-store/src/fleet/command_log.rs), [inverses](../../crates/tod-store/src/fleet/undo.rs)
