//! `tod-sandbox`: cloud sandboxes for tod, from the command line.
//!
//! Everything it knows lives in the data root: `sandboxes.toml` (the account
//! and the sandboxes), the credential store (a Blaxel API key, if one is used),
//! and `sandbox-token.json` (a cached `bl login` token). The data root is only
//! ever read from `--data-root`, `TOD_DATA_ROOT`, or install.toml; this tool
//! never writes install.toml.

use anyhow::{Context, Result, anyhow, bail, ensure};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tod_sandbox::blaxel::Blaxel;
use tod_sandbox::config::{self, Account, AuthMode};
use tod_sandbox::provision;
use tod_sandbox::relay::{self, ExecRequest};
use tod_sandbox::terminal::{self, TerminalOptions};
use tod_store::credentials::CredentialKind;
use tod_store::fleet::cli_relay;
use tod_store::fleet::sandbox::{self as sandboxes, NewSandboxSource, Sandboxes};
use tod_store::settings::SandboxIdleSettings;

const USAGE: &str = "\
tod-sandbox: cloud sandboxes for tod (Blaxel)

usage: tod-sandbox [--data-root DIR] <command> [args]

setup [--workspace W] [--auth bl|api-key] [--api-key-stdin] [--region R]
      [--image IMAGE] [--memory MB] [--owner NAME]
                         Choose the Blaxel workspace and how to sign in to it:
                         an API key (the default; prompted for, or on stdin) or
                         your own `bl login`.
create <name> [--image IMAGE] [--agents]
                         Create a sandbox and install what tod needs in it. Any
                         image works: one not built for Blaxel is wrapped first.
golden [<repo>] [<sandbox>]
                         Show, or set, the sandbox the name `golden` stands for, per
                         repository (owner/name): a node forks `golden` once, and
                         a new golden sandbox is set here. A `golden` of an older
                         sandboxes.toml is every repository's until it has its own.
golden clear <owner/name>
                         After a golden step failed in a way that may have left a
                         sandbox at Blaxel, tod makes no further golden for the
                         repository until this is run: delete the sandbox it names
                         (`tod-sandbox list`), then clear.
golden refresh <owner/name>
                         Make the repository's golden on this build. With a golden
                         of its own: fork the workspace's own golden it came from
                         (set it with `golden <owner/name> <name or prefix*>`), label
                         the fork with this build's stamp, check what a fork needs,
                         install tod's files (relay, shim, Linux tod-cli, supervisor,
                         bundles, Claude adapter), point the repository at it, and
                         delete the old tod golden. It never updates the fork's
                         network (it needs no proxy of its own). Refuses a
                         golden a newer tod made. With none (or only an account-wide
                         golden holding another repository): build one from a fresh
                         sandbox of the default image, install tod's dependencies and
                         files, and clone the repository into /workspace/repo through
                         the proxy with your stored GitHub token (a private repository
                         works), submodules included. Never forks another repository's
                         golden.
fork <source> <name> [--agents]
                         Create a sandbox as a copy of another one's current
                         state (it may be in standby). Needs a Blaxel workspace
                         with forking.
ensure <name> [--install]
                         Make a sandbox ready for tod (idempotent). A copy of a prepared
                         sandbox gets only tod's relay and tod-cli, and an error naming
                         what it lacks; --install installs the missing packages too.
bake <base-image> [--name IMAGE-NAME] [--agents] [--repo URL[=DIR]]...
                         Build an image with everything preinstalled, and the
                         repositories cloned into it (https, no credentials;
                         DIR defaults to /root/<name>).
list                     Sandboxes in the workspace.
cloudflare login [<app-url>...] | status | logout <host>
                         Sign in (in your browser, with `cloudflared`) to apps behind
                         Cloudflare Access, e.g. https://dagster.cofactr.com, so
                         nodes in the cloud reach them as you: each app's token is
                         kept encrypted here and added by each sandbox's proxy,
                         never given to an agent. Cloudflare issues one token per
                         app, so each is signed in to by name; with no URL, `login`
                         renews every app already signed in to. A token lasts the
                         app's Access session duration; `status` shows when.
database add <name> --host H --user U --dbname D --region R [--profile P]
      [--port 5432] [--sandbox-port 15432] [--check]
database list | remove <name> | test <name>
                         The databases a node running in the cloud may log in to
                         through this machine with `tod-cli db`: the login is
                         signed here with the AWS profile (RDS IAM). --host is the
                         server's own name (for RDS, the instance endpoint). --check
                         tests it first; `test` signs a login and connects to the
                         host from here, and sends nothing to it.
service add <name> --kind hatchet|redis|api --url U [--tenant T] [--username U]
      [--tls-name N] [--db N] [--allow PATH]... [--auth-header H] [--token-command C] [--check]
