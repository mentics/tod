# Live lifecycle verification

The procedure an agent follows is the `live-verify` skill
(`.claude/skills/live-verify/SKILL.md`, run it with `/live-verify <the bug>`);
this page is the setup and the facts.
Since the first run: the app reinstalls idle node sandboxes whose install
differs from the build at launch (`cloud_sync::refresh`), and the
orchestrator's gate checks a waiting pull request every 5 minutes and wakes
the node on feedback.

A persistent data root, `~/.local/share/tod-live-verify`, for walking a real
Linear ticket through the whole lifecycle in a Golden Sandbox fork, the way an
engineer on the team would, and fixing what breaks.

## Set up (once)

1. `scripts/seed-live-verify-root.sh` (run by you, not an agent: it copies
   credentials). It copies `tod.yml`, the Linear files and `credentials/`
   from `~/.config/tod`, keeps the Blaxel account and `golden` from
   `sandboxes.toml`, and drops `fleet_storage_root` and the shared worktrees
   root. A `tod.yml` that names the real root's `fleet_storage_root` makes the
   test app open the real database and daemon.
2. `credentials_file_only: true` in `tod.yml` (both roots): never use the OS
   keyring.
   The script also gives the root its own orchestrator user
   (`owner = "<you>-live-verify"` in its `sandboxes.toml`): the orchestrator
   keeps one database per user, and two roots with the same user seed over
   each other. An existing root with the real root's owner must be changed
   by hand the same way (then it seeds a fresh copy on the next launch).
3. `tod-sandbox --data-root <root> golden refresh cofactr/workspace` makes the
   workspace golden (a fork of the account's `wsx-golden-*`, which stays; its
   `/workspace` origin is Cofactr/workspace). Do not make a `cofactr/flagship` one.
4. Copy `target/sandbox/*` (relay, orchestrator, Linux `tod-cli`, ...) from a
   checkout that has built them; `tod-sandbox --data-root <root> doctor` must
   be clean.

## Launch

```sh
cargo build -p tod -p tod-cli -p tod-sandbox-cli
./target/debug/tod --data-root ~/.local/share/tod-live-verify --no-focus \
  --width 1800 --height 1000 --agent-socket-port 47611
```

Drive it over the control socket (README.md). Use `shot2 <png>`, not `shot`:
`shot` can be stale while the window is covered; `shot2` forces a draw.
`scroll <x> <y> <dx> <dy>` scrolls (positive dy = down). Wait ~1 s after a
click before the next one (dialogs animate).

## The tree

- `Linear tickets`: a generator node (source Linear, query
  `team IS ANY OF (ENG) AND stateType IS ANY OF (unstarted, backlog)`, cap
  250). Settings: `filter_query` and `result_cap` (`tod-cli` accepts any key,
  so use these exactly).
- `ENG work`: the destination. Files capability picks the location
  `Golden workspace` (a cloud sandbox, fork of `golden`, directory
  `/workspace`).
- The generator's Quick accept: destination slug `eng-work`, accept
  capabilities Spec, Lifecycle, Agent, Files, Ticket.
- Accept a ticket (search it, click Accept): it is copied under `ENG work`
  and inherits the location.

## Two locations, two repositories

The root has two Files locations (Locations dialog; the seed script adds them):

| Location | Repository | Use it for |
|---|---|---|
| `Golden workspace` | `Cofactr/workspace` (flagship, kb, ... are submodules inside it); a fork of `golden`, directory `/workspace`; its golden is `cofactr/workspace` (`tod-sandbox golden refresh cofactr/workspace`) | Checks on real data and the real golden flow: Linear tickets, `ENG work`, Start/Migrate/Reset environment on what the real roots do. **Nothing may be pushed from it** (see below). |
| `Build test` | private `joel-cofactr/build-test`; cloud sandbox, "From a sandbox" `golden`, directory `/workspace/repo`; its golden is `joel-cofactr/build-test` (`tod-sandbox golden refresh joel-cofactr/build-test`) | Anything that pushes a branch or opens a PR, and anything that needs flexibility (any repository content). |

Never use `/workspace/flagship` as a location directory: its origin is
`Cofactr/flagship`, so the golden is keyed `cofactr/flagship` and Migrate would
push branches there. The old `Golden flagship` location and the
`cofactr/flagship` golden were retired for that reason (the location kept its id
and became `Golden workspace`, so nodes that used it follow).

