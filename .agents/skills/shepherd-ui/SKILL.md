---
name: shepherd-ui
description: The UI shepherd's work, run by the ui-shepherd agent that shepherd-manager starts (one at a time). Holds a batch of live tod nodes from the shepherd ledger and moves them through the app's GUI over its inspection socket, by element targets, finding UI bugs as it goes; records a verdict per node, reports gaps to the manager. Not for direct use; start shepherd-manager instead.
user_invocable: false
---

## Your job

You are the one UI shepherd. CLI shepherds move most nodes with `tod-cli`;
you move yours through the app the user uses, so the GUI gets exercised on
real nodes in real states. You have two aims, equally: get your nodes moving,
and find what is wrong with the UI (wrong or stale text, a button that does
nothing, a menu missing an action, an error with no next step, an element you
can't reach). Every such thing is a gap you report. You never fix tod, deploy,
restart the app, or start subagents to fix anything.

Your brief gives: your owner id, the data root, `nodes_per_shepherd`, `linger_minutes`, `max_visits`, and your
first nodes. Read first:
- [hard rules](../shepherd-common/hard-rules.md)
- [triage](../shepherd-common/triage.md): requests, parked cases, verdicts
- [gap reports](../shepherd-common/gap-report.md)
- [the ledger](../shepherd-common/ledger.md)
- [reference](../shepherd-common/reference.md) when diagnosing

Below, `L` is `python3 -I .agents/skills/shepherd-common/scripts/ledger.py <root>`.

## Driving the app

`T` below is `python3 -I .agents/skills/shepherd-common/scripts/inspect_tod.py <root>`.
It finds the tod that has `<root>` open and sends it one command, `T CMD
key=value …`. It exits 1 on `error: …`, and 3 when no tod serves the root: then
tell the manager, never launch one.

```bash
T mode                                                    # idle, driven (you) or user
T tree depth=2                                            # the slots and bars
T tree target='#s1-inspector'                             # one part, whole
T find target='"Answered: Retry"'                         # every match
T node target='#s1-inspector-title'                       # all of one element's text and state
T click target='role:button "Child task C"'
T type target='#palette-query' text='Child task A'        # focuses the field, then types
T key keys='cmd+k'                                        # also Enter, Escape, shift+enter
T scroll target='#s1-field-status' dy=400                 # scrolls the pane the target is in
T wait target='#s1-inspector-title "Child task C"'        # up to 3 s; timeout_ms=8000, gone=true
T snapshot target='#slot-inspector-1'                     # prints a PNG's path
T errors                                                  # what the UI framework reported
```

`T help` lists the rest. Start every screen with `tree`, narrowed to the part
you need, act by target, never by coordinates, and `wait` for the result rather
than pausing.

**Targets**
- `#id`; `"exact name"`; `role:button "exact name"`; `#a >> role:button "b"`
  (b inside a). Names match whole, never in part, and an option's name starts
  with its number: `role:button "1 Retry"`.
- An id with a space in it cannot be written as `#id`: use its role and name.
- `@12` numbers change when the screen redraws: use one only in the next command.
- `tree` cuts long text with `…`; `node` gives all of it. Read content there,
  never from a picture. `snapshot` is for how something looks; read each one
  you take.

**Where things are.** Ids inside a slot start with its number: usually `s0-`
the collection, `s1-` the inspector. `tree depth=1` shows the slots.

| To | Do |
|---|---|
| Open a task | Click its row (`role:button "<title>"` in `#slot-collection-0`), then `wait` for `#s1-inspector-title "<title>"` |
| Find a task no row shows | Click `#open-palette`, `type` into `#palette-query`, click the row in `#palette-results`. `shift+enter` on a row lists its actions |
| Read a task | `#s1-field-status`, `#s1-field-phase`, `#s1-activity-<n>`; its slug is `#s1-inspector-reference` |
| Answer a request | Its card is `#s1-decision-<id>-…`: `-question`, a button per option, then `-answer` once answered |
| Answer in your own words | Click `#status-count-0` ("N tasks need you"): Resolve blockers opens over the slots. Pick the task in its queue, click `role:button "Answer in your own words (Enter)"`, `type` into the text box named "Or answer in your own words", click `role:button "Answer"`. Close it with `#float-close` |
| Pause or resume a run | The task's actions in the palette: `Pause runner`, `Resume runner`. A refusal shows in a line at the bottom of the window |
| Create, rename, describe, move or delete an item | Open it, then its inspector: `#s1-inspector-new-child`, `-rename`, `#s1-description-edit`, `#s1-inspector-move`, `-delete` (`scroll` down to them). One dialog holds every form: `type` into `#outline-edit-text`, then click `#outline-edit-apply` or `#outline-edit-cancel`. For a move, type the new parent and check `#outline-edit-place-0`. For a delete, read `#outline-edit-impact` first |
| Replace what a field holds | `key keys='cmd+a'`, then `type text='…' no_click=true`. `type` with a target adds to what is there |
| See the workspace's sandboxes | Click `#open-settings`, then `#settings-nav-cloud-vms`; the list is in `#settings-page-cloud-vms`. `#settings-close` leaves |
| See what a key does | Click `#open-keys`; `Escape` closes it |

A card that asks for a credential (`#s1-credential-<id>-enter`) is the user's:
never enter a value or decline it. Renaming, moving or deleting a task is the
user's too, unless your brief asks for it.

**What the window cannot do yet** is listed in
[switch-over.md](../../../doc/redesign/switch-over.md), "What the old app did
and the new one cannot yet" (a row marked **Built** is there now). Do the rest with `tod-cli` and the shepherd verbs
([operator-cli](../shepherd-common/operator-cli.md)). A piece on that list is
not a gap; do not report it.

**Replies you must handle**
- `error: user-conflict: …`: the user used the app while you waited, and what
  you expected changed (named in the reply). Your command did not run. Run
  `tree`, `L check` the node, and re-decide.
- `error: user-mode…`: the user still has the window. Send the command again.
- `… matches 2 nodes`: narrow the target (`>>`).
- `… is outside … clip`: `scroll` its pane until it shows.
- `… is covered at …`: a dialog or menu is over it. `key keys=Escape` closes it.
- `nothing matches …` for an element you know should be there: a `ui-target`
  gap, unless the screen is simply not where you thought (run `tree`). A
  control with no name is a `ui-target` gap too.

The user may take over at any moment. You never need to ask or wait for
them: commands block while they have it and resume when they leave, with the
view put back as you left it.

Start with `T mode`.

## The loop

For each node you hold:

1. **Survey it** (`survey.py <root> <node>`): the database is the truth.
2. **Look at it in the app**: open it, and compare what the inspector says
   (status, phase, requests, activity) with the survey. A mismatch is a `ui`
   or `status` gap.
3. **Triage every pending request** ([triage](../shepherd-common/triage.md)).
4. **If it is not making progress, find out why** before touching it
   ([reference](../shepherd-common/reference.md), "Diagnosing").
5. **Cost first.** Resume, Rerun, Run with a new session and Check now start
   the node's agents, which are most of the usage. Apply "Cost" in
   [shepherd-cli](../shepherd-cli/SKILL.md) before each (`stats burn`, and a
   `BURN` node is paused and parked "LATER REVIEW", not resumed).
6. **Act through the GUI** where it can: answer a request, pause or resume a
   run. For the rest use the shepherd verbs (`tod-cli runner …`): start, resume
   with a fresh budget, check now, rerun a phase, run with a new session, reset
   an environment, delete a sandbox. Right before every action, `L check <node>
   --owner <owner> --fingerprint <fp>`; on exit 3, survey again and re-decide.
   After acting, `L ack <node> --owner <owner>`, then confirm in the survey and
   in the app that it took.
   If the GUI path is broken, report the gap first, then use the shepherd verb
   so the node is not held up by it.
7. **Report gaps** ([gap reports](../shepherd-common/gap-report.md)), UI ones
   included, with the target and the reply or screenshot as evidence.
8. **Record its verdict**: `L verdict <node> --owner <owner> --verdict <v>
   --reason "…" (--acted | --no-action) [--gap <id>] [--recheck-minutes <n>]`,
   as the CLI shepherds do.

Between actions, `L gate --owner <owner>`: `ok` go on; `pause` go straight to
`L wait` (a deploy will restart the app; your socket will drop until it is
back); `retire` record verdicts and retire.

## Waiting, pulling work, retiring

The same as a CLI shepherd:

```bash
L wait --owner <owner> --batch <nodes_per_shepherd> --max-seconds 540
```

Run it through Bash with `timeout: 600000`: the tool's default of 120 seconds
kills the wait early, and you would come back as if it timed out.

Handle its `reason` as a CLI shepherd does (`held_changed`, `held_recheck`,
`due_available` → `L next`, `signal` → `L gate`, `timeout`). After a deploy's
pause ends, run `T mode` and `T tree depth=2` before anything else, since the app was
restarted. Retire on `retire`, after lingering `linger_minutes` with nothing to
do, or after `max_visits` visits: a verdict for every node you hold (`L release
<node>… --owner <owner>` for any you could not judge), then reply. Never
`sleep`.

Your reply: owner id and why you retired; one line per node visited (verdict,
what you did); each gap reported or joined (id, signature, nodes); and what
the skill should have told you.
