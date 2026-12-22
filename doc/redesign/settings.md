# Settings

Every setting the redesign needs, from the [existing app](../../crates/tod-store/src/settings.rs) and these documents. The [design mockup](README.md#keep-the-mockup-and-the-app-in-step) shows all of them. The wording here is the wording in the interface.

## REQ-SETTINGS-01 · Find and change any setting quickly

- **Five groups, eighteen pages.** You, Agents, Workspaces, Process, Data. Workflows and Lifecycle sit among the pages and open their own editors. [Pages and sections](#pages-and-sections) is the one list of every page and its sections.
- **Find a setting** (press `/`) searches names, descriptions, and choices, and shows live controls. The command palette opens any page or section: choosing it opens Settings in the focused slot, jumps to the page, scrolls to the section and focuses its first control.
- **Common settings first.** Rarely changed ones are in folded sections, marked *advanced* below, which say how many have been changed.
- **Changed from default** lists every setting that has been moved. Each has a button that puts its default back.
- **Changes save at once and can be undone** ([REQ-SAVE-01](undo-and-activity.md#req-save-01--save-every-action-automatically)). Invalid input is refused beside the field, and the saved value stays.
- **Secrets** can be added, replaced, or removed, never read back. They are recorded in Activity without their value and can't be undone, so removing one asks first.
- **A setting that can't apply** stays visible, greyed out, and says what to turn on first.
- **Checks and other slow actions** run in the background and show their result beside the button ([CON-RESPONSIVE-01](undo-and-activity.md#con-responsive-01--never-block-the-ui)).
- **One description each.** Pages are drawn from a list of settings (name, description, value, control), so adding one adds it to search, the palette, and Activity.

**Acceptance** — Press `/`, type "idle", and change how long a terminal stays connected without knowing its page. Undo it from anywhere. Do the same with the keyboard alone.

## REQ-NOTIFY-01 · Hear about what needs me, and nothing else

- Each kind of event is off, shown in tod, or sent to the desktop.
- A notification names the task and what is wanted. Clicking it opens that item.
- One event sends one notification. It clears by itself when the matter is settled anywhere.
- Turning a kind off never hides the work: it still counts in the [status bar](status-bar.md).

**Acceptance** — With tod behind another app, a decision arrives on the desktop. Click it and answer. Ten tasks held up by one outage send one notification.

Notifications go to the desktop only. There is no phone delivery; Slack will be supported later. (The choices above are saved in the data root's `tod.db`, machine-local; command shortcuts are saved there too.) **Built**: Test sending (one real notification through the daemon's delivery, requested in `tod.db` and answered by the daemon), the adapters list (Desktop; Slack not built yet; no phone), and the Permission button (opens the system's notification settings; macOS does not let a program read the grant, so the status says to check that terminal-notifier is allowed).

**Delivery** — `tod-agentd` runs `tod_core::notifications::pass` on each tick, no model. It finds events from facts the store holds: `decision` (a node's next actor is You for a request or permission), `stopped` (You for a failure, stop, or a request whose run ended), `review` (You, a draft ready), `done`, `incident` (one per open incident, not per parked task), `suggest` (an open suggestion), `reply` (a freeform chat the user has written in whose latest turn is the agent's words) and `metric` (a watched metric whose latest window is past its threshold; one event per episode, so a recovery and a later breach are two). Each is told once (`notification_delivered` in `tod.db`, so a restart does not repeat it). A kind's first look records what already holds as its baseline and tells nobody. Every event of a kind that is not Off becomes a **notice** (`notices` in `tod.db`), which the ZGX app lists from its status bar with an unread count; each opens its task, and reading one marks it read. A kind set to Desktop is also sent to the system once. Quiet hours hold desktop events until they end; "Wait to group" sends what has waited that long as one notification, several as one summary.

**System delivery** — On macOS the daemon uses `terminal-notifier` when it is installed (`brew install terminal-notifier`): a click brings the app to the front on what the notification is about, and the notification can be cleared later. One about a task opens that task; a summary of several, or one about no task, opens the Notifications list (`tod://notifications`). The click hands the link to the running window through `<data root>/link.sock`, so it works however the app was started; with no window running it opens the app registered for `tod://`. Without it the daemon falls back to `osascript`, whose notifications have no click action and cannot be cleared. Any other system gets an error in the daemon log saying delivery is not built there.

**Only when tod isn't in front** — With the setting on (the default), a desktop notification is held while a tod window is the frontmost application, and sent on the first tick after it is not, if the matter is still unsettled then; it shows in the app meanwhile. The daemon asks the system when something is due (`lsappinfo front`, then the front process's executable name, `tod`), so nothing in the app can leave it stuck, and no permission prompt is needed. If the system cannot say, the pass fails with that error in the daemon log and sends nothing.

**Clear once settled** — A notice whose event no longer holds (the decision answered, the task no longer waiting on you, the metric back in range, the chat answered) is marked settled, and its desktop notification is removed from Notification Center (`terminal-notifier -remove`; once no unsettled notice shares it). A removal that fails is an error in the daemon log and is tried again next tick.

**Mute one task** — A muted task (`notification_muted`; the inspector's Notifications row, or `tod-cli notices mute <node>`) makes no notice and sends nothing, for every kind. Its older notices settle as usual.

## REQ-KEYS-01 · Change any shortcut

- Every shortcut that works across the window can be changed or removed. Some commands that have none can be given one.
- Keys inside a panel (arrows, Space, Enter, Escape, `/`) are fixed.
- A combination already in use says by what, and asks before taking it. Combinations the system owns are refused.
- Every hint, tooltip, menu, and the key reference shows the shortcut in use.

**Acceptance** — Set Search tod to ⌘J. The search button shows ⌘J, ⌘K does nothing, and undo puts it back.

**Built** — Giving a shortcut to any palette command, from the palette: Shift+Enter on a command row, then the keys. Saved with the other command shortcuts (`tod.db`, machine-local); the window runs a command by its recorded key.

**Built** — Secret fields (Linear, GitHub, Claude and Codex subscriptions, Codex API key, Blaxel) go through the credential store, masked, never read back; Remove asks first. List editors (Review bots, Commands that fix a check, How repositories ship, Replaced commands, Databases, Services, Environment presets, a GitHub token for each repository or owner) fold each entry to a line, open it in place and save the whole list, showing the store's refusal under it. A read-only window follows changes made to the data root by watching its database files.

- **GitHub token for each repository or owner** is the existing app's list (`tod_store::orchestrator_github`: names and patterns in `orchestrator-github.json`, each token in the credential store under its entry, never in the file). A row under the list adds, replaces or removes each entry's token; removing an entry removes its token. Which token reads a repository is core's rule (`tod_core::orchestrator_github::token_for`: the most specific of `owner/repo`, `owner/*`, `*`, else the one token for all repositories; a route whose token is missing is an error, never another token), and the page's **Which token?** asks it and shows where the token comes from, never the token. **Send** puts the tokens in the orchestrator's proxy (`apply`) and shows its refusal, with a way to send anyway.
- **Sites behind Cloudflare Access** (`tod_store::cloudflare_access`): the signed-in sites with when each expires (an expired one says so), **Sign in** to a new address or **Sign in again** (one, or every site), **Remove** asks first. The sign-in is `cloudflared`'s, in the background, and its real error shows beside the button.
- **Services** are `[[service]]` in `sandboxes.toml`, checked by `Service::validate`; each service's credential is a row below the list (`Sandboxes::set_service_token`), removed with its service.
- **Environment presets** are the user's `environment-presets.toml` (`environment_presets::save_user_presets`, each checked as the entry it makes); a preset with the id of a shipped one replaces it.
- **Blaxel**: **Sign in with** (Blaxel CLI or API key) and a **Connection** check, in the background, that signs in and counts the workspace's sandboxes, or shows the real error.
- **Activity**: every secret set or removed anywhere above (and the fixed secret fields) is an item of kind **Setting** in the Activity collection ("Set secret: GitHub token acme"), from the machine-local `secret_changes` table. It records the field, never the value, and says it cannot be undone. A failure to record it is shown beside the secret, not dropped.

## Pages and sections

The complete list, in the order the page list shows. Every page is a palette result, and so is every section named here ([command palette](command-palette.md)); the app's pages are checked against this table (`--smoke-test`), so a page or section added in one is added in the other.  *Other palette commands* on Keyboard shortcuts appears only once a command has been given a key from the palette, so it is not a result.

| Group | Page | Sections |
|---|---|---|
| You | Appearance | none |
| You | General | Window; Opens with; Links |
| You | Notifications | Tell me when; Desktop notifications; Quiet hours; Desktop delivery |
| You | Keyboard shortcuts | Pinned panels; Commands you can give a key; Views and slots; Panels; Palette commands |
| Agents | Agents | Providers; Coding agent; Chat agent; Limits; Adapters |
| Agents | Accounts | Work tracking and code; A token for each repository or owner; Sites behind Cloudflare Access; Agents in the cloud; Storage |
| Workspaces | Locations | Locations; Branches and worktrees; Treehouse |
| Workspaces | Cloud sandboxes | Workspace; API key; New sandboxes; Commit author; Replaced commands; Golden sandboxes; When idle; Machine and orchestrator |
| Workspaces | Cloud VMs | Sandboxes |
| Workspaces | Databases and services | Databases; Services; Service credentials |
| Workspaces | Environment presets | Presets |
| Process | Workflows | none |
| Process | Lifecycle | none |
| Process | Reviews and requests | Judging work; Requests |
| Process | Pull requests | Review bots; Limits; CI checks; Shipping; While waiting for a reviewer |
| Process | Shepherding | Shepherd; Blockers |
| Process | Self-improvement | none |
| Data | Data and privacy | Journeys; Journey details; Files; Folders |
| Data | Changed from default | none |

Workflows is the lifecycle workflow editor and Lifecycle is the focused task's lifecycle; each is its own editor and has no sections. Self-improvement is the lessons panel.

**Cloud sandboxes** — *Connection* checks the sign-in on **Check** and again by itself a moment after the workspace, the way to sign in or the API key is changed (a burst of changes is one check; it runs in the background and the page keeps working). *Golden sandboxes* has a **Refresh** button that does what `tod-sandbox golden refresh` does, in the background, showing each step as it goes and the real error if one fails. *Commit as* and *Commit email* (the Commit author section) are the author of commits made in a sandbox, kept in the data root's `tod.db` (seeded once from this computer's Git name and email); both are needed, and changing them applies to sandboxes made from then on. A change goes on the data undo stack: ⌘Z puts the old author back and opens the page at that section.

**Cloud VMs** — the workspace's sandboxes that tod manages, asked from Blaxel when the page opens and on **Refresh**; listing wakes none. They are in four groups, each shown only while it has one: *Golden sandboxes*, *Tasks’ sandboxes*, *Orphans* (`node-*` ones no record on this computer names, over 6 hours old) and *Other sandboxes*. A row says the task it belongs to (**Open task** shows it), how it is billed, when it was made, and its labels. **Delete…** is only on a task's own sandbox and an orphan; every other row says why not, since a teammate's sandbox looks like one no task here uses. Deleting asks first, with what it does: a task gets a new sandbox when it next has work, its commits are pushed and its uncommitted changes saved first (which may wake it), and a running task is stopped (**Stop and delete**). A delete that fails deletes nothing, shows the error, and only then offers to lose the uncommitted changes. The rules are `tod_core::cloud_vms`.

## Controls

| Control | For | Keys |
|---|---|---|
| Switch | On or off, always with the word | Enter or Space |
| Segmented choice | Two to four short choices | ← → |
| Menu | More choices | Enter, then ↑ ↓ |
| Integer field | Whole numbers, with unit and range | Enter to edit; ↑ ↓ step by 1, Shift by 10 |
| Text field | Text, checked as it is saved | Enter to edit and save, Escape to put back |
| Secret field | Add, Replace, Remove | Enter |
| Toggle tags | Any number from a fixed set | Click, or ← → to move and Space or Enter to toggle (decided) |
| Ordered list | A priority order | Drag, or Shift ↑ ↓ to move, Delete to remove |
| List editor | Entries with several fields, opened in place | → opens, ← closes, Delete to remove |
| Shortcut field | One key combination | Enter, then press the keys; Escape keeps the old one, Delete removes it |
| Button with status | Something to run, with its last result | Enter |

## You

### Appearance

How tod looks.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| Theme | Monochrome uses no colour; greyed out still means inactive. | Dark / Light / Monochrome; Dark | Segmented choice |
| Hover delay | How long to hover before information appears. | 0–5,000 ms; 500 | Integer field |

### General

The window, and the apps tod hands things to.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Window** |  | | |
| Keep tod above other windows | Windows only. | On or off; off | Switch |
| **Opens with** |  | | |
| Terminal | Where shells and handed-off agent sessions open. | A program or folder; The system’s terminal | Text field with **Choose…** |
| Design browser | Browser for the visual design window. | A program or folder; Find Chrome | Text field with **Choose…** |
| Open tod:// links in this app | Links to items in documents, chats and tickets. | Nothing to set | Button with status |

### Notifications

What tod tells you about, and how. A notification names the task, and clicking it opens it.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Tell me when** | *In tod shows a short message in the window. Desktop also reaches you in other apps.* | | |
| A decision needs me | A task can’t go on without your answer. | Off / In tod / Desktop; Desktop | Segmented choice |
| Work failed or stopped | tod has run out of things to try. | Off / In tod / Desktop; Desktop | Segmented choice |
| A service or sign-in is down | Once for the problem, not once for each task it holds up. | Off / In tod / Desktop; Desktop | Segmented choice |
| A chat reply is ready | Only for a conversation you are not looking at. | Off / In tod / Desktop; Desktop | Segmented choice |
| A pull request is ready for a person | Everything tod can do on it is done. | Off / In tod / Desktop; In tod | Segmented choice |
| A task is done | It finished its workflow. | Off / In tod / Desktop; In tod | Segmented choice |
| A metric passes its alert | The limit is set on the metric’s view. | Off / In tod / Desktop; In tod | Segmented choice |
| tod suggests something | Follow-up work, or a change to its own guidance. | Off / In tod / Desktop; Off | Segmented choice |
| **Desktop notifications** |  | | |
| Permission | macOS decides whether tod may show them. | Nothing to set | Button with status |
| Only when tod isn’t in front | In front, they wait, and show in tod meanwhile. | On or off; on | Switch |
| Play a sound | The system’s notification sound. | On or off; off | Switch |
| Count on the app icon | How many decisions are waiting. | On or off; on | Switch |
| Wait to group | Several within this time arrive as one. 0 sends each at once. | 0–600 s; 10 | Integer field |
| **Quiet hours** |  | | |
| Use quiet hours | Desktop notifications wait, then arrive as one summary. | On or off; off | Switch |
| From | When they start. | An hour; 22:00 | Menu |
| Until | When they end. | An hour; 08:00 | Menu |

### Keyboard shortcuts

Shortcuts that work anywhere in the window. Keys inside a panel, such as arrows, Space and Esc, are fixed; F1 shows them.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Anywhere** |  | | |
| Search tod | Items, collections, commands and settings. | A key combination; ⌘K | Shortcut field |
| Open or close Settings | Same as the gear in the title bar. | A key combination; ⌘, | Shortcut field |
| Undo | In a text field, undoes typing. | A key combination; ⌘Z | Shortcut field |
| Redo | Puts back what you undid. | A key combination; ⌘⇧Z | Shortcut field |
| Show the keys that work here | They change with what has focus. | A key combination; F1 | Shortcut field |
| Dock the keys in a slot | Stays open and follows focus. | A key combination; ⇧F1 | Shortcut field |
| **Views and slots** |  | | |
| Switch view | Also creates, renames and deletes views. | A key combination; ⌘⌥V | Shortcut field |
| What a panel follows | For an inspector or a conversation. | A key combination; ⌘⌥P | Shortcut field |
| Layout menu | Split, span, resize or remove the slot. | A key combination; ⌘⌥L | Shortcut field |
| Choose this slot’s panel | A collection, the inspector, a conversation and more. | A key combination; ⌘P | Shortcut field |
| Move between slots | With any arrow. | Keys held with an arrow; ⌘⌥ arrows | Shortcut field |
| Resize the slot | With any arrow. | Keys held with an arrow; ⌘⌥⇧ arrows | Shortcut field |
| Split right | Adds a slot beside this one. | A key combination; none | Shortcut field |
| Split below | Adds a slot under this one. | A key combination; none | Shortcut field |
| Remove the slot | Its space goes to the slots around it. | A key combination; none | Shortcut field |
| New view | Starts from the current one, or empty. | A key combination; none | Shortcut field |
| **Panels** |  | | |
| Show Activity | What you did, to undo or redo. | A key combination; none | Shortcut field |
| New collection | In a collection panel. | A key combination; none | Shortcut field |
| Send the message | While writing to an agent. | A key combination; ⌘↵ | Shortcut field |
| All shortcuts | Puts every shortcut back to its default. You can undo this. | Nothing to set | Button with status |

## Agents

### Agents

Which agents do the work, and how many at once. A task or a workflow step can override the agent.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Providers** | *tod uses the first one that has usage left.* | | |
| Provider order | Remove a provider to keep tod from using it. | Ordered list of providers; Claude | Ordered list |
| **Defaults** |  | | |
| Coding agent | For work started from a task. | Provider, model, effort; Claude, Default, Auto | Three menus |
| Chat agent | For conversations you start. | Provider, model, effort; Claude, Default, Auto | Three menus |
| **Limits** |  | | |
| Sessions at once | Most agent sessions a batch job runs together. | 1–16; 4 | Integer field |
| Context budget | A conversation starts a fresh session once it passes this. | 1,000 or more tokens; 100,000 | Integer field |
| **Adapters** · advanced | *The programs tod talks to each agent through.* | | |
| Claude adapter | Which one runs Claude, and whether it is the latest. Install one for tod only, which `tod-agentd` keeps up to date, or update the one everyone on this computer uses. | Nothing to set | Button with status |
| Codex adapter | Installed for tod only, or found on PATH. | Nothing to set | Button with status |

### Accounts

Every sign-in and key in one place. Secrets are kept in the system keychain, can be replaced or removed, and are never shown again.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Work tracking and code** |  | | |
| Linear | API key for tickets and Linear collections. A task’s environment can use another. | Secret | Secret field |
| GitHub | A token for each repository or owner. The most specific match is used. | Repository, token | List editor |
| **Agents in the cloud** | *Agents on this computer use their own sign-in.* | | |
| Claude subscription | The token from claude setup-token. | Secret | Secret field |
| Use this computer’s Codex sign-in | Copies the current ChatGPT sign-in to each new sandbox. | On or off; off | Switch |
| Codex subscription | Access token from your ChatGPT workspace. Used before the API key. | Secret | Secret field |
| Codex API key | Bills the OpenAI API project. | Secret | Secret field |
| **Sites behind Cloudflare Access** |  | | |
| Sites | Agents in the cloud can open these as you. | Address | List editor |
| **Storage** · advanced |  | | |
| Keep secrets in encrypted files | Instead of the system keychain. | On or off; on | Switch |

## Workspaces

### Locations

Where a task’s files come from. A task picks one, and everything under it inherits the choice.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| Locations | Each has a name and says where a task’s files are made. | Name, runs in, repository, container, repository is on this computer, starts from, a worktree for each task, treehouse in the container | List editor |
| **Branches and worktrees** |  | | |
| Branch name | For a task with no branch yet. Uses {slug}, {title}, {ticket}, {ticket_lower} and {id}; [ ] is left out when empty. | Text; `task/{slug}` | Text field |
| Make worktrees with | Treehouse keeps a pool ready; Git makes one each time. | Treehouse, else Git / Treehouse / Git; Treehouse, else Git | Segmented choice |
| **Treehouse** · advanced |  | | |
| Program | Where Treehouse is. | A program or folder; treehouse, on PATH | Text field with **Choose…** |
| Worktrees folder | Where the pools live. | A program or folder; Inside the data folder | Text field with **Choose…** |

### Cloud sandboxes

Sandboxes that run tasks in the cloud. Each task gets its own.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Workspace** |  | | |
| Blaxel workspace | Your team shares one. Empty turns cloud sandboxes off. | Text; off | Text field |
| Sign in with | How this computer signs in to the workspace. | Blaxel CLI / API key; Blaxel CLI | Segmented choice |
| **API key** |  | | |
| Blaxel API key | Used when signing in with a key. | Secret | Secret field |
| Connection | Tests the sign-in; runs again by itself after the workspace, sign-in or key changes. | Nothing to set | Button with status |
| **New sandboxes** |  | | |
| Default image | Used when a location names none. | Text; tod’s image | Text field |
| **Commit author** | *What every commit made in a sandbox is authored as.* | | |
| Commit as | Author name on commits made in a sandbox. | Text; This computer’s Git name | Text field |
| Commit email | Author email on those commits. | Text; This computer’s Git email | Text field |
| **Replaced commands** | *An agent that runs the first is told to run the second.* | | |
| Replaced commands | An agent that runs the first is told to run the second. | Command, run instead | List editor |
| **Golden sandboxes** |  | | |
| Golden sandboxes | New sandboxes are copies of their repository’s golden. Remake them to apply changes made here. | Nothing to set | Button with status |
| **When idle** | *An open connection keeps a sandbox awake and billed. Reconnecting takes under a second.* | | |
| Disconnect a terminal after | A running command keeps it open. 0 never disconnects. | 0–86,400 s; 3 | Integer field |
| Disconnect Zed after | 0 never disconnects. | 0–86,400 s; 10 | Integer field |
| Disconnect an agent after | Counts from the end of its turn. | 0–86,400 s; 3 | Integer field |
| **Machine and orchestrator** · advanced |  | | |
| Region | Where sandboxes run: a Blaxel region. | Text; us-was-1 | Text field |
| Memory | For each new sandbox. | 1,024–32,768 MB; 4,096 | Integer field |
| Owner label | Shows whose sandbox is whose in a shared workspace. | Text; this computer’s user name | Text field |
| Wake sandboxes with | What resumes a task that is waiting. | Orchestrator / Blaxel; Orchestrator | Segmented choice |
| Orchestrator | The sandbox that coordinates the others. | Text; `tod-orchestrator` | Text field |
| Orchestrator volume | Keeps its data if the sandbox is remade. | Text; None: its own disk | Text field |
| Use this computer's Codex sign-in | Sandboxes get its short-lived access token, never the token that renews it. | On / Off; Off | Switch |
| Give Claude its token by | The proxy keeps it out of the sandbox. | Proxy / Environment; Proxy | Segmented choice |

### Cloud VMs

The workspace’s sandboxes: how each is billed, and the task it belongs to. Looking wakes none.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Sandboxes** |  | | |
| Each sandbox | Its task, billing, age and labels. | Nothing to set | **Open task** and **Delete…** buttons |

### Databases and services

What agents in the cloud can reach through this computer. Nothing here is stored in a sandbox.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Databases** | *Agents sign in with a short-lived AWS login.* | | |
| Databases | The databases an agent can ask for by name. | Name, host, port, user, database, AWS region, AWS profile, port in the sandbox | List editor |
| **Services** | *Read-only.* | | |
| Services | Hatchet, Redis or a web API, read-only. | Name, kind, address, tenant, user, database number, paths agents may read, token header, token | List editor |

### Environment presets

Ready-made services to add to a task’s environment. The secret itself is entered on the task.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| Presets | One for each service. | Service, variable, hosts, sent as, header, user name, test address | List editor |

## Process

### Workflows

The list of lifecycle workflows. Each opens its graph and the selected step, as in [Lifecycle workflows](lifecycles.md).

### Reviews and requests

How work is judged, and what reaches you. Checks, skills and agents belong to each workflow step.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Judging work** |  | | |
| Judge each phase with a fresh agent | It can’t edit; it sends fixes back. Off: the agent that did the work decides. | On or off; on | Switch |
| Review rounds | Review-and-fix rounds before the run stops and asks you. | 1–50; 2 | Integer field |
| Rounds that fix minor findings | After these, only major findings and blockers hold work up. 0 never holds for minor ones. | 0–50; 2 | Integer field |
| Quick fix turns | Tries a small agent gets at a failing check before a full fix. | 1–20; 3 | Integer field |
| **Requests** |  | | |
| Check requests before they reach you | A small agent answers what it can and writes a short brief for the rest. | On or off; on | Switch |

### Pull requests

What makes a pull request ready, and how long tod keeps working on it.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Review bots** | *A pull request waits for each of these.* | | |
| Review bots | Who must review, and what to do if they stay silent. | Bot, lowest passing score, reviews drafts, ask for a review with, wait before asking, ask again after, times to ask, if it never answers, out of reviews when it says | List editor |
| **Limits** |  | | |
| Feedback rounds | Rounds in a row before tod stops and asks you. | 1–50; 4 | Integer field |
| Rounds on one thread | Before tod hands that thread to you. | 1–50; 3 | Integer field |
| Reruns of a broken CI job | When the job was cancelled, timed out or lost its machine. | 0–10; 2 | Integer field |
| **CI checks** |  | | |
| Commands that fix a check | tod runs the command and commits the result, with no agent. | Check, command | List editor |
| Skip the quick fix for | Checks that go straight to a full fix. | Check names; None | Text field |
| **Shipping** |  | | |
| How repositories ship | When a merged change counts as released. Others wait for a GitHub release. | Repository, released by | List editor |
| **While waiting for a reviewer** · advanced |  | | |
| Working day starts | Reviewers’ first hour. | An hour; 08:00 | Menu |
| Working day ends | Reviewers’ last hour. | An hour; 19:00 | Menu |
| Weekdays only | Weekends count as off hours. | On or off; on | Switch |
| Reviewers’ time zone | Whose working day it is. | A time zone; This computer’s | Menu |
| Look again every | During the working day. | 1–1,440 min; 5 | Integer field |
| Otherwise every | Outside the working day. | 1–1,440 min; 240 | Integer field |

### Shepherding

How tod gets stalled tasks moving, and what it clears before asking you. [The panels](supervision.md) The Shepherd never changes tod's own code: when tod is the cause, it records a lesson for [self-improvement](#self-improvement).

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Shepherd** |  | | |
| Tasks at once | Most tasks shepherded at the same time. Each one uses agents. | 1–12; 3 | Integer field |
| Set aside a task over | What it spent in the last day. It comes to you instead of running on. | 1–1,000 dollars; 40 | Integer field |
| **Blockers** |  | | |
| Let an agent try first | A blocker reaches you only if an agent can’t clear it. tod's triage (`lifecycle.triage`). | On or off; on | Switch |

### Self-improvement

How tod turns lessons into changes to its own guidance.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Process reviews** |  | | |
| Put reviews under | Each review makes a task here. Empty turns reviews off. | A task; Off | Text field |
| Project lessons under | A separate place for lessons about a project’s own files. | A task; Same place | Text field |
| Review every | Runs only when there are new lessons. | 1–8,760 hours; 24 | Integer field |
| Patterns per review | The strongest ones are taken first. | 1–100; 4 | Integer field |
| **Transcript analysis** |  | | |
| Daily budget | Spent reading past sessions for waste. 0 turns it off. | 0–1,000 US$; 5 | Integer field |
| Ordinary sessions read | A random share, for comparison. | 0–100 %; 5 | Integer field |
| Always read sessions costing | Above the usual cost for that kind of work. | 1–10,000 % more; 100 | Integer field |
| **What counts as a pattern** · advanced |  | | |
| Seen in at least | A lesson repeated less often is left alone. | 1–1,000 tasks; 3 | Integer field |
| Within | Older lessons don’t count. | 1–3,650 days; 90 | Integer field |
| Or costing at least | A costly problem counts even if it is rare. | 1 or more tokens; 10,000 | Integer field |
| Repeated lookup: seen in | The same thing looked up again and again. | 2–1,000 tasks; 3 | Integer field |
| Repeated lookup: within | Older lookups don’t count. | 1–3,650 days; 30 | Integer field |
| Findings traced per session | How many findings one agent traces to a cause. | 1–1,000; 10 | Integer field |
| **Guidance size** · advanced | *Keeps what agents must read from growing without limit.* | | |
| Most growth per change | Compared with the guidance it changes. | 0–100 %; 5 | Integer field |
| Most rules | Across all guidance. | 1–10,000; 150 | Integer field |
| Design | Guidance a design agent reads. | 1 or more tokens; 12,000 | Integer field |
| Implementation | Guidance an implementing agent reads. | 1 or more tokens; 8,000 | Integer field |
| Review | Guidance a reviewer reads. | 1 or more tokens; 16,000 | Integer field |
| Fix | Guidance a fixing agent reads. | 1 or more tokens; 12,000 | Integer field |
| **Checking that a change helped** · advanced |  | | |
| Compare over | Similar tasks before and after. | 1–1,000 tasks; 10 | Integer field |
| Smallest difference that counts | Anything smaller is treated as noise. | 1–100 %; 20 | Integer field |
| Check project guidance every | Looks for changes to a project’s own guidance. | 1–8,760 hours; 24 | Integer field |
| Suggest sharing upstream every | Offers a project change that works to its source. | 1–3,650 days; 30 | Integer field |
| Only when it helped by | Smaller gains stay in the project. | 1–100 %; 30 | Integer field |
| Replay image | Container that reruns a past case with a proposed change. | Text; tod’s image | Text field |
| Replay checkouts | Local copies that hold the original commits. | Repository, folder | List editor |

## Data

### Data and privacy

What tod keeps on this computer, and what leaves it.

| Setting | What it does | Value; default | Control |
|---|---|---|---|
| **Journeys** | *A record of what you, tod and agents did on each task, used to review problems.* | | |
| Record journeys | Kept on this computer. | On or off; on | Switch |
| Relay code | Names who can read what you send. Ask them for it. | A relay code | Text field |
| Send journeys to development | Encrypted, but they leave this computer. On a work computer, check that your employer allows it. | On or off; off | Switch |
| Include transcripts | These can hold code and data from your work. | On or off; off | Switch |
| Test sending | Sends a small bundle to the relay. | Nothing to set | Button with status |
| **Journey details** · advanced |  | | |
| Journey storage | The oldest are removed first. | 1 or more MB; 1,024 | Integer field |
| Milestones | Entering one of these phases closes a chapter of the journey. | Any lifecycle phases; Active, Verifying, Review, Approved, Done | Toggle tags |
| **Files** |  | | |
| Data folder | Tasks, settings and history. Chosen when tod starts ([First run](first-run.md)). | Path | Read-only, with a button |
| Log folder | Diagnostic logs. | Path | Read-only, with a button |
| Log detail | More detail helps with a problem, and fills the space sooner. | Errors / Normal / Debug / Everything; Normal | Menu |
| Log storage | The oldest are removed first. | 1 or more MB; 50 | Integer field |

## Set somewhere else

| Where | What |
|---|---|
| A task ([Setup](task-setup.md)), inherited by tasks under it | Agent, location, branch, environment and its secrets, ticket, obligations |
| A workflow step ([Lifecycle workflows](lifecycles.md)) | Prompt, skills and their groups, agent, checks (command, folder, which files, setup, fix), whether to review a draft pull request, whether to delete the sandbox when done |
| A collection | Criteria, shown fields, sorting, grouping, and (planned) scheduled analysis, metrics, and alerts |
| Remembered without asking | Window position, the open view, layout |

## Left out

- **Fleet storage folder:** everything is in the data folder.
- **Interview, Cursor-only, and lifecycle-panel settings:** their features are not in the redesign.
- **Golden sandbox names and port forwards:** tod manages these. Databases and services replace hand-written forwards.