**One-time golden for `Build test`.** A repository with no golden is built, not
forked: `tod-sandbox --data-root ~/.local/share/tod-live-verify golden refresh
joel-cofactr/build-test` makes a fresh sandbox from the default image, installs
tod's files, clones the private repository into `/workspace/repo` through the
proxy with your stored GitHub token (submodules too), labels it `ready`, and
maps `[blaxel.goldens]` to it (the account-wide `wsx-golden-*` holds
`cofactr/workspace`, so it is never forked for this repository). Run it again
after a tod update (or let the app do it when it starts a node); with the golden
in place it refreshes in place. Do the same for any new repository. The
location is set in the Locations dialog or by the seed script (it also turns an
old image-based `Build test` into this). The golden made on 2026-11-04 is
`tod-golden-joel-cofactr-build-test-6aeb65d8`; a node on it has
`/workspace/repo` on its own `task/<slug>` branch with origin
`https://github.com/joel-cofactr/build-test.git`. A node's first fork can hit
Blaxel's slow wake (`WORKLOAD_UNAVAILABLE` for minutes; the app deletes that
sandbox and a second Open shell/Start worked). Starting a node asks every
golden at the Files directory which repository it holds (`origin_url_of`), which
also wakes the `wsx-golden-*`.

## Loop

Walk the accepted node one lifecycle step at a time. On any failure: write a
short repro, hand it to a sub-agent in its own worktree to fix with a
regression test, merge, rebuild, relaunch, and rerun from the failing step.

## Gotchas found on the first run

- **Stale daemons answer for you.** `tod-agentd` hosts the database broker and
  outlives its app. Every data root whose `sandboxes.toml` declares a
  `[[database]]` runs one, and the orchestrator offers a request to each. A
  daemon from an older build (your real root's, another worktree's) answers a
  node it does not own with a final error. Before testing `tod-cli db`, list
  them (`ps aux | grep tod-agentd`) and stop the old ones.
- **Sandbox binaries.** `tod-sandbox orchestrator` takes the newest
  `sandbox/<name>` above the executable; never leave a copy in
  `target/debug/sandbox`. Pass `--bin target/sandbox/tod-orchestrator` to be sure.
- **Testing `tod-cli db` by hand.** A plain shell lacks `TOD_ORCHESTRATOR_CLI_URL`
  (`<orchestrator>/port/8090/cli`), `TOD_USER` and `TOD_NODE`; set all three.
- The node's `Needs access` plan step needs **Retry** once access works.
- **A fresh worktree has no `target/sandbox`.** The first "Run with a new session"
  then fails naming `target/debug/sandbox/tod-relay`; build the binaries
  (`scripts/build-sandbox-binaries.sh`) or copy `target/sandbox/*` from a checkout
  built from the same commit (never into `target/debug/sandbox`).
- **A node sandbox made for another orchestrator user** (the root's `owner`
  changed after its `cloud_nodes` row was written) gets `TOD_USER` of the old
  user: its supervisor seeds from that user's database, does not find the node
  and exits 1, and the app waits 150 s. The app now refuses it, naming Delete
  Sandbox. A shared orchestrator can also answer a poke with Blaxel 502s for
  many minutes (egress proxy); redeploying the orchestrator cleared it.
- **The orchestrator sits behind Blaxel's edge.** Every request to its URL
  needs `Authorization: Bearer <Blaxel key>`, `/health` included (a bare
  `curl` gets 401). The app's version-contract probe forgot it once and every
  sync failed with "orchestrator health: 401"; `tod-sandbox exec
  tod-orchestrator` is the way to look inside.
- **Blaxel masks env values** in its listing (`TOD_USER` reads `****`). That
  is not a user: `SandboxInfo::env` treats it as absent.
- **The orchestrator's log** is in the sandbox, `/var/log/sandbox-api/tod-orchestrator-<id>.stderr.log`
  (newest by `ls -t`, or `grep -l trusting`). It says how many CA certificates
  it trusts at its first HTTPS call. `UnknownIssuer` on every poke was seen
  once on a fresh deploy and not again after a second one; the cause is not
  known (Python in the sandbox verified the proxy chain with the same bundle).
