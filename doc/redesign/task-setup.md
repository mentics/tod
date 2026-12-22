# Task setup

## Changes that remove a task's files

A task's worktree or sandbox is made from its Files settings. Any change that leaves some behind (another location, a location edited or deleted, Files turned on or off, moving or deleting a task) opens one dialog first. The change is made only once every one of them is gone, and never when the user cancels.

- It lists **every** affected worktree and sandbox with its task, where it is, and what stops its removal. A clean one says its branch is pushed first.
- One with uncommitted work lists its files and offers **Commit** (a work-in-progress commit on its branch), **Retry** (check again), **Shell** (open one there; the dialog stays open) and **Discard**.
- The confirm button names both halves ("Remove and change") and stays off until nothing is uncommitted or in use. Keyboard focus starts on the dialog, not on a button, so Enter never discards or removes by accident; Escape cancels, except while a removal runs.
- A failed removal says why and leaves the change unmade. What was already removed is not asked about again.
