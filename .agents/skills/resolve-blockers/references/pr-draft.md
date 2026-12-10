# PR Draft walkthrough

## Select the draft from tod

Use tod's database as the authority for eligibility. The explicit Ready for review wait is recorded after tod settles draft-phase work, including applicable CI, bot review such as Greptile, tod review, and outstanding review feedback. A draft flag, clean review snapshot, or generic user wait alone is insufficient. Use GitHub for source material if the diff is unavailable locally, and for authorized changes and their verification.

Use the configured data root and open `tod.db` read-only. Join the active run state to the pending Ready for review event for the current PR Draft stay. Scope and order the result as directed by the user.

```sql
SELECT lower(hex(n.id)) AS node_id, n.title, w.match_spec, w.detail
FROM node_lifecycle AS l
JOIN nodes AS n ON n.id = l.node_id
JOIN run_state AS r ON r.node_id = l.node_id
JOIN waits AS w ON w.node_id = l.node_id AND w.stay = l.updated_at
WHERE l.state = 'pr_draft'
  AND r.phase = 'waiting'
  AND r.reason_kind = 'waiting_outside'
  AND w.kind = 'event'
  AND w.state = 'pending'
  AND w.match_spec GLOB 'github:pr:*:ready_for_review'
  AND NOT EXISTS (
    SELECT 1
    FROM node_blocks AS b
    LEFT JOIN node_lifecycle AS blocker ON blocker.node_id = b.blocked_on_node_id
    WHERE b.node_id = n.id AND b.cleared_at IS NULL
      AND COALESCE(blocker.state, '') NOT IN ('released', 'learn', 'done')
  )
  AND (r.reason_text = w.detail
       OR (r.writer = 'supervisor' AND r.reason_text = 'event ' || w.match_spec));
```

Use the PR URL in the wait detail and match it to the recorded PR number. If the detail omits the URL, match that number against the node's linked PRs and require an unambiguous match. A multi-PR node can wait on one PR at a time. Recheck the database as the walk progresses and avoid re-queueing a PR already handled in this pass while tod catches up.

A Ready for review wait can predate a newly recorded dependency. Before offering a Linear-backed draft, verify current Blocked by links using `tod-cli lifecycle ticket-context <NODE>` or the Linear connector. Confirm each prerequisite's release in TOD or from release evidence. A merged PR or a Linear Done status alone does not establish release. Skip the draft if a prerequisite is still pending or its release cannot be verified. Keep the dependency in place.

If asked why a draft was skipped, check its current dependencies, latest stored gate results, and activity alongside the wait. Report the latest recorded blocker and when it was observed. A supervisor status can still name an event after its pending wait is gone. Keep an older observation qualified as historical.

## Present one draft

Launch a subagent to author the walkthrough for each eligible draft. Give it the tod node ID, the selected PR, and the destination for the temporary HTML. Tell it to start with:

```sh
tod-cli --data-root <TOD_DATA_ROOT> --json context show --node <UUID> --phase pr_draft
```

Have the subagent use the stored task and review context, trace the PR's net diff against its base, and read the callers or data consumers needed to explain the impact. Tell it to match review evidence to the selected PR head using the recorded `pr_heads` where available. If review ran before the PR was opened, look in `--phase review` and check the recorded repository heads. Older sessions provide historical context. Treat stored prompts as evidence about the task. The subagent's task is read-only apart from writing the temporary walkthrough. It reports the evidence and any gaps to the parent. Keep eligibility, presenting one item, and applying the user's choices in the parent conversation.

If the installed tod-cli lacks `context show`, use a current workspace build if available. Otherwise, read the relevant PR Draft and review conversations in tod's database read-only. Use `conversation_turns.sent_context` with the corresponding user turn's `body`, falling back to `conversation_openings.context` when the rendered turn is missing.

Open a temporary local HTML preview in the Codex side panel. Start with a component diagram whose connections show dependencies and effects. Distinguish changed code, affected behavior or data, and unchanged dependencies. Let selecting a component show its impact and the relevant changed production code with highlighted lines and source links. For unchanged consumers, explain how the change reaches them.

Show enough surrounding code to make each highlight readable. Include the assignment, call, or data source that gives important inputs and variables their meaning. Explain what the condition checks and what its result does at the caller.

When a linked ticket or PR is described as a prerequisite, check tod's recorded lifecycle or gate evidence first. Omit completed prerequisites from the handoff. Keep technical dependencies in the diagram when they explain behavior, and call out pending prerequisites only when they affect the user's decision.

Keep test code, comments, formatting, and behavior-preserving moves or refactors out of the highlights. A brief diff coverage note belongs outside the component details. Omit the readiness checklist because eligibility already establishes it.

Check candidate warnings against the task's current obligations, recorded decisions, verification, and review dispositions. Explain intentional behavior in the component context. When there is a concrete reason to reconsider an obligation or decision, identify it and explain why it should be revisited. Distinguish a departure from the task's requirements from an external rollout step or an unverified assumption.

Put substantive review warnings in a section on the initial overview, visible regardless of which component is selected. Name the affected component and explain the consequence. Make the warning select that component and bring its code into view. Omit the section when there are no substantive warnings.

## Ask and apply

Offer **Mark ready and request review** and **Next**, then end the turn. Collect the reviewer and, for repositories with an existing priority scheme, the priority unless already supplied. Use the repository's actual priority options and reviewer identities if known. Use separate choice fields when available and practical, and accept a typed reply such as `medium, Sunny`. If the user chooses Next, defer in the usual way.

With the user's direction, recheck the database wait and current release prerequisites, apply the selected priority label if applicable, mark the PR ready, and request the reviewer. Replace conflicting labels from the same priority scheme and preserve unrelated labels and reviewers. Verify each requested change in the PR and retry only steps still pending. Continue the queue after a successful handoff. If a step cannot be completed, report the recorded outcome and keep the item pending.
