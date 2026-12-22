# Task setup

## Setup in the inspector

The inspector's **Setup** section, closed until asked for and then open in every inspector, holds what is set on one task. It is never a dialog: each control saves itself, off the window's thread, and says beside itself what it is doing, what was refused and why.

- **Lifecycle state** is a list of every state. Choosing one is the user's own move, with the same checks as `tod-cli lifecycle set`.
- **Capabilities** are switches in one list, each with its settings under it while it is on. Turning one off that holds data says what is lost and asks first, in place.
- **Inherited values are shown, with the task they come from.** Setting one here overrides it; the unset choice gives it back.
- **Files** picks one of the app's locations and names the branch. Locations themselves are the app's, edited in Settings ([settings.md](settings.md)), and Setup links there. A change that leaves a worktree or sandbox behind opens the dialog below.
- **A secret is write-only:** its value is typed masked, stored in the keychain, and never read back into a field.
- Text settings save with Enter or Save, and Escape puts the stored value back. A choice opens its list under itself.

## Each phase's agent

Skills, provider, model, effort and checks are set per phase on the Lifecycle page (Settings, Process), which Setup opens on the task. A phase shows what applies and where it comes from; **Edit** changes what this task sets and saves all of the phase at once. **Use inherited** clears it. *Delete sandbox* is on the Done phase and *Include review steps* on the draft pull request. **Checks as YAML** copies all of a task's checks to another task.

## Changes that remove a task's files

A task's worktree or sandbox is made from its Files settings. Any change that leaves some behind (another location, a location edited or deleted, Files turned on or off, moving or deleting a task) opens one dialog first. The change is made only once every one of them is gone, and never when the user cancels.

- It lists **every** affected worktree and sandbox with its task, where it is, and what stops its removal. A clean one says its branch is pushed first.
- One with uncommitted work lists its files and offers **Commit** (a work-in-progress commit on its branch), **Retry** (check again), **Shell** (open one there; the dialog stays open) and **Discard**.
- The confirm button names both halves ("Remove and change") and stays off until nothing is uncommitted or in use. Keyboard focus starts on the dialog, not on a button, so Enter never discards or removes by accident; Escape cancels, except while a removal runs.
- A failed removal says why and leaves the change unmade. What was already removed is not asked about again.
