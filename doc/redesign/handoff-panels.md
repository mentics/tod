# Handoff: follow links, Shepherd, and Resolve blockers

Build these three in the [ZGX app](../../frontends/tod-zgx/README.md). They are designed, specified, and working with mock data in the [mockup](mockup/README.md) (`doc/redesign/mockup/index.html`). Nothing here is built in the app. Delete this file, and its link in the [README](README.md), when all three are.

| Piece | Specification | See it in the mockup |
|---|---|---|
| What a panel follows | [REQ-FOLLOW-01](../ui/shell-redesign.md#req-follow-01--choose-what-a-panel-follows) | The pin in the title bar of an inspector or conversation |
| Shepherd | [REQ-SHEPHERD-01](supervision.md#req-shepherd-01--see-and-steer-the-shepherd) | The **Shepherding** view |
| Resolve blockers | [REQ-BLOCKERS-01](supervision.md#req-blockers-01--clear-what-waits-for-me-one-task-at-a-time) | The **Resolve blockers** view |

Both panels also depend on [CON-SUPERVISE-01](supervision.md#con-supervise-01--a-task-waits-in-one-place) and [CON-DRAFT-READY-01](supervision.md#con-draft-ready-01--a-draft-reaches-the-user-only-when-it-is-ready). The specification decides when it and the mockup differ.

## Start from the implementation branch

The slots-and-views shell is on `js/zgx-gui-implementation-1fdfe6` (at `53332aca` on 2026-12-17), not on main. Work there, or merge it first. Merge main into it before starting, and expect two conflicts in meaning:

- **The branch deletes `workbench.md`** and splits it into `panel-types.md`, `conversation.md`, and `command-palette.md`. Keep the split. Carry over main's changes: the follow links, and the Shepherd and Resolve blockers rows. Then fix the links to `workbench.md` in the files main added or changed.
- **`panel-types.md` says sets of work are collections, "never code".** The user has decided that these two are panels of their own for now. They still take their tasks from a collection. Say so there, with the **Open** in [supervision.md](supervision.md).

## What the app has today

Paths are under `frontends/tod-zgx/src`, on that branch.

| Area | Today | Needed |
|---|---|---|
| `shell/layout.rs` | `Panel` has Collection, Inspector, Conversation, Tasks, Lifecycle, Workflows, Activity. `Layout` is saved with the view and has undo | A follow link for each slot, saved and undone with the layout. `Shepherd` and `Blockers` panels, each with its source collection |
| `collection/mod.rs` | One `shown` item, shared by both collection slots. The inspector shows that | A selected item for each slot, and one for the window |
| `main.rs` | One hosted body for each panel type, and one `COLLECTIONS` config id | Panels with their own state in each slot. Without this, two inspectors can't show different items |
| `collection/inspector.rs`, `decision.rs` | Fields, links, obligations, and the decision card | The shepherd record, and the draft's ready conditions |
| Data | Items, "who is next", and decisions, reloaded on store change notices | The additions below |

## Order

1. **Panels with their own state in each slot**, then **follow links**. Keep the link rules (loops, removal, copied views) in `layout.rs` as plain data with tests, like the rest of that file.
2. **Ready for you and Stalled**, in `tod-core`, with tests. Every view reads these, so neither panel may work them out itself.
   - Draft readiness extends `tod_core::pr_readiness` and `pr_draft_review`.
   - Stalled comes from `tod_core::next_actor` and the activity leases. No existing answer means exactly this, so first list which of its cases count.
3. **Resolve blockers.** Decisions already reach the app. Start with the queue and answering, then drafts, then briefs. The [`resolve-blockers`](../../.agents/skills/resolve-blockers/SKILL.md) and [`node-request-brief`](../../.agents/skills/node-request-brief/SKILL.md) skills say what a good brief holds.
4. **Shepherd.** Start with the read-only panel over the ledger, then Start, Pause, and Stop, then "do next" and "leave to me".
5. **The rest:** five [Shepherding settings](settings.md#shepherding), the ⌘⌥P shortcut setting, the Stalled icon in [visual-language.md](visual-language.md), the status bar counts, the two starter views, and the F1 keys.

## Decide before building step 4

These have no answer yet. Propose one, and ask the user where it is theirs to choose.

- **Who runs the shepherd.** Today a person starts the [`shepherd-manager`](../../.agents/skills/shepherd-manager/SKILL.md) skill in an agent session. The panel needs something that goes on when the app is closed. `tod-agentd` already hosts node runs, so it is the likely owner.
- **Where its state lives.** The [ledger](../../.agents/skills/shepherd-common/ledger.md) is a separate database, `<data root>/shepherd/ledger.db`, written by a Python script. It gives no change notice to the app and has no current step ([WORK-SHEPHERD-STEPS](supervision.md#req-shepherd-01--see-and-steer-the-shepherd)).
- **Scope.** The skill takes every unfinished task it is given. The panel starts from stalled ones.
- **Where briefs are stored**, and what makes one out of date. The skill publishes them as artifacts; the panel needs structured data: options with effects, diagram nodes and edges, and the code for each part.

## Rules that are easy to miss

- Only a person can mark a draft ready. The button does it on GitHub and asks the reviewer. It is recorded in Activity and can't be undone. tod itself never does it.
- Agent changes never go on the user's undo stack.
- Storage, git, GitHub, and agents stay off the UI thread ([CON-RESPONSIVE-01](undo-and-activity.md#con-responsive-01--never-block-the-ui)). A failure is shown with its cause, never swallowed.
- Test on a copy of the data root. The app opens the real one by default, and Start would run real agents on real tasks.
- Change the mockup and the documents in the same piece of work when the design changes ([how](README.md#keep-the-mockup-and-the-app-in-step)).

## Done when

Each **Acceptance** in the five linked entries passes in the running app on a copy of real data, from the keyboard, and the mockup, documents, and app agree.
