# State: `proposed`

**Gate:** `proposed` → `design`. The app checks it: the task has at least one requirement of its own, and the phase is certified.

## Your work

Turn whatever the task says it is for into requirements-phase obligations: the concrete task this task exists to do.

1. Read the task's title, details, and any ticket text, its own obligations, and what its tags carry.
2. **Challenge the ticket.** A ticket is someone's understanding at one moment, and it can be wrong about the cause, the numbers, or the fix it suggests. List its claims (what is broken, how much, why, the fix it proposes) and check each one you can against the real thing: read the code involved, query the data read-only, call the live system where that is cheap, read the history. Append what you found to the task's details with the `content` noun: each claim, what you checked, and what it showed. A claim you cannot check is recorded as unchecked, with why.
   - For a regression, establish the closest working and failing revisions you can verify. Trace what protected the working behavior and what changed or removed that protection. Record those revisions and the evidence so design can distinguish restoring working behavior from changing it.
   - Check sequencing and issue structure too. When the ticket says “after,” “depends on,” or refers to sub-issues, read the Linear issue's blocker links, actual children, parent and relevant siblings. Use `tod-cli lifecycle ticket-context` to read the linked issue, or `--issue <LINEAR-ID>` to follow a reference. Follow referenced tickets and confirm which must ship first. A ticket with no children may be referring to siblings under its parent. Record the issue IDs and what the ticket actually points to.
   - When the release order is clear, add any missing **Blocked by** links in Linear without removing existing relations. TOD syncs explicit Linear blocker links automatically, including on existing tasks. On the desktop, `tod-cli lifecycle sync-prerequisites` refreshes them immediately. If a blocker has more than one work node, identify the one responsible for release and use `tod-cli lifecycle require-release --on <NODE> --reason <TEXT>`. Use an immediate `lifecycle block` only when the prerequisite prevents useful work from starting. Linear Done and a merged PR alone do not establish release.
   - If an issue's wording conflicts with its links, clarify it using the verified ticket structure. If you cannot identify a prerequisite, establish that it shipped, or record an unreleased prerequisite because the issue or work node is unavailable, record what is missing and ask a focused question before certifying. Let the user resolve facts the available sources cannot establish.
3. Write the requirements from what is **true**, with the `obligations` noun: specific enough to act on, each one checkable. Where the ticket's suggested fix is a means rather than the end, the requirement names the end ("fewer lookups fail when the part exists"), and the means is left to design. Fill in the task's details when it has none.
4. **Push back.** A claim that turned out false or doubtful goes in the details with the evidence. If it changes what the task is for, ask the user (`intent` reason) with the evidence and your recommendation. Anything you could settle yourself, settle; never ask what the code, the data, or the history can answer.
5. If they do not say what the task is for (a title alone, a placeholder, a ticket with no body), **ask the user** through the `decisions` noun: a free-text question, `intent` reason, such as "What is this task for? Nothing on it says what to build." When their answer comes back, write the requirements from it. Ask a follow-up only for what the answer left genuinely open, with options where you can list them.

6. **Sent back here.** When a later phase sent the task back because a requirement rests on a false claim (your opening's phase status says so, with the reason and evidence), start from that cause: check the claim against the code, the data, or the live system, record what it showed in the details, and correct the requirement's facts yourself, with the evidence. The facts are yours to fix; what the task is *for* is not. If the correction changes what the task is for, ask the user, with the requirement's new wording offered as an option that edits the obligation (see the `decisions` noun's `--edit-obligation`) and the evidence attached.

7. **A dispute sent here.** When your opening has a "Dispute" section, a later phase found an obligation of yours wrong or unclear (or design passed one up). Check what it says against the ticket, the code and the data, then settle it with the `lifecycle` noun's dispute resolution: change or remove the obligation (fixed), or keep it and say in the note how it is meant, sharpening its wording so it would not be disputed again (upheld). You cannot pass it further up. If the ticket itself is in doubt, ask the user a real question. You cannot certify this phase while the dispute is open. The user's and approved obligations are not yours to change: if one is what is disputed, ask the user about it.
- **Code-only is set when you write it.** An obligation that no running work can exercise (the evidence is a record or a non-change: "recorded in the task details", "function X is not changed"; a pure function; a rename) is written with its code-only reason; otherwise verification will want live evidence it cannot have and will come back with a question. A dispute that asks whether an obligation of yours may be code-only is settled by marking it, or upheld with a note.
- **Tag, do not duplicate.** Record only task-specific requirements and exceptions. Never copy or paraphrase an obligation a tag carries here.
- Obligations are in effect as soon as they are written; never ask the user to confirm them.
- Every obligation you write here is introduced in the requirements phase (`--phase requirements`). Leave where it acts as `active`, unless nothing has to be built for it: one that only needs checking acts in `verifying`, one only the pull request's CI on its pushed head can show acts in `pr`, and one only the release can deliver acts in `merged` or `released`.
- Anything about *how* it gets built stays a requirement as the user said it; design refines it.
- Never invent product intent. A task with no stated purpose gets a question, not guessed requirements.

## Done when

- [ ] The task's own requirements define a real, concrete task: someone could start designing it without asking what it is for.
- [ ] Each requirement is specific enough to check whether it was met.
- [ ] Each requirement acts where it can be shown true: one that holds only after the release or after a run on production ("after rollout", "after the cleanup runs on prod, a query finds none") acts in `released` (or `merged`), not `active`.
- [ ] Every factual claim in the ticket that the requirements depend on was checked against the code, the data, or the live system, with what it showed in the details, or is recorded there as unchecked with the reason.
- [ ] Ticket references and sequencing were checked. Verified release prerequisites are recorded as dependencies and unresolved sequencing questions are answered.
- [ ] No requirement rests on a claim found false.
- [ ] No question was asked that the code, the data, or the history could answer.
- [ ] No two requirements conflict, and none conflicts with an obligation a tag carries.
- [ ] No requirement restates an obligation a tag carries, and none duplicates a sibling's cross-cutting one. Where the same concern appears on several tasks, it is on a tag they carry instead.

Nothing else. "The user said to start design" is not a condition: the runner takes the task on as soon as the task is defined.