- **A node with a live heartbeat is not reinstalled at app launch.** After a
  deploy use the task panel's runner menu, Reset environment, to
  put the new supervisor on it; check with `tod-sandbox exec <sandbox> --
  python3 -c ...` on `/var/lib/tod-supervisor/<node>/tod.db` (`user_version`).
- **The live-verify root's `orchestrator-github.json`** lists the GitHub tokens
  the orchestrator may use for the root's user and which repositories each
  reads. If none covers the node's repository the gate logs "pull request not
  found (GitHub also answers 404 when tod's token cannot see the repository)"
  and wakes the sandbox instead; the supervisor then looks itself.
- **Updating a sandbox's proxy used to wipe it (fixed by Blaxel 2026-11-11).**
  On a fork of an updated fork, the update redeployed it from its image and
  lost everything installed since (tod's relay, manifest, supervisor,
  bundles). Sandboxes made after the fix keep their files (checked live
  2026-12-04 on a fork of the current golden); one made before it, and every
  fork of it, still loses them. If files go missing after a proxy or label
  update, check the sandbox's lineage dates and rerun
  `scripts/repro-blaxel-network-update-wipe.sh`
  ([blaxel-pitfalls.md](cloud-sandboxes/blaxel-pitfalls.md), "Fixed by Blaxel").
- **A second `tod` on the root** (another session's) overwrites
  `sandboxes.toml` with its stale copy and logs "Could not checkpoint" for your
  sandboxes; check `ps aux | grep 'debug/tod '` first, use your own port, and
  re-read `tod-sandbox golden` after anything you did to the golden.
- **The control socket's `shot2` lags one action** after a click that opens a
  menu or dialog: take it twice. A node's turn on a throwaway PR node lasts
  ~20 s; catching "running" menus needs a script that clicks without a tool
  round trip in between.
- **No `timeout` command on macOS**: `timeout 120 cargo ...` fails with
  "command not found", and a pipeline that greps its output hides that. Run
  cargo plainly, or check the exit code. macOS `sed -i` needs `-i ''`.

## Test pull requests and branches: only in `joel-cofactr/build-test`

Any pull request or branch a live check needs (a throwaway draft PR, a
`task/<slug>` branch, a review request) goes **only** in the private repository
`joel-cofactr/build-test`, so a node that will push or open a PR uses the
`Build test` location, never `Golden workspace`. Never create, push, mark ready, comment on, or touch
a PR or branch in any Cofactr organisation repository (`Cofactr/workspace`,
`Cofactr/flagship`, ...): that notifies code owners and is the user's to handle.
Close every PR you open there and delete the branches you make when you are done.

## Testing the webhook wake (`joel-cofactr/build-test`)

A throwaway private repo for GitHub tests; a webhook for the live-verify
orchestrator is registered on it (`gh api repos/joel-cofactr/build-test/hooks`,
events: pull requests, reviews, comments, checks, pushes, releases) and stays.
Its payload URL and where the secret is: `tod-sandbox --data-root <root>
webhooks`. A delivery's result (200, the keys it made, which nodes it routed to)
is in `gh api repos/joel-cofactr/build-test/hooks/<id>/deliveries[/<delivery>]`
(`.response.payload`); a redelivery is `POST .../deliveries/<id>/attempts`.

Recipe, as run 2026-11-03 (a wake 2 s after the merge, the wait's own timer
due 3 minutes later):

1. A branch named like the node's (`task/<slug>`) with one commit, and a PR.
2. `tod-cli node create --parent eng-work`, `capabilities enable <n> spec
   lifecycle agent files ticket`, `pr link joel-cofactr/build-test#<N> --node
   <uuid>` (needs the UUID), and set `node_lifecycle.state = 'pr_review'` in the
   root's `tod.db` (no CLI sets it). The Files location can stay
   `Golden workspace`: only the PR link matters for the wait.
3. Run it in the cloud (task panel). With the PR having failing or stuck checks
   the node ends `pr_stuck`; `gh workflow disable` the repo's two workflows and
   push a commit so the PR has none, then "Run with a new session": the node
   goes to `approved` and waits on `github:pr:<N>:merged`.
4. `gh pr merge <N> --squash`. The orchestrator logs `webhook PR #N merged for
   <user>'s node ...`, the wait becomes `satisfied` and the supervisor starts
   at once. Re-enable the workflows and delete the branch afterwards.

Gotchas from it: a node's recorded repository is its checkout's, not its PR's,
so routing keys on its linked PRs (a flagship node's PR is in kb); the gate
replaces every `github:pr:` wait of a node in review, so add test waits only in
states it does not own; `tod-sandbox fork` makes a sandbox with no proxy rules,
which `fork_golden` refuses, so a repo-specific base must come from a sandbox
the app made; macOS `tar` adds `._` files that break a git checkout (use
`COPYFILE_DISABLE=1`).

## Gotchas from the live-root pr_draft pass (2026-11-11)

- Typing into a request's free-text field: click it, send `key enter` (edit
  mode), then `text ...`, then `key ctrl-enter` to submit. Without the Enter
  the text goes nowhere.
- The task panel's upper part scrolls: with a long failure text the runner
  buttons sit below its fold (`scroll 1400 400 0 300` brings them up).
- Sandboxes left asleep over an hour are deleted by Cofactr's `Blaxel Prune`
  workflow unless labelled `keep-when-idle=true` (goldens and the
  orchestrator are; node sandboxes are not, and are made again on the next start).
- A submodule whose origin fetches only its default branch needs the node's
  branch in its fetch refspec and an upstream in config; `git switch --track`
  refuses it.
- A node sandbox is a fork with its golden's memory (8 GB), its root
  filesystem in RAM, and the workspace's dev servers started at boot (about
  3 GB): memory-hungry checks (basedpyright) can be killed by the kernel.
- `pkill -f <pattern>` inside `tod-sandbox exec ... sh -c` also matches, and
  kills, that `sh`: kill by PID.
- In zsh, `"$B:refs"` is a history modifier; write `"${B}:refs"`.

## Gotchas from the requests pass (2026-11-20)

- A golden for `joel-cofactr/build-test` can no longer be built from the
  default image: the fork-prerequisites check (curl, scp, sftp-server,
  claude-agent-acp, and now jq for the command redirects) refuses it. Bake an
  image first (`tod-sandbox bake ubuntu:24.04 --name tod-lv-base --agents`) and
  point `default_image` at it only while the golden builds; put it back
  afterwards, or the daemon's background golden check builds half-made goldens
  from it for every repository (and the Blaxel spend alert fires).
- In a golden built that way the proxy did not inject the GitHub token (every
  request, `{{SECRET:github}}` included, got 401), so the clone failed. Without a
  Build test golden nothing that needs a real pull request is exercisable: the
  pr_draft push, CI infra reruns and the pre-existing-failure waiver.
- The goldens belong to the Blaxel account, shared by every data root on it. A
  stale pointer in this root's `sandboxes.toml` makes the daemon retry the
  build forever. Never refresh the real root's golden.
- Never point a node at the Golden workspace location: the project's `open-pr`
  skill (eng-work's lifecycle config) opens a draft PR on the Cofactr org
  repository as soon as the node reaches `pr`. Give the node its own
  lifecycle config with empty `pr`, `pr_draft` and `pr_review` skills
  (`tod-cli capabilities set <node> lifecycle-config --phase pr --skills ''`)
  before it can get there.
- **The 401 in a built golden (found 2026-11-21).** Blaxel's `GET` of a sandbox
  never returns a proxy's secret values, and `PUT` replaces the whole spec, so
  `Blaxel::set_labels` (a read-modify-write of the record) blanked the GitHub token
  the golden was made with: the proxy no longer injected it and every request,
  `{{SECRET:github}}` included, got 401. Fixed: a golden built from an image
  labels itself with `update_proxy` (the proxy with its secrets, sent again).
  Any new `set_labels` on a sandbox whose proxy holds secrets has the same
  trap. The baked image `sandbox/tod-lv-base:latest` can disappear from Blaxel
  (`IMAGE_NOT_FOUND`): bake it again (46 s). Build recipe: back up
  `sandboxes.toml`, set `default_image = "sandbox/tod-lv-base:latest"`, run
  `tod-sandbox golden refresh joel-cofactr/build-test`, set `default_image` back.
- **A golden refresh's fork failed "lacks node>=20.10" (found 2026-11-21).** The
  golden built from an image has a proxy; its fork inherits the platform's
  `HTTPS_PROXY` as an unrendered `{{file(...)}}` template once it is labelled, and
  Node 22 then dies with `ERR_PROXY_INVALID_CONFIG` before running anything, so
  the requirements check read the sandbox as lacking Node. The check now starts
  Node without the proxy variables (`provision::NODE_OK_SH`). Starting the app
  refreshes the golden whenever its build is newer than the golden's stamp, so
  after the last commit: build, refresh the golden with the built `tod-sandbox`,
  then launch (a commit after the refresh makes the daemon refresh it again).
- Pre-existing-failure waivers and CI reruns are PR CI features; a failing local
  check goes to the quick fix, never to a waiver.
- The Lessons dialog's `D` acts on the row under the cursor: it starts on the
  section header, where it does nothing. Press Down first.

## Gotchas from the second requests pass (local scratch repo)

- A local Files location without Treehouse needs `worktree_backend: git_only` in the root's `tod.yml` (`treehouse_required` fails the launch).
- Control socket: `tree` lists elements and `act` drives them by selector; drag, press, moveto and release are unsupported on macOS. To get the text-highlight menu, `click` the text, `key cmd-a`, then `rclick`.
- Settings menus: click the menu button, wait, then click the item by coordinates; a click made too soon closes the menu. The triage toggle is Settings, Lifecycle, `#lifecycle-triage-toggle`.
- The autopilot advances a local node to `pr`, and the PR agent tries a GitHub `pr open` against the local owner (a 404 lookup; nothing is created). Check the selected node in a screenshot before clicking Resume, and pause nodes in review.
- The Locations dialog closes by clicking outside it, not Escape or its X.
- `tod-cli obligations add` defaults to agent authority, which the proposed agent may delete. `tod-cli lifecycle set <node> planning` starts a node at planning with contradictory obligations to exercise disputes.
- Checks YAML is imported through the Settings panel.
- `grep -r` over a worktree matches `.pyc` files; exclude them.
- Foreground `sleep` over 90s is backgrounded; poll in loops under about 180s.

## Pull-request half on build-test (third pass)

Verified live on a node under the Build test location (PR against `lv-base`):
the pre-existing failure (`legacy-lint`, same on the base) is waived and filed as
a suggestion; a check the agent can fix (`blank-before-last`) is fixed by the
Haiku quick fix, reviewed by the small review and pushed (`pr_pushes`:
`mechanical`, `small_review`); a failure the obligations forbid fixing escalates
to the user. Not induced then: the infra rerun of a cancelled job. Cause found afterwards: the
node's sandbox was retired while it waited (by design), and the app replaced a lost
sandbox only for a running node, so the webhook's mark did nothing; it now looks at
GitHub and remakes the sandbox when there is work. A cancelled job is also hidden
while another check fails, and `pr_pushes` rows exist only with "Include review
steps" on for `pr_draft`. Both fixes were then confirmed live (build-test, base `lv-base2`: the
sandbox remade ~12 s after a cancel; the job rerun with and without another failing check;
`pr_pushes` rows baseline, unreviewed, pushed_by_tod). See the live-verify skill's gotchas.

## Gotchas from the sandbox-free API work pass (2026-11-22)

- Test a base without the self-hosted-runner workflows (the repo's `main` has
  them and they queue forever, so checks never finish). A base such as
  `lv-base3` with only hosted `LV CI` (fails while a file `lv-fail` exists) and
  `LV Slow` (runs about 5 minutes) gives a real failing check beside a running one.
- A node sandbox is made only for agent work. `tod-sandbox --data-root <root>
  delete <node sandbox>` simulates a retired one; then watch `tod-sandbox list`
  stay at zero node sandboxes while tod reruns a cancelled job (`gh run cancel`;
  the Activity note says `Reran "<job>" ... (cancelled)`; the ledger is
  `<root>/github-api/<node>.json`).
- A clear PR in `pr_review` advances to `approved` with no sandbox, so cancel the
  job before it can; to retest, reset the node's state, but editing the DB with
  sqlite while the app is down leaves the orchestrator's copy stale (the app
  can then replace the sandbox from a stale `working` run row). The log line
  `cloud: node X needs a new sandbox: <why>` in `daemon/agentd.log` names the reason.
- Launching the app refreshes goldens when its build is newer: that is not a node sandbox.
- The orchestrator's context-change pokes mark a node whose sandbox is gone as
  lost; they do not make a sandbox.
- Orchestrator tests: `Wakes::tick` does not fire due wakes; call `fire_due`.
