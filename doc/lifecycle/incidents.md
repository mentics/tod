# Incidents: one failure many nodes share

Spec: `doc/requests/design.md` 4.1, 4.3, 4.4 (build step 6). Code:
`tod_store::incident_class`, `tod_store::incidents`, `tod_core::incident`,
`tod_core::conversation::incident`, the daemon's `incident_pass`
(`tod-agentd/src/runners.rs`), the app's Incidents panel
(`tod_core::incident::board`, `tod_ui::collection::incidents`).

Fifty nodes hitting an expired GitHub token must be one problem, not fifty
retry ladders and fifty requests. An **incident** is that one problem. The
tables are this machine's and its daemon's (`tod_core::incident::set_enabled`,
switched on by `tod-agentd` at startup). A cloud supervisor never parks by
itself: it reports what it sees and the daemon parks and holds it (see
**Cloud nodes**).

## Classification

`incident_class::classify(source, error)` gives a `Kind` and a signature
`<kind>:<key>`:

| Kind | Examples | Parks |
|---|---|---|
| `auth` | `auth:github`, `auth:aws`, `auth:blaxel`, `auth:agent` | yes |
| `service_down` | `service_down:github`, `service_down:<host>` | yes |
| `provider` | `provider:overloaded`, `provider:rate_limit`, `provider:not_offered:<host>:<model\|effort>:<value>` (agent turns) | yes |
| `tool_broken` | `tool_broken:<hash>` (`tod-cli`, shims) | yes |
| `environment` | `environment:docker`, `environment:container:<name>`, `environment:program:<name>[:<container>]`, `environment:no-answer[:<container>]` | yes, at the first sighting |
| `ci_infra` | `ci_infra:<kind>` (`github::infra_kind`) | no: rerun per job |
| `work` | everything else, including a spent GitHub rate limit | no |

Unknown is `work`: the change's own failure, which climbs the ladder as
before. The hash comes from `failure_signature::of_text`, so ids, times and
paths do not make identical failures differ.

## Matching and parking

