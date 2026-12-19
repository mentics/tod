# Self-improvement

## REQ-IMPROVE-01 · Capture feedback where the work happens

**Improve this** opens a short lesson editor from a result, agent reply, request, run, or selection. It keeps the source and the user's words. Lessons can be found and grouped with the same query and results components as other items.

**Acceptance** — Capture a lesson from a conversation without leaving it. Open the saved lesson and follow its evidence back to the original turn.

## REQ-ANALYZE-01 · Analyze a selection or a saved view

Users can ask for a summary, statistics, or patterns across matching tasks, sessions, transcripts, or lessons. Analysis records its input membership, time window, and definitions. The user can schedule the same analysis against fresh matches from a live view and drill from results back to supporting records.

**Acceptance** — Analyze a group of agent sessions, open examples behind a finding, and repeat the analysis with a later window while retaining the original scope and report.

## REQ-MEASURE-01 · Track changes and watch metrics

Users can create an improvement task from a finding, link it to the change they made, and record when that version took effect. They can define a metric, baseline, and alert threshold for a saved view. The result shows the size and time window of each comparison group, alongside concurrent changes that might affect interpretation. Metric alerts enter the attention queue and link to the affected data.

Start with measures such as throughput and its rate of change, cycle time, rework, human interruptions, and agent cost. Analyze improvement work itself using the same tools. For example, track how long it takes to turn lessons into deployed changes, and how often those changes have a measurable effect.

**Acceptance** — Link a proposed agent rule change to a metric, compare before and after deployment, and open a threshold alert to inspect the tasks or sessions behind it.

Existing sources include [lessons and measures](../ui/self-improvement.md), [process reviews](../lifecycle/self-improvement.md), and [journey events](../journeys/spec.md).

## What is built in the ZGX app

The five improvement kinds are collection items and use the inspector, conversation and collection panels only (no new panel type). Evidence lines link to the task, request, session, pattern, run, commit or change they came from. Analyses and metrics are kept machine-local (`tod_store::improvement_local`). A scheduled analysis (daily) repeats on its view's fresh matches in `tod-agentd`'s tick (`tod_core::self_improvement::schedule`, no model), so it goes on with the app closed; a repeat that fails is recorded on the analysis (item status Failed, the reason in its detail) and retried an hour later. Alerts are items in a collection, never an attention queue. **Create an improvement task** is an action on each finding of an analysis and on a pattern: it makes a task beside the one the finding is about, with the finding as its details, and keeps the link (machine-local `improvement_tasks`); the finding lists the tasks made from it. Deterministic, no model. A lesson's conversation link reopens its session and scrolls the transcript to the message it was captured at. Agent cost counts the turns with no known price and shows them, with their tokens by model, beside the total; they are never added to it.
