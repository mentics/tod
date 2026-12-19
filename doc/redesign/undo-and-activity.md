# Undo, saving, and activity

One record of actions drives undo, redo, and the activity trail. Everything is saved as it happens, so there is no Save command to forget.

## REQ-UNDO-01 · Undo and redo every action

⌘Z undoes the latest action and ⌘⇧Z redoes it, from anywhere in the window. Both name what they did ("Undid: Removed slot · Inspector"). A new action ends the redo chain.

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

- The command log now has redo: an undo captures the inverse of what it applied, the entry moves to a redo stack under the same id, and a new change of the user's clears that stack (`FleetStore::redo_last`, `undo_entry`, `redo_entry`, served by `tod-agentd`).
- A data change is undone by its id, and only when it is the newest on the stack. Otherwise the refusal names what came after it (in another window, the existing app, or this window's own later change still being saved).
- On the data stack: every queued outline or task write of the user's, and the user's own outline writes through the interview path (the inspector's tags, the obligations and plan panels of the existing app). An agent's writes, `tod-cli`'s (an agent's unless it says otherwise) and the app's own batched writes are never on it.
- Not yet undoable: links (relationships have no captured inverse), settings pages, Files locations, workflow runs, notices. A tag added to an item without Tags is two steps (enable Tags, set the tags). Recorded, not undoable by design: answers to requests, a draft marked ready or sent back.
- Not built: undo going to where the action happened, and the stack surviving a restart. The data stack lives in `tod-agentd`'s memory (50 entries, kept while the app is closed, lost when the daemon restarts); the window's steps are lost when it closes.

**Open** — How far back the stack goes. The window's steps are per window and the data stack is shared by every window on the data root; whether that split is right.

**Open: conflicts.** Today an undo or redo whose inverse no longer applies fails and says why, leaving the data as it was, and a data change that is not the newest is refused, naming what came after. The options for doing better:

1. **Undo past it.** Offer to undo everything after it too (the existing app's undo-through), listed first.
2. **Ask per conflict.** Show what changed since (who, when, before and after) and offer: keep theirs (skip this undo), take mine (undo anyway, overwriting), or undo both.
3. **Merge per field.** Undo only the fields nobody has changed since, and say which were kept.
4. **Compensate.** Where a change cannot be reversed, offer a new action that restores the earlier state as a fresh change, recorded as such.

## REQ-SAVE-01 · Save every action automatically

Views, collections, settings, and items save on each change. Nothing is marked edited or unsaved, and nothing asks to be saved. Undo is the safety net, so deleting needs no confirmation when undo can restore it.

**Acceptance** — Change a layout, quit without saving, and reopen to the same layout.

## REQ-ACTIVITY-01 · See what was done

An **Activity** panel lists the user's actions, newest first, including undone ones. Choose one to undo it and everything after it, or to redo up to it. The list stays open even when that undoes opening it. The same actions feed the journey record ([journeys](../journeys/spec.md)), which is append-only: an undo is recorded as an action of its own and erases nothing.

**Decided: the record of what was done is a collection, not a panel type.** The data root's activity is three item kinds, **Edit** (one recorded outline change, with its before and after, who made it and whether it was reversed), **Event** (one timeline entry: a phase change, a gate or command check, a send-back, a note) and **Session** (the conversation an edit belongs to, its parent under **Nest by Part of**). A shipped **Activity** collection (`frontends/tod-zgx/defaults/collections.json`: `Item type is Edit, Event`, `Show When, Tags, Phase`, `Sort by When descending`) lists them, and the same chips search (`Text contains`, a node's id finds its activity), filter (`Tag is Agent`, `Status is Reversed`, `Lifecycle phase is Review`) and sort. They are opt-in: a collection lists them only when an Item type criterion names one, so they never crowd All items. Selecting an entry opens its inspector, which shows who, when, what and the item (a link), the item before and after, and **Reverse this change** where reversal exists (through the daemon, the same `ReverseConversationActions` as a chat's change set; it refuses and names what changed since, and the reversal is an entry of its own). New entries arrive live with the rest of the data. Built in `tod_core::collection::activity`; the model gained `Item::at`, **Sort by When** and a **When** column.

What fits and what does not:

| Record | In the collection? |
|---|---|
| `conversation_actions` (every outline change, an agent's in a conversation and a direct edit's, with before and after and the reversal chain) | Yes, as Edit. Reversible only when made in a conversation; a direct edit has no conversation to reverse through |
| `node_timeline` (phase changes, gates, checks, send-backs, notes) | Yes, as Event. Recorded, not reversible (a send-back is moved forward again, not undone) |
| Conversations | Yes, as Session, so edits nest under the session that made them |
| `journey_changes` (raw row feed, about 3 rows per Edit) | No: unreadable without per-table text and not reversible; stays merged into the inspector's own history |
| The user's undo stack (`CommandLog`) | No: 50 entries and a redo stack, in the daemon's memory, lost when it restarts. It does not meet "the stack survives a restart". ⌘Z reaches it (REQ-UNDO-01) |
| ZGX layout, view and collection edits (the shell's own undo) | No: in-memory in the window, not in the data root. Needs persisting before any list can show it |

**Open** — A direct edit cannot be reversed from Activity, nor can undo-to-here ("choose the third and return to that point") be offered, because that needs one persisted, ordered stack of undoable actions that includes layout, views and settings. Until that exists the Edit and Event rows are the record, and a conversation's changes are the reversible part. Also open: a row-level **Reverse** that forces past a conflict.

**Decided, for now:** the inspector's Activity section links to this collection filtered to the item. **Show all** (or **A** in the inspector) opens the data root's **Activity** collection (id `activity`) with one more criterion, `Text contains <the item's id>` (an Edit's and an Event's id holds its item's), as an `<unsaved>` collection in the next slot, the way Create from selection opens a list. A data root without that collection says so and opens nothing. Revisit if this proves awkward.

**Acceptance** — Make five changes, choose the third in Activity, and return to that point in one step. Redo to the latest.

## CON-RESPONSIVE-01 · Never block the UI

The UI thread only handles input and draws. Every action shows its result at once and hands the work (storage, git, network, agents, search) to another thread. Saving and undoing work the same way.

- Show the expected result immediately. If the work fails, restore the real state and say what failed.
- Work that takes noticeable time shows a spinner where its result will appear. The rest of the window stays usable.
- Actions on the same thing apply in the order they were made, including undo of one still being saved.

**Acceptance** — With storage delayed by five seconds, every keystroke, layout change, and undo still responds in the next frame.

## What the existing app has

| | Existing app | Redesign |
|---|---|---|
| Undo | Ctrl+Z, off the UI thread | ⌘Z |
| Redo | None (core has it now: the command log's redo stack) | ⌘⇧Z |
| Covers | Outline and task data | Also layout, views, collections, marks, settings |
| Kept | Latest 50, in memory | Across restarts |
| List | Command history window, undo through an entry | Activity panel, undo or redo to an entry |

Reuse its approach of capturing the inverse with each change. [Command log](../../crates/tod-store/src/fleet/command_log.rs), [inverses](../../crates/tod-store/src/fleet/undo.rs), [off-thread writes](../../crates/tod-ui/src/ui/off_thread.rs)
