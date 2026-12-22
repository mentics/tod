# Finishing the switch to the new app

`tod` is the new app: [crates/tod-ui](../../crates/tod-ui/README.md), in the main workspace, launched by `crates/tod`. The old GPUI app is unbuilt source in [crates/deprecated](../../crates/deprecated/README.md), kept to port from. This file lists what is left. Delete it, and its link in the [README](README.md), with the last item.

## What the old app did and the new one cannot yet

Each is a session of its own, in its own worktree, merged to main when done. `tod-cli` covers part of it meanwhile.

| Piece | Holds |
|---|---|
| Stuck requests | Give or decline a credential, retry a setup, answer a plan-step hand-off. **Built** |
| Outline editing | Create (also from a Linear ticket), rename, describe, move, and delete an item, with what a delete removes shown first. **Built** ([REQ-COLLECTION-05](collection-panel.md#req-collection-05--edit-the-outline)) |
| Obligations, plan steps, findings | See and edit all three. **Built** ([in the inspector](panel-types.md#a-tasks-work-in-the-inspector)) |
| Runner actions | Start, Stop now, Check now, Migrate to…, Reset environment, and the rest of `tod_core::runner_menu`. **Built**: [Runner actions](panel-types.md#runner-actions) |
| Task setup | Capabilities, Files location, branch, checks, and lifecycle state; commit or discard a location's uncommitted work. **Built** ([Task setup](task-setup.md)) |
| Suggestions and opening work | Accept and dismiss suggestions; open a task's terminal and code editor |
| Log window | Errors, warnings, and logs of the app and the daemon, with `--log-level`. **Built** ([REQ-LOG-01](status-bar.md#req-log-01--see-what-went-wrong-and-what-tod-did)) |
| Cloud VMs | List and delete the workspace's sandboxes. **Built** ([Settings, Cloud VMs](settings.md#cloud-vms)) |
| Visual designer | The browser design flow, in `crates/tod-visual-design`; Design on an obligation in the inspector. **Built** ([Panel types](panel-types.md)) |

Not assigned yet:

- **Chats that outlive the window.** A chat's agent runs in the app's process, so closing the app ends its turn. In progress: chats hosted by `tod-agentd`.
- **Choosing the data root in the app.** With none configured, the app stops and says so; it only reads `install.toml`.
- **Generated lists.** Refreshing a generator (a list filled from Linear, say) and editing its settings ran only in the old app; `tod_core::generator` still does the work. `clear_interrupted_refreshes` has to run in whichever process refreshes them.
- **Install the macOS bundle.** `scripts/macos-app.sh` builds `tod.app`; `install.sh` installs a bare program, which cannot take `tod://` links.
- Then, as ordinary work: incidents, transcripts, PR controls beyond ready drafts, pasted images, reversing a chat's changes, "This is confusing", Report a problem.

Rules for all of them:

- New behavior goes in its own module, with only the wiring in shared files (`lib.rs`, `live.rs`, `collection/mod.rs`, `shell/view.rs`), since several sessions edit those at once.
- A rule still in the old app moves to `tod-core` (or the lowest crate that can hold it). Leave the old copy as it is.
- Merge `origin/main` often.

**Decided** — Not rebuilt: the database viewer and command history. **Deferred:** journeys, both recording and sending. `tod_core::journey` and `tod-journey` stay in the code, nothing starts the recorder, and new actions need no `UserAction` record until then.

## Then clean up

- `crates/deprecated/`, and its `exclude` line in the root `Cargo.toml`; `prototypes/shell`.
- Code in `tod-core` and `tod-store` that only the old app called.
- The documents it alone used: `doc/ui/unified-view*.md`, `task-panel*.md`, `item-list.md`, `doc/ui-style-guide.yaml`, and [handoff-panels.md](handoff-panels.md).
- In `AGENTS.md`: the "Unified view" section and every mention of a file in `crates/deprecated`.
- Files the app keeps in the data root under `zgx-` names (`zgx-chats/`, `zgx-appearance.json`), with a move of what is there.
