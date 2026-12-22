# AGENTS.md

This file guides coding agents (Claude Code, Codex, Cursor, Antigravity) working in this repository. `CLAUDE.md` is a symlink to it.

## What this is

`tod` is a desktop task/agent management application built with **GPUI** (GPU-accelerated UI, Rust) and **gpui-component**. It manages "obligations", a conversation (the workbench's chat drawer) where the user directs an agent that edits the outline (with every change reversible), an interview-style workflow for turning conversation into tasks, and a "fleet" of coding agents (Claude, Cursor) working in worktrees.

**Start with [doc/architecture.md](doc/architecture.md)**: the one-page overview of the processes (app, daemon, `tod-cli`, supervisor, orchestrator, relay), the crate layering, the data root, how agents are driven, where work runs, and the rules that hold everywhere. The sections below are the crate-by-crate detail behind it.

## Agent configuration

One source for every agent CLI (Claude Code, Codex, Cursor, Antigravity):

- Instructions: this file. `CLAUDE.md` is a symlink to it; edit `AGENTS.md`.
- Skills: `.agents/skills/` (Agent Skills standard); `.claude/skills` is a symlink to it. Refer to skill files by their `.agents/skills/` path.
- Subagents: `.claude/agents/**/*.md`; the Codex and Antigravity versions are generated from them.

## Commands

```bash
cargo run -p tod -- --data-root "$AGENT_SCRATCH_DIR/tod-root"

# Fresh, isolated sandbox (recommended for testing changes)
rm -rf .local/test/my-sandbox
cargo run -p tod -- --data-root "$AGENT_SCRATCH_DIR/tod-root" --agent mock --no-focus

# Type-check across the workspace (matches CI)
cargo check --workspace --all-targets

# Run all tests (nextest: one process per test, all binaries at once; ~77s warm
# for the workspace; `cargo test --workspace` ran serially, binary by binary, and
# had not finished after 10 minutes)
cargo nextest run --workspace --no-fail-fast

# Run a single test
cargo nextest run -p tod-store fleet::tests::some_test_name
cargo nextest run -p tod-ui some_test_name

# Fail if the tests leave anything in the temp dir (TMPDIR is a fresh empty
# directory per run; nextest cannot assert on leftovers itself). Takes the usual
# nextest arguments, default `--workspace`.
scripts/check-test-leaks.sh -p tod-core -p tod-store

# Release build — excludes the TCP agent-control socket entirely
cargo build --release -p tod --no-default-features

# Verify a bundled install without opening the UI
tod --verify-process-bundle
```

`cargo build -p tod` builds `tod` and the resident `tod-agentd` beside it (the
app starts it, owns nothing itself, and hosts no runs: see `doc/agentd.md`; a
stale `tod-agentd` is refused with the command to rebuild it). `cargo run -p tod` rebuilds only `tod`, never the `tod-cli` beside it. After
changing anything `tod-cli` is built from, run `cargo build -p tod-cli` too: a
conversation refuses to send a turn when the two were built from different
source (`tod_core::CLI_BUILD_STAMP`), rather than let the agent work from
stale commands.

CI runs `cargo check --workspace --all-targets` on Ubuntu, Windows, and macOS. Code behind `#[cfg(target_os = "...")]` is only type-checked on the matching OS — a change can pass locally and still fail on another platform until CI or a same-OS build runs it.

### Running builds/tests without getting stuck

- `tod-core`'s `build.rs` stamps the build with the git commit and a hash of the `tod-cli` sources. Anything it makes cargo treat as changed recompiles `tod-core` and every crate above it (~15s even when nothing changed). It must only `rerun-if-changed` paths that exist (use `git rev-parse --git-path`; in a worktree the branch ref is in the common dir) and, in dev builds, must not track git HEAD.

- Always run `cargo check` / `cargo test` / `cargo build` with an explicit ~120s timeout, even when you expect them to be fast. Tests can hang intermittently (a spawned process, a port, a wait on stdin); a timeout is cheap insurance and should be the default, not a special case. If 120s proves too short for a particular command, raise it for that command rather than dropping the policy.
- Scope test runs to what the change actually touches (`cargo nextest run -p tod-store ...`) rather than defaulting to the whole workspace, which pulls in the full GPUI build. Use `--workspace` when the change is broad or you need the CI-equivalent check.
- A test that needs a directory under the temp dir takes it from `tod_test_util::scratch_dir(prefix)` (crate `tod-test-util`, a dev-dependency; removed when the test's thread ends, even on failure) or owns a `tempfile::TempDir`; never a bare `std::env::temp_dir().join(..)` with a hand-written `remove_dir_all` (a failing assert skips it, and 82,000 leaked directories once filled the disk). `scripts/check-test-leaks.sh` catches leaks.
- Piping through `grep`/`head` to cut noise is fine and preferred — don't remove that just to see more output.
- If you do intentionally background a long-running command (e.g. an ultra review, a release build), don't just sit idle waiting on it — either continue other work, or if there's nothing else to do, poll it periodically (sleep, then check) rather than blocking indefinitely on a single wait.

### `--agent mock` for UI work

For any UI-facing change, prefer driving the real app over guessing: `--agent mock` gives an instant, in-process fake agent (no real API calls), and `--no-focus` keeps every window it opens from stealing OS focus while the user keeps working (the agent control socket implies it, but pass it anyway on any automated launch). `--agent cursor` drives the real Cursor Agent CLI over ACP and is only for rare protocol-level smoke tests.

### Agent control socket (dev/CI only, not in release builds)

Requires the default `agent-socket` feature. Launch with `--agent-socket-port PORT` (give parallel instances distinct ports) and drive it with a line-oriented protocol (`key`, `text`, `click`, `sync`, `shot`) — see [README.md](README.md) for the full command table and the `.local/agent/ui-smoke/` scripts. Use a random/unused port per subagent run to avoid clashing with other instances.

## Errors are never hidden

Never swallow, downgrade, or silently work around a failure. If the configured action cannot be taken, return an error that names what failed and why; do not fall back to a different action (another image, another source, a default) or carry on with a `warning:`, `let _ =`, `.ok()`, or an empty default. A fallback is allowed only when the user configured it. In particular, a cloud run never substitutes the default image for the sandbox source its node (or ancestor) configures.

## Architecture

The big picture is [doc/architecture.md](doc/architecture.md); this section is the detail. Keep the two in step: a new crate, executable, or rule that holds everywhere belongs in the overview too.

### Workspace layout

Crates are layered so that each one below only depends on the ones after it.
The dependency direction is deliberate: **policy depends on transport, never the
reverse.**

- `crates/tod` — thin launcher binary. Owns `build.rs` (which installs the `process/`, `media/` and `skills/` bundles next to the executable) and little else.
- `crates/deprecated/` — the GPUI app and its patched gpui, kept only until the ZGX app (`frontends/tod-zgx`) replaces it ([plan](doc/redesign/switch-over.md)). Add nothing to it; new UI goes in the ZGX app.
- `crates/deprecated/tod-ui` — all GPUI code: views, app shell, input/focus primitives, the unified workbench and its chat drawer, interview views, and the dev-only agent control socket.
- `crates/tod-cli` — the `tod-cli` binary that agents shell out to. Depends on `tod-core` + `tod-store` only (no GPUI, no agent transport) so it starts fast.
- `crates/tod-core` — policy and orchestration shared by the UI and the CLI: conversation and interview flow, process/phase rules, bundled process- and media-doc resolution, path/settings resolution, the task model, and agent context assembly. Decides *when* and *what* to persist.
- `crates/tod-agent` — agent transport: the provider interface and its implementations across platforms (Cursor, Claude, mock) and environments. **A leaf crate with no `tod-*` dependencies by design** — it knows how to hold conversations and sessions, and nothing about paths, settings, process docs, or persistence. It is told what to say and reports back.
- `crates/tod-store` — durable persistence. SQLite-backed (`rusqlite`) storage for **fleet** (agents/tasks/worktrees) and **outline** (task tree) data, plus credentials (OS keyring + `chacha20poly1305` encryption), settings, paths, and Linear API integration. Depends on `tod-agent` for the agent types it persists (`AgentPlatform`, `AgentLaunchOptions`).
- Cloud sandboxes (Blaxel; [doc/cloud-sandboxes/setup.md](doc/cloud-sandboxes/setup.md), design in `blaxel-remote.md`): `crates/tod-sandbox` (leaf lib: Blaxel API, relay client, provisioning, `sandboxes.toml`; each writer saves only the keys it changed, under a lock, so a creation that takes minutes never puts back another writer's golden: `Config::save_changes`), `crates/tod-sandbox-cli` (the `tod-sandbox` binary), `crates/tod-zed-shim` (the `ssh`/`scp`/`sftp` Zed runs, routing `<name>.tod` hosts to sandboxes), `crates/tod-relay` (the Linux server inside each sandbox, cross-built for `x86_64-unknown-linux-musl`; protocol in `relay-protocol.md`), and `assets/sandbox/bootstrap.sh` (installs dependencies on any image).
  A sandbox can reach what only this machine can (a database behind an IP allowlist): the relay's `/tunnel` carries port forwards back here ([doc/cloud-sandboxes/port-forwarding.md](doc/cloud-sandboxes/port-forwarding.md)), and for a node running in the cloud `tod-cli db` asks the daemon, through the orchestrator's broker, to open one and sign a short-lived RDS IAM login ([database-access.md](doc/cloud-sandboxes/database-access.md)). No credential is stored in a sandbox.
- `assets/process/` — version-controlled source for agent behavior docs (SKILL files, agent definitions, manifest). Copied by `build.rs` to `target/{debug,release}/process/` so dev runs mirror an installed layout.
- `crates/tod/media/context/` — version-controlled agent context documents (see **Agent chat context** below). Copied by `build.rs` to `target/{debug,release}/media/`.

When adding code, put it in the lowest layer that can hold it. In particular, do
not reach into `tod-core` or `tod-store` from `tod-agent`: pass what the provider
needs in as a parameter instead (see `CursorAcpProvider::with_write_roots` and
the assembled-prompt argument to `send_session_turn` for the established
pattern).

### Data root resolution

There is a strict precedence for where durable state lives, checked in this order: `--data-root` CLI flag → `TOD_DATA_ROOT` env var → `install.toml` (in the OS config dir, e.g. `%APPDATA%\tod\install.toml` on Windows). If none are set, the app shows a first-run picker. Everything (the SQLite DB, YAML config, working-set JSON, logs) lives flat under that one data root.

**Never write the user's `install.toml`** (`%APPDATA%\tod\install.toml` on Windows, `~/Library/Application Support/tod/install.toml` on macOS, `~/.config/tod/install.toml` on Linux) — directly *or indirectly*. It is for the user's use only. Always use `--data-root` to point at a different root. In practice:

- Don't edit it, even if the app can't find its data root — pass `--data-root` instead.
- Never launch `tod` without `--data-root` (or `TOD_DATA_ROOT`). Without one the first-run picker appears, and completing it — including via the agent socket — calls `save_data_root` and overwrites the file.
- Code or tests that exercise `install.toml` must set `TOD_CONFIG_DIR` to a temp dir first. Don't rely on `XDG_CONFIG_HOME`: `dirs::config_dir()` ignores it on Windows and macOS.

Bundled agent docs resolve separately via `TodInstallPaths` (`TOD_PROCESS_ROOT` env → the build's own checkout's `assets/process/` when the program is in that checkout's `target/` → `{executable_dir}/process/` → walk-up-from-cwd fallback to `assets/process/`) — this is distinct from the data root and holds no user data. A dev build never reads the copy `crates/tod/build.rs` leaves in `target/<profile>/` (`tod_core::bundle_source`): it is refreshed only when `tod` is built in that profile, and a stale `target/release/process` once made `tod-sandbox golden refresh` (run `--release` by `scripts/deploy.sh`) and the daemon (`dev-fast`) stamp one build's golden differently, so every deploy forked it twice. Agent context docs resolve the same way via `MediaPaths` (`TOD_MEDIA_ROOT` env → checkout's `crates/tod/media/` for a dev build → `{executable_dir}/media/` → walk-up to `crates/tod/media/`). `assets/skills/` (README plus one `<name>.md` per skill; read with `tod-cli skills`, never in a context) ships as `skills/` the same way (`SkillsPaths`: `TOD_SKILLS_ROOT` → checkout's `assets/skills/` for a dev build → `{executable_dir}/skills/` → `{executable_dir}/../skills/` → walk-up to `assets/skills/`), is uploaded to `/opt/tod/skills` in cloud sandboxes (`cloud_sync`), and is installed by `scripts/install.{sh,ps1}`.

### Agent chat context

**Ctrl+J** toggles the chat drawer of the unified workbench
(`crates/deprecated/tod-ui/src/unified/chat_drawer.rs`), about the focused column's node
or the tree selection. `crates/deprecated/tod-ui/src/ui/agent_chat.rs` owns the app-wide
`OpenAgentChat` action (bound with no key context); the shell root handles it
(`on_open_agent_chat`: select the unified view, `toggle_chat`). The badge sits
in the title bar (`render_shortcut_pill_in_context(.., &OpenAgentChat, None, ..)`).
The drawer holds only freeform conversations (`ProtocolKind::Outline`); the
structured lifecycle conversations (Implement, Verify, Review, Fix, a phase
agent, an evaluator, the PR agent) are driven by the autopilot (the daemon's
local runner or the supervisor in a node's sandbox), and the user reaches them
from the task panel's requests and runner menu, in a terminal handoff.
There is no conversation view and no lifecycle panel any more, and no
Implement, Verify, Review or Advance button anywhere.

**Suggestions** (`tod_store::suggestions`, table `node_suggestions`, schema v109;
`doc/requests/design.md` section 9): out-of-scope work, most often a follow-up
ticket, is filed with `tod-cli suggest ticket` (or by triage, or by the app:
`tod_core::suggestions::file`, which searches Linear for likely duplicates
first, mechanically and off the UI thread, and says so when it cannot) and
shown in the task panel's Suggestions section below the requests: Accept
creates the ticket exactly as written (`tod_core::suggestions::accept`),
Dismiss records the decline. A suggestion is never a request: it never makes
a node `You`, never stops a runner, and outlives `done`. Asking a decision
"should we open a follow-up ticket?" is refused by `tod-cli decisions ask`
(`tod_core::follow_up_request`), which points at `suggest ticket`.

**Gates are app checks; no agent evaluates one** (`tod_core::phase::settle_gate`,
over the derived criteria in `tod_core::gate::derived`). They are checked in
two places: the autopilot's `gate` step, which moves the node on when the gate
is clear, and the task panel's runner menu **Check now**
(`tod_core::lifecycle::check_now`: `phase::settle_gate`, then the advance when
the gate is clear, with no agent). `views::lifecycle_control::LifecycleController`
only keeps the criteria the last check recorded, for display.

**Phase agents** (`doc/lifecycle/phase-agents.md`). In `proposed`, `design`,
`planning`, `merged`, `released`, and `learn` a phase agent
(`tod_core::conversation::phase`, `ProtocolKind::Phase`) does the state's work,
judged against its role doc's **Done when** checklist, and records it where
the gate can check it. Where the work is a judgment it **certifies** the phase
(`tod-cli phase`, `tod_store::phase`): the certificate holds a digest of what
it covers (obligations, plan, content, by state), so any later change makes
it stale and the gate fails until the phase runs again. With the
`lifecycle.independent_evaluation` setting on (the default) the phase agent
records the phase `ready` instead, and a fresh evaluator session
(`ProtocolKind::Evaluate`, which may not edit the node) certifies it or
rejects it with fixes the phase agent then makes; a second rejection of
unchanged work stops the run (`NeedsHuman::EvaluationStuck`). Work that keeps
growing while it is rejected (more than doubled by the second rejection), or
five rejections, stops it with one `scope_growth` request
(`tod_store::scope_growth`): "Narrow" writes a scope constraint in the user's
name, either answer starts fresh rounds, and both role docs carry the scope
test (nothing the task does not name is added or required unasked). There is no
on-entry turn and no gate-check agent: the `GateCheck` and `OnEntry`
protocol kinds remain only so old conversations load, and run
`RetiredProtocol`, which refuses further turns. An agent asks the user
(`tod-cli decisions ask`, free text with no `--option`) only for what only
the user can supply.

**Agent send-back** (`tod_store::send_back`, `tod-cli lifecycle send-back`).
A phase agent, an evaluator (its one allowed write), or a verification,
review (in `review` or on the PR) or fix session sends its own node back to
an earlier state, before `pr_review`, with a reason, evidence and, for
`verifying`, the obligations whose verdicts reopen (only those; at `active`
or earlier every verdict reopens, as for a user's move). It is the same move
as the user's (`send_back::apply_move`), recorded in `node_send_backs`
(schema v103, synced, journaled), shown in the Activity
(`node_timeline::KIND_SEND_BACK`), and carried into the target phase's
opening (`send_back::render_for_opening`: the phase status block, the
implementation and verification openings). The driver hands the
conversation back after the turn that sent it, and the autopilot goes on in
the new state (`Autopilot::sent_back_during`). **Loop guard**
(`send_back::guard`): a send-back is refused, and the run stops with
`NeedsHuman::SendBackLoop` and every reason given, when the same `from → to`
was sent before for the same reason (the same cited evidence, or the same
words), the obligations, plan and design are unchanged since
(`send_back::work_digest`) and no implementation or fix session has written
since (the code is unchanged), or when it would be the third to the same
state since the user last acted on the node (`send_back::user_acted_at`: a
move, request or answer of theirs). A refusal also files one pending request
on the node (protocol `send_back_loop`, `send_back::file_loop_request`:
"Send it back anyway", an option that moves the node as the user's own move,
or "Keep it here"), so the stop always has a way forward. Anyone else gets an
error naming who may.

**Obligation authority and disputes** (`node_obligations.authority`, schema
v108: `agent`, `user`, `approved`). The user's create, edit, or an answer's
`--edit-obligation` stamps `user`; `--affirm-obligation` on `decisions ask`
and the obligations panel's Approve (a journey `UserAction`) stamp `approved`.
`tod_store::conversation::settled` is the rule: an agent never changes a
user or approved obligation, in any state; an agent obligation only in the
phase that wrote it (a requirement through `proposed`, a design obligation
through `design`), never from `planning` on. The refusal says to **dispute**:
`lifecycle send-back --obligation <id>` (repeatable) to the introducing phase
(`send_back::dispute_target`), which an implementation session may now do too,
and only for a dispute. The receiving phase agent settles it with
`lifecycle resolve-dispute` (fixed, upheld, or from `design` passed up to
`proposed`, the chain kept by `node_send_backs.parent_id`), and cannot certify
or record ready while one is open (`PhaseRepo::record`). The disputing phase
sees the resolution when the node comes forward (`render_for_opening`).
Certificates are suspended by a move back, never deleted: when the node comes
forward and a suspended certificate's digest still matches what it covers, the
autopilot restores it with no agent (`phase::restore_suspended`, noted in the
Activity). `send_back::record_dispute_lesson` is the empty hook where a
dispute will become a lesson (step 8).

**Usual actions** (`tod_core::usual_actions`, `media/context/cli/usual-actions.yml`).
The phase agent's and the evaluator's opening ends with the `tod-cli` commands
that role usually runs in that state (and, for the phase agent, with independent
evaluation on or off), rendered from that table ahead of the phase status. It is
guidance for efficiency, never enforced, and ships with the app (shaped to move
to the data root someday, not editable now). Each `run` must name a real
`<noun> <verb>` (`tod_cli::doc_sync` checks); syntax stays in `cli/<noun>.md`.

**Quick fix** (`doc/lifecycle/checks.md`, `tod_core::conversation::quick_fix`,
`tod_store::quick_fixes`, schema v110). Rung 1 of the escalation ladder: after a
configured fixer fails or is absent and before Fix, a failing check of tod's own
(`Autopilot::quick_fix_checks`) or a failing CI check in `pr_draft`/`pr_review`
(`run_ci_quick_fixes`) gets one narrow Haiku/low session (lifecycle config key
`quick_fix`; `lifecycle.quick_fix_turns` turns, default 3) given only that
failure; tod reruns that check and, when it passes, the phase's other checks
that were passing (`checks::run_after_quick_fix`): green with nothing broken
means no Fix and no new review round. Passing by breaking another check is no
fix: the session is told and tries again, and on escalation Fix gets both
checks in the same round. Otherwise the check goes to Fix with the quick
fix's notes. Each attempt is recorded per check; `Check::skip_quick_fix` and
`pr_readiness.skip_quick_fix` skip it. In every phase the commit gets a small
review (`small_review`, Haiku/low, diff only, which looks for a check passed
without doing what it asks); in `pr_draft`, clean, tod pushes it and records
it as a mechanical head (`pr_pushes::record_small_reviewed`).

**PR babysitter** (`doc/lifecycle/pr-readiness.md`). In `pr` the PR agent
opens the draft (or reviews the one a move back left) and certifies the `pr`
phase itself, which `pr → pr_draft` checks; the certificate counts only for
that stay. In `pr_draft` and `pr_review` the autopilot's
`babysit` (`autopilot/mod.rs`) is the only loop: it drives the pull request
until only the human review is missing, sending the `Pr` protocol's agent
one turn at a time (the protocol loops only in `pr`). `tod_core::pr_readiness`
reads the PR from GitHub (`Assessment`: open review threads, the branch
behind its base, failing checks, a review bot's score for the current head)
and says what is *work* (the agent fixes, merges the base in, and answers
threads with `tod-cli pr threads answer`, which posts the reply and resolves
the thread) and what is only *waiting* (a bot's review, CI), which the run
does itself by polling. A bot that has not
reviewed is only waited for, never agent work (`Work::BotReviewMissing` is
left for a *low earlier score* the agent can fix, once): tod itself asks it by
posting the bot's configured `ask` comment (`pr_readiness.bots[].ask`, the
project's own words, so no bot is named in code or prompts), at most `max_asks`
times per head and `ask_every_minutes` apart (`Autopilot::bot_waiting`;
asks are counted from the comments on the pull request, so the agent's own
pings count too). A bot still silent after that raises ONE pending decision
(`tod_core::bot_silence`, protocol `bot_silence`, reason `broken`, options
"Proceed without <bot>" / "Keep waiting"); "Proceed without" leaves the bot
out of the node's settings (`pr_readiness::settings_for_node`) for every
reader, the gate's `review-current`/`review-score` included. A turn on work
the agent cannot fix is never counted toward "two turns changed nothing"
(`Work::agent_can_fix`), and GitHub's transient failures (including GraphQL's
"Something went wrong while executing your query") are retried with backoff
in `tod_store::github` before any error reaches a person. No tod skill
or role doc names a bot, so it cannot contradict the project's skill in the
same prompt. The project's bots and round limits are
`pr_readiness` in `tod.yml`. With the lifecycle config's **Include review
steps** on for `pr_draft` (`lifecycle_config::resolve_pr_draft_review`), feedback
in `pr_draft` and `pr_review` (held chat commits too) is reviewed before it is pushed (`Autopilot::pr_change_reviewed`): the PR agent
fixes and commits without pushing or answering, then, if the branch's change
against its base differs (`pr_draft_review::pr_change`, in each pull request's
own repository, a submodule's included; a merge of the base alone does not
count, resolving a conflict with it always does), tod's Review → Fix → Review loop runs on the local head
until clean (same round limit as `review`), and only then does the agent push
and answer the threads; the clean review records each pull request's head as
its own repository has it (a submodule's commit for a pull request on one:
`pr_draft_review::local_heads`, `pr_heads`), and until then no runner pushes the
branch (`autopilot::holds_change`). A clean round in `review` records every
repository's head (`repo_heads`) and covers the pull request's first head when
it is that change (`pr_draft_review::latest_review`). Any other head
that reaches the PR without that loop is reviewed once nothing but a person is
left (`tod_core::pr_draft_review`), its findings posted on the PR as threads
(`review_findings.pr_thread`); the `pr-pr_review.own-review` criterion gates on
it. Nothing reaches the PR unreviewed (`tod_core::pr_pushes`): around every
agent turn in `pr_draft`/`pr_review` (and when the user's conversation ends) the
PR's head is read again, and each new one is recorded (`tod_store::pr_pushes`,
schema v102) as baseline, reviewed, tod's own push (`AutopilotState::tod_pushed`),
or **unreviewed**: a failed Activity note, and in `pr_draft` tod reviews that
head at once. Commits a conversation made and did not push are adopted as a
change awaiting review (`PrChange::held`) and pushed by the PR agent once clean.
So does any local commit no record covers (`pr_pushes::unrecorded_local`: not
reachable from a recorded unflagged head, a cleared head or `tod_pushed`; a
clean merge of covered heads is covered), even when origin has moved ahead and
the checkout lacks origin's head (gap 163: tod's "bring origin in" step had
merged and pushed such a commit). `autopilot::holds_change` is that rule, so
the runners' boundary and run-end pushes, the supervisor's boundary push,
`push_branch_notifying` and the quick fix's reviewed push all leave the branch
(and origin's merge into it) alone until a review clears it. Exceptions that
push anyway, on purpose: the supervisor's run-end push (a sandbox's unpushed
commits are lost with it; the head is flagged and reviewed at once) and the
removal paths (`ensure_work_pushed_in`: reset, migrate, delete). A local merge
of the base is held and reviewed like any commit (a round, never a missed change).
**Mechanical failures** (`doc/lifecycle/pr-readiness.md`, "Mechanical
failures"): a job cancelled, timed out or lost to its runner is rerun through
GitHub by tod, no agent turn, at most `max_infra_reruns` per check and head
(a pass on rerun is noted as a flake); a failing check that the base branch's
latest run fails the same way is waived by tod itself (a decision answered
`decided_by = 'tod'`, with a rationale, shown "decided by tod" in the task
panel's Answered drawer; the agent's `checks unrelated` claim is only checked
by that comparison and refused back as work when unconfirmed); a check with a
configured `fix` (`pr_readiness.check_fixes`, `Check::fix` for tod's own checks)
is fixed, committed as tod's own mechanical commit
(`tod_core::fixer`, `pr_pushes::VERDICT_MECHANICAL`, exempt from review) and
only that check run again. A silent bot, after `max_asks`, is gone on without
by tod the same way unless its `on_silence` is `ask`.
The task panel warns when a PR is open while tod's review of its head or its
checks are not clear (`PrFacts::ready_warning`); tod never marks one ready then. The same assessment answers the `pr →
approved` criteria (`pr-approved.up-to-date`, `.threads-resolved`,
`.review-current`, `.review-score`). A branch that is only behind its base (no conflict) is never agent work:
tod merges the base in on GitHub itself, as its Update branch button does
(`Autopilot::update_branches`, noted on the node's Activity), before any
other work goes to the agent, else at most every housekeeping gap in
`pr_draft` (in `pr_review` once approved, at once with no gap: the gate asks it up to date, gap 174); no review, checks or turn
follow. Tests replace GitHub with
`pr_readiness::set_feed_override`.

**Incidents** (`doc/lifecycle/incidents.md`; `tod_store::incident_class`,
`tod_store::incidents`, `tod_core::incident`, schema v111, machine-local). A
failure is classified by signature (`auth`, `service_down`, `provider`,
`tool_broken` park; `ci_infra` and `work` never do). The first node retries; a
second node with the same signature within 30 minutes opens an incident, which
parks its nodes (`next_actor`: `Others`, `who` names it) so none retries, runs a
session or asks. The daemon's tick probes one parked node (backoff 2 to 30
minutes), resolves on its success and resumes the rest staggered, and
escalates once: one `access` request for `auth`, else one `incident` protocol
investigation (Haiku, lifecycle config key `incident`). Only `tod-agentd` turns
this on (`incident::set_enabled`); an agent-filed request matching an open
incident is refused as "parked on incident X". The status bar lists open
incidents. A silent review bot on several nodes is one notice incident.

**Triage** (`doc/lifecycle/triage.md`; `tod_core::conversation::triage`,
`tod_store::triage`, `tod_store::lessons`, schema v112). A request a lifecycle
protocol files with reason `intent`, `missing_rule`, `conflict`, `risk` or
`other` is filed as decision status `triage` (not `pending`: it is not on the
user's list and the node reads as Working while the session runs); access,
broken, capability, `check_unrelated` and `bot_silence` stay `pending`. The
autopilot's `triage_step` starts one fresh, read-only session per request
(`ProtocolKind::Triage`, lifecycle config key `triage`, Sonnet at low effort)
that ends it with one `tod-cli triage` verb: `answer` (refused for options that
edit obligations or move the task), `escalate` with a brief (the session stays
linked, the user's chat partner: the request card's **Discuss** opens it in the
chat drawer, whose session list shows request sessions first as "Request: ..."),
`convert-suggestion`, `convert-dispute`; after the user decides, `settle`, and
`lesson` for the one reflection a closed request gets
(`lessons::record_triage_lesson` into `improvement_lessons`). Only triage writes
a request's wording (`surface/triage.md`). Number keys never answer an escalated
request. There is no "shouldn't have asked" control: highlight words and pick
**This is confusing** (on every request) to send them into the session, or, on
a request no session read, to record a `user` lesson (`lessons::Op::FlagRequest`).
`lifecycle.triage: false` turns triage off (requests are filed `pending`;
`decisions::triage_enabled`, `triage::Op::Release`). Requests on one task that
give `decisions ask --cause <KEY>` the same key (schema v115, `decisions.cause`)
are one group: one session reads them, its lead's answer settles all, an
escalated group is one card (`DecisionRepo::triage_group`, `is_triage_follower`).
An answer's
`decided_by` is `user`, `tod` or `triage`; the Answered drawer shows it and
**Change** offers sending the task back to the phase that asked.

**Shepherd** (`doc/redesign/supervision.md`, REQ-SHEPHERD-01;
`tod_store::shepherd`, machine-local tables in `tod.db` with no schema version;
`tod_core::shepherd`). Off until the user turns it on (`tod-cli shepherd enable`,
the ZGX panel or Settings); then `tod-agentd`'s tick runs `shepherd::pass` every
30 seconds until it is paused or turned off. No model runs: it takes stalled
tasks (`tod_core::supervision`), starts or resumes them through
`runner_operator::perform` as `Who::Shepherd`, one try per hold, and hands a
task that stalls again, a spent budget or a refusal to the user as one request
(protocol `shepherd`) plus a lesson (source `shepherd`). It never changes tod's
code. With a source set (`tod-cli shepherd source`, the panel's title bar) it
takes only the stalled tasks in that saved collection, evaluated by
`tod_core::collection` as ZGX does; saved views and collections are
`tod_store::saved_views` (machine-local, no schema version).

**Lessons and process review** (`doc/lifecycle/self-improvement.md` and
`doc/lifecycle/self-improving-lifecycle.md`). `tod_store::lessons` writes
evidence once per source event and attaches it to durable patterns. With
`process_review.parent` configured, the daemon ranks eligible patterns and
offers them and unsorted cases to `ProtocolKind::ProcessReview`. The run
records its changes with `tod-cli improve change record` and marks the
addressed lessons with `lessons apply --ref`. Review changes pass the
applicable budget and replay gates. The post-merge watch records outcomes
per platform. Use `tod-cli improve status|patterns|ledger|stats` or the
Lessons dialog for reports. A historical run is an explicit bounded
`improve mine` job.

**Permissions while unattended** (`tod_core::permission`). A permission an agent asks for that
nobody has granted is recorded as a pending decision on the node (protocol `permission`,
reason `access`), so it survives a restart and is answered where requests are. Answering it
records a standing grant (this exact action, or file actions under its folder; or a deny) and
sends the agent nothing: the runner reopens the step, and the autopilot answers the agent's
next ask from the saved answer. `TOD_ACP_PERMISSION_MODE=default` keeps Claude's own mode (it
asks before edits) to force a request when testing.

A node's state can stop holding after the fact: its obligations or plan
changed since it entered `ready` (compared with the snapshot
`tod_store::lifecycle_baseline` takes then, so a reversed change stops
counting), or verification failed. `tod_core::lifecycle_validity` decides
that deterministically and names the latest state that still holds. The app
never moves the node itself: the user confirms, since a conversation's changes
may still be reversed.

Every conversation has a **focus** (project, node, obligation, or plan step) and
the drawer's sessions list shows only that focus's freeform conversations.
Ctrl+J opens the focus's most recent one, or an empty one that is saved on its
first send; a new session starts from the drawer's pen icon (or Ctrl+N). The UI
says **reverse**, never "undo" — reversal is built from the conversation's own
action log, not the Ctrl+Z history. See the conversation section below.

A conversation holds **one agent session at a time**, keyed
`conversation-<id>`, with its resume id stored on the conversation row
(`conversations.agent_session_id`, not `agent_runs`). The first message sends
the opening context and the message as one turn; every later message sends only
the *delta* (the user's own edits and reversals since the previous turn, and
items changed elsewhere) plus the message. When the session outgrows
`context_budget_tokens`, or can no longer be resumed, the driver rotates to a fresh session seeded with a snapshot, and
the transcript shows a "Started a fresh agent session" marker. An image
pasted into the input (`ui::pasted_image`, caught ahead of the input's own
`Paste`) is attached to the message being written, not sent: it goes out with
the next Send as an ACP image block (refused by an agent whose
`promptCapabilities.image` is not set), and is kept on the user turn
(`conversation_turns.attachments`, schema v73; the files are under
`<data root>/conversation-attachments/`), so the transcript shows it and a
rotation after a failed resume sends it again. **Reply rule:**
the agent never describes what it changed — the user sees the change set — so
an empty reply is normal (shown as "Done, no notes"); `surface/conversation.md`
states this, and that the agent acts without confirming because everything is
reversible.

The terminal icon left of Send (`ui::terminal_handoff`, in the workbench chat
drawer and the task panel's requests) continues the conversation in the agent's
own CLI (`claude --resume <id> --permission-mode auto`, as the app runs
Claude, or `cursor-agent --resume <id>`), in a terminal
opened where the agent ran: this machine, the node's dev container, or its
cloud sandbox (`tod_core::conversation::handoff`,
`tod_store::fleet::open_terminal_command`). The terminal gets the
conversation's actor, so its outline writes stay in the change set; the app
closes its own session first and resumes it by id on the next Send.

Every agent conversation is a `tod_core::conversation` driver (see
**Protocols** below) run through `ui::agent_runs::AgentRuns`: the chat
drawer's freeform chats, the lifecycle sessions the autopilot drives (Implement,
Verify, Review, Fix, phase agents), and visual design (the `visual_design`
protocol, whose browser half is `visual_design/`;
`doc/ui/visual-design-browser.md`). The old standalone chat window and the
visual-design panel's embedded chat are gone. A surface's context is assembled
by `tod_core::context_recipes::build_message` (via
`tod_core::agent_context`) and held until the user submits their first
message — nothing reaches the agent before then. A chat holds one long-lived agent session
(`AgentProvider::send_session_turn`):
the first message opens it — the context and the message go out together as one
turn, and the session is given its name (for Claude, a `custom-title` record
written as soon as that first prompt has started the session log; Cursor names
its own sessions) — and every later message sends only itself. The name
(`SessionTurn::title`) goes with every turn: all of a session's agent traffic
is filed under its key and listed under that name in the agent transcripts
window.
The provider keeps the agent process alive between messages; when the window
closes or the process idles out, the next message resumes the recorded
agent-side session id (`agent_runs.agent_session_id`) instead of replaying
history. Session names come from `tod_core::session_name` (surface, task title,
start time) for both kinds. For every surface, the context is:

1. **Static fragments** from `crates/tod/media/context/`, named by an explicit
   ordered list — there is **no** implicit ancestor chain. Fragments are
   organized by category, and a prompt is assembled in this order:

   | Category | Rule |
   |---|---|
   | `stance/` | **Exactly one.** Interactive-chat, autonomous-session, bounded-session, one-shot, or triage-session. The *only* place behavioral policy (confirm-or-act, brevity, whether questions are possible) may live. |
   | `domain/` | Only the concepts the surface actually handles — outline, obligations, lifecycle, capabilities, plan. |
   | `cli/` | `cli/intro` plus only the nouns the surface uses. The only place `tod-cli` syntax is documented. |
   | `surface/` | What this particular job is. Scoped exceptions to the stance are stated here, *as* exceptions. |

2. **A dynamic block** with the data root and the live selection — ids *and*
   text, so the agent can work with the content directly and only needs
   `tod-cli` for what it was not given.

Both halves are named by the surface's `ContextRecipe` in
`tod_core::context_recipes`, which holds every surface's fragment list and
block list and is the one place they are registered. `build_message` there is
the single assembler — there is no per-surface prompt builder. The dynamic
block renderers live in `tod_core::dynamic` and know nothing about which
surface they are serving; anything surface-specific is a parameter on the block
(e.g. `SelectedObligation { fallback }`).

The tests in `context_recipes` enforce the rules above. A missing fragment is
an error at load time (the agent is not launched), and the tests catch a
misspelled recipe before it ever ships.

One fragment is not in any recipe: `workspace/codebase` (no dev containers)
is compiled into `tod_core::codebase_rules` and appended to the opening of
**every** agent whose working directory is inside a git checkout, at each
launch site (conversation driver, interview driver, fleet prompt, visual-design
chat). A new launch site must call `with_codebase_rules` too.

To add a surface: write a `surface/*.md`, add a `ContextRecipe` const, register
it in `ALL_RECIPES`, and call `build_message`. `doc/agent-context-map.md` maps
every surface to what it needs and why.

### `tod-cli` — the agent's interface to the data

Agents do not get raw database access; they get `tod-cli`, installed next to the
`tod` executable and documented for them under `media/context/cli/`. Every
mutation goes through `tod_store`'s `OutlineMutation` queue — the same path the
GUI uses — so invariants cannot be bypassed and the agent never sees the schema.
The `node` noun (list/show/create/rename/move/delete) is CRUD on outline nodes
themselves, addressed by the node's stable slug or full UUID; every other noun
(`obligations`, `plan`, etc.) acts on a node that already exists.

Adding a command means adding a noun/verb that wraps an existing mutation, not
new SQL. Keep `tod-cli`'s dependencies minimal: agents shell out to it
repeatedly, so startup cost is a feature.

`media/context/cli/` is the one canonical place `tod-cli` command syntax is
documented for agents — one `cli/<noun>.md` per noun the binary dispatches,
which surfaces opt into, instead of being re-explained inline wherever it's
used. A prompt carries only the nouns its job is most likely to need: the
conversation and chat recipes are `situational`, adding obligations, content,
or plan by the focus and its lifecycle state
(`conversation::context::situational_cli`), and `cli/intro` always explains
how to find the rest (`tod-cli help <words>` searches every noun's commands).
An option no command reads is ignored with a warning on stderr.
Adding a noun means adding its fragment and putting it in the recipes
that need it. Three sets of tests hold this together:

- `tod_cli::doc_sync` pins each fragment to that noun's own `USAGE` string —
  every verb documented, no verb invented. This is what catches a new verb
  whose agent-facing docs were never updated.
- `context_recipes::tests::tod_cli_syntax_appears_only_under_cli` keeps syntax
  out of `stance/`, `domain/`, and `surface/`.
- `context_recipes::tests::process_docs_do_not_carry_their_own_command_tables`
  keeps it out of `assets/process/` too. Those role docs may still say *which*
  noun applies in prose; they must not restate how to call it.

### `tod-core::conversation` / `tod-store::conversation` — the conversation's agent and log

`tod_store::conversation` (schema v36+) holds `conversations`, their transcript
`conversation_turns` (`user` / `agent` / `error` / `rotation`), the
`conversation_actions` each made, and per-conversation `conversation_flags` (the
unsure flag belongs to the change set, not the item). An agent writing as
`TOD_INTERVIEW_ACTOR=conversation:<uuid>` goes through the ordinary
`InterviewCommand::Outline` path; `record_and_execute` records each node,
obligation, and plan-step mutation with its before/after state **in the same
transaction** (only inside `run_interview`, never the batched flush).
`net_changes` projects the change set (net per item, never by turn; created then
deleted is hidden), `reverse_actions` applies inverse mutations and reports
conflicts and dependents for confirmation, and user edits from the view go
through `ConversationEdit`. Capability changes (enable, disable, each
capability's settings) are recorded too, as one `capabilities` item per node;
a disable archives every row it removes (`outline::archive`, following
`ON DELETE CASCADE` from the schema) so reversing it restores them. Content and
lifecycle mutations are not recorded, and nothing sets a lifecycle state
except the lifecycle process, with two deliberate exceptions for the user:
the task panel's state chip and the operator's `tod-cli lifecycle set`
(refused in agent sessions, and into `pr_review` or beyond), and one for
agents: the judging sessions' send-back (**Agent send-back** above).

**Chats** (`tod_core::chat`, `tod_store::chats`, `tod_agentd::chats`). The ZGX
app's freeform chats run in the daemon through this same driver, any number at
once and several about one item, and go on after the app closes. The app only
shows them: a panel reads `chat::page` and follows `Event::Chat`, and sends
through the daemon. No agent process starts before a message is sent, and only
the one picked (Claude, Codex, Cursor, Antigravity). Never put a transport,
provider rule or transcript in a UI crate. The deprecated app's drawer still
hosts its own.

**Protocols.** A conversation's `protocol` (schema v39) decides what kind of
conversation it is: the context recipe, the working directory, the turn
envelope, what "done" means, whether the app loops it without the user, and
whether a user-facing view of it exists. Replies are never parsed: structured state
the app needs, the agent records through `tod-cli` as it works.
`tod_core::conversation::protocol` holds the `Protocol` trait and
`protocol_for`, the one registry; `implement.rs` is the implementation
protocol, whose loop keeps sending the agent back to open plan steps until
the plan is done and a test run it recorded (`tod-cli tests record`) is
green; a `blocked` plan step hands back to the user. `verify.rs` is its
mirror for a `verifying` node (the autopilot's Verify step). What it
verifies is the node's **obligations**, not only the plan: the agent
exercises each one in the running work and records a verdict with evidence
through `tod-cli verdicts` (`tod_store::verification`, an append-only
history per obligation; reimplementing a step reopens the `verified` ones,
and a Fix or Implement turn on a `verifying` node reopens every verified step
and verdict, so `tod_core::lifecycle_next` recommends Verify, not the gate).
It loops until every own obligation and every plan step is `verified` or
`failed`, every failed obligation has a `failed` step to carry it back to
implementation, and a test run is recorded; it replaces the old `verifying`
on-entry turn. The `verifying` → `review` gate app-checks both
(`obligations-verified`, `plan-steps-verified`). An obligation that acts in
`pr` (only the pull request's CI on its head can show it) is never
verification's: tod verifies it from the PR's checks, and
`pr-approved.ci-obligations` gates on them (`tod_core::ci_obligations`). The `learn` phase agent is
given the node's work history (`node_context::render_work_history`: failed
verdicts and steps, review findings, failed gate criteria, conversation
counts), since the final state alone reads as a clean run. `review.rs` is the code review
for a node in `review` (the autopilot's Review step): the agent records each
finding through `tod-cli review` (`tod_store::review`, on the node, not the
conversation) and loops until it records `review done`; it replaces the old
`review` on-entry turn, and the task panel lists the findings. The store
refuses `review done` (`review::coverage::record_done`) until the
conversation's coverage record (`review_coverage`, schema v99) has an entry
for every required lens (`review::LENSES`, `coverage::required_lenses`) and a
saturation pass that found nothing after its last finding; the findings panel
shows that record. A finding may carry a root cause, and the Fix session sees
findings that share one grouped together. **Findings are scored** (schema v117,
`doc/lifecycle/review-scoring.md`): `importance` (blocker/major/minor/nit),
`impact` and `complexity` (mechanical/simple/involved) replace `severity`, and
a status `left` is tod's own answer to a finding that does not block. Only
blockers and majors, plus minors in the first `review.minor_rounds` rounds of
a stay (default 2), block; every reader asks `ReviewFinding::stands`. When a
round is done `Autopilot::settle_review_round` routes the open findings
(`tod_core::review_scoring`): non-blocking ones are left, with a note in the
Activity; mechanical and simple ones that block (and mechanical nits) go
together to ONE quick fix session (source `review`) and the small-change
review, settled `fixed` only if that is clean; involved ones go to Fix; a
failed quick fix hands its findings to Fix. The user can reopen a left
finding (it blocks like a major) and edit scores in the findings panel.
Three nodes' mechanical findings citing the same `--rule` (matched
case-, space- and punctuation-insensitively) file a suggestion to add a check. `fix.rs`
resolves them (the autopilot's Fix step): given the open findings, the agent answers each `fixed` or
`rejected` with a note — `tod-cli` refuses it the user's answers — and loops
until none is open and a test run is green. The `review` → `pr` gate is app-checked
(`tod_core::gate::derived`): the latest review recorded done **and recorded
nothing that still stands** (`review::review_passed`; a finding the user marked
out of scope or declined does not count), and no finding is open. The fixer's
`fixed` is a claim, never the verdict: `lifecycle_next` sends a fixed-up node to
Review again, each Review and Fix a conversation (session) of its own, until a
review comes back clean. Each round is two reviewers at once, in fresh
sessions recording into the one findings list (`review_findings.reviewer`,
schema v105): the main reviewer (the round's lead conversation) and the risk
reviewer (`conversations.reviewer = 'risk'`, `review_round` = the lead;
`tod_store::review::round`), with byte-identical openings up to the
assignment (`Protocol::opening_tail`), lenses per reviewer, and lifecycle
config key `review_risk` (falls back to `review`). The round is done when both
recorded done. Before that limit, `tod_core::fix_escalation` sends the task back
to `design` as the autopilot when one root cause recurs across 3 rounds or two
fix rounds in a row add more findings than they close. The autopilot stops for the user at
`REVIEW_ROUND_LIMIT` reviews in one stay (`NeedsHuman::ReviewNotConverging`,
shown as the node's stopped reason). Adding a kind means a
`ProtocolKind` variant, an impl, and a registry arm. The spec,
`doc/conversation/protocols.md`, was deleted in commit `1e13f79` ("cleanup doc
dir") and is recoverable from that commit's parent; the module comments in
`tod_core::conversation` are the current description.

`tod_core::conversation` runs it: `driver.rs` (`ConversationDriver`: send, tick,
resume, rotation), `context.rs` (opening message, per-turn delta, rotation
snapshot, the `Focus` block's loader), and `mock.rs`, which plays the agent for
`--agent mock` with one directive per line (`add obligation <slug>: <text>`,
`add plan …`, `add node …`, `rename <id>: …`, `delete <id>`,
`move <id> under <slug>`, `flag <id>: <reason>`, `ask <text>` (with
`| <option> | …` a decision; with a bare trailing `|` a free-text one), and
`think <text>`, which adds a thinking step to the reply). The agent reads
its change set with `tod-cli changeset`. Drafting, which this replaced, is gone
(schema v37); the legacy `Role::Drafter` / `SessionPurpose::Drafter` variants
stay only for the interview.

Starting and collecting a turn run git, Docker, and `tod-cli` (a protocol's
`prepare`, `progress`, and `finish`, the container environment, the build
stamp), so the view never calls `send` or `tick` on the main thread: the
driver goes to the background executor and `tod_ui::ui::driver_slot`
holds what the view shows meanwhile ("Starting the agent…"; Stop is applied
when it is back). The driver takes the shared agent through `AgentAccess`,
which `SharedAgentAccess` locks for one provider call at a time, so the UI's
own locks never wait on that work. The same holds for the incoming-changes
check (`views::incoming_check` ticks its `IncomingRunner` there) and for
checking a gate (`settle_gate`), which may call GitHub.

### `tod-store::fleet` — agent/worktree orchestration

Tracks agents running against git worktrees: provisioning (`provision.rs`), launching (`launch.rs`, `runtime.rs`), reattaching to running processes (`reattach.rs`), terminal sessions (`terminal/`), prompt queuing (`prompt_queue.rs`), and an undo log (`undo.rs`). `store.rs` / `writer.rs` / `schema.rs` / `migration.rs` are the SQLite persistence core; `projection.rs` derives read-side views for the UI.

### Files: locations are global, the choice inherits, worktrees are per node

**Locations** (`files_places`, `tod_store::fleet::FilesPlace`, schema v82,
machine-local and not synced) are configured once for the app in the status
bar's Locations dialog (`views::locations`): a recipe for how to get files
(workspace directory, worktrees, this machine / dev container / cloud
sandbox). The Files capability only picks one (`node_files.place_id`), and
every node below it that does not enable Files itself inherits the pick; the
branch stays the node's own. Editing or deleting a location nodes use shows
its impact first (`fleet::places::impact`, then `ui::files_impact`), and
agents may only pick one (`tod-cli capabilities set <node> files --location`).
A node whose files come from a worktree or a sandbox gets
**its own** (`node_files_locations`, schema v75, machine-local and not
synced), made the first time something needs its files: a launch, a shell,
an editor, a protocol's `cwd` (`provision::resolve_launch_cwd`, which only
runs off the UI thread; the UI thread asks `launch_cwd_if_made`). There is
no "set up" button. Each is on its own branch (the node's own
`node_fields.branch`, named by the `branch_template` setting, `task/{slug}` by default). Without a worktree or
sandbox, nodes share the workspace directory as before.

A location records the node it was made from (`source_node_id`) and a
fingerprint of those settings (`files_location::recipe_key`). It is used
only while both still match; otherwise it is stale and a launch refuses it
until it is removed. Changing a Files capability's settings, enabling Files
below one (an override), or disabling it first shows every location that
would go stale (`provision::locations_affected_by`) in
`ui::files_impact`: removing one pushes its branch, then deletes the
sandbox or worktree; uncommitted work offers Commit, Retry, Shell (the
dialog stays open), and Discard. Deleting a node in the app shows the same
dialog for every location at or below it (`provision::locations_in_subtree`)
and deletes the node once they are gone. This is the rule for any
significant change: confirm it with its impact shown. `tod-cli` refuses such
a change instead (including `node delete`). Making a location fetches
`origin` first, and a new branch starts from its default branch. Spec: `doc/files-locations.md`.

### Dev containers

A Files location can run a node's work in a running dev container
instead of on this machine (`files_places.dev_container` / `container` /
`container_repo_on_host`; `container_dir` is unused; the Locations dialog's
"Runs in", which lists `docker ps` in the background).
Nothing starts or builds a container; tod only uses a running one.

- **Repository in the container** (the default): the workspace directory is a
  container path, and git runs there too. Git worktrees go to
  `<repo>/.worktrees/<branch>`, which is added to the repository's
  `info/exclude`. Treehouse runs there too: the location's **Treehouse**
  path (`files_places.container_treehouse`, `DevContainerSetting::treehouse`,
  an absolute path in the container; one that is not there is an error, never
  the `PATH`'s or git), else the `treehouse` on the container's `PATH` (else
  a login shell's; never an interactive shell's, so a `treehouse` only
  `.zshrc` puts on the `PATH` needs the path), with its own configuration and
  `TREEHOUSE_NO_UPDATE_CHECK=1`; none of tod's Treehouse settings apply.
  A lease is not held while a node is parked: the daemon's minute pass
  (`tod_core::worktree_release`) gives back the lease of a node at `pr_draft`
  or later that nothing works on, when its checkout is clean and pushed
  (`provision::release_parked_worktree`) and has gone unused for
  `RELEASE_IDLE_MS` (2 hours: every `resolve_launch_cwd`, so every shell,
  editor, terminal, handoff, check and run, stamps `node_files_locations.used_at`,
  which is how an editor left open is seen); a launch on a made worktree and a
  release both hold the node's lock. Its location is then "not made yet" and the
  next launch leases again, but a wake-up never does: the gate's checks are
  answered for an unmade worktree from the pushed head
  (`provision::unmade_branch_head`, `checks::current_without_files`, against the
  `tree_key` of the run), leasing only when a check has to run. Gitignored
  files (`.env`, build outputs) are lost with the released worktree, as with
  `remove_location`. A full pool's error names the holders.
  Wherever it runs, a lease asks for `--submodules` when the repository has
  a `.gitmodules`, and a new git worktree runs `git submodule update --init
  --recursive`. Either way `ensure_worktree` then initializes any submodule
  still left out and puts every submodule on the node's branch; what it
  could not do comes back as `WorktreeHandle::warnings` and is shown in the
  Files section. `origin` is fetched first (`worktree::fetch_origin`; a
  failed fetch fails the launch rather than branch from stale work). In the
  superproject and each submodule, a branch that `origin/<branch>` already
  has is created from it, and an existing one with no upstream is linked to
  it; any other new branch starts from `origin/HEAD` (else `origin/main`) in
  the superproject and at the pinned commit in a submodule. It runs with no store lock held (the shared-worktree lookup
  is a short `fleet.read`), so the UI never waits on git or Docker.
- **Mounted** (`container_repo_on_host`): the repository is on this machine,
  git runs here, and only launches go into the container. The directory there
  is mapped through the container's mounts.

- `tod_store::fleet::Workdir` (`Host(path)` / `Container { container, path }`)
  is the directory type for every git and worktree operation and every launch
  cwd (`FilesDirectory::Ready`, `resolve_launch_cwd`, `Protocol::cwd`). Its
  `git`/`output` run on the host or through `docker exec`
  (`tod_agent::devcontainer::ContainerExec`, which caches `docker inspect` for
  30s). A container directory is never checked from the UI thread. Git in a
  container runs with `-c safe.directory=*` (`workdir::CONTAINER_GIT_CONFIG`):
  Docker Desktop bind mounts can briefly report a new directory as root's,
  and git would refuse it as "dubious ownership". Treehouse in a container
  is started through `workdir::CONTAINER_GIT_CONFIG_ENV`, which adds the same
  setting to git's `GIT_CONFIG_COUNT` environment config (after any the
  container sets), since it runs git itself.

- `tod_agent::devcontainer` is the transport: `docker ps`/`inspect`, mount
  mapping, `prepare` (check the container is running, resolve directory, user
  from `remoteUser`, and `PATH`; write files as root), and `docker exec`
  commands. `AgentEnvironment` on `SessionTurn` / `start_fleet_agent` tells
  the provider where to spawn the agent; Docker only runs on the provider's
  worker thread.
- `tod_store::fleet::dev_container::launch_for` / `FleetStore::agent_environment`
  decide the environment for a node and a `Workdir`: a container directory
  always launches in its container; a host one only when it is inside a
  mounted repository's ready Files directory (a turn that runs in the data
  root stays on this machine). The agent process itself is started from the
  data root on the host. Every launch site that has a node passes it: the
  conversation driver, the background run, and terminals.
- Agents in the container reach `tod-cli` through `fleet::cli_relay`: a bash
  shim at `/tmp/tod-cli-relay/tod-cli` sends its args, `TOD_*` env, and stdin
  over TCP (`host.docker.internal`) to a loopback listener in the app, which
  checks a per-process token and runs the real `tod-cli` with the app's own
  data root. This needs Docker Desktop (native Linux Docker does not forward
  `host.docker.internal` to the host's loopback).
- Shells and terminal agents open a host terminal whose startup command is
  `docker exec -it [-u user] <id> sh /tmp/tod-cli-relay/launch-<id>.sh`; the
  script sets the directory, `PATH`, and relay env, so the token never goes on
  a command line.
- Code editors: a repository in the container opens only in Zed, as
  `ssh://<remoteUser>@<container>.docker.tod/<dir>`
  (`code_editor::zed::open_in_container`; a file opens in a second call,
  since Zed takes one `ssh://` URL per call). `tod-zed-shim` routes
  `.docker.tod` hosts (before sandboxes' `.tod`) to the real `ssh` with a
  ProxyCommand of `docker exec -i -u root <c> sh /tmp/tod-sshd/run` (a launcher for `sshd -i -f /tmp/tod-sshd/sshd_config` with a short resolver timeout) and tod's own
  key (`<data root>/zed-shim/docker_ed25519`). Beforehand,
  `devcontainer::prepare_sshd` (off the UI thread) writes
  only under `/tmp/tod-sshd` (host key, sshd config, authorized key: the
  container's home and `/etc` may be read-only) and, best effort, maps
  `UNKNOWN` to 127.0.0.1 in `/etc/hosts` (PAM's ~13s DNS wait); it installs nothing, and a
  container without `sshd` gets an error saying to install it. A mounted
  repository opens on this machine. On Windows the real `ssh` may be Git's
  MSYS build, which rewrites an absolute path in a ProxyCommand, so the shim
  says `//tmp/tod-sshd/run` there. The folder's `zed` call returns before Zed
  has connected, and a file sent sooner opens as a project of its own, so
  `open_in_container` waits for a new `zed-remote-server … proxy` in the
  container before sending the file.
- Code references (`path:line[:col]`) in selectable text and markdown are
  links (`ui::code_links`): a click dispatches `OpenCodeRef`, which the
  unified view (the chat drawer's focus) or the
  shell resolves against that node's Files directory and opens through
  `code_editor::open_code_location`, off the UI thread. Host, container,
  and sandbox directories all work.
- Tests that need a real container are skipped unless `TOD_TEST_DEV_CONTAINER`
  (a running container with git; some also need
  `TOD_TEST_DEV_CONTAINER_HOST_DIR` or `TOD_TEST_TOD_CLI`) is set; the
  Treehouse one needs `TOD_TEST_DEV_CONTAINER_TREEHOUSE` (a container with
  `treehouse` on its `PATH`).
- **Cloud sandboxes** are the third place ("Runs in → Cloud sandbox";
  `files_places.container_kind = 'sandbox'`, with what each node's sandbox
  starts from in `sandbox_source` / `sandbox_from` (`SandboxFrom`: an image,
  or a fork of a workspace sandbox, normally the repository's golden)). Every
  node gets **one sandbox of its own**, made by the one creator
  `provision::make_sandbox` (the only place that makes a node's sandbox;
  `Sandboxes::create` is only `tod-sandbox create`/`fork`, for sandboxes made
  by hand) and always able to host the supervisor. Its name,
  `tod-<slug>-<6 hex of the node id>` (never a numeric suffix; a name Blaxel
  has that the location does not record is the error "tod lost track of a
  sandbox", nothing made), is on the node's location
  (`node_files_locations.sandbox`, the **one record**), not the settings;
  `cloud_nodes` holds only supervisor/orchestrator state and a copy of the
  name the orchestrator needs, written from the location. A fork comes from
  the repository's **golden** (`tod-sandbox golden`, one per repository,
  refreshed with `tod-sandbox golden refresh` or by the app when this build is
  newer; it carries the toolchain, the checkout and tod's files, but a fork's
  proxy update wipes the files, so `make_sandbox` installs them into the fork
  again without packages: `node::install_into_fork`). `cloud_sync::ensure_supervisor`
  adds only what the supervisor needs on top. A node whose older records name
  a sandbox its location does not is adopted (`cloud_sync::adopt`, the menu's
  **Adopt existing sandbox**), and at `done` the daemon deletes the sandbox
  (`tod_core::sandbox_retire`, lifecycle config **Delete sandbox**, on by
  default). Spec: `doc/runner-menu/design.md`. The repository always lives in
  the sandbox: the image or forked sandbox must already hold it. The Locations
  dialog lists the workspace's sandboxes (`fleet::sandbox::list`) to pick one
  to fork;
  the workspace and default image are in Settings → Cloud sandboxes
  (`account_settings` / `set_account_settings`, kept in `sandboxes.toml`,
  not the settings file). `Workdir::Sandbox`
  runs git through `tod-sandbox exec`, and `AgentEnvironment::Sandbox`
  (`tod_agent::sandbox::SandboxLaunch`, built by
  `dev_container::sandbox_launch_for`) spawns the agent as `tod-sandbox agent
  … -- <adapter>`, whose stdio bridges to the relay. `tod-cli` there comes
  back through the relay's `/tunnel` to the same `cli_relay` listener, and a
  bridge keeps a Zed on that sandbox attached for the turn. Check
  `DevContainerSetting::repo_is_remote` (container or sandbox) or `mounted_container`,
  not `dev_container`, for "git runs elsewhere". Terminals run `tod-sandbox
  shell`, and code editors open only Zed (`zed::sandbox_url`). The smoke test
  `fleet::sandbox` needs `TOD_TEST_SANDBOX` (a sandbox created with
  `--agents`) and `TOD_TEST_SANDBOX_ROOT` (an absolute data root with
  `sandboxes.toml`). Docs: `doc/cloud-sandboxes/`.

### `tod-store::outline` — task tree

A hierarchical task/outline model with its own DDL/migration path (`ddl.rs`, `migrate_interview.rs`), slug-based addressing (`slug.rs`), and import from the older interview-session format (`import.rs`).

**Lifecycle config** (`Capability::LifecycleConfig`, `tod_store::lifecycle_config`,
table `node_lifecycle_config`) holds, per phase, an ordered list of skill names
the agent for that phase should use, and the model and effort it runs with
(`agents` column, `lifecycle_config::resolve_agent`: each field from the
nearest node that sets it, applied in `conversation::launch` over the node's
Agent capability and the settings for that phase's conversations only, the
phase agent, the evaluator and every skill group alike; the phase a kind runs
in is `launch::phase_for`). It is a capability of its own, not part of
Lifecycle, because it is meant for one or two high-level nodes and inherited by
everything below: `lifecycle_config::resolve` takes the nearest node, from the
node itself up, that lists the phase (so a lower node overrides per phase, and an
explicit empty list turns a phase's skills off). The phase keys are the ten
phase- and protocol-agent phases plus `fix` (`PHASES`). Names are free text and
not validated when saved (the skill may be set up later).
A phase's list is flat and ordered, with `;` (`lifecycle_config::GROUP_BREAK`) between
groups: `a, b; c` is two. The first group is worked in the phase agent's own
session; each later one runs in a fresh session of the same protocol
(`Autopilot::side_groups`, `conversations.skill_group`, recorded by
`ConversationDriver::with_skill_group`) whose Skills block holds only its own
group (`skills_context::for_group`), after the phase agent's work, every time the
phase loops. Every phase is the same: coming in, the agent's session and then
each group run in order, then the gate. A gate that fails with work to do (in
`pr_draft`/`pr_review`, GitHub showing feedback; woken by a webhook, with polling
as the fallback) starts again from the agent's session and every group, so what
a later group posts (a code review) becomes work for the first; a gate with
nothing to do just waits. `pr_draft` always takes its entry turn, `pr_review`
only when it has skills (`pr_review_entry_owed`), and neither reruns on a
restart in the same stay. A leading `;` leaves
the phase agent's session with no skills; an empty group elsewhere is refused
(`lifecycle_config::parse_list`). The groups a finished step owes are recorded in the
run state (`AutopilotState::pending_groups`, saved) and run before anything else,
so an interrupted run resumes at the group it stopped in, never past it. A phase
with later groups is always evaluated independently
(`phase::evaluation_is_independent`): its agent only records `ready`, and the
evaluator, after the last group, certifies. The local runner says which group
is running in the node's run state (`StepHook::working_on`).
`latest_for_focus_with_protocol` never returns a
later group's session; `list_for_focus` shows all of them.
`tod_core::skills_context::for_node` renders the "Skills" block
(`DynamicBlock::ConfiguredSkills`) that each phase agent's opening carries, via
a `skills` field on `ImplementRequest` and `GateCheckRequest`; the evaluator
gets none (it judges the result against the gate and the role doc's checklist,
not how the work was done). The block holds each skill's **text**,
not only its name, so no agent spends turns finding it and a skill marked
`disable-model-invocation` (kept out of every session's context, refused by
Claude Code's Skill tool) still works: a name is looked up among tod's own
skills, then as `.agents/skills/[<group>/]<name>/SKILL.md` or
`.claude/skills/[<group>/]<name>/SKILL.md` (`skills_context::SKILL_DIRS`,
`.agents` first; a name in both is one skill, as one is usually a symlink to
the other) in the agent's working directory and each directory above it, then
in `~/.agents/skills/` and `~/.claude/skills/` where the agent runs (host,
container, or sandbox, off the UI thread), then on the repository's default
branch through `git ls-tree`. Guidance's survey reads the same skill
directories and a directory's `AGENTS.md` before its `CLAUDE.md`, never one
file twice through a symlink. A name with no file (a built-in
such as `simplify`) is passed on for the agent's Skill tool, and the block
says so. Edited in
the task editor (`views::lifecycle_config_editor`) or with `tod-cli capabilities
set <node> lifecycle-config` (`--skills`, `--model`, `--effort`). Edits are not
recorded in a conversation's change set.

**Checks** (`lifecycle_config::Check`, `tod_core::checks`, `node_lifecycle_config.checks`,
latest results in `check_runs`; `doc/lifecycle/checks.md`) are per-phase commands (label +
command) the app runs in the node's Files directory; exit 0 passes. Each is a gate
criterion of its phase, and the autopilot's `checks_round` runs the stale ones (keyed by a
fingerprint of the files, committed or not) and sends failures to the Fix protocol as
findings (in a phase-agent state the failing gate re-runs the phase agent instead, with the output in its gate status), bounded by `review_round_limit`. A check may be scoped (`dir`, `changed`, `pattern`): it applies only when that part of the tree changed on the branch, and is otherwise `skipped`, not in the gate. `tod-cli` cannot set them: the app runs the
command, so only the user configures one.

**Guidance** (`tod_store::guidance`, tables `node_guidance` and
`node_guidance_runs`, schema v104; `tod_core::guidance`;
`doc/lifecycle/find-it-first.md` section 12) is the part of the project's own
instructions a node's change needs: skills, always-read files (`REVIEW.md`,
a submodule's `CLAUDE.md`), the review lenses and the checks. Each item is
stored with its reason. Before an Implement, Verify, Review or Fix session in
a codebase, the autopilot's `select_guidance` runs a selection when one is
owed (`guidance::due`):

- **predicted**, against the design, once design is certified;
- **actual**, against the change, on each stay in review;
- **grown**, when the change's directories outgrow those of the last
  selection.

The app first matches each SKILL.md's `applies_to {paths, terms}` itself,
with no model. The `guidance` protocol's selector session (haiku at low
effort unless the lifecycle config key `guidance` sets them; it takes no
skills) then picks from the rest with `tod-cli guidance select`, and must
record every lens one way or the other. The selection is recorded before the
next session's opening is built. `skills_context::for_work` inlines the
selected text into that opening, and every reviewer gets the same text.
`review done` is refused while a selected item was neither inlined nor listed
under `--read`. Only the selector and the user select; only the user adds or
removes, in the task panel's Guidance section or with `tod-cli guidance
add|remove`. An item the user removed is not selected again until the user
adds it back.

**Self-improvement view** (`views::self_improvement`, `doc/ui/self-improvement.md`):
the status bar's Lessons button opens a dialog over `tod_core::self_improvement`
(lessons sectioned new / per process-review run / per applied commit or node /
declined, plus `lesson_stats::compute`, the same measures as `tod-cli lessons
stats`). The user declines or reopens a lesson (`lessons::Op::Reopen`), opens a
node's task panel (`UnifiedView::show_node`), and looks at an applied commit
(`git show --stat` off the UI thread, or the checkout in the code editor).

**Tags** (`Capability::Tags`, `tod_store::relationships`, tables `tags` and
`tag_effects`, schema v164; `doc/redesign/tags-and-relationships.md`) are the
only way a node receives obligations: nothing comes from its ancestors, and no
tag inherits from another. A tag has a description (its scope) and carries
obligations: written on it (`PutTagEffect`, with kind and phase), items of
other nodes (`CarryObligation`, kept by id so verdicts and plan-step links stay
valid), or every constraint of one node it holds (`HoldItem`).
`relationships::node_tags` resolves a node's own tags, and
`node_context::render_tag_context` is the one place an agent's opening shows
them (`DynamicBlock::TagContext`; the gap-belongs-on-the-tag rule is there).
Changes reach the nodes carrying the tag: `tod_core::impact` (cloud nodes),
`tod_store::incoming` (`via = tag`) and the lifecycle baseline's `tags`
(`tod_core::lifecycle_validity`). Gates count only own obligations. Every
reader takes a tag by reference, live: no place (this machine, a dev container,
a cloud sandbox) keeps a copy, and nothing reaches a node by sitting "under"
another. A tag change is checked once per tagged task past `planning` and not
`done` (`tod_store::tag_checks`, `tod_core::tag_change`, schema-free: the
baseline's `tags` are what the task last checked, and the difference is the
change). The daemon's tick (`tag_change_pass`, never the UI thread) skips a
node a run is working on and runs ONE small session per node
(`ProtocolKind::TagChange`, lifecycle config key `tag_change`, Haiku at low
effort; `conversation::tag_change`, recipe `TAG_CHANGE`) that sees only the
tag's difference and the task's state and ends with one `tod-cli tagcheck
answer`: `no-action`, `reverify` (a send-back to `verifying` naming the
obligations whose verdicts reopen) or `send-back --to <phase>`, both through
`tod_store::send_back` with its loop guard. The answer is a `tag_check`
Activity entry (`node_timeline::KIND_TAG_CHECK`) and brings the baseline's tags
up to date; a failed check is recorded as failed and tried again after 30
minutes, never dropped. The ZGX inspector shows the pending change and the last
answer (`collection::detail::TagCheck`). The old
ancestor inheritance is converted only by `tod-cli tags from-ancestors
--apply` (`tod_store::tag_migration`; preview without `--apply`), never on
upgrade.

**Implements** (`tod_store::implements`, schema v165; `doc/redesign/product-definitions.md`,
REQ-PRODUCT-02): a task gets no obligation of a product definition; it chooses
them (`node_chosen_obligations`, by id, with the revision chosen). Obligations
keep revisions (`obligation_revisions`, written by trigger on every body
change), a verdict records the revision it checked, and a product obligation is
not implemented, changed or current from that. `VerdictRepo::standings` and the
`proposed`/`planning` gates count chosen obligations. `tod-cli obligations
scope|choose|unchoose|take-change-set|unclaimed|revisions`.

**Groups** (`Capability::Groups`, `tod_store::groups`, table `node_groups`)
has one setting, `by_lifecycle`. The node tree then shows the node's children
under a header per lifecycle state, in lifecycle order, made only while a child
is in that state (`tod_core::task::model::group_children_by_lifecycle`, applied
by `filter_and_sort_tasks`; a header is a `TaskItem` with `group_header` set,
never a node, selectable only so Left/Right can fold it (nothing else treats it as selected), folded in `ListWorkingSet::collapsed_groups`).
Children must have Lifecycle: `groups::place_valid` moves one that does not down
to the first place that accepts it (the next sibling of the grouped node, and so
on up), when the setting is turned on, a node is reparented under it, or a child
loses Lifecycle; a node created under it gets Lifecycle. These moves are silent
and not recorded in a conversation's change set.

### `crates/tod-core::interview` — conversational task creation

The interview flow turns a conversation with two agents (question maker, answer processor) into obligations. All interview data — questions (queue and history), agent memory, a trigger-fed change log, and agent sessions — lives in the database (`tod_store::interview`, schema v15); every write is an `InterviewCommand` run on the fleet writer and attributed to an actor (the user, or an agent session via `TOD_INTERVIEW_ACTOR`). `driver.rs` decides when each agent takes a turn and which session it goes to (reuse, resume, or rotate to a fresh snapshot); `context.rs` builds the snapshot a session gets once and the per-turn delta of changes it did not make itself; `client.rs` is how `tod-cli` and the mock agents reach the data (mutation socket when the app is running, direct store otherwise); `mock.rs` plays both agents for `--agent mock`; `routing.rs` decides completion (`interview_work_remains` gates whether the task list can proceed). `db.rs` is the interview-session store. Spec: `doc/new-reqs/interview-protocol.md`.

### `crates/deprecated/tod-ui::views` and `ui`

GPUI views live under `views/` (task list, obligations, agent panels, transcripts, command history) and share input/focus primitives from `ui/`. See the keyboard-focus convention below — it applies to any new editable view.

### UI styling

[doc/ui-style-guide.yaml](doc/ui-style-guide.yaml) is the source of truth for how the UI looks. Implement each style once, named after its guide entry; views use those implementations, never raw colors, sizes, or spacing.

**Never hide a scrollbar.** Any view that holds more than it shows has its scrollbar on screen all the time, never only while scrolling or hovered, whatever the system setting, in the app's one style ([visual language](doc/redesign/visual-language.md), "Scrollbars never hide").

### Redesign mockup

The interactive mockup of the new ZGX app (`frontends/tod-zgx`) is checked in at [doc/redesign/mockup/](doc/redesign/mockup/README.md): open `index.html` in a browser (self-contained, no server). Edit its sources under `design-system/` (`components/bundle.js`, `bundle.css`, `tokens.json`), then run `python3 doc/redesign/mockup/build.py` and commit both; never edit `index.html` by hand. A design change updates the mockup, the owning `doc/redesign/` document, and the app together ([doc/redesign/README.md](doc/redesign/README.md#keep-the-mockup-and-the-app-in-step)).

### Lists

Every list-shaped view (obligations, plan steps, findings, the change set, command history) is converging on one item-list component, which owns the cursor, selection, navigation keys, the row menu, drag reordering, and edit mode. It groups to any depth but its *content rows never nest* — that, not grouping depth, is what separates it from the node tree, where nodes own nodes. The node tree and the transcript are out of scope. The same item affords the same actions wherever it is shown. Spec, including the keyboard-focus rules and the migration order: [doc/ui/item-list.md](doc/ui/item-list.md).

### GPUI keyboard focus: navigation mode vs. edit mode

Multi-line and single-line text fields must not trap keyboard navigation. The established pattern (see `crates/deprecated/tod-ui/src/interview/views/workspace.rs` for the reference implementation):

- **Navigation mode (default)**: parent view owns focus; arrow keys move a highlight among stops (buttons, fields, rows); text inputs are stops but stay **disabled** until edit mode; Enter or a click enters edit mode; Tab does *not* move between stops.
- **Edit mode**: a `*_editing` flag re-enables the `Input` and focuses it next frame; Escape exits edit mode and restores the nav highlight; for single-line fields Enter also exits/commits (bind via `key_context::including_input`); multi-line fields keep Enter for newlines and use Ctrl+Enter to submit.
- Disabled inputs must be removed from the GPUI tab order via `set_input_tab_stop` (see `crates/deprecated/tod-ui/src/ui/key_context.rs`), or Tab will focus them with a cursor while typing is silently blocked.
- Use `key_context::excluding_input` / `NOT_INPUT` for surface-level shortcuts and `key_context::including_input` for handlers (Escape, Enter-to-commit) that must still fire while an `Input` has focus.

### Showing an item's title

Show a node, list or task by `tod_store::outline::DisplayTitle` (`x.display_title()`): with a ticket it is `TICKET: title`, else the title. A new type that has a title implements `title_parts`; a view that draws the ticket as its own link uses `TitleParts::ticket_prefix`. Never format the ticket into a title by hand, and never store it there. The raw `title` field is only for edit inputs, comparisons, and agent or CLI data, where the ticket is a field of its own.

### Dynamic text must be selectable

Any text whose content is data rather than fixed UI chrome (error messages, status strings, agent replies, transcripts, query results, criteria/detail rows, etc.) must be rendered with `crate::ui::selectable_text::selectable_text` (or `selectable_markdown` for markdown) instead of a plain `div().child(string)`, so the user can drag-select and copy it everywhere in the app. Static chrome — button labels, section headings, fixed captions — may stay plain `div` text. See `crates/deprecated/tod-ui/src/ui/selectable_text.rs` and its existing call sites (e.g. `agent_transcripts.rs`, `lifecycle_panel.rs`) for the pattern.

### Cross-panel keyboard navigation

Any multi-column view moves the focused panel with Left/Right. Where those keys already act on a panel's own content (the task tree collapses/expands and selects the parent with them), the panel binds **Ctrl+Left / Ctrl+Right** instead. `crates/deprecated/tod-ui/src/ui/pane_nav.rs` owns the shared `PaneFocusLeft` / `PaneFocusRight` actions: `bind_pane_nav(cx, surface)` registers plain *and* Ctrl arrows, `bind_modified_pane_nav(cx, surface)` registers Ctrl only. Ctrl+arrows are registered on every multi-column surface, so the same chord crosses panels everywhere.

Drawer panels in the Tasks view do not move focus themselves — they emit a `FocusTaskList` event and the shell (`crates/deprecated/tod-ui/src/app/window.rs`) routes it, mirroring how `Close` is handled.

### Stopping a `tod` you launched

Stop an instance you started yourself when you are done with it, and only that
one: other `tod` processes are the user's or another session's. Ask it to quit
through its control socket, which closes its windows the way the user would
(so it shuts down cleanly):

```bash
python -c "import socket;s=socket.create_connection(('127.0.0.1',PORT));s.sendall(b'quit
')"
```

Only if it does not exit, kill it, and find it by what is unique to your
launch — its `--data-root` or `--agent-socket-port` on the command line — never
by name (`taskkill /IM tod.exe` and `pkill tod` hit every instance):

```powershell
Get-CimInstance Win32_Process -Filter "Name='tod.exe'" | Where-Object { $_.CommandLine -like '*<your data root>*' } | Stop-Process
```

(`pkill -f -- '--data-root <your data root>'` on Linux and macOS.) Give every
launch its own data root and port so this is unambiguous.

### Feature flags

`agent-socket` (default-on) compiles the TCP UI-automation control socket into dev/CI builds; release builds should use `--no-default-features` so that code isn't present in the shipped binary at all (not just disabled at runtime).

### Journeys

`crates/tod-journey` defines the append-only record format (`Record`/`Actor`/`Event`) that captures what a user, the app, and agents did, for later analysis and for filing problem reports. Recording happens through `tod_core::journey::record`, which is a no-op when the app is not installed with a journey sink configured — call sites never need to branch on whether journeys are on. Every new user-facing lifecycle action (a button or menu entry in the task panel, such as the runner menu) must record a `UserAction` with a `Presented` snapshot of the buttons that were on screen and which was primary, following the pattern in `crates/deprecated/tod-ui/src/unified/panels/task.rs` (`record_action`, `presented`) — this is what lets later analysis tell whether the highlighted action was the one actually clicked. Any new node-scoped table needs a `journey_changes` trigger (`crates/tod-store/src/journey_changes.rs`'s pattern) so its writes surface as `DataChanged` rows in the journey; a table intentionally left out needs a documented reason at its definition site. `crates/tod-journeys` is the standalone receiver binary (`init`/`pull`/`show`/`stats`) that decrypts and analyzes bundles sent from `tod`; see `doc/journeys/spec.md` for the full format and protocol.

### Unified view

`crates/deprecated/tod-ui/src/unified/` is the multi-column workbench for supervising
many nodes at once: `mod.rs` (`UnifiedView`, `ColumnModel`, column
placement), `panels/` (`DetailsPanel`, `TaskPanel`, `ObligationsPanel`,
`PlanPanel`, `FindingsPanel`, `SettingsPanel`, `TranscriptPanel`, which the
task panel's **Watch** opens as the node's **Activity**: its agent sessions,
gate checks and rounds of the phase's commands, grouped by stay in a phase
and collapsed until opened, a phase the user chose marked "(user)"; the gate
checks and command rounds are `tod_store::node_timeline`, synced), and
`chat_drawer.rs`. Column 1 is always the node tree; a panel opens in the
first unpinned column from the one it was opened from, or a new column is
appended, and the same panel already shown is focused instead —
`ColumnModel::open` is the one place that rule lives; a column the user
pinned is never unpinned or replaced by it. A task node's default panel is
the task panel (`doc/ui/task-panel.md`), where its requests are answered.
**Alt+Q** / **Alt+Shift+Q** jump the tree selection to the next/previous
node on the user's list (`NodeStanding::on_you()`: waiting on a request, failed,
stopped, paused or not started, and not deferred), longest-waiting first
(wrapping), and show it in its task panel by that rule, with keyboard focus
there so the number keys answer its top request
(`UnifiedView::advance_waiting`).

**Who is next** is one derived answer per Lifecycle node
(`tod_core::next_actor`, `doc/lifecycle/next-actor.md`): `Working` (proved by
a fresh activity lease, `tod_store::activity`; never claimed), `You` (a
request, a failure, a stop, a pause, not started; a deferral,
`tod_core::defer`, only hides it for a while and any new item wakes it),
`Others` (a review, checks, a merge, a release; with `who`, a retry count and
an error while a look at GitHub is failing), or `Done`. Every view reads it
from `next_actor::compute` (the app's `unified/attention_feed.rs` off the UI
thread on every store change, the daemon's tick); none derives its own "who".
Every failure of what a node waits on ends as `Others` with its error and
retries or as `You` failed with the error: nothing is logged and dropped
(`autopilot::github_look_failed`). The tree's status cell is one glyph per
actor, the strip above it filters by actor, and `tod_core::attention` stays as
the list of requests behind `You`. The task panel's runner line is a split
button built by `unified::panels::runner_menu::menu` (Start, Resume, Pause,
Stop now, Check now, Migrate to…, Reset environment, Delete sandbox, and so
on): where the node's Files are decides where its autopilot runs
(`tod_core::runner_place`), on this machine under `tod-agentd` (`unified/runners.rs`:
the runs are the daemon's and go on with the app closed;
`tod_core::autopilot::local`, its conversation shown in `AgentRuns` as hosted
elsewhere) or, for a node whose Files are a cloud sandbox, as a supervisor in
that sandbox (`doc/ui/task-panel.md`, "Runner"; `doc/runner-menu/design.md`).
Migrate to… is the way to move a node between places. See `doc/ui/unified-view.md` for
the full design (layout, pinning, panels, keys) and
`doc/ui/unified-view-plan.md` for the work-item breakdown.
