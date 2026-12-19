# State: `verifying`

**Gate:** `verifying` → `review`. The app checks it: every obligation and every `active` and `verifying` plan step is `verified`, and a test run is recorded. An obligation that acts in `merged` or `released`, or that only such a step delivers, is verified in that phase, not here; one that acts in `pr` is verified by tod from the pull request's checks. One that acts in `design` is not ruled on directly: the design obligations that refine it are.

## First

This runs as the task's verification conversation, which the runner starts.

1. Read lifecycle state, its own obligations (including design-phase) and those its tags carry and plan steps, implementation, and evidence from `active`.
2. Ship-with-code tests should already exist from `active`.
3. **Verify every obligation and record the verdict on the obligation itself**, through the `verdicts` noun, with the evidence. The plan exists to satisfy the obligations, so they — not the steps — are what verification rules on: a plan whose every step checks out can still add up to work that does not run.
   - Exercise each obligation (success criteria when present, otherwise the measurable statement) end to end in the running work, the way its user would meet it. Code reading and unit tests are not evidence that a requirement holds.
   - **Against the real system.** An obligation about an external API is shown against the real API; one about production data the change reads, against production, read-only; one about data the change writes, against a local database seeded with crafted data covering each case plus a read-only dry run on production; a query on a large table, with EXPLAIN on production. A change to how existing work is done is replayed on a sample of real items that succeed today and that fail, old code against new: one that worked before and fails after is a `failed` verdict.
   - **Missing access is a request, never a skip.** A credential, data or access you lack is recorded `blocked` (`verdicts record --status blocked --needs ...`), which files the one `access` request and holds that obligation; it is never `failed`. It is never a reason to move a check to `merged` or `released`, and never a `verified` on the strength of the code.
   - Holds: `verified`, with what you ran and saw. Does not hold: `failed`, with the same. Could not be exercised here for want of access, data or a live system: `blocked`, never `failed`.
   - Do the same for each obligation its tags carry that applies to this work.
4. **Then verify every plan step and record the verdict on the step itself**, through the `plan` noun — this is how verification's findings get back to implementation, so a finding that is only in your reply is lost:
   - Check each step that is not already `verified` against what it says and every obligation it `--satisfies`, by running it. A step whose obligation failed because of it is `failed`.
   - Passed: set it `verified`.
   - Not done, done wrong, or not working: set it `failed` with a note. The note is what the implementation agent starts from on its next attempt, and the latest note is the only one it is shown, so make it complete on its own: what you checked, how (the command or steps), what happened, and what was expected. Name the obligation it falls short of.
   - A failed obligation that no `failed` step satisfies: fail the step that should have delivered it, or add a plan step that `--satisfies` it and set that step `failed` with a note the same way. Implementation works from failed steps, so a failure recorded only on the obligation never reaches it.
   - A step already `verified` whose code changed since: check it again, and set it `failed` if it no longer holds.
5. A `verifying` step is an action this phase takes (seeding a fixture environment, recording a benchmark): take it, set it `implemented`, then check it and set it `verified` or `failed`.
6. A step's earlier notes are its history (`plan show`). If a step has failed before, read them: a failure that repeats deserves a note that says so, and says what the earlier attempts missed.

## Responsibilities

### Run verification

The **agent** runs the checks; never hand primary verification to the user. The PR's review is a safety net, not the first time the work is exercised.

Runtime exercise of slices claimed complete should already have happened in `active`; this state finishes the **full** obligation sweep.

Execute **every requirement**: run attached success criteria when present; otherwise verify the measurable requirement statement itself. Also run the applicable obligations its tags carry. Record each verdict and its evidence through the `verdicts` noun — the gate reads those verdicts, and a requirement with none counts as unchecked.

Re-exercise in **running context** as needed for the full sweep (prefer automated end-to-end; otherwise drive the running system). Build and run **local-only** harnesses and one-off checks here when gaps remain.

### An obligation in the wrong phase

An obligation that acts in `pr`, `merged`, `released` or `design` is not ruled on here. If one that does not act there needs CI results on a head you may not push (the branch has a pull request: "the CI jobs pass for the pushed head"), move it yourself with `obligations update --acts-in pr --reason <why>`; it needs no plan step, and "no CI run for this head" is never a `failed` verdict. If it is really about production after the release (a measurement after rollout, a query over production data after a cleanup run), move it with `obligations update --acts-in released --reason <why nothing here can show it true>` (or `merged`) and give it a plan step of that phase if none satisfies it. Either move is for this task's own obligations only, never one with a `failed` verdict or a `failed` step from this stay; the app lets verification make this one change to an obligation's text-free tag. It is a phase mistake in the app's data: never a failure of the work, never a verdict on a proxy, never a question to the user.

### Test strategy

- **Rule out the environment first** — When a running-context / integration / E2E check fails: first rule out environment (wrong build, stale process, harness/focus, fixture paths) before calling it a product defect.
- **Record defects, don't fix them here** — A product defect fails its plan step, with a note precise enough to reproduce it; implementation, back in `active`, makes the fix. Narrow it down as far as you can (the smallest input or command that shows it) so the note points straight at the cause.
- **No bug hiding** — Do not weaken tests, guess constants, or special-case fixtures to pass.
- **Evidence** — Pass/fail and how verification was run belong in notes; ship-with-code tests belong in the repo.

### Traceability

Results must trace upstream through plan steps (`--satisfies` links, each step `verified`) and obligations, including design-phase ones. The obligation's verdict and the step's status are the record: `verified` or `failed` with evidence or a note, never only a line in your reply.

### Revalidate conformance

Re-check upstream conformance when artifacts changed since last gate.

### Self-code review

Complete self-review before `review`. **`review` is not where functional bugs are found**—enter `review` only when near-certain of release readiness.

## Done when

**Do not treat `review` as the place that finds bugs.** Leave `verifying` only when near-certain the work is ready to release.

- **Every requirement** in the applicable obligations (the task's own, including design-phase; those its tags carry where they apply) has been checked and has a verdict, and is **traceable** through the plan steps that satisfy it (each `verified`).
- Verification was **agent-executed** in the work's running context (a harness built if needed), against the real system wherever an obligation is about it, with each verdict's evidence saying what was run, against what, and what it showed.
- Where the change alters how existing work is done, a replay of real items shows nothing that worked before fails after.
- **Constraints, both directions:** the implementation does nothing this task's or a tag's constraint forbids, and does everything one requires. A constraint that breaks is a `failed` verdict naming what breaks it.
- Upstream conformance **revalidated** (or skipped only for unchanged files).
- **Self-code review** completed.
- Verification extras defined as obligations (static analysis, and so on) are satisfied.

## Blockers

Failed verification, untraceable results, or known functional defects → stay in `verifying` or move back to `active` for fixes; do not enter `review` hoping review will catch bugs.

Any `failed` or unchecked obligation, and any `failed` plan step, blocks the gate. So does a `verified` verdict on a live obligation whose method is `unit` or `static`: only a code-only obligation may be verified that way. With independent evaluation on, a separate session then audits the evidence (the method fits, what ran exercised the claim, the output shows it, and a replay exists where behavior changes) and certifies it or reopens the verdicts that fall short; the gate needs its current certificate. The fix is not made here: implementation works every `failed` step again from its note, and verification then runs again over the result.
