# Using tod’s self-improving lifecycle

## Setup

**Open Settings → Self-improvement** to configure reviews, limits, and schedules. The **Review parent task** field is currently unset. Enter the slug or UUID of a task with local Files pointing to the tod checkout to enable scheduled reviews and **Start process review**. The parent gives each review a checkout and a place to keep its evidence and approval history. The optional **Project review parent task** gives project guidance reviews a separate home. [Setup details](https://github.com/mentics/tod/blob/59a3d043/doc/lifecycle/self-improvement.md#the-process-review)

## What tod does automatically

| When | What happens |
|---|---|
| As work happens | tod records lessons from reviews, send-backs, and other lifecycle events, groups recurring findings, and raises requests for urgent cases. |
| After a UTC day closes | The daemon profiles available sessions and samples transcripts for avoidable work. Your model budget for this pass is up to **$5 per UTC day**. Set **Daily transcript budget in dollars** to `0` to skip paid reads. |
| When a process review is due | With a parent configured, tod creates a review task when there is eligible evidence and **24 hours** have elapsed since the last review, or since the first eligible evidence for the first run. |
| For project overlays | tod checks for incoming guidance changes every **24 hours** and for confirmed improvements to propose upstream every **30 days**. |
| After a guidance change merges | **Changes** updates as comparable tasks run and tod gathers enough evidence to judge the effect. |

[Lifecycle design](https://github.com/mentics/tod/blob/59a3d043/doc/lifecycle/self-improving-lifecycle.md)

## What you should do and when

- **When a request or review task appears**, triage urgent findings and review proposed guidance changes through the usual task approval flow.
- **Once a week to start**, open **Lessons → Patterns** to see what keeps recurring and **Changes** to see whether earlier fixes helped. [Lessons dialog guide](https://github.com/mentics/tod/blob/59a3d043/doc/ui/self-improvement.md)

## What you can do anytime

- **Start a review now.** Open **Lessons → Patterns → Start process review** to review eligible evidence before the next scheduled run.
- **Correct a lesson.** Open its source task for context, decline the lesson if it’s off base, or reopen it if it becomes relevant again.
- **Investigate a change or date range.** Use **Budget** and **Measures** for opening sizes and review outcomes. Use **Runs → Mine a date range** for a historical investigation you explicitly want to run. The UI starts it with a zero model budget. [Operator commands](https://github.com/mentics/tod/blob/59a3d043/assets/skills/improve.md)

## Start a shepherding run

Open Claude Code in the tod checkout and run `/shepherd-manager <ticket-or-slug>`, replacing the placeholder with the task’s ticket ID or slug. Pass several IDs to cover several tasks, or pass a parent task to include its lifecycle descendants. Running `/shepherd-manager` without arguments resumes the saved scope if one exists.

The manager starts CLI and UI shepherds to move live tasks forward and find bugs or missing automation in tod. It coordinates fixes and deployment, then rechecks tasks that were blocked. Shepherds record findings in **Lessons** so process review can pick them up. Use `improve` to inspect what tod has learned or start a process review. [Shepherd manager skill](https://github.com/mentics/tod/blob/main/.claude/skills/shepherd-manager/SKILL.md)
