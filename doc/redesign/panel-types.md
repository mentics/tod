# Panel types

A view is a layout of slots, and each slot holds one panel ([slots and views](../ui/shell-redesign.md)). Views and saved collections are configuration in the data root, never code: the app ships a few of each (Default, Resolve blockers, Shepherding; All items, Needs my decision, Stalled) and copies them in the first time a data root has none, after which the user changes or deletes them like any other. Panel types are code. These are the panel types a slot can hold. Set Panel in the [command palette](command-palette.md) offers them, along with every saved collection.

| Panel type | Shows |
|---|---|
| [Collection](collection-panel.md) | The items a collection config selects, with the config widget above them. Browse and mark items, and see the scope of a bulk action before it runs |
| Inspector | The selected item's relevant fields, relationships, [obligations, plan steps and review findings](#a-tasks-work-in-the-inspector), effective obligations, history, and actions, its [setup](task-setup.md), its [pull requests](pull-requests.md), how a [generated list](task-setup.md#generated-lists) stands and its Refresh, and its [suggestions and ways to open its work](suggestions-and-opening.md). It [follows any panel, follows one panel, or stays on one item](../ui/shell-redesign.md#req-follow-01--choose-what-a-panel-follows), chosen with the pin in its title bar. A task's own obligation has **Design**: a block under it says what the agent is doing, takes a message, and has Open window (Re-dock), Accept, Stop and End design ([visual design](../ui/visual-design-browser.md)). |
| [Conversation](conversation.md) | A chat with an agent about a visible target, with structured results alongside a short reply |
| Settings | Individual flags and numbers, and the larger managers that live inside it (below) |
| [Shepherd](supervision.md#req-shepherd-01--see-and-steer-the-shepherd) | Get stalled tasks moving again, and show it live. A specialized panel, approved as an exception |
| [Resolve blockers](supervision.md#req-blockers-01--clear-what-waits-for-me-one-task-at-a-time) | Move through decisions and ready drafts, one brief at a time. A specialized panel, approved as an exception |
| [Log](status-bar.md#req-log-01--see-what-went-wrong-and-what-tod-did) | What the app, the daemon and the command-line tools logged, as it is written |
| [Incidents](status-bar.md#req-incident-01--one-failure-that-holds-many-tasks) | Open incidents: what failed, the tasks parked on each, the next try, and Dismiss |

Every panel follows [CON-KEYBOARD-01](product-definitions.md#con-keyboard-01--operate-every-component-by-keyboard). A command behaves the same whether it comes from the palette, a menu, or a shortcut. Marked rows and the cursor are distinct. An unsent message stays on its original target while the user browses elsewhere. A conversation follows what it is pointed at the same way an inspector does.

## A task's work in the inspector

A task's own **Obligations**, **Plan steps** and **Review findings** are inspector sections, read and edited in place (`crates/tod-ui/src/collection/work.rs`; every rule is in `tod_core::collection::work`).

- **One cursor runs over all three** (↑ ↓, or a click) while the inspector has focus. The row it is on is highlighted and shows what can be done to it, each button naming its key, so the other rows stay quiet.
- **Obligations** are grouped by kind, phase and section, each with where it stands (its verdict, or what it waits on) and whose it is: **yours** or **approved**, which no agent may change, or an agent's, with **Approve**. The user's edit makes it theirs. Product obligations the task chose are listed after them, read-only: they are edited on the product.
- **Design** is offered on the obligation under the cursor. While one is being designed its block stays under it, wherever the cursor goes.
- **Plan steps** keep their order and show status, note and links.
- **Findings** keep the review's order. The status and the three scores are buttons on the row. A **left** finding can be reopened, and then blocks. Under them is what the latest review covered, a lens it did not record in the danger colour.

| Key | Does |
|---|---|
| Enter | Edit the text (Enter saves, Shift+Enter is a new line, Esc cancels); on a finding, its statuses |
| N | Add below the cursor, of the same kind and section |
| ⌥↑ ⌥↓ | Move it |
| ⌫ | Delete it. No confirmation: ⌘Z brings it back |
| P | Approve an obligation |
| S, then 1–9 | Set a plan step's or finding's status |
| I, X, C | A finding's next importance, impact, complexity |

Every edit is one ⌘Z. A refused one keeps what was typed and says why. **Effective obligations** lists only what reaches the task from elsewhere.

**Guidance** lists the skills, files, review lenses and checks the task's agents are given, each with its reason. The user adds and removes here; a removed one is not selected again (`tod_core::guidance_view`).

## Runner actions

What the user can do with a task's run, the same from three places: the inspector's **Runner** section, a collection row's menu, and the [command palette](command-palette.md). `tod_core::runner_actions` decides what is offered and does it, from the same rules as `tod-cli runner` and the Shepherd ([runner menu](../runner-menu/design.md)); the app only shows and asks.

- **Inspector.** How the run stands and where it runs, a button with the action that state calls for (Start, Resume, Stop now…), an arrow with the rest, and **Defer…** or **Bring back**. The last action's result, or why it failed, stays below.
- **Row menu.** Right-click, or `R` on the current row: the runner actions, then **Chat with an agent about this** and **Navigate to…**.
- **Palette.** One command per action, on the selected task. One that its state does not offer says why.
- **No open-ended pause.** A task is stopped, or [deferred](supervision.md) for a time the user picks.
- **What removes something asks first.** Migrate to…, Reset environment and Delete sandbox list what would be stopped, pushed and removed. The highlight starts on **Cancel**. Migrate to… removes files through the [files dialog](task-setup.md), which handles uncommitted work; a running task is stopped first, then asked about its files.
- **Long work.** The popup shows progress and can be closed; the work goes on and says when it is done. A task does one at a time.

## Inside Settings

Settings holds plain settings (a theme, a hover delay) and also the places where larger things are managed. These are parts of Settings, not panel types of their own:

- **Appearance** — theme and hover delay.
- **Lifecycle editor** — author and publish workflows ([Lifecycle workflows](lifecycles.md)).
- **Locations** — where a node's files come from (this machine, a dev container, a cloud sandbox).
- **Cloud VMs** — the workspace's cloud sandboxes, and deleting one ([Settings](settings.md)).

**Settings sections** — the complete list is kept in [settings](settings.md). Every page and every section is a palette result: choosing it opens Settings in the focused slot and jumps to that page, scrolled to the section, with its first control focused.

## What is not a panel type

Anything that is a set of items is a collection with a config: work waiting on the user, failed or blocked work, metric alerts. Such a config is saved data, never code. Activity and changes ([undo and activity](undo-and-activity.md#req-activity-01--see-what-was-done)) are a collection too: **Edit**, **Event** and **Session** items, listed by a shipped **Activity** collection and opt-in by Item type. What does not fit (a persisted undo stack, the shell's own layout undo) is recorded there. The collections and views a data root starts with are shipped configuration, and one shipped later reaches an older data root once, by a migration that never puts back what the user changed or deleted ([shipped defaults](../ui/shell-redesign.md)).
