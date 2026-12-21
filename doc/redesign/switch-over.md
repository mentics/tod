# Switching to the ZGX app

Make the ZGX app the one tod app, in the normal place in the code, and delete the GPUI one. Delete this file, and its link in the [README](README.md), when the last step is done.

## Where it ends

| | Today | After |
|---|---|---|
| App code | `crates/tod-ui` (GPUI) and `frontends/tod-zgx`, a workspace of its own | `crates/tod-ui` only, holding the ZGX code as a library with `run()` |
| Binary | `tod` and `tod-zgx` | `tod`, from the thin launcher `crates/tod`, which also builds `tod-agentd` beside it |
| Lockfile, `target/` | Two of each | One of each |
| Patched dependencies | `vendor/gpui-pre` | The zgx fork's `[patch.crates-io]` lines, in the root `Cargo.toml` |
| Names in the product | "tod ZGX", `com.cofactr.tod.zgx`, `zgx-app.sh` | "tod" everywhere; "ZGX" names only the UI framework |

## Order

Each step lands on main by itself and leaves a working app.

### 1. Move background work into the daemon

The GPUI window starts these, and neither the ZGX app nor `tod-agentd` does:

- transcript capture (`tod_core::run_transcript::spawn_capture`) and recording each agent session (`set_session_observer`);
- closing conversation turns cut off when the app stopped (`CloseInterruptedConversationTurns`).

They move to `tod-agentd`, which runs once per data root whichever window is open. The journey recorder also starts only there; journeys are deferred, so it stays off.

### 2. Swap the two apps

One commit that only moves files, so git follows the renames for work in progress elsewhere, then one that rewires:

1. `crates/tod-ui` → `legacy/tod-ui`, a workspace of its own with its lockfile, `vendor/gpui-pre`, and a `tod-old` binary.
2. `frontends/tod-zgx` → `crates/tod-ui`, in the main workspace. `main.rs` (4,200 lines) becomes `lib.rs`, a launch-options module, and the window.
3. `crates/tod` launches it. `build.sh`, `run.sh`, `install.sh`, and `release.sh` keep working on `-p tod`. `live.rs`'s building of `tod-agentd` from a checkout goes away, since cargo now builds it beside `tod`.
4. Carry over from the GPUI launcher: `--agent mock`, `--no-focus`, `--log-level` (done), `--verify-process-bundle`, the first-run data root choice, and leaving the inspection socket out of release builds.
5. macOS bundle, icon, and `tod://` registration under the final name. `scripts/zgx-app.sh` becomes part of `install.sh`.

The lockfile is an input to the sandbox binaries' hash, so this step (checked in a scratch copy: one workspace type-checks on macOS with 718 locked packages, 960 before) makes them, the orchestrator, and the watchdog read as out of date once. Run `scripts/deploy.sh` after it.

### 3. Build what is missing

Each is a session of its own, in its own worktree, merged to main when done. The old app is deleted once all of them are.

| Piece | Holds |
|---|---|
| Stuck requests | Give or decline a credential, retry a setup, answer a plan-step hand-off |
| Outline editing | Create (also from a Linear ticket), rename, describe, move, and delete an item, with what a delete removes shown first |
| Obligations, plan steps, findings | See and edit all three |
| Runner actions | Start, Stop now, Check now, Migrate to…, Reset environment, and the rest of `tod_core::runner_menu` |
| Task setup | Capabilities, Files location, branch, checks, and lifecycle state; commit or discard a location's uncommitted work |
| Suggestions and opening work | Accept and dismiss suggestions; open a task's terminal and code editor |
| Log window (done: [REQ-LOG-01](status-bar.md#req-log-01--see-what-went-wrong-and-what-tod-did)) | Errors, warnings, and logs of the app and the daemon |
| Cloud VMs | List and delete the workspace's sandboxes |
| Visual designer | The browser design flow, in a crate of its own |

Rules for all of them:

- New behavior goes in its own module, with only the wiring in shared files (`live.rs`, `main.rs`, `collection/mod.rs`, `shell/view.rs`), since several sessions edit those at once.
- Rules still in the old app move to `tod-core` (or the lowest crate that can hold them), and the old app calls them there. Nothing in the new app depends on the old one.
- Merge `origin/main` often.

After the deletion, as ordinary work: incidents, transcripts, PR controls beyond ready drafts, pasted images, reversing a chat's changes, "This is confusing", Report a problem.

**Decided** — Not rebuilt: the database viewer and command history. **Deferred:** journeys, both recording and sending. `tod_core::journey` and `tod-journey` stay in the code, and new actions need no `UserAction` record until then.

### 4. Delete

- `legacy/`, `vendor/gpui-pre`, the `tod-ui` build profile lines, and `prototypes/shell`.
- Code in `tod-core` and `tod-store` that only the GPUI app called.
- The UI documents it alone used: `doc/ui/unified-view*.md`, `task-panel*.md`, `item-list.md`, `doc/ui-style-guide.yaml`, and [handoff-panels.md](handoff-panels.md).
- In `AGENTS.md`: the GPUI focus, styling, list, unified view, and agent socket sections, replaced by the ZGX equivalents. Same for the README and [architecture](../architecture.md).
- The `shepherd-ui`, `shepherd-manager`, and `live-verify` skills drive the GPUI socket (`sock.py`, TCP). Move them to `zgx inspect` before this step.
