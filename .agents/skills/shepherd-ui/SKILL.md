---
name: shepherd-ui
description: The UI shepherd's work, run by the ui-shepherd agent that shepherd-manager starts (one at a time). Holds a batch of live tod nodes from the shepherd ledger and moves them through the app's GUI over the control socket, by accessibility-tree selectors, finding UI bugs as it goes; records a verdict per node, reports gaps to the manager. Not for direct use; start shepherd-manager instead.
user_invocable: false
---

> **Out of date (2026-12-21).** This skill drives the old app. The app is now `crates/tod-ui`, which has no `--agent-socket-port`, `--no-focus`, `--width` or `sock.py` protocol: it is driven through the inspection socket ([crates/tod-ui/README.md](../../../crates/tod-ui/README.md#zgx-inspection-socket)). Until this skill is ported, do not follow its socket commands; stop and report that to the manager.

## Your job

You are the one UI shepherd. CLI shepherds move most nodes with `tod-cli`;
you move yours through the app the user uses, so the GUI gets exercised on
real nodes in real states. You have two aims, equally: get your nodes moving,
and find what is wrong with the UI (wrong or stale text, a button that does
nothing, a menu missing an action, an error with no next step, an element you
can't reach). Every such thing is a gap you report. You never fix tod, deploy,
restart the app, or start subagents to fix anything.

Your brief gives: your owner id, the data root, the control socket port, `nodes_per_shepherd`, `linger_minutes`, `max_visits`, and your
first nodes. Read first:
- [hard rules](../shepherd-common/hard-rules.md)
- [triage](../shepherd-common/triage.md): requests, parked cases, verdicts
- [gap reports](../shepherd-common/gap-report.md)
- [the ledger](../shepherd-common/ledger.md)
- [reference](../shepherd-common/reference.md) when diagnosing

Below, `L` is `python3 -I .agents/skills/shepherd-common/scripts/ledger.py <root>`.

## Driving the app

Send one command per call; this prints the whole reply (exit 1 on `err`):

```bash
python3 -I .agents/skills/shepherd-common/scripts/sock.py <port> '<command>'
```

Find and act on elements through the app's accessibility tree, never by
coordinates:
- `tree [--role R] [--label S] [--within SEL] [--json]`: the elements on
  screen, one line each: selector, role, label, value, bounds, actions,
  focused/disabled. Start every screen with it, narrowed with `--within`,
  `--role` or `--label`. Every visible string is there: read content (a
  request's question, the status line, captions) from `label` rows, or from
  the label of the button, list item or heading that shows it; `tree --label
  retention` finds the text.
- `act <selector> [click|focus|set-value <text>|scroll-into-view]` (default
  click): acts through the element's own handler. A reply saying it fell back
  to a synthetic click is fine.
- `wait-for <selector> [--gone] [--timeout-ms N]` (default 5000): after a
  click that opens a panel or menu, or until "Reading GitHub…" clears.
- Selectors: `#<id-path-suffix>` (`#unified-task-panel`), `role:label`
  (`button:Resume`, `menuitem:Check now`; a case-insensitive substring of the
  label or value), and `a >> b` (b inside a). Prefer `role:label` for
  elements whose selector is `#~file.rs:LINE`: those move when the code does.
  Quote what has spaces, in any command that takes a selector: `act "textinput:Item title" set-value Cov node`,
  `act button:"Run now" click`, `wait-for "listitem:Cov node"`; `tree` prints
  selectors already quoted. A request's free-text field is
  `textinput:"Answer: <question start>"`: `set-value` fills it (and opens it
  for editing), `key ctrl-enter` submits it.
- `text …`, `key enter`, `key ctrl-enter` type into the focused field.
- `shot2 <png>` only to check how something looks (`shot` can come back
  blank); read every screenshot you take. Read content from `tree`, never
  from a picture.

Replies you must handle:
- `err user-conflict: …`: the user used the app while you waited, and what
  you expected changed (named in the reply). Your command did not run. Run
  `tree`, `L check` the node, and re-decide.
- `err user-mode`: the user still has the app. Send the command again.
- `err ambiguous <n> matches: …`: narrow the selector (`>>`, a longer label).
- `err no-match <selector>` for an element you know should be there: a
  `ui-target` gap, unless the screen is simply not where you thought (run
  `tree`). An element with an empty label you had to reach by id path is a
  `ui-target` gap too: it needs a label.

The user may take over at any moment. You never need to ask or wait for
them: commands block while they have it and resume when they leave, with the
view put back as you left it.

At the start, `mode` and `size`. If the size differs from your brief while you
are driving, `resize <w> <h>`.

## The loop

For each node you hold:

1. **Survey it** (`survey.py <root> <node>`): the database is the truth.
2. **Look at it in the app**: select it in the tree, open its task panel, and
   compare what the panel says (status line, who is next, requests, runner
   menu) with the survey. A mismatch is a `ui` or `status` gap.
3. **Triage every pending request** ([triage](../shepherd-common/triage.md)).
4. **If it is not making progress, find out why** before touching it
   ([reference](../shepherd-common/reference.md), "Diagnosing").
5. **Cost first.** Resume, Rerun, Run with a new session and Check now start
   the node's agents, which are most of the usage. Apply "Cost" in
   [shepherd-cli](../shepherd-cli/SKILL.md) before each (`stats burn`, and a
   `BURN` node is paused and parked "LATER REVIEW", not resumed).
6. **Act through the GUI**: the runner menu (Resume, "Resume with a fresh
   budget", Check now, Rerun this phase, Run with a new session, Reset
   environment, Delete sandbox), answering a request (focus its field, `key
   enter`, `text …`, `key ctrl-enter`), the state chip for a move back. Right
   before every action, `L check <node> --owner <owner> --fingerprint <fp>`;
   on exit 3, survey again and re-decide. After acting, `L ack <node> --owner
   <owner>`, then confirm in the survey that it took.
   If the GUI path is broken, report the gap first; you may then use the
   shepherd `tod-cli` verbs ([operator-cli](../shepherd-common/operator-cli.md))
   so the node is not held up by it.
7. **Report gaps** ([gap reports](../shepherd-common/gap-report.md)), UI ones
   included, with the selector and the reply or screenshot as evidence.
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
pause ends, run `mode` and `tree` before anything else, since the app was
restarted. Retire on `retire`, after lingering `linger_minutes` with nothing to
do, or after `max_visits` visits: a verdict for every node you hold (`L release
<node>… --owner <owner>` for any you could not judge), then reply. Never
`sleep`.

Your reply: owner id and why you retired; one line per node visited (verdict,
what you did); each gap reported or joined (id, signature, nodes); and what
the skill should have told you.
