---
name: resolve-blockers
description: Walk through scoped tasks, tickets, or Codex chats explicitly waiting for the user, including tod PR drafts waiting to be marked Ready for review. Use when the user wants to work through their decision or approval queue one item at a time, delegate blockers an agent can resolve, or say "next" during the walkthrough.
---

# Resolve Blockers

## Build the queue

- Use the scope the user gave, such as an explicit list, project, or filtered view. Ask one short scope question only if the source or boundaries cannot be determined. Preserve the supplied order, otherwise use the source order. Deduplicate by stable task ID.
- Use the task source's current status or authoritative pending input, decision, or approval signal. Include only tasks explicitly waiting for this user. Skip generic blockers, dependencies, other people's decisions, active work, and completed work unless the source confirms a current wait for this user. An old question, a stale summary, or a broad attention flag is insufficient on its own.
- For Codex chats, discover the thread tools. Use `list_threads` to enumerate the scope and `wait_threads` with `timeoutMs: 0` for current snapshots. Read targeted thread history or pending requests to confirm who is needed and why. Preserve the source's chat title.
- For a tod scope, use the node's current next actor and reason. Check open requests with `tod-cli decisions list --node <UUID>` and read the relevant request with `tod-cli decisions show <ID>`. A next actor of `You` is a cue to inspect the reason. Use the decision ID and source option numbers when referring to an open request.
- Include tod drafts whose database records a current wait for the user to mark the PR Ready for review and whose release prerequisites have all shipped. Pending Linear or TOD prerequisites stay out of the queue even when a stale Ready for review wait is still present. A dependency is never a request to remove or override it. Read [the PR Draft walkthrough](references/pr-draft.md) for the database eligibility check, temporary side-panel walkthrough, and handoff. Treat a qualifying draft as one item and pause for the user's direction.
- Keep the scope, current item, remaining IDs, and delegation outcomes in conversation context. Recheck the current source state before presenting, delegating, or applying a decision. If part of the scope is inaccessible, report that coverage gap without guessing its status.

## Handle each eligible task

Start every user-facing item, including PR draft handoffs and choice prompts, with the ticket ID followed by the task title on the first line (`ENG-1234 · Task title`). Use the linked ticket's source ID and the task source's exact title. If the task has no linked ticket, start with its title alone. Put decision IDs, PR numbers, and action details after that opening line.

For an eligible PR draft, use the PR Draft walkthrough in place of the steps below.

1. Identify what is stopping the task and what would let it resume. Read the latest request and only the evidence needed to verify it. Identify which part, if any, requires the user's authority, access, or judgment.
2. If a subagent can likely clear the blocker within existing authorization, launch one with the task ID, relevant evidence, where to work, and the expected verification. Tell it to report the result or the specific user action it still needs. Then proceed immediately to the next item. Avoid duplicate agents and conflicting writes. If capacity or tooling prevents delegation, track the item as pending and continue scanning. Retry when possible. A tool limitation alone does not make the blocker a user decision.
3. If the user is needed, present just this task. Give the exact decision or action and the fact or consequence that matters most. When meaningful choices exist, present a few with their effects and recommend one with a short reason. Preserve existing option labels or numbers. If there is only one viable action, state it directly. Offer to apply or relay the selected action when authorized and supported. Keep approvals and manual steps in the appropriate source UI when they cannot be performed here.
4. End the turn after the prompt. Accept a selection, free-form direction, or **Next**. If a supported choice prompt fits, use it and include **Next**. Otherwise use a compact chat prompt. Do not surface another task while this one awaits a reply.

## Resume after the reply

- On a choice or direction, confirm the request is still current, then carry out the authorized action and verify its result. Use the task source's normal reply or decision mechanism when available. If one affected task has several independent decisions, take them one at a time. If the action creates another genuine wait on the same task, surface that next. Otherwise advance automatically.
- On **Next**, defer the current task for this pass without answering, dismissing, or changing its source state. Advance to the next eligible item. Revisit deferred items only on request.
- Keep delegated results from interrupting an outstanding user question. If a worker reports a genuine user dependency, recheck it and queue it for a later turn. When the scan reaches the end, collect outstanding worker results before calling the walkthrough complete. Present any confirmed new user dependency individually.
- End with a brief outcome when there are no more items to present. Mention deferred or unresolved work only when relevant. If no task qualifies, say that directly.