service set <name> --tls-name N | --clear-tls-name
service list | remove <name> | test <name> | token <name>
                         The read-only services a node running in the cloud may use
                         through this machine with `tod-cli access` (Hatchet runs,
                         Redis keys, a web API's GET paths); the call is made here
                         with the credential kept here. --url is the base URL (redis:
                         redis[s]://host:port); hatchet needs --tenant; api needs
                         --allow (a path, or a prefix ending in *; repeat it).
                         `token` reads the credential from stdin and keeps it
                         encrypted on this machine (or give --token-command, which
                         prints it). `test` makes one harmless read from here.
status <name> [--json]   Whether a sandbox is running or in standby, and its
                         deployment status (does not wake it).
exec <name> [--keep-awake] [--cwd DIR] -- <command...>
                         Run a command in the sandbox.
cp <name>:<path> <local>  Copy a file from the sandbox to this machine, byte for
                         byte. <path> is absolute; <local> may be a directory
                         (the file keeps its name) or - for stdout. Wakes it.
shell <name> [--cwd DIR] [--park SECS] [--run CMD] [--cli-relay]
      [--cli-relay-file FILE] [--forward [PORT=]HOST:PORT]... [--env NAME]...
                         Interactive shell; parks when idle so the sandbox sleeps.
                         --park defaults to Settings, Advanced (0 never parks).
                         --forward: with --cli-relay, also forward PORT in the
                         sandbox to HOST:PORT from here (`forwards` in
                         sandboxes.toml are always carried).
                         --run runs CMD first; the shell stays after it.
agent <name> --name AGENT [--cwd DIR] [--idle SECS] [--cli-relay] [--env NAME]...
      -- <command...>    A line-oriented (ACP) agent in the sandbox over this
                         process's stdio; detaches when idle so the sandbox
                         sleeps. What tod runs its agents in a sandbox with.
                         --idle defaults to Settings, Advanced.
                         --cli-relay: `tod-cli` there reaches the tod that set
                         TOD_CLI_RELAY_PORT and TOD_CLI_RELAY_TOKEN here.
                         --env NAME passes this process's NAME (or NAME=VALUE).
zed <name> [PATH]        Open PATH (default /root) in Zed on the sandbox.
delete <name>            Delete a sandbox.
watchdog run-once [--orchestrator-url URL] [--max-awake-secs N] [--max-lease-secs N]
                         One watchdog pass: release the holds on any node
                         sandbox held past its lease, and flag its node.
watchdog deploy [--image IMAGE] [--orchestrator-url URL] [--max-awake-secs N] [--max-lease-secs N]
                         Create (or update) the hourly Blaxel job that runs
                         tod-watchdog. Without --image, builds job/tod-watchdog
                         from target/sandbox/tod-watchdog with `bl push`.
                         Needs an API-key sign-in.
webhooks             Print the URLs to give GitHub and Linear for webhooks (the orchestrator's
                         public preview) and where the secrets are.
orchestrator [--image IMAGE] [--bin PATH] [--tod-cli PATH] [--move-data]
                         Create (if needed) the team's orchestrator sandbox
                         (sandboxes.toml's `orchestrator`, with its data on the
                         volume `orchestrator_volume` when set), install
                         tod-orchestrator and tod-cli (Linux builds; default
                         target/sandbox/, from
                         scripts/build-sandbox-binaries.sh), and start it.
                         --move-data: the sandbox exists without the volume;
                         copy its /data onto the volume, recreating it.
prune                    Forget sandboxes Blaxel no longer has (they expire).
sweep [--min-age-hours N] [--delete NAME...]
                         List orphan sandboxes: node-* sandboxes at Blaxel that no
                         node or Files location of this data root names, older than
                         N hours (default 6). Deletes nothing unless --delete names
                         them; each is re-checked first and refused if it is no
                         longer an orphan. Another machine's nodes live in its own
                         database, so check the list before deleting.
doctor                   Check the setup.
connect-info <name>      (internal) The relay URL, token, and idle times, as JSON.
";

fn main() {
    tod_build_stamp::install();
    match run() {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("tod-sandbox: {err:#}");
            // The app's log panel and toast get it too, from the data root
            // named by `--data-root`, else `TOD_DATA_ROOT` / install.toml.
            let argv: Vec<String> = std::env::args().collect();
            let flag = argv.iter().position(|a| a == "--data-root").and_then(|i| argv.get(i + 1));
            let root = tod_store::paths::resolve_startup_data_root(flag.map(Path::new)).unwrap_or_else(|error| {
                eprintln!("tod-sandbox: {error:#}");
                None
            });
            tod_problems::report_or_warn(root.as_deref(), "tod-sandbox", tod_problems::Level::Error, &format!("{err:#}"));
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Arguments

struct Args(Vec<String>);

impl Args {
    fn opt(&mut self, name: &str) -> Option<String> {
        let prefix = format!("{name}=");
        let i = self.0.iter().position(|a| a == name || a.starts_with(&prefix))?;
        let a = self.0.remove(i);
        if let Some(v) = a.strip_prefix(&prefix) {
            return Some(v.to_string());
        }
        (i < self.0.len()).then(|| self.0.remove(i))
    }

    fn flag(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                self.0.remove(i);
                true
            }
            None => false,
        }
    }

    fn positional(&mut self, what: &str) -> Result<String> {
        let i = self
            .0
            .iter()
            .position(|a| !a.starts_with("--"))
            .ok_or_else(|| anyhow!("missing {what}\n\n{USAGE}"))?;
        Ok(self.0.remove(i))
    }

    fn done(&self) -> Result<()> {
        if let Some(extra) = self.0.first() {
            bail!("unexpected argument {extra:?}\n\n{USAGE}");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Context

type Ctx = Sandboxes;

fn load(flag: Option<String>) -> Result<Ctx> {
    let root = tod_store::paths::resolve_startup_data_root(flag.as_deref().map(Path::new))?.ok_or_else(|| {
        anyhow!("no data root: pass --data-root DIR or set TOD_DATA_ROOT (or run tod once to choose one)")
    })?;
    std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    Sandboxes::load(&root)
}

fn ensure(ctx: &mut Ctx, bx: &Blaxel, name: &str) -> Result<String> {
    ctx.ensure(bx, name, &mut |m| eprintln!("{m}"))
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(f)
}

fn prompt(question: &str) -> Result<String> {
    eprint!("{question}: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

// ---------------------------------------------------------------------------
// Commands

fn run() -> Result<i32> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // Everything after `--` belongs to the remote command.
    let (raw, remote) = match raw.iter().position(|a| a == "--") {
        Some(i) => (raw[..i].to_vec(), raw[i + 1..].to_vec()),
        None => (raw, Vec::new()),
    };
    let mut args = Args(raw);
    let data_root = args.opt("--data-root");
    if args.0.is_empty() || args.flag("--help") || args.flag("-h") || args.0[0] == "help" {
        print!("{USAGE}");
        return Ok(0);
    }
    let cmd = args.0.remove(0);
    let mut ctx = load(data_root)?;
    match cmd.as_str() {
        "setup" | "login" => setup(&mut ctx, args),
        "create" => create(&mut ctx, args),
        "fork" => fork(&mut ctx, args),
        "golden" => golden(&mut ctx, args),
        "database" => database(&mut ctx, args),
        "service" => service(&mut ctx, args),
        "cloudflare" => cloudflare(&mut ctx, args),
        "ensure" => {
            let install = args.flag("--install");
            let name = args.positional("sandbox name")?;
            args.done()?;
            let bx = ctx.blaxel()?;
            if install {
                ctx.ensure_as(&bx, &name, tod_sandbox::provision::Mode::ForceInstall, &mut |m| eprintln!("{m}"))?;
            } else {
                ensure(&mut ctx, &bx, &name)?;
            }
            println!("{name}: ready");
            Ok(0)
        }
        "bake" => bake(&mut ctx, args),
        "list" => list(&ctx),
        "status" => {
            let name = args.positional("sandbox name")?;
            let json = args.flag("--json");
            args.done()?;
            if json {
                // The raw record, for what `status` does not show (its lifetime
                // fields, its network and volumes): values of environment
                // variables and proxy secrets are never printed.
                let mut raw = ctx.blaxel()?.get_json(&name)?.ok_or_else(|| anyhow!("{name}: does not exist"))?;
                redact_sandbox_json(&mut raw);
                println!("{}", serde_json::to_string_pretty(&raw)?);
                return Ok(0);
            }
            match ctx.blaxel()?.get(&name)? {
                Some(info) => println!(
                    "{name}: {} ({}, {})",
                    info.state.as_deref().unwrap_or("state unknown"),
                    info.status,
                    info.image
                ),
                None => println!("{name}: does not exist"),
            }
            Ok(0)
        }
        "exec" => exec(&mut ctx, args, remote),
        "cp" => copy_from(&mut ctx, args),
        "shell" => shell(&mut ctx, args),
        "agent" => agent(&mut ctx, args, remote),
        "zed" => zed(&mut ctx, args),
        "delete" => {
            let name = args.positional("sandbox name")?;
            args.done()?;
            ctx.blaxel()?.delete(&name)?;
            ctx.config.sandboxes.retain(|s| s.name != name);
            ctx.save()?;
            println!("{name}: deleted");
            Ok(0)
        }
        "orchestrator" => orchestrator(&ctx, args),
        "webhooks" => webhooks(&ctx, args),
        "watchdog" => watchdog(&ctx, args),
        "prune" => prune(&mut ctx, args),
        "sweep" => sweep(&ctx, args),
        "doctor" => doctor(&mut ctx),
        "connect-info" => {
            let target = args.positional("sandbox name")?;
            args.done()?;
            let name = config::name_for_host(&target).unwrap_or(&target).to_string();
            let bx = ctx.blaxel()?;
            let url = ctx.url(&bx, &name)?;
            // The shim has no tod-store, so its idle times come from here.
            let idle = SandboxIdleSettings::load(&ctx.root);
            println!(
                "{}",
                serde_json::json!({
                    "url": url,
                    "token": bx.token(),
                    "terminal_park_secs": idle.terminal_park_secs,
                    "zed_park_secs": idle.zed_park_secs,
                })
            );
            Ok(0)
        }
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn setup(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let interactive = std::io::stdin().is_terminal();
    let existing = ctx.config.blaxel.clone();
    let workspace = match args.opt("--workspace").or_else(|| existing.as_ref().map(|a| a.workspace.clone())) {
        Some(w) => w,
        None if interactive => prompt("Blaxel workspace")?,
        None => bail!("--workspace is required"),
    };
    if workspace.is_empty() {
        bail!("a workspace is required");
    }
    let bl_installed = Command::new("bl").arg("version").output().is_ok();
    let auth = match args.opt("--auth").as_deref() {
        Some("bl") => AuthMode::Bl,
        Some("api-key") => AuthMode::ApiKey,
        Some(other) => bail!("--auth is bl or api-key, not {other:?}"),
        None => existing.as_ref().map_or(AuthMode::ApiKey, |a| a.auth),
    };
    let key_from_stdin = args.flag("--api-key-stdin");
    let defaults = Account {
        default_image: "blaxel/base-image:latest".into(),
        ..Account::new(workspace.clone())
    };
    let base = existing.filter(|a| a.workspace == workspace).unwrap_or(defaults);
    let acct = Account {
        workspace,
        auth,
        region: args.opt("--region").unwrap_or(base.region),
        default_image: args.opt("--image").unwrap_or(base.default_image),
        memory_mb: match args.opt("--memory") {
            Some(m) => m.parse().context("--memory is in MB")?,
            None => base.memory_mb,
        },
        owner: args.opt("--owner").or(base.owner),
        ..base
    };
    args.done()?;

    if auth == AuthMode::ApiKey {
        let store = ctx.credentials();
        let key = if key_from_stdin {
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line)?;
            Some(line.trim().to_string())
        } else if store.get(CredentialKind::BlaxelApiKey).is_some() && !interactive {
            None
        } else if interactive {
            let hint = if store.get(CredentialKind::BlaxelApiKey).is_some() { " (Enter keeps the stored one)" } else { "" };
            let k = rpassword::prompt_password(format!("Blaxel API key{hint}: "))?;
            (!k.trim().is_empty()).then(|| k.trim().to_string())
        } else {
            bail!("no API key: pass it on stdin with --api-key-stdin");
        };
        if let Some(key) = key {
            let backend = store.set(CredentialKind::BlaxelApiKey, &key).map_err(|e| anyhow!("{e}"))?;
            eprintln!("stored the API key ({backend:?})");
        }
    } else if !bl_installed {
        bail!("the Blaxel CLI (`bl`) is not installed; install it, or use --auth api-key");
    }

    ctx.config.blaxel = Some(acct.clone());
    ctx.save()?;
    ctx.forget_token();
    let token = match ctx.token() {
        Ok(t) => t,
        Err(e) if auth == AuthMode::Bl && interactive => {
            eprintln!("{e:#}\nsigning in with `bl login {}`…", acct.workspace);
            let ok = Command::new("bl").args(["login", &acct.workspace]).status()?.success();
            if !ok {
                bail!("`bl login` failed");
            }
            ctx.token()?
        }
        Err(e) => return Err(e),
    };
    let count = Blaxel::new(acct.workspace.clone(), token).list()?.len();
    println!(
        "set up: workspace {} ({:?} sign-in), region {}, {count} sandbox(es) there; settings in {}",
        acct.workspace,
        acct.auth,
        acct.region,
        ctx.config_path.display()
    );
    Ok(0)
}

fn create(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let name = args.positional("sandbox name")?;
    let agents = args.flag("--agents");
    let image = args.opt("--image").unwrap_or_default();
    args.done()?;
    ctx.create(&name, &NewSandboxSource::Image(image), agents, true, &mut |m| eprintln!("{m}"))?;
    println!("{name}: ready. Open it with `tod-sandbox zed {name}` or `tod-sandbox shell {name}`.");
    Ok(0)
}

/// `cloudflare login|status|logout`: apps behind Cloudflare Access that cloud
/// nodes reach as the user (`tod_store::cloudflare_access`).
fn cloudflare(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    use tod_store::cloudflare_access as cf;
    if args.0.is_empty() {
        bail!("usage: tod-sandbox cloudflare login <app-url> | status | logout <host>");
    }
    let verb = args.0.remove(0);
    let store = ctx.credentials();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
    let show = |s: &cf::AppStatus| match s.expires_at {
        Some(_) if s.expired(now) => format!("{}: EXPIRED (sign in again with `tod-sandbox cloudflare login https://{}`)", s.host, s.host),
        Some(e) => format!("{}: signed in, expires in {}h {}m", s.host, (e - now) / 3600, (e - now) % 3600 / 60),
        None => format!("{}: signed in (no expiry in the token)", s.host),
    };
    match verb.as_str() {
        "login" => {
            let apps = std::mem::take(&mut args.0);
            let results: Vec<(String, anyhow::Result<cf::AppStatus>)> = if apps.is_empty() {
                let all = cf::login_all(&store);
                if all.is_empty() {
                    bail!("not signed in to any app yet: give the URL, e.g. `tod-sandbox cloudflare login https://dagster.cofactr.com`");
                }
                all
            } else {
                apps.into_iter().map(|a| (a.clone(), cf::login(&store, &a))).collect()
            };
            let mut failed = 0;
            for (app, r) in &results {
                match r {
                    Ok(s) => println!("{}", show(s)),
                    Err(e) => {
                        failed += 1;
                        eprintln!("{app}: {e:#}");
                    }
                }
            }
            println!("New sandboxes get it; a running node's sandbox picks it up the next time tod syncs its credentials.");
            Ok(i32::from(failed > 0))
        }
        "status" => {
            args.done()?;
            let all = cf::status(&store);
            if all.is_empty() {
                println!("(none) sign in with `tod-sandbox cloudflare login https://<app>`");
            }
            for s in &all {
                println!("{}", show(s));
            }
            Ok(0)
        }
        "logout" => {
            let host = cf::app_host(&args.positional("app host")?)?;
            args.done()?;
            if !cf::remove(&store, &host) {
                bail!("not signed in to {host}");
            }
            println!("{host}: signed out.");
            Ok(0)
        }
        other => bail!("unknown cloudflare command {other:?}; use login, status, or logout"),
    }
}

/// `database add|list|remove|test`: what a cloud node may log in to through
/// this machine (`doc/cloud-sandboxes/database-access.md`).
fn database(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    use tod_sandbox::database::{DEFAULT_SANDBOX_PORT, Database};
    if args.0.is_empty() {
        bail!("usage: tod-sandbox database add|list|remove|test (see `tod-sandbox help`)");
    }
    let verb = args.0.remove(0);
    match verb.as_str() {
        "list" => {
            args.done()?;
            let dbs = ctx.databases()?;
            if dbs.is_empty() {
                println!("(none) add one with `tod-sandbox database add`");
            }
            for d in dbs {
                let profile = d.profile.as_deref().map_or(String::new(), |p| format!(", profile {p}"));
                println!(
                    "{}: {}@{}:{}/{} ({}{profile}), sandbox port {}",
                    d.name, d.user, d.host, d.port, d.dbname, d.region, d.sandbox_port
                );
            }
            Ok(0)
        }
        "add" => {
            let name = args.positional("database name")?;
            let need = |args: &mut Args, flag: &str| args.opt(flag).ok_or_else(|| anyhow!("{flag} is required"));
            let host = need(&mut args, "--host")?;
            let user = need(&mut args, "--user")?;
            let dbname = need(&mut args, "--dbname")?;
            let region = need(&mut args, "--region")?;
            let profile = args.opt("--profile");
            let port = args.opt("--port").map(|p| p.parse()).transpose().context("--port is a number")?.unwrap_or(5432);
            let sandbox_port = args
                .opt("--sandbox-port")
                .map(|p| p.parse())
                .transpose()
                .context("--sandbox-port is a number")?
                .unwrap_or(DEFAULT_SANDBOX_PORT);
            let check = args.flag("--check");
            args.done()?;
            let database = Database { name: name.clone(), host, port, user, dbname, region, profile, sandbox_port };
            if check {
                println!("{}", database.check()?);
            }
            ctx.set_database(database)?;
            println!("{name}: saved. Nodes running in the cloud can now use it with `tod-cli db`.");
            Ok(0)
        }
        "remove" => {
            let name = args.positional("database name")?;
            args.done()?;
            if !ctx.remove_database(&name)? {
                bail!("no database named {name}");
            }
            println!("{name}: removed");
            Ok(0)
        }
        "test" => {
            let name = args.positional("database name")?;
            args.done()?;
            let database = ctx
                .databases()?
                .into_iter()
                .find(|d| d.name == name)
                .ok_or_else(|| anyhow!("no database named {name}"))?;
            println!("{}", database.check()?);
            Ok(0)
        }
        other => bail!("unknown database command {other:?}: add, list, remove, or test"),
    }
}

/// `service add|list|set|remove|test|token`: the read-only services a cloud node may
/// use through this machine (`doc/cloud-sandboxes/brokered-access.md`).
fn service(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    use tod_sandbox::service::{Args as CallArgs, Kind, Service};
    if args.0.is_empty() {
        bail!("usage: tod-sandbox service add|list|set|remove|test|token (see `tod-sandbox help`)");
    }
    let verb = args.0.remove(0);
    let find = |ctx: &Ctx, name: &str| -> Result<Service> {
        ctx.services()?.into_iter().find(|s| s.name == name).ok_or_else(|| anyhow!("no service named {name}"))
    };
    // One harmless read that proves the credential and the way in.
    let check = |ctx: &Ctx, svc: &Service| -> Result<String> {
        let token = tod_core::db_broker::service_token(&ctx.root, svc)?;
        let kv = |pairs: &[(&str, &str)]| -> CallArgs { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let (action, args) = match svc.kind {
            Kind::Hatchet => ("workflows-list", kv(&[])),
            Kind::Redis => ("exists", kv(&[("keys", "tod-service-check")])),
            Kind::Api => match svc.allow.iter().find(|a| !a.ends_with('*')) {
                Some(path) => ("get", kv(&[("path", path)])),
                None => return Ok(format!("{}: nothing to test: every allowed path is a prefix, and a call needs a full path", svc.name)),
            },
        };
        svc.call(token.as_deref(), action, &args)?;
        Ok(format!("ok: {} answered {action} from this machine", svc.name))
    };
    match verb.as_str() {
        "list" => {
            args.done()?;
            let services = ctx.services()?;
            if services.is_empty() {
                println!("(none) add one with `tod-sandbox service add`");
            }
            for s in services {
                let saved = ctx.has_service_token(&s.name);
                let source = if saved {
                    "credential saved here"
                } else if s.token_command.is_some() {
                    "credential from token_command"
                } else if s.needs_token() {
                    "NO CREDENTIAL (run `tod-sandbox service token`)"
                } else {
                    "no credential"
                };
                let tls = s.tls_name.as_deref().map(|t| format!(" [certificate checked for {t}]")).unwrap_or_default();
                println!(
                    "{}: {} at {}{tls} ({source}); actions: {}",
                    s.name,
                    s.kind.name(),
                    s.url,
                    s.actions().iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
                );
            }
            Ok(0)
        }
        "add" => {
            let name = args.positional("service name")?;
            let kind = match args.opt("--kind").ok_or_else(|| anyhow!("--kind is required: hatchet, redis or api"))?.as_str() {
                "hatchet" => Kind::Hatchet,
                "redis" => Kind::Redis,
                "api" => Kind::Api,
                other => bail!("--kind {other:?}: hatchet, redis or api"),
            };
            let url = args.opt("--url").ok_or_else(|| anyhow!("--url is required"))?;
            let tenant = args.opt("--tenant");
            let username = args.opt("--username");
            let tls_name = args.opt("--tls-name");
            let db = args.opt("--db").map(|d| d.parse()).transpose().context("--db is a number")?;
            let mut allow = Vec::new();
            while let Some(a) = args.opt("--allow") {
                allow.push(a);
            }
            let auth_header = args.opt("--auth-header");
            let token_command = args.opt("--token-command");
            let check_now = args.flag("--check");
            args.done()?;
            let svc = Service { name: name.clone(), kind, url, tenant, username, tls_name, db, allow, auth_header, token_command };
            svc.validate()?;
            verify_certificate(&svc)?;
            if check_now {
                println!("{}", check(ctx, &svc)?);
            }
            ctx.set_service(svc)?;
            println!("{name}: saved. Nodes running in the cloud can now use it with `tod-cli access`.");
            Ok(0)
        }
        "set" => {
            // Changes only the named settings of a saved service, so the rest
            // (a token_command, say) stays as it is.
            let name = args.positional("service name")?;
            let tls_name = args.opt("--tls-name");
            let clear = args.flag("--clear-tls-name");
            args.done()?;
            ensure!(tls_name.is_some() != clear, "service set: give --tls-name NAME or --clear-tls-name");
            let mut svc = find(ctx, &name)?;
            svc.tls_name = tls_name;
            svc.validate()?;
            verify_certificate(&svc)?;
            ctx.set_service(svc)?;
            println!("{name}: saved");
            Ok(0)
        }
        "remove" => {
            let name = args.positional("service name")?;
            args.done()?;
            if !ctx.remove_service(&name)? {
                bail!("no service named {name}");
            }
            ctx.delete_service_token(&name);
            println!("{name}: removed");
            Ok(0)
        }
        "test" => {
            let name = args.positional("service name")?;
            args.done()?;
            println!("{}", check(ctx, &find(ctx, &name)?)?);
            Ok(0)
        }
        "token" => {
            let name = args.positional("service name")?;
            args.done()?;
            find(ctx, &name)?;
            let secret = if std::io::stdin().is_terminal() {
                prompt(&format!("credential for {name} (kept encrypted on this machine)"))?
            } else {
                read_stdin_line()?
            };
            ctx.set_service_token(&name, &secret)?;
            println!("{name}: credential saved on this machine; it is never sent to a sandbox");
            Ok(0)
        }
        other => bail!("unknown service command {other:?}: add, list, remove, test or token"),
    }
}

/// Before a service is saved: a `rediss://` certificate that does not verify
/// for the name it will be checked against refuses the save, naming the fix
/// (a service every call would fail on is not worth saving). A server this
/// machine cannot reach right now is said so on stderr and the save goes on,
/// since nothing was shown wrong.
fn verify_certificate(svc: &tod_sandbox::service::Service) -> Result<()> {
    match svc.probe_tls().with_context(|| format!("{}: not saved", svc.name))? {
        tod_sandbox::service::Probe::Unreachable(why) => {
            eprintln!("warning: {}: the certificate was not checked, the server could not be reached ({why}); run `tod-sandbox service test {}` once it can be", svc.name, svc.name)
        }
        tod_sandbox::service::Probe::Verified | tod_sandbox::service::Probe::NotTls => {}
    }
    Ok(())
}

fn read_stdin_line() -> Result<String> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn golden(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let first = args.positional("repository").ok();
    if first.as_deref() == Some("clear") {
        let repo = args.positional("repository")?;
        args.done()?;
        let cleared = tod_core::cloud_sync::golden::clear_left_behind(&ctx.root, &repo)?;
        println!("{}", if cleared { "cleared: the golden may be made again" } else { "nothing was recorded for that repository" });
        return Ok(0);
    }
    if first.as_deref() == Some("refresh") {
        let repo = args.positional("repository").ok();
        args.done()?;
        return golden_refresh(ctx, repo);
    }
    let sandbox = args.positional("sandbox").ok();
    args.done()?;
    let acct = ctx.config.blaxel.as_mut().ok_or_else(|| anyhow!("run `tod-sandbox setup` first"))?;
    let normalize = |repo: &str| {
        tod_store::cloud_nodes::normalize_repo(repo)
            .ok_or_else(|| anyhow!("{repo:?} is not a repository: say it as owner/name, as in `golden <owner/name> <sandbox>`"))
    };
    match (first, sandbox) {
        (None, _) => {
            if acct.goldens.is_empty() {
                println!("(none set)");
            }
            for (repo, golden) in &acct.goldens {
                println!("{repo}: {golden}");
            }
        }
        (Some(repo), None) => {
            let repo = normalize(&repo)?;
            match acct.golden_for(&repo) {
                Some(setting) => println!("{setting}"),
                None => println!("(none set for {repo})"),
            }
        }
        (Some(repo), Some(sandbox)) => {
            let repo = normalize(&repo)?;
            // The label says which repository the golden holds, so a node's
            // repository is read from it without waking the sandbox.
            let label = tod_sandbox::golden::repo_label(&repo)?;
            acct.set_golden(&repo, &sandbox);
            ctx.save()?;
            let bx = ctx.blaxel()?;
            let real = ctx.resolve_golden(&bx, &repo)?;
            // And keep it through the workspace's idle prune.
            let labels = [
                (tod_sandbox::golden::LABEL_REPO, label.as_str()),
                (tod_sandbox::blaxel::LABEL_KEEP_WHEN_IDLE, tod_sandbox::blaxel::KEEP_WHEN_IDLE_YES),
            ];
            bx.set_labels(&real, &labels).with_context(|| format!("label {real} with the repository {repo} it holds"))?;
            println!("the golden of {repo} is now {sandbox} ({real} is labelled {}={label})", tod_sandbox::golden::LABEL_REPO);
        }
    }
    Ok(0)
}

/// `golden refresh [<repo>]`: makes the project's golden again on this build
/// (`tod_core::cloud_sync::golden::refresh_golden`). With no repository, the
/// only one that has a golden of its own.
fn golden_refresh(ctx: &mut Ctx, repo: Option<String>) -> Result<i32> {
    let repo = match repo {
        Some(repo) => repo,
        None => {
            let acct = ctx.account()?;
            let repos: Vec<&String> = acct.goldens.keys().collect();
            match repos.as_slice() {
                [only] => (*only).clone(),
                [] => bail!(
                    "no repository has a golden of its own yet: say which to make one for, `golden refresh <owner/name>` \
                     (it is built from a fresh sandbox with the repository cloned into it)"
                ),
                many => bail!(
                    "more than one repository has a golden ({}): say which to refresh, `golden refresh <owner/name>`",
                    many.iter().map(|r| r.as_str()).collect::<Vec<_>>().join(", ")
                ),
            }
        }
    };
    let bx = ctx.blaxel()?;
    let name = tod_core::cloud_sync::golden::refresh_golden(ctx, &bx, &repo, &mut |m| eprintln!("{m}"))?;
    println!("{name}");
    Ok(0)
}

fn fork(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let source = args.positional("sandbox to fork")?;
    let name = args.positional("new sandbox name")?;
    let agents = args.flag("--agents")
        || ctx.config.sandbox(&source).is_some_and(|s| s.agents);
    args.done()?;
    ctx.create(&name, &NewSandboxSource::Fork(source), agents, true, &mut |m| eprintln!("{m}"))?;
    println!("{name}: ready. Open it with `tod-sandbox zed {name}` or `tod-sandbox shell {name}`.");
    Ok(0)
}

fn bake(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let base = args.positional("base image")?;
    let agents = args.flag("--agents");
    let name = args
        .opt("--name")
        .unwrap_or_else(|| format!("tod-baked-{}", sandboxes::label_value(sandboxes::short_image(&base))));
    // `--repo URL` or `--repo URL=/dir`, as many as wanted.
    let mut lines = String::new();
    while let Some(repo) = args.opt("--repo") {
        match repo.rsplit_once("=/") {
            Some((url, dir)) => lines.push_str(&format!("{url} /{dir}\n")),
            None => lines.push_str(&format!("{repo}\n")),
        }
    }
    let repos = provision::parse_bake_repos(&lines)?;
    args.done()?;
    ctx.bake(&base, &name, agents, &repos, true, &mut |m| eprintln!("{m}"))?;
    let flag = if agents { " --agents" } else { "" };
    println!(
        "built sandbox/{name}:latest. Create sandboxes from it with\n  tod-sandbox create <name> --image sandbox/{name}:latest{flag}\n\
         or make it the default with `tod-sandbox setup --image sandbox/{name}:latest`. \
         Rebake after updating tod, or the first connect updates it in place."
    );
    Ok(0)
}

/// Where GitHub and Linear send webhooks: the orchestrator's public preview.
/// The secrets are in `/data/webhooks.json` on the orchestrator and are not
/// printed here.
fn webhooks(ctx: &Ctx, args: Args) -> Result<i32> {
    args.done()?;
    let acct = ctx.account()?.clone();
    let bx = ctx.blaxel()?;
    let path = format!("/sandboxes/{}/previews", acct.orchestrator);
    let previews = bx
        .get_path(&path, "list the orchestrator's previews")?
        .ok_or_else(|| anyhow!("no orchestrator sandbox {}: run `tod-sandbox orchestrator`", acct.orchestrator))?;
    let list = previews.as_array().cloned().unwrap_or_default();
    let url_of = |p: &serde_json::Value| {
        ["/status/url", "/spec/url", "/metadata/url", "/url"].iter().find_map(|k| p.pointer(k)?.as_str().map(str::to_string))
    };
    let Some(url) = list.iter().find_map(url_of) else {
        bail!("the orchestrator has no public preview ({} listed): run `tod-sandbox orchestrator` to create it", list.len());
    };
    let url = url.trim_end_matches('/');
    println!("GitHub payload URL:  {url}/webhooks/github   (content type application/json)");
    println!("Linear URL:          {url}/webhooks/linear");
    println!(
        "Secrets: `tod-sandbox exec {} -- cat /data/webhooks.json` (GitHub's is the `github` value; Linear makes its own, set it as `linear` there and restart)",
        acct.orchestrator
    );
    Ok(0)
}

/// Removes what a sandbox record holds that must not be shown: the values of
/// its environment variables and of its proxy's secrets and injected headers.
fn redact_sandbox_json(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                let lower = key.to_ascii_lowercase();
                if (lower == "secrets" || lower == "headers" || lower == "envs" || lower == "env") && !value.is_null() {
                    *value = serde_json::Value::String("<hidden>".into());
                } else {
                    redact_sandbox_json(value);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(redact_sandbox_json),
        _ => {}
    }
}

fn orchestrator(ctx: &Ctx, mut args: Args) -> Result<i32> {
    use tod_sandbox::orchestrator as orch;
    let image = args.opt("--image");
    let bin = args.opt("--bin").map(PathBuf::from);
    let cli = args.opt("--tod-cli").map(PathBuf::from);
    let move_data = args.flag("--move-data");
    args.done()?;
    let acct = ctx.account()?.clone();
    let read = |given: Option<PathBuf>, name: &str| -> Result<Vec<u8>> {
        let path = match given {
            Some(p) => p,
            None => sandbox_binary(name)?,
        };
        std::fs::read(&path).with_context(|| format!("read {}", path.display()))
    };
    let orchestrator = read(bin, "tod-orchestrator")?;
    let tod_cli = read(cli, "tod-cli")?;
    let relay = read(None, "tod-relay")?;
    let bx = ctx.blaxel()?;
    let backup = ctx.root.join(format!("{}-data.tar.gz", acct.orchestrator));
    let spec = orch::Spec {
        name: &acct.orchestrator,
        volume: acct.orchestrator_volume.as_deref().filter(|v| !v.is_empty()),
        move_data,
        backup: move_data.then_some(backup.as_path()),
        image: image.as_deref().unwrap_or(&acct.default_image),
        region: &acct.region,
        memory_mb: acct.memory_mb,
        orchestrator: &orchestrator,
        tod_cli: &tod_cli,
        relay: &relay,
        // The caller's own account, for poking node sandboxes.
        blaxel_workspace: bx.workspace(),
        blaxel_token: bx.token(),
    };
    let url = orch::provision(&bx, &spec, &mut |m| eprintln!("{m}"))?;
    println!("{}: running at {url}/port/{}", acct.orchestrator, orch::PORT);
    Ok(0)
}

/// `tod-sandbox watchdog run-once|deploy` (see `tod_sandbox::watchdog`).
fn watchdog(ctx: &Ctx, mut args: Args) -> Result<i32> {
    use tod_sandbox::watchdog as wd;
    let sub = args.positional("run-once or deploy")?;
    let given_url = args.opt("--orchestrator-url");
    let image = args.opt("--image");
    let mut policy = wd::Policy::default();
    if let Some(v) = args.opt("--max-awake-secs") {
        policy.max_awake_secs = v.parse().context("--max-awake-secs")?;
    }
    if let Some(v) = args.opt("--max-lease-secs") {
        policy.max_lease_secs = v.parse().context("--max-lease-secs")?;
    }
    args.done()?;
    let bx = ctx.blaxel()?;
    let orchestrator_url = match given_url {
        Some(u) => u,
        None => {
            use tod_sandbox::orchestrator as orch;
            let name = ctx.account()?.orchestrator.clone();
            let info = bx.get(&name)?.with_context(|| format!("no {name} sandbox; pass --orchestrator-url"))?;
            let url = info.url.with_context(|| format!("{name} has no URL"))?;
            format!("{}/port/{}", url.trim_end_matches('/'), orch::PORT)
        }
    };
    match sub.as_str() {
        "run-once" => {
            let env = wd::BlaxelEnv::new(bx, orchestrator_url);
            let out = wd::run_once(&env, &policy, std::time::SystemTime::now())?;
            Ok(wd::report(&out))
        }
        "deploy" => {
            let acct = ctx.account()?;
            if acct.auth == AuthMode::Bl {
                bail!("the watchdog job needs a workspace API key (a `bl login` token expires): run `tod-sandbox setup --auth api-key` first");
            }
            let image = match image {
                Some(image) => image,
                None => {
                    // The job's image: the Linux tod-watchdog as its entrypoint.
                    let bin = sandbox_binary("tod-watchdog")
                        .context("build it with scripts/build-sandbox-binaries.sh, or pass --image")?;
                    let build = sandboxes::build_dir(wd::JOB_NAME)?;
                    let dir = build.path();
                    std::fs::copy(&bin, dir.join("tod-watchdog")).with_context(|| format!("copy {}", bin.display()))?;
                    std::fs::write(dir.join("Dockerfile"), wd::job_dockerfile())?;
                    std::fs::write(dir.join("blaxel.toml"), wd::job_blaxel_toml())?;
                    eprintln!("building {} from {}…", wd::JOB_IMAGE, bin.display());
                    ctx.bl_push(dir, true, &mut |m| eprintln!("{m}"))?;
                    wd::JOB_IMAGE.to_string()
                }
            };
            let spec = wd::JobSpec { image: &image, region: &acct.region, orchestrator_url: &orchestrator_url, policy };
            wd::deploy(&bx, &spec)?;
            println!("{}: hourly ({}), from {image}", wd::JOB_NAME, wd::SCHEDULE);
            Ok(0)
        }
        other => bail!("unknown watchdog command {other:?}\n\n{USAGE}"),
    }
}

/// `target/sandbox/<name>` (or `sandbox/<name>` beside an install), found
/// from this executable's directory up.
fn sandbox_binary(name: &str) -> Result<PathBuf> {
    let found = sandbox_binary_from(&std::env::current_exe()?, name)?;
    eprintln!("using {}", found.display());
    Ok(found)
}

/// Every `sandbox/<name>` in a directory above `exe`; the newest by
/// modification time wins (the nearest on a tie). The nearest alone is not
/// right: a stale copy in `target/debug/sandbox/` sits closer to
/// `target/debug/tod-sandbox` than the fresh build in `target/sandbox/`, and
/// shipped a pre-fix `tod-orchestrator` to the deployed orchestrator.
fn sandbox_binary_from(exe: &std::path::Path, name: &str) -> Result<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in exe.ancestors().skip(1) {
        let p = dir.join("sandbox").join(name);
        if !p.is_file() {
            continue;
        }
        let modified = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .with_context(|| format!("stat {}", p.display()))?;
        if best.as_ref().is_none_or(|(t, _)| modified > *t) {
            best = Some((modified, p));
        }
    }
    match best {
        Some((_, p)) => Ok(p),
        None => bail!("{name} (Linux) not found under sandbox/; build it with scripts/build-sandbox-binaries.sh or pass its path"),
    }
}

fn list(ctx: &Ctx) -> Result<i32> {
    let bx = ctx.blaxel()?;
    let mut all = bx.list()?;
    all.sort_by(|a, b| a.name.cmp(&b.name));
    println!("{:<28} {:<10} {:<12} {:<14} IMAGE", "NAME", "STATE", "STATUS", "OWNER");
    for s in all {
        let owner = s.labels.iter().find(|(k, _)| k == "tod-owner").map(|(_, v)| v.as_str()).unwrap_or("");
        let mark = if ctx.config.sandbox(&s.name).is_some() { "*" } else { "" };
        let state = s.state.as_deref().unwrap_or("-");
        println!(
            "{:<28} {:<10} {:<12} {:<14} {}",
            format!("{}{mark}", s.name),
            state,
            s.status,
            owner,
            s.image
        );
    }
    println!("(* = known to this tod)");
    Ok(0)
}

/// Runs `f` against the relay, provisioning the sandbox first if it cannot be reached.
fn with_relay<T>(ctx: &mut Ctx, name: &str, f: impl Fn(&str, &str) -> Result<T>) -> Result<T> {
    let bx = ctx.blaxel()?;
    let url = ctx.url(&bx, name)?;
    let first_try = block_on(relay::connect(&relay::ws_url(&url, "/exec"), bx.token()));
    let url = match first_try {
        Ok(_) => url,
        Err(_) => ensure(ctx, &bx, name)?,
    };
    f(&url, bx.token())
}

/// `cp <name>:<path> <local>`: one file from the sandbox, exactly as it is there.
fn copy_from(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let from = args.positional("<name>:<path>")?;
    let to = args.positional("local path")?;
    args.done()?;
    let (name, path) = parse_remote(&from)?;
    let bx = ctx.blaxel()?;
    let url = ctx.url(&bx, name)?;
    if to == "-" {
        let mut out = std::io::stdout().lock();
        bx.download_to_writer(&url, path, &mut out)?;
        out.flush()?;
        return Ok(0);
    }
    let local = local_target(Path::new(&to), path)?;
    let n = bx.download_to_file(&url, path, &local).with_context(|| format!("copy {from} to {}", local.display()))?;
    eprintln!("copied {n} bytes to {}", local.display());
    Ok(0)
}

/// `<name>:<path>`, with an absolute path.
fn parse_remote(spec: &str) -> Result<(&str, &str)> {
    let (name, path) = spec
        .split_once(':')
        .filter(|(name, path)| !name.is_empty() && !path.is_empty())
        .ok_or_else(|| anyhow!("expected <name>:<path>, got {spec:?}"))?;
    if !path.starts_with('/') {
        bail!("{spec}: the path in the sandbox must be absolute");
    }
    if path.ends_with('/') {
        bail!("{spec}: names a directory; cp copies one file");
    }
    Ok((name, path))
}

/// Where a copy of `remote` goes for `local`: into it, under the file's own
/// name, when it is a directory.
fn local_target(local: &Path, remote: &str) -> Result<PathBuf> {
    if local.is_dir() {
        let file = remote.rsplit('/').next().filter(|f| !f.is_empty()).ok_or_else(|| anyhow!("{remote} has no file name"))?;
        return Ok(local.join(file));
    }
    Ok(local.to_path_buf())
}

fn exec(ctx: &mut Ctx, mut args: Args, remote: Vec<String>) -> Result<i32> {
    let name = args.positional("sandbox name")?;
    let keep_awake = args.flag("--keep-awake");
    let cwd = args.opt("--cwd");
    args.done()?;
    if remote.is_empty() {
        bail!("nothing to run: tod-sandbox exec {name} -- <command...>");
    }
    let cmd = if remote.len() == 1 { remote[0].clone() } else { remote.iter().map(|a| relay::shell_quote(a)).collect::<Vec<_>>().join(" ") };
    with_relay(ctx, &name, |url, token| {
        let req = ExecRequest { cmd: Some(cmd.clone()), cwd: cwd.clone(), keep_awake, ..ExecRequest::default() };
        block_on(relay::run_stdio(&relay::ws_url(url, "/exec"), token, &req))
    })
}

/// `--env NAME` (this process's value) or `--env NAME=VALUE`, as often as given.
fn env_flags(args: &mut Args) -> Result<HashMap<String, String>> {
    let mut env = HashMap::new();
    while let Some(spec) = args.opt("--env") {
        let (name, value) = match spec.split_once('=') {
            Some((name, value)) => (name.to_string(), value.to_string()),
            None => {
                let value = std::env::var(&spec).with_context(|| format!("--env {spec}: not set here"))?;
                (spec, value)
            }
        };
        env.insert(name, value);
    }
    Ok(env)
}

/// `--cli-relay`: `tod-cli` in the sandbox goes through the relay's tunnel
/// to the tod relay this process's environment names, or `from` (a JSON
/// object of the same variables, which is deleted once read). Adds what the
/// sandbox's `tod-cli` reads to `env`; returns the local port to carry to.
fn cli_relay_env(env: &mut HashMap<String, String>, from: Option<&Path>) -> Result<u16> {
    let vars: HashMap<String, String> = match from {
        Some(file) => {
            let text = std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
            let _ = std::fs::remove_file(file);
            serde_json::from_str(&text).with_context(|| format!("parse {}", file.display()))?
        }
        None => std::env::vars().collect(),
    };
    let missing = || anyhow!("--cli-relay needs {} and {} set (tod sets them)", cli_relay::PORT_ENV, cli_relay::TOKEN_ENV);
    let port: u16 = vars.get(cli_relay::PORT_ENV).and_then(|p| p.parse().ok()).ok_or_else(missing)?;
    let token = vars.get(cli_relay::TOKEN_ENV).cloned().ok_or_else(missing)?;
    env.insert(cli_relay::HOST_ENV.into(), "127.0.0.1".into());
    env.insert(cli_relay::PORT_ENV.into(), sandboxes::TUNNEL_PORT.to_string());
    env.insert(cli_relay::TOKEN_ENV.into(), token);
    Ok(port)
}

/// The account's port forwards, carried wherever the tunnel is
/// (`forwards` in `sandboxes.toml`'s account; `doc/cloud-sandboxes/port-forwarding.md`).
/// `--forward [PORT=]HOST:PORT` (repeatable) adds to them for this run.
fn configured_forwards(ctx: &Ctx, args: &mut Args, carry: bool) -> Result<Vec<tod_sandbox::config::Forward>> {
    let mut extra = Vec::new();
    while let Some(spec) = args.opt("--forward") {
        extra.push(tod_sandbox::config::Forward::parse(&spec)?);
    }
    if !carry {
        anyhow::ensure!(extra.is_empty(), "--forward needs --cli-relay: forwards ride on its tunnel");
        return Ok(Vec::new());
    }
    let mut all = config::Config::load(&ctx.root.join(config::FILE_NAME))?.forwards()?;
    for forward in extra {
        all.retain(|f| f.port != forward.port);
        all.push(forward);
    }
    Ok(all)
}

/// `cmd` with the sandbox's `tod-cli` first on its `PATH`.
fn with_tod_cli(cmd: &str) -> String {
    let dir = sandboxes::TOD_CLI_PATH.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("/");
    format!("PATH={dir}:\"$PATH\"; export PATH; {cmd}")
}

fn shell(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let name = args.positional("sandbox name")?;
    let cwd = args.opt("--cwd");
    let park: u64 = args
        .opt("--park")
        .map(|s| s.parse())
        .transpose()
        .context("--park is in seconds")?
        .unwrap_or_else(|| SandboxIdleSettings::load(&ctx.root).terminal_park_secs);
    let relay_file = args.opt("--cli-relay-file").map(PathBuf::from);
    let carry = args.flag("--cli-relay") || relay_file.is_some();
    let run = args.opt("--run");
    let mut env = env_flags(&mut args)?;
    let forwards = configured_forwards(ctx, &mut args, carry)?;
    args.done()?;
    terminal::require_terminal()?;
    let tunnel_port = carry.then(|| cli_relay_env(&mut env, relay_file.as_deref())).transpose()?;
    // Not a login shell when carrying `tod-cli`: a login profile resets
    // `PATH`, and with it `tod-cli`. The shell stays after `--run` exits.
    // Use the sandbox user's own configured shell (`/etc/passwd`), falling
    // back to bash, then sh, if it isn't set or isn't runnable here.
    let shell = "shell=$(getent passwd \"$(id -un)\" 2>/dev/null | cut -d: -f7); \
                 command -v \"$shell\" >/dev/null 2>&1 || shell=bash; \
                 command -v \"$shell\" >/dev/null 2>&1 || shell=sh; ";
    let cmd = match (&run, carry) {
        (Some(run), true) => Some(with_tod_cli(&format!(
            "{shell}exec \"$shell\" -c {}",
            relay::shell_quote(&format!("{run}; exec \"$0\""))
        ))),
        (Some(run), false) => Some(format!("{run}; exec \"${{SHELL:-/bin/sh}}\" -l")),
        (None, true) => Some(with_tod_cli(&format!("{shell}exec \"$shell\""))),
        (None, false) => None,
    };
    with_relay(ctx, &name, |url, token| {
        let opts = TerminalOptions {
            cmd: cmd.clone(),
            cwd: cwd.clone(),
            sandbox_url: url.to_string(),
            env: env.clone(),
            tunnel_port,
            forwards: forwards.clone(),
            park_after: (park > 0).then(|| Duration::from_secs(park)),
            log: |_| {},
        };
        block_on(terminal::run(&relay::ws_url(url, "/exec"), token, opts))
    })
}

fn agent(ctx: &mut Ctx, mut args: Args, remote: Vec<String>) -> Result<i32> {
    let name = args.positional("sandbox name")?;
    let agent_name = args.opt("--name").ok_or_else(|| anyhow!("--name is required"))?;
    if agent_name.is_empty() || !agent_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("--name is letters, digits, dashes, and underscores: {agent_name:?}");
    }
    let cwd = args.opt("--cwd");
    let idle: u64 = args
        .opt("--idle")
        .map(|s| s.parse())
        .transpose()
        .context("--idle is in seconds")?
        .unwrap_or_else(|| SandboxIdleSettings::load(&ctx.root).agent_idle_secs);
    let carry = args.flag("--cli-relay");
    let mut env = env_flags(&mut args)?;
    let forwards = configured_forwards(ctx, &mut args, carry)?;
    args.done()?;
    if remote.is_empty() {
        bail!("nothing to run: tod-sandbox agent {name} --name AGENT -- <command...>");
    }
    let tunnel_port = carry.then(|| cli_relay_env(&mut env, None)).transpose()?;
    let program = remote.iter().map(|a| relay::shell_quote(a)).collect::<Vec<_>>().join(" ");
    let cmd = if carry { with_tod_cli(&format!("exec {program}")) } else { format!("exec {program}") };
    let awake_file = ctx
        .root
        .join(tod_store::fleet::code_editor::zed::SHIM_DIR)
        .join("awake")
        .join(&name)
        .join(format!("{agent_name}-{}", std::process::id()));
    with_relay(ctx, &name, |url, token| {
        let opts = tod_sandbox::agent::BridgeOptions {
            name: agent_name.clone(),
            cmd: cmd.clone(),
            env: env.clone(),
            cwd: cwd.clone(),
            idle: Duration::from_secs(idle),
            tunnel_port,
            forwards: forwards.clone(),
            awake_file: Some(awake_file.clone()),
        };
        block_on(tod_sandbox::agent::run(url, token, opts))
    })
}

fn zed(ctx: &mut Ctx, mut args: Args) -> Result<i32> {
    let name = args.positional("sandbox name")?;
    let path = args.0.first().filter(|a| !a.starts_with("--")).cloned();
    if path.is_some() {
        args.0.remove(0);
    }
    args.done()?;
    let path = path.unwrap_or_else(|| "/root".into());
    let bx = ctx.blaxel()?;
    ensure(ctx, &bx, &name)?;
    let shim_log = ctx.root.join(tod_store::fleet::code_editor::zed::SHIM_DIR).join("shim.log");
    let log_len = std::fs::metadata(&shim_log).map(|m| m.len()).unwrap_or(0);
    let url = format!("ssh://root@{}/{}", config::host_for(&name), path.trim_start_matches('/'));
    let env = tod_store::fleet::code_editor::zed::zed_env(&ctx.root)?;
    if env.is_empty() {
        bail!("tod-zed-shim is not installed next to tod-sandbox; reinstall tod (scripts/install)");
    }
    tod_store::fleet::code_editor::zed::spawn_zed_url(&url, &ctx.root)?;
    eprintln!("opening {url} in Zed…");
    // The shim logs each connection; hearing nothing means Zed was already
    // running without it (Windows Zed is single-instance).
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if std::fs::metadata(&shim_log).map(|m| m.len()).unwrap_or(0) > log_len {
            eprintln!("connected");
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    eprintln!(
        "Zed has not connected through tod yet. If Zed was already open (started some other way), \
         quit it and run this again, so it starts with tod's ssh."
    );
    Ok(0)
}

/// Removes `sandboxes.toml` entries for sandboxes Blaxel no longer lists:
/// it expires them on its own, so the file otherwise only grows.
fn prune(ctx: &mut Ctx, args: Args) -> Result<i32> {
    args.done()?;
    let all = ctx.blaxel()?.list()?;
    let present: Vec<&str> = all.iter().map(|i| i.name.as_str()).collect();
    let gone = ctx.config.forget_missing(&present);
    if !gone.is_empty() {
        ctx.save()?;
    }
    for name in &gone {
        println!("{name}: forgotten (not in Blaxel)");
    }
    println!("{} forgotten, {} kept", gone.len(), ctx.config.sandboxes.len());
    Ok(0)
}

/// What `sweep` was asked: the minimum age and the names to delete.
#[derive(Debug, PartialEq)]
struct SweepArgs {
    min_age: Duration,
    delete: Vec<String>,
}

/// `[--min-age-hours N] [--delete NAME...]`: `--delete` takes every name up to
/// the next `--` option, so a sandbox is never deleted by being listed.
fn parse_sweep(raw: Vec<String>) -> Result<SweepArgs> {
    let mut min_age = tod_core::cloud_sync::provisioning::ORPHAN_MIN_AGE;
    let mut delete = Vec::new();
    let mut it = raw.into_iter().peekable();
    while let Some(a) = it.next() {
        if a == "--min-age-hours" || a.starts_with("--min-age-hours=") {
            let v = match a.strip_prefix("--min-age-hours=") {
                Some(v) => v.to_string(),
                None => it.next().ok_or_else(|| anyhow!("--min-age-hours needs a number\n\n{USAGE}"))?,
            };
            let hours: f64 = v.parse().map_err(|_| anyhow!("--min-age-hours {v:?} is not a number"))?;
            if !hours.is_finite() || hours < 0.0 {
                bail!("--min-age-hours {v:?} must be zero or more");
            }
            min_age = Duration::from_secs_f64(hours * 3600.0);
        } else if a == "--delete" {
            while let Some(name) = it.next_if(|n| !n.starts_with("--")) {
                delete.push(name);
            }
            if delete.is_empty() {
                bail!("--delete needs at least one sandbox name\n\n{USAGE}");
            }
        } else {
            bail!("unexpected argument {a:?}\n\n{USAGE}");
        }
    }
    Ok(SweepArgs { min_age, delete })
}

fn sweep(ctx: &Ctx, args: Args) -> Result<i32> {
    use tod_core::cloud_sync::provisioning as prov;
    let SweepArgs { min_age, delete } = parse_sweep(args.0)?;
    if delete.is_empty() {
        let orphans = prov::list_orphan_sandboxes_at(&ctx.root, min_age)?;
        if orphans.is_empty() {
            println!("no orphan sandboxes");
            return Ok(0);
        }
        println!("{:<40} {:>8}  STATE", "NAME", "AGE");
        for o in &orphans {
            println!("{:<40} {:>8}  {}", o.name, prov::age_text(o.age), o.status);
        }
        println!("\n{} orphan(s). Nothing deleted; delete with: tod-sandbox sweep --delete NAME...", orphans.len());
        return Ok(0);
    }
    let deleted = prov::delete_orphan_sandboxes_at(&ctx.root, &delete, min_age)?;
    for name in &deleted {
        println!("{name}: deleted");
    }
    Ok(0)
}

fn doctor(ctx: &mut Ctx) -> Result<i32> {
    let mut problems = 0;
    let mut report = |ok: bool, what: &str, detail: String| {
        println!("{} {what}: {detail}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            problems += 1;
        }
    };
    report(true, "data root", ctx.root.display().to_string());
    match sandboxes::relay_path() {
        Ok(p) => report(true, "relay binary", p.display().to_string()),
        Err(e) => report(false, "relay binary", format!("{e:#}")),
    }
    let shim = sandboxes::sibling_exe("tod-zed-shim");
    report(shim.is_file(), "zed shim", shim.display().to_string());
    match tod_store::fleet::code_editor::zed::resolve_zed_bin() {
        Some(p) => report(true, "zed", p.display().to_string()),
        None => report(false, "zed", "not found (only needed for `tod-sandbox zed`)".into()),
    }
    let acct = match ctx.account() {
        Ok(a) => a.clone(),
        Err(e) => {
            report(false, "account", format!("{e:#}"));
            return Ok(1);
        }
    };
    report(true, "account", format!("workspace {} ({:?}), region {}", acct.workspace, acct.auth, acct.region));
    match ctx.blaxel().and_then(|bx| bx.list()) {
        Ok(all) => {
            report(true, "sign-in", format!("{} sandbox(es) in the workspace", all.len()));
            let mut stale: Vec<&str> = Vec::new();
            for s in &ctx.config.sandboxes {
                match all.iter().find(|i| i.name == s.name) {
                    Some(i) => report(true, &format!("sandbox {}", s.name), i.status.clone()),
                    None => stale.push(s.name.as_str()),
                }
            }
            if !stale.is_empty() {
                // Blaxel expires sandboxes by itself: not a fault, only stale entries.
                println!("warn {} known sandbox(es) no longer exist in Blaxel (expired or deleted); `tod-sandbox prune` forgets them", stale.len());
            }
        }
        Err(e) => report(false, "sign-in", format!("{e:#}")),
    }
    Ok(if problems == 0 { 0 } else { 1 })
}

#[cfg(test)]
mod sandbox_binary_tests {
    use super::sandbox_binary_from;
    use std::time::{Duration, SystemTime};

    fn put(path: &std::path::Path, age_secs: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let f = std::fs::File::create(path).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_secs)).unwrap();
    }

    /// A stale `target/debug/sandbox/<bin>` beside the executable must not
    /// shadow the fresh `target/sandbox/<bin>` a build just wrote.
    #[test]
    fn a_fresher_build_further_up_wins_over_a_stale_nearer_copy() {
        let dir = tod_test_util::scratch_dir(format!("tod-sbx-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        put(&dir.join("target/debug/sandbox/tod-orchestrator"), 3600);
        put(&dir.join("target/sandbox/tod-orchestrator"), 10);
        let exe = dir.join("target/debug/tod-sandbox");
        assert_eq!(sandbox_binary_from(&exe, "tod-orchestrator").unwrap(), dir.join("target/sandbox/tod-orchestrator"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_binary_is_an_error_and_a_tie_goes_to_the_nearest() {
        let dir = tod_test_util::scratch_dir(format!("tod-sbx-bin2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe = dir.join("target/debug/tod-sandbox");
        assert!(sandbox_binary_from(&exe, "tod-relay").is_err());
        let near = dir.join("target/debug/sandbox/tod-relay");
        put(&near, 100);
        std::fs::File::options().write(true).open(&near).unwrap().set_modified(SystemTime::now() - Duration::from_secs(50)).unwrap();
        put(&dir.join("target/sandbox/tod-relay"), 50);
        assert!(sandbox_binary_from(&exe, "tod-relay").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod sweep_tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_arguments_lists_with_the_default_age() {
        let a = parse_sweep(v(&[])).unwrap();
        assert!(a.delete.is_empty());
        assert_eq!(a.min_age, tod_core::cloud_sync::provisioning::ORPHAN_MIN_AGE);
    }

    #[test]
    fn delete_takes_names_up_to_the_next_option() {
        let a = parse_sweep(v(&["--delete", "node-a", "node-b", "--min-age-hours", "2"])).unwrap();
        assert_eq!(a.delete, v(&["node-a", "node-b"]));
        assert_eq!(a.min_age, Duration::from_secs(7200));
        assert_eq!(parse_sweep(v(&["--min-age-hours=0.5"])).unwrap().min_age, Duration::from_secs(1800));
    }

    #[test]
    fn bad_input_is_an_error() {
        assert!(parse_sweep(v(&["--delete"])).is_err());
        assert!(parse_sweep(v(&["--delete", "--min-age-hours", "1"])).is_err());
        assert!(parse_sweep(v(&["--min-age-hours", "soon"])).is_err());
        assert!(parse_sweep(v(&["--min-age-hours", "-1"])).is_err());
        assert!(parse_sweep(v(&["node-a"])).is_err());
    }
}

#[cfg(test)]
mod cp_tests {
    use super::{local_target, parse_remote};
    use std::path::Path;

    #[test]
    fn the_remote_is_a_name_and_an_absolute_file_path() {
        assert_eq!(parse_remote("tod-x-1a2b3c:/tmp/a:b.txt").unwrap(), ("tod-x-1a2b3c", "/tmp/a:b.txt"));
        for bad in ["tod-x", ":/tmp/a", "tod-x:", "tod-x:tmp/a", "tod-x:/tmp/"] {
            assert!(parse_remote(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_local_directory_keeps_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(local_target(dir.path(), "/tmp/out.log").unwrap(), dir.path().join("out.log"));
        let file = dir.path().join("renamed.log");
        assert_eq!(local_target(&file, "/tmp/out.log").unwrap(), file);
        assert_eq!(local_target(Path::new("x"), "/a/b").unwrap(), Path::new("x"));
    }
}
