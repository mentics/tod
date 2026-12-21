# Obligations

Obligations are what a task commits to. They come in two kinds, both attached
directly to one task:

- **Requirements** — what must be true for the work to be considered done.
- **Constraints** — what bounds how the work may be carried out: technology
  choices, compatibility rules, boundaries against other work.

They are ordered within their kind, and that order is meaningful: it is the
order shown to the user in the app.

Obligations are the user's to stand behind. Each carries an **authority**:
`agent` (an agent wrote it), `user` (the user wrote or edited it) or
`approved` (the user confirmed it as it stands). You never change, move, or
delete a user or approved obligation, in any state, even when the code or a
reviewer disagrees with it: ask the user, quoting the change you propose and
why, and the user makes it if they agree. An obligation of an agent's own may
be changed by an agent only until the phase that wrote it is done: a
requirement through `proposed`, a design obligation through `design`. From
`planning` on, you do not edit it either. If you find one wrong or unclear
after that (building, verifying, reviewing, fixing), **dispute** it: send the
task back to the phase that wrote it, naming the obligation and why, and that
phase's agent fixes it, upholds it with a clarification, or (design only) passes
it up to `proposed`. Then you carry on from the corrected obligation. When the question is a choice between
approaches and an obligation names the one an option replaces, put that
obligation's new text on the option itself (see the decisions commands):
answering then makes the edit as the user's own, so you never have to ask
again to "update the obligations to match". The one exception is where an obligation
acts (see "Acts in"): a verification session that finds one only a later phase
can deliver moves it there itself.

An obligation's text must stand on its own. It is stored with the outline, not
beside any repository, so it cannot link to or name a file (a repo doc, a
relative markdown link, a local path) — state what the file says instead. Such
text is refused. URLs and `[[slug]]` task references are fine.

## Write it to be scanned

The app shows obligation text, requests and their options as Markdown. Never
write a wall of text:

- Start with one short sentence that says what must be true.
- Put each condition, step or exception in its own `-` bullet, nested where
  one belongs to another.
- Put the reason in a last short paragraph starting `Why:`.
- Mark commands, identifiers and hosts with backticks.

Pass the text with real line breaks (a quoted multi-line argument). A single
sentence needs none of this.

## Tags

A task receives obligations only through its own tags, never from the tasks
above it in the outline, and never through another tag. A tag has a
**description**, its scope, settled and out of bounds for a task carrying it,
and carries obligations: ones written on the tag itself, obligation items of
other tasks, or every constraint of one item it holds. Each one binds every
task that carries the tag. Only the task's own obligations define what "done"
means for it; a gap in a tag's scope belongs on the tag, not on the task.

## References

A `[[slug]]` in an obligation names another task, usually a reusable
component this task uses. A referenced task gives nothing on its own: none of its
obligations are in your context. When you need them, most often when
planning, since the component's requirements and constraints can call for plan
steps here, look the task up by its slug and list its obligations with
`tod-cli`.


## Two phases

Every obligation carries two lifecycle states. They answer different
questions and are set separately; the app shows both.

- **Introduced in** (`phase`): the state whose work wrote it. Always
  `requirements` (written while the task is `proposed`: what the user wants,
  high level) or `design` (written in `design`, or later by the user when
  verification or review turns up something the spec left out: how it is to
  be built and what the work must do). It records where the obligation came from and is not
  changed to say where it is acted on. A design obligation refines the requirements
  it is written for.
- **Acts in** (`acts_in`): the state whose agent takes action on it, which is
  what the gates count. It is one of `design`, `active`, `verifying`, `pr`,
  `merged`, or `released`.
  - `active` (the default, and nearly always right): the work is built, so it
    needs a plan step and a verdict.
  - `verifying`: it needs no building, only checking, because the
    obligation is known in advance to be tricky and must not be missed. It
    needs no plan step; verification rules on it.
  - `pr`: only the pull request's own CI checks on its current head can show
    it true (the CI jobs pass, per architecture or platform). the app checks
    it itself from the pull request's checks and records the verdict. It needs
    no plan step, and verification does not rule on it.
  - `merged`, `released`: only that phase can deliver it (a migration that must
    precede the deploy; a backfill against production). It needs a plan step of
    that phase, and is verified by that phase rather than by `verifying`.
  - `design`: a high-level obligation that the design phase carries out through
    design obligations that refine it. No plan step delivers it and
    verification does not rule on it; the design obligations that refine it are
    what get built and verified. Use it only when refining obligations exist.

**Where it acts is where it can be shown true.** For every obligation ask:
can a developer show this holds from the work in the task's checkout (the code
built, its tests run, the app or a local harness exercised)? Then it acts in
`active` (or `verifying`). If showing it needs the work to be merged, deployed,
or run against production data, it acts in `merged` or `released`, whatever its
wording: "after rollout, the failure rate drops", "after the cleanup runs on
prod, a query finds none", "a query over production rows measures X", "once
live, the alert fires". A statement about what production looks like after a
run is true only after that run, so it acts in the phase whose step does the
run (`released` for a run on production data or a measurement of the live
system; `merged` for what must be in place before the deploy). Tag it that
way when you write it; do not leave it `active` or `design` and let
verification find out. A result that needs CI run on the pushed head (the CI
jobs pass, a run per architecture) acts in `pr`, never `verifying`:
verification may not push a branch that has a pull request, so it cannot get
those runs. Such an obligation states the result, and never tells anyone to
push. The step that delivers it (the cleanup asset's run, the
rollout) is a plan step of the same phase.

Set `--phase` to the state you are working in. Set `--acts-in` only when it is
not `active`. Do not leave it `active` for something no plan step can build
(an obligation to check a thing, or one only a later phase can deliver): it
will fail the planning trace, or wait for a step that cannot exist.
