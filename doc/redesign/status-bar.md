# Status bar

The status bar runs along the bottom of every window. It holds counts of what needs attention, the notices list, the way into the log, and open incidents. It is shell chrome, not a panel, and every window on a data root shows the same counts.

## REQ-STATUS-01 · Counts are links

A count ("3 tasks need you", "2 agents working", "3 being shepherded") opens what is behind it. A count is never only a number: clicking it, or choosing it from the palette, shows the items it counted.

| Count | Opens |
|---|---|
| Tasks that need you | The Resolve blockers panel ([supervision](supervision.md)) |
| Tasks being shepherded | The Shepherding panel ([supervision](supervision.md)) |
| Agents working | A collection of the running agent sessions (REQ-STATUS-02) |
| Open incidents, while there are any | The Incidents panel (REQ-INCIDENT-01) |

**Where it opens.** A count opens what it counted as a peek ([peek, then dock](visual-language.md)): the panel floats over the slots, anchored above the status bar, and takes focus. Clicking the count again, Esc, or focusing another slot closes it, and focus goes back. The peek's dock button keeps it: it moves into the next empty slot beside the one that had focus, else a new one to the right, as **Create from selection** and the inspector's **Show all** do ([collection panel](collection-panel.md)). A panel that the view already shows is focused instead of peeked, and its count is drawn bold. A collection opened this way is `<unsaved>` until the user saves it. There are no modals or separate windows for it; only the Log has a window of its own (REQ-LOG-01).

## REQ-STATUS-02 · Agents working

The agents count opens a collection whose items are agent sessions now running. Each row shows the agent's model, the session, its cost so far and how long it has been running, and the task it is working on. The inspector follows the selected session. From a row the user can open the session's conversation or the task.

The collection is ordinary data and configuration: its query ("sessions that are running") ships as a default saved collection, so the user can change its columns, sort it, or save a variant like any other.

**Acceptance** — With two agents running, click "2 agents working". A peek opens above the status bar listing both sessions with model, cost and running time; the view's slots are unchanged. Click the count again: it closes. Open it again and dock it: it takes a slot beside the focused one, and the count turns bold. Select a session: the inspector shows it, and Enter on its task opens the task.

**Resolved** — Agent sessions are items of the type **Agent session**: one per live agent turn (a chat or a lifecycle protocol session; the autopilot's own run is not one), with the model, cost so far, running time and task as fields. The default collection is **Agent sessions running** (`crates/tod-ui/defaults/`; older data roots receive it once). A session in a cloud sandbox holds its lease there, so it is listed from what its supervisor syncs: the node's in-flight turn (`conversation_live`: conversation, start, cost so far) while its `cloud_activity` heartbeat is fresh. It shows the same fields, marked **cloud** in the Model column and by a Cloud tag, and appears with the turn's first output. The Running column advances every second while a session is listed, with no storage read.

## Notices

Every notification event of a kind that is not Off is also a **notice** listed at the right of the status bar, with an unread count ([settings](settings.md#notifications)). A row opens its task in an inspector and marks it read; **Mark all read** clears the count; a notice whose matter is settled turns grey and says "(settled)".

## REQ-LOG-01 · See what went wrong, and what tod did

The right end of the status bar is the way into the **Log**. It says what is new there since the app started or the user last looked ("2 errors, 5 warnings", red for errors, amber for warnings), else a quiet "Log". It opens the log in **a window of its own**, which the user moves, resizes, minimizes and closes like any other, and which stays open while they work in the slots. There is one for the whole app: clicking again, from any window, brings it to the front. It follows the theme, and closes with the last of tod's other windows. A view can still show the log in a slot (Set Panel); then the way in is drawn bold and focuses that slot instead. Every window shows the same count. Showing an entry is seeing it: a Log panel on screen with nothing filtered away clears the count.

The panel lists what the app, `tod-agentd` and the command-line tools logged, newest first, as it is written. Opened on something new, it starts at **Warnings**, which includes errors.

- **Find** — level (All, Warnings, Errors), source (All, App, Daemon, Tools), and a search of the whole message, not only the line shown.
- **Read** — the entry under the cursor is shown whole below the list, as text to select. New entries never move what is being read: scrolled away from the top, the list stays put and says "↑ 3 new".
- **Copy** — ⌘C or **Copy** takes the marked entries (⇧↑ ⇧↓, or ⇧click) with their time, level and source.

It holds the last 2,000 errors and warnings and the last 3,000 other entries of each source, so chatter never pushes an error out. Its foot names the files, which hold the rest. A log that cannot be read says so above the list.

**Where it comes from** — `tod_core::logging::reader` reads `log/tod.log`, `daemon/agentd.log` and `problems/` off the UI thread ([problems](../problems.md)). The app writes `tod.log` through `tod_core::logging::init_app`, with the detail of Settings, Log detail, or `--log-level` for one run; what a window shows as an error is logged too.

**Acceptance** — While the daemon logs an error, the status bar turns to "1 error" within two seconds. Click it: a separate window opens with the error at its top, and the view's slots are unchanged. Move and resize it, then click a slot: it stays. The status bar says "Log"; clicking that brings the window back to the front.

**Report a problem…** in the panel's toolbar starts a report (REQ-REPORT-01).

## REQ-INCIDENT-01 · One failure that holds many tasks

While an [incident](../lifecycle/incidents.md) is open the status bar counts it ("1 incident"); with none there is no count. A list that cannot be read says "Incidents not read" rather than nothing. The count opens the **Incidents** panel, one card for each:

- **What failed**, since when, and the last error in full.
- **What happens next**: when it is tried again and how often it has failed, that tod is trying it now, that an agent is looking into it, or the task that holds its request.
- **The tasks parked on it**, each with what it was doing. Clicking one opens it in an inspector. A notice (a review bot that is silent) parks nothing.
- **Dismiss** ends it and lets its tasks go on. A refusal says why, on the card.

A parked task's inspector says **Parked on** with the incident and its next try; clicking it opens the panel.

**Acceptance** — With one service failing for two tasks, the status bar says "1 incident". Click it: the card names the service, both tasks and the next try. Click a task: its inspector names the incident. Dismiss it: the count goes.

## REQ-REPORT-01 · Report a problem

**Report a problem…**, in the palette and in the Log panel, opens a dialog that makes a file to share. tod sends nothing, and says so.

- **What went wrong**, in the user's words. Closing the dialog keeps them until a report is saved.
- **What tod adds**: its version and build, the system, and the 40 newest warnings and errors. It is shown as it will be saved, and the user can change or remove any of it. Credentials and the home directory's path are taken out before it is shown.
- **A picture of the window**, off until the user turns it on, and shown before it is saved. It is of tod's own window as it was before the dialog opened, never the desktop or another program. Only macOS can take one; elsewhere the dialog says so.
- **Save as**, in Downloads unless changed. The report is a Markdown file, with the picture beside it as a PNG. Saving never replaces a file.

**Where it comes from** — `tod_core::problem_report` collects, takes out credentials and saves; `tod_ui::report` is the dialog. Sending a report waits for journeys.

**Acceptance** — After an error is logged, choose **Report a problem…**. The error is in the text. Remove a line, turn on the picture, save: the file holds what was shown, without that line, and names the picture beside it.
