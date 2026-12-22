# tod

Task and agent management desktop application.

The app is [crates/tod-ui](crates/tod-ui/README.md); its design is in [doc/redesign/](doc/redesign/README.md).

## Prerequisites

- **Rust:** stable toolchain (latest stable at clone time). Edition **2024**.
- **A GPU** for the desktop window. The app is developed and run on macOS; Windows and Linux are targets.

## Agent setup

Coding agents (Claude Code, Codex, Cursor, Antigravity) share one configuration: instructions in `AGENTS.md` (`CLAUDE.md` is a symlink to it), skills in `.agents/skills/` (`.claude/skills` is a symlink to it), and subagents in `.claude/agents/`. The Codex (`.codex/agents/`) and Antigravity (`.agents/agents/`) subagents are generated and gitignored. After cloning, run once:

```bash
python3 scripts/agents/sync
```

It generates them and adds a block to the repository's `post-checkout` and `post-merge` hooks that reruns it on every new worktree, branch switch and pull (git never runs a repository's hooks on clone). Rerun it after editing a subagent; `--check` reports anything stale.

On Windows, the symlinks need Developer Mode and `git config core.symlinks true` before checkout.

## Build and run

From the repository root:

```bash
scripts/run.sh
```

This brings `tod`, its daemon `tod-agentd`, and `tod-cli` up to date and opens the app. Plain `cargo run -p tod` builds only `tod`; the app refuses a daemon that is missing or from other source, and says to run `cargo build -p tod`.

### Dev loop

Use `scripts/run.sh` (or `scripts/dev.ps1` on Windows), with a data root of its own for trying things out:

```bash
scripts/run.sh --data-root .local/test/my-sandbox
```

Any arguments are passed straight through to `tod`. Both binaries land in the same `target/{debug,release}/` directory, so `tod-cli` is already a sibling of `tod` once built — no copy step is needed in dev.

### Cross-platform compilation

CI runs `cargo check --workspace --all-targets` on **Ubuntu, Windows, and macOS** for every push and pull request (see `.github/workflows/ci.yml`). Platform-specific code behind `#[cfg(target_os = "...")]` is only type-checked on the matching OS, so a change that compiles on one machine can still fail on another until CI (or a local build on that OS) runs.

When editing `cfg`-gated paths, prefer borrowing shared values (e.g. `PathBuf::from(&home)`) instead of moving them into the first use if a later branch may need the same value.

### Release build (no inspection socket)

Release binaries exclude the inspection socket used for UI automation — that code is not compiled in at all:

```bash
cargo build --release -p tod --no-default-features
```

Use this for distributable installs. Dev builds keep `agent-socket` on by default.

## Installation and distribution

### What gets installed

| Component | Repo source | Installed layout |
|-----------|-------------|------------------|
| Application binary | `target/release/tod.exe` (or `tod`) | `{install_dir}/tod.exe` |
| CLI binary | `target/release/tod-cli.exe` (or `tod-cli`) | `{install_dir}/tod-cli.exe` |
| Process agent bundle | `assets/process/` | `{install_dir}/process/` |

**`tod-cli`** must be built and staged as a sibling of `tod` — agents shell out to it by that convention (see `crates/tod/media/context/app.md`). In a dev checkout the two binaries already land in the same `target/{debug,release}/` directory as a side effect of Cargo's shared workspace target dir, so no copy step is needed there; only a packaged install needs `tod-cli` copied in explicitly. Use `scripts/release.sh` / `scripts/release.ps1` to build both release binaries together.

**`assets/process/`** is the version-controlled source for agent behavior docs (SKILL, agents, manifest). At build time, `build.rs` copies it to `target/{debug,release}/process/` next to the binary so local runs match an install.

**At runtime**, the app resolves bundled docs via `TodInstallPaths`:

1. `TOD_PROCESS_ROOT` environment variable (override for testing)
2. `assets/process/` of the checkout the build came from, when the binary is in that checkout's `target/` — **dev build** (the copy in `target/<profile>/` is only refreshed when `tod` itself is built in that profile, so it can be stale; `tod_core::bundle_source`)
3. `{executable_dir}/process/` — **installed layout** (binary and `process/` side by side)
4. Walk up from cwd for `assets/process/README.md` — **dev checkout fallback**

`media/` and `skills/` resolve the same way.

User data (obligations, interviews, scratchpads) lives under a **data root** — not in `assets/process/`.

### On macOS

```bash
scripts/install.sh ~/.local/bin
```

This builds tod and installs it as an app, with everything above inside it:

| Where | What |
|---|---|
| `/Applications/tod.app` (`--app-dir DIR` for another folder) | The programs in `Contents/MacOS`, their documents in `Contents/Resources`, linked beside the programs, where tod looks for them. |
| The folder you name | `tod`, `tod-cli` and `tod-sandbox`: small scripts that run the app's programs, so they work from a shell. |