Seen from `autopilot::github_look_failed` (every failed look at GitHub, and
babysit's), an agent turn that ends in an error (`Autopilot::agent_failed`),
and an agent-filed `decisions ask --reason broken|access` whose `--error`
matches (`InterviewCommand::AskDecision`, before the request is created).

- An **open incident** with the signature: the node is parked. No retry, no
  session, no request. The run ends `Waiting` (fallback due time 6 h; the
  daemon resumes it when the incident clears). `tod-cli decisions ask` is
  refused with "parked on incident X" (a committed result, not a store error,
  so the park survives the transaction).
- Otherwise the node retries with backoff as before (a first sighting of a
  parking kind retries even where the error was not transient), and the
  sighting is kept (`incident_sightings`). A **second node with the same
  signature within 30 minutes** opens an incident covering both. If the first
  node had already filed a pending request for the cause, it becomes the
  incident's one request.

A parked node is a row in `incident_nodes` with no `resumed_at`.

## Who is next

`next_actor`: a parked node is `Others` (`WaitKind::Other`), `who` = "GitHub
auth failing, 12 nodes", the detail names the operation and the failed-probe
count, `next_check_ms` is the next probe. It is placed after `run_end` and
before the node's own waits, whose failures it explains.

## Probe and release

The daemon tick (`incident::tick` then `take_released`) runs `Op::Pass`:

- The first probe is due 2 minutes after opening, then backs off to 30
  minutes. The probe is **one parked node released to run**: its own
  operation is the test.
- That node's success (`incident::node_ok` after a real look at GitHub)
  resolves the incident, and the other nodes are released **staggered**
  (5 s apart), each started by the daemon (`start_auto`). A node that cannot
  be started is parked again (`Op::Repark`) and counted as a failed probe.
- A probe node that fails again re-parks and doubles the backoff. A probe with
  no verdict after a 3-minute grace counts as success where the operation has
  no hook (provider, tool).
- Restart-safe: `resumed_at` and `consumed_at` mark released but not started.

## What this machine provides

Docker, a dev container or a program tod runs (`environment`) needs no agent
and no node to test: `tod_core::incident::environment` looks itself, off the
store's writer, every minute (`Machine`). A run that fails on one parks instead
of failing, and a run that had already failed on it is taken in.

- Back up: the incident resolves and its nodes resume, staggered.
- A stopped **existing** container is started once (`docker start`); tod never
  creates or rebuilds one, and starts neither Docker nor a missing program.
- Still down after 3 looks, the start refused, or down 3 times in an hour: ONE
  user request for the incident, with the command. It goes on looking, so the
  request withdraws itself when the thing is back; an answer that did not help
  is asked again.
- Docker, or a container that runs, **not answering** (`environment:no-answer[:<name>]`;
  OrbStack freezes containers while the Mac sleeps): a command in a container has
  no time limit, but is stopped once the container is silent 4 times in a row,
  asked every minute. The task waits and resumes when it answers. The user is asked
  only after 120 looks.

## Escalation, once per incident

- `auth` (access): ONE user request (decision, reason `access`, rendered by
  `request_brief` with need and, where there is exactly one, the command, e.g.
  `aws sso login`; the parked nodes are listed) on one representative node.
  Answering it makes the next probe due now.
- Anything else: after 15 minutes open (at once for `tool_broken`), ONE
  investigation session, protocol `incident` (Haiku, low effort, lifecycle
  config key `incident`), given the samples. It fixes what it can or files one
  request. It runs on the autopilot of the node the claim went to
  (`Autopilot::incident_step`); the claimed node is also the probe.
- A claim is made inside `Op::Pass` so two ticks never both escalate; a failed
  escalation releases it (`ClearEscalation`) for the next tick.

## Notices (4.4)

A review bot silent on several nodes' pull requests is one **notice**
incident (`bot_silent:<bot>`), shown in the status bar. It parks nothing and
resolves with the last node's bot review or when dismissed. The per-node
bot-silence request (design 4.4's auto-proceed, step 1) is unchanged.

## Status bar

The status bar counts open incidents and opens the Incidents panel
([REQ-INCIDENT-01](../redesign/status-bar.md#req-incident-01--one-failure-that-holds-many-tasks)):
what failed, the nodes parked on it, the next try, and Dismiss (`Op::Dismiss`,
which resolves and releases the nodes).

## Storage

Machine-local (schema v111, not synced): `incidents`, `incident_nodes`,
`incident_sightings`. `incident_nodes` has a `journey_changes` trigger.
`incident_auth_failures` (no schema version: created idempotently with the
others) logs every `auth`-class failure with the environment the node's agent
ran in (`host`, `container:<name>`, `sandbox:<name>`, or `unknown`) and when
that environment last started (`docker inspect` State.StartedAt for a
container; unknown, with the reason, when it cannot be read, for a sandbox or
for the host). `tod-cli lessons stats` prints them by environment, with how
many came within 30 minutes of the start: a restart that lost a login shows
at once. It has no `journey_changes` trigger: it is a measure log that
outlives its node.
`github_look_failures` is the same kind of log, one row per failed look at GitHub
(`github_wait::github_look_failed`), classified by the text of the error
(`tod_store::github::classify_look_failure`: `transport`, `server`, `rate_limit`,
`auth`, `semantic_4xx` with its status, `unclassified`) and the operation
(`update_branch`, else the read wait). `tod-cli lessons stats` lists the counts
and marks `semantic_4xx` and `unclassified`: GitHub's definite 4xx treated as a
failure to read it is a tod bug (gap 101, the 422 on update-branch). Machine-local
and without a `journey_changes` trigger, for the same reason: a measure log that
outlives its node. It records; it never changes what the caller does.
`incidents` and `incident_sightings` do not: they are this machine's
bookkeeping, and a node's membership is what shows in a journey.

## Cloud nodes

`tod_core::incident::cloud`. One channel, the problem forwarding of
`doc/problems.md`; no parallel path.

- **Report.** The supervisor switches on `incident::set_cloud_reporting`. A
  failure of a kind an incident can hold that it would have observed goes to the node's problem directory as a problem line carrying an
  `incident` object (event, node, source, kind, signature, operation, error).
  A look at GitHub still retries first; an agent turn goes to the supervisor's
  own failure guard. When the operation goes through again after a report, one
  `ok` line says so (a marker file in the problem directory keeps it to one).
  A failure no incident holds (`work`, `ci_infra`) is reported too, as a
  `sighting` line: the daemon only logs it (`incident_sighting_log`, as it
  does a local one, so the classifier-miss statistic sees sandboxes), parks
  nothing, shows no problem and leaves no marker.
- **Ingest.** The daemon's cloud sync reads the lines (`cloud_sync::sync_once`,
  `cloud::ingest`) and feeds each to the same `observe` a local failure goes
  through, so cloud and local nodes with one signature are one incident. The
  daemon classifies from the error itself and warns when the sender's
  signature differs (build skew). A report that cannot be used (a node that is
  not a cloud node here, an unknown source) is an error in the log panel, since
  the cursor has moved on.
- **Hold.** A parked cloud node gets an ordinary synced `event` wait
  `incident:<id>` (`cloud::hold`, `hold_parked`: at every ingest and every
  daemon tick, so a node parked by someone else's report is held too). The
  supervisor already stops at its next boundary and sleeps while any wait is
  pending: no retry, no session, no request, nothing spent in the sandbox. The
  wait's deadline (`PARKED_FALLBACK_MS`, 6 h) only keeps a lost release from
  holding it forever; the user's "run" cancels it as any wait.
- **Release and probe.** For a cloud node the probe is the release: the daemon
  ends the hold and wakes the supervisor as Check now does
  (`cloud::release`, `wake_node_requesting`). It resolves when the supervisor
  reports `ok`, or when it reports no new failure within
  `CLOUD_PROBE_GRACE_MS` (20 min, longer than the local grace since a sandbox
  has to wake). A wake that fails parks the node again and holds it again.
- **Who is next.** Parked is `Others`, naming the incident, as for a local node.
- **Escalation.** An investigation needs a local autopilot; an incident whose
  escalation node is a cloud node becomes the user's one request instead, and
  the representative prefers a local parked node.

Needs the orchestrator deployed with the app: an older orchestrator re-encodes
problem lines without the `incident` field, so the reports are lost. Not
forwarded: a `decisions ask --reason broken|access` an agent files from a cloud
node.

## Deferred

- A daemon-level conversation runner: the investigation borrows a node's
  autopilot.

## The agent's login (gap 157)

`auth:agent` opens on the first node's failure (one machine, one login; no retries first) and is never resolved by a quiet probe: only an agent turn of the probe node that finished (`incidents::agent_ok`) resolves it. A probe whose grace passes with no proof is a failed probe (the node is parked again, the next is tried with backoff). The incident's request is the user's: a deploy sweep never withdraws it (`decision_recheck`), a withdrawn one is asked again, and only an answered one starts a probe at once. Nodes already stopped as failures with the sign-in text are parked under the open incident by the pass (`Passed::adopted`). Cloud supervisors' probes keep the grace (they do not report turns). The measure that would have shown it: incidents resolved with `probe_attempts = 0` and no proof, and nodes failed with a signature that has an open or just-resolved incident.

`provider:not_offered:...` (gap 167: "OpenAI does not offer model `gpt-5.6-sol` for this session") is a configuration fault every node shares, so it opens on the first node's failure like `auth:agent`. The refused model is recorded in `provider-models-refused.json` (`quota::refuse`, expires after 24 hours) and `quota::route`, the one place failover picks a model, never returns it again: it answers with the same refusal and the time the provider tod fell back from resets, so every node parks on the one incident and the incident's probe (`Op::DeferProbe`) is due at that reset. The measure that would have shown it: agent failures stopped for the user whose text names an unoffered model, per day (should be 0 once the first one parks).
