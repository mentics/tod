# Shepherd

The panel that gets stalled tasks moving again (`doc/redesign/supervision.md`). It takes tasks from a collection (**Stalled** by default) and shows, live, which are being shepherded and by whom, which are up next and why they stalled, and what happened to the rest.

- One status icon per row, then the title, what is happening now, the phase, and how long.
- Selecting a row shows the task in the inspector: why it stalled, every step so far, and, for a pull request draft, what it still needs before it is yours.
- **Start**, **Pause** and **Resume** (P). F does a task next, L leaves one to you. All can be undone.