- **Links.** The installed app opens `tod://` links, and clicked notifications when no window is open. `--no-register` leaves that as it is. If another copy of the app holds the links, the install says which and how to remove it.
- **Upgrades.** Run it again. It replaces an older app, or an older bare install in the folder you name, and says what it replaced. The new app is built and checked before the old one is moved. Something there that tod did not install stops it. Quit tod and open it again to run the new build.
- **Data.** Your data root and `install.toml` are not touched.
- **Signing.** The app is signed ad hoc, for the machine it was built on. It is not notarized, so it is not for handing to others.
- **`PATH`.** An app opened from the Finder or a link gets the system's short `PATH`, so tod takes the one your shell sets.

To remove it, delete the app and the commands.

### Data locations

The **data root** holds everything tod stores. Its default is the `data_root` line of `install.toml` in the platform config dir (written when you choose a folder on the first run):

| OS | Bootstrap file |
|----|----------------|
| **macOS** | `~/Library/Application Support/tod/install.toml` |
| **Windows** | `%APPDATA%\tod\install.toml` |
| **Linux** | `~/.config/tod/install.toml` |

Resolution order: `--data-root` → `TOD_DATA_ROOT` → `install.toml`. If none are set, the app asks for a folder ([First run](doc/redesign/first-run.md)); a broken `install.toml` stops it with the reason. A data root that does not exist is created.

Set `TOD_CONFIG_DIR` to relocate the directory holding `install.toml` (tests use this to avoid touching the real file).

Everything lives flat under the chosen data root: `tod.db`, `tod.yml`, `task-list-working-set.json`, logs in `log/`.

**Dogfooding (daily use in this repo):**

```bash
export TOD_DATA_ROOT=.local/data   # add to shell profile for persistence
cargo run -p tod
```

**Fresh test sandbox:**

```bash
rm -rf .local/test/my-sandbox
cargo run -p tod -- --data-root .local/test/my-sandbox
```

`--data-root` overrides `TOD_DATA_ROOT` and `install.toml`, so tests stay isolated even when dogfooding env is set.

### Manual install (test or production)

```bash
# Release binaries without the inspection socket (scripts/install.sh does all of this)
scripts/release.sh

# Stage an install directory (example)
INSTALL=/tmp/tod-install
mkdir -p "$INSTALL"
cp target/release/{tod,tod-agentd,tod-cli} "$INSTALL/"        # .exe on Windows
cp -r target/release/{process,media,skills} "$INSTALL/"      # copied from the checkout at build time
```

Run from anywhere:

```bash
"$INSTALL/tod.exe" --verify-process-bundle
"$INSTALL/tod.exe" --data-root /path/to/your/data
```

`--verify-process-bundle` discovers bundled docs and validates agent paths without opening the UI — useful after a clean install.

### Optional: Cursor / Claude skill symlink

Bundled docs are **not** required in `~/.cursor/skills` or `~/.claude/skills` for tod agents. If you want the same process docs available when editing in Cursor manually:

```bash
# Windows (PowerShell, run as appropriate for your shell)
New-Item -ItemType SymbolicLink -Path "$env:USERPROFILE\.cursor\skills\process" -Target "C:\path\to\install\process"

# Unix
ln -s /path/to/install/process ~/.cursor/skills/process
```

Point the target at your **install** `process/` directory (or repo `assets/process/` during development).

## Navigation and shortcuts

- **Cmd+K** (Ctrl+K) opens the command palette, which finds every command, item and view and shows each one's keys.
- Panels, slots and their keys: [crates/tod-ui](crates/tod-ui/README.md).

### Run TOD with Codex

Open **Settings → Agents → Provider order**. Move **Codex** above **Claude**
to use Codex first and keep Claude available as a fallback. Remove Claude
to use Codex exclusively. An empty list disables agent turns.

TOD installs Codex ACP and the Codex CLI on demand on the desktop, in dev
containers, and in cloud sandboxes. It checks the managed install for updates
when opening a new session, at most once a day after a successful check.
The environment needs Node.js and npm. `TOD_CODEX_ACP_BIN` selects a custom
adapter executable for host runs.

The provider order applies to chats and lifecycle work. The agent role, the
task's **Agent** capability, and **Lifecycle Config** supply model and effort
preferences. TOD maps model families across providers by tier, from Haiku
and Luna through Sonnet and Terra, Opus and Sol, and Fable and Astra. The
destination uses the matching effort when available.

When a provider reaches its usage limit, TOD tries the next available
provider in the order. The conversation and working files carry over.
TOD stores quota reset times in `provider-quota.json` under its data root and
skips an exhausted provider until its reset. Without an exact reset, TOD
checks hourly, or daily for Claude's weekly ACP usage window. When all
enabled providers are exhausted, the runner waits for the earliest retry.

Until you apply the list, existing provider settings in **Default agent**,
**Chat with agent**, and individual tasks and phases continue to decide
which provider runs.

A node already parked on a quota wait from an older build can be resumed by
finding the wait with `tod-cli wait list --node <NODE>` and cancelling it with
`tod-cli wait cancel <WAIT_ID>` on the same data root.

Sign in to Codex as the user running the agent in each environment. In a dev
container or cloud sandbox, open its shell and run `codex login --device-auth`.
Use TOD's managed CLI if `codex` is absent from PATH:

```sh
"${XDG_DATA_HOME:-$HOME/.local/share}/tod/adapters/codex-acp/node_modules/.bin/codex" login --device-auth
```

Each sandbox has its own login and quota file. Build the Linux supervisor with
`scripts/build-sandbox-binaries.sh` for cloud use.

Gemini remains available for local chat through Gemini CLI.

## Inspection socket (dev / CI only)

`ZGX_INSPECT_SOCKET=1` makes a dev build serve a user-local socket (one JSON request per line, `{"cmd":"help"}` for the protocol) that reads the window's element tree and drives it; add `ZGX_OFFSCREEN=1` on macOS to keep the window from ever showing. The app prints the socket's path. Sharing the window with the user, and the smoke test, are in [crates/tod-ui](crates/tod-ui/README.md#zgx-inspection-socket).

```bash
cargo build -p tod -p tod-cli
ZGX_INSPECT_SOCKET=1 ZGX_OFFSCREEN=1 cargo run -p tod -- --data-root .local/test/e2e-sandbox
```

## Downloading problem journeys

When a user submits a problem journey, it arrives as an encrypted bundle on the
relay inbox. `scripts/pull-journeys.sh` (or `scripts\pull-journeys.ps1` on
Windows) runs `tod-journeys pull`, which downloads each bundle, decrypts it, and
saves it as `<bundle-id>.journey` in the `received/` folder of the
`tod-journeys` home (under the OS data dir by default).

```bash
# One-time: create the receiving identity and print the relay code to paste
# into tod's settings
cargo run -p tod-journeys -- init

# Fetch whatever is waiting, then exit
scripts/pull-journeys.sh

# Keep listening for new bundles
scripts/pull-journeys.sh --watch
```

```powershell
scripts\pull-journeys.ps1          # add -Watch to keep listening
```

Read one with `cargo run -p tod-journeys -- show <file>` (add `--full` for
everything), or summarize a folder with `... stats <dir>`. Pass `--home DIR`
(`-JourneysHome DIR` in PowerShell) to use a different home. Format and
protocol: [doc/journeys/spec.md](doc/journeys/spec.md).

## Cloud orchestrator

The cloud orchestrator is a separate sandbox that runs its own copy of
`tod-orchestrator`, `tod-cli`, and `tod-relay`. It does **not** update when
tod does, so after changing any of those crates (or when tod shows "The cloud
orchestrator is out of date", or the log says `orchestrator ...: 404 Not
Found`) redeploy it:

```bash
scripts/deploy.sh   # deploys the orchestrator and the watchdog when they are out of date
```

This builds the Linux binaries (needs Docker running, or zig +
cargo-zigbuild), uploads them, and restarts the server. Its data is kept.
Extra arguments go to `tod-sandbox orchestrator` (e.g. `--move-data`). The
app deploys an orchestrator on its own only when none exists. Details:
[doc/cloud-sandboxes/orchestrator.md](doc/cloud-sandboxes/orchestrator.md).

## Project layout

```text
Cargo.toml              # workspace root
assets/process/         # bundled agent docs (source; copied to target/.../process at build)
crates/tod/             # thin launcher binary
  build.rs              # installs process/, media/ and skills/ next to the executable
  media/context/        # agent context docs (copied to target/.../media at build)
crates/tod-ui/          # the app's window (ZGX)
  src/lib.rs            # launch options, the first window
  src/shell/            # views, slots, status bar
  src/collection/       # collection panels and inspectors
  src/chat/             # the agent chat
  src/live.rs           # the store and daemon behind it
crates/deprecated/      # the old GPUI app: unbuilt, to port from
crates/tod-cli/         # `tod-cli` binary that agents shell out to
crates/tod-core/        # policy + orchestration shared by UI and CLI
  src/conversation/     # conversation driver, agent context, mock agent
  src/interview/        # shared client, paths, and legacy interview data
  src/process_bundle/   # install discovery, manifest, scope export, prompts
  src/media.rs          # agent context doc resolution
  src/agent_context.rs  # assembles an agent chat's first message
crates/tod-agent/       # agent transport (leaf crate; no tod-* deps)
crates/tod-store/       # persistence (SQLite, credentials, settings, paths)
  src/conversation/     # conversation log: turns, recorded actions, flags, reversal
```

Crates are layered so each depends only on the ones below it: `tod` → `tod-ui`
→ `tod-core` → `tod-agent`, with `tod-store` alongside. The full picture, with
every executable and the rules that hold across them, is
[doc/architecture.md](doc/architecture.md); `AGENTS.md` has the
crate-by-crate detail.

## Stack

- [ZGX](https://github.com/zeronsh/zgx) — GPU UI framework, pinned to a git revision
- Everything else is from **crates.io**, locked in `Cargo.lock`.
