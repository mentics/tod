//! Cloud sandboxes (Blaxel) as tod uses them: the account and sandboxes in
//! `<data root>/sandboxes.toml`, signing in, making a sandbox ready, and
//! running commands in one. `tod-sandbox` (the user's tool) and the app both
//! go through here; the transport is `tod_sandbox`.
//!
//! A node's work runs in a sandbox of its own when its Files capability
//! (its own or an ancestor's) runs in sandboxes
//! ([`crate::fleet::DevContainerSetting::sandbox`]); the sandbox is made
//! from [`crate::fleet::SandboxFrom`] the first time the node needs it
//! ([`crate::fleet::provision`]) and deleted with [`Sandboxes::delete`] when
//! it is removed. Git runs there through
//! the relay ([`SandboxExec`]), agents run under the relay and are bridged to
//! this machine by `tod-sandbox agent`, and their `tod-cli` comes back
//! through the relay's tunnel to [`crate::fleet::cli_relay`].

use crate::credentials::{CredentialBackend, CredentialKind, CredentialStore};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tod_sandbox::blaxel::{Blaxel, NewSandbox};
use tod_sandbox::config::{self, Account, Config, Sandbox};
use tod_sandbox::provision::{self, Payload};
use tod_sandbox::relay;

pub use tod_sandbox::config::{AuthMode, DEFAULT_IMAGE};
pub use tod_sandbox::provision::{BakeRepo, TOD_CLI_PATH, TUNNEL_PORT, parse_bake_repos};

/// Installs what tod needs in any image (see `assets/sandbox/`).
pub fn bootstrap() -> &'static [u8] {
    tod_sandbox::provision::bootstrap_script()
}

/// The file that caches a `bl login` token.
const TOKEN_CACHE: &str = "sandbox-token.json";

/// The named credential a read-only service's token is kept under
/// (`tod-sandbox service token <name>`).
pub fn service_credential_account(name: &str) -> String {
    format!("service/{name}")
}

/// The account and sandboxes of one data root.
pub struct Sandboxes {
    pub root: PathBuf,
    pub config_path: PathBuf,
    pub config: Config,
    /// The file as it was when loaded or last saved: what [`Self::save`]
    /// measures this copy's changes against.
    saved: Config,
}

impl Sandboxes {
    pub fn load(root: &Path) -> Result<Self> {
        let config_path = root.join(config::FILE_NAME);
        let config = Config::load(&config_path)?;
        Ok(Self { root: root.to_path_buf(), config_path, saved: config.clone(), config })
    }

    /// Takes the goldens and their originals as the file has them now (another
    /// process may have refreshed one since this copy loaded), leaving this
    /// copy's other changes to be saved as they are.
    pub fn reload(&mut self) -> Result<()> {
        let disk = Config::load(&self.config_path)?;
        let (Some(now), Some(mine), Some(saved)) = (disk.blaxel, self.config.blaxel.as_mut(), self.saved.blaxel.as_mut()) else {
            return Ok(());
        };
        mine.goldens = now.goldens.clone();
        mine.golden_sources = now.golden_sources.clone();
        saved.goldens = now.goldens;
        saved.golden_sources = now.golden_sources;
        Ok(())
    }

    /// Saves what this copy changed since it was loaded (or last saved) onto
    /// the file as it is now, so another writer's entries (a `golden
    /// refresh` during a creation that takes minutes, another app on the
    /// root) are never put back to what this copy loaded; this copy then
    /// holds the merged result. See `Config::save_changes`.
    pub fn save(&mut self) -> Result<()> {
        let merged = self.config.save_changes(&self.saved, &self.config_path)?;
        self.saved = merged.clone();
        self.config = merged;
        Ok(())
    }

    /// The databases nodes may log in to through this machine, as declared.
    pub fn databases(&self) -> Result<Vec<tod_sandbox::database::Database>> {
        self.config.databases()
    }

    /// Declares `database` (replacing the one of its name) and saves.
    pub fn set_database(&mut self, database: tod_sandbox::database::Database) -> Result<()> {
        self.config.upsert_database(database)?;
        self.save()
    }

    /// Replaces the declared databases and saves; nothing changes if one is invalid.
    pub fn replace_databases(&mut self, databases: Vec<tod_sandbox::database::Database>) -> Result<()> {
        self.config.set_databases(databases)?;
        self.save()
    }

    /// Whether a credential was saved on this machine for the service.
    pub fn has_service_token(&self, name: &str) -> bool {
        self.credentials().has_named(&service_credential_account(name))
    }

    /// Keeps the service's credential, encrypted, on this machine.
    pub fn set_service_token(&self, name: &str, secret: &str) -> Result<()> {
        self.credentials()
            .set_named(&service_credential_account(name), secret)
            .map(|_| ())
            .map_err(|e| anyhow::anyhow!("save the credential for service {name}: {e}"))
    }

    /// Forgets the credential saved for the service.
    pub fn delete_service_token(&self, name: &str) {
        self.credentials().delete_named(&service_credential_account(name));
    }

    /// The read-only services nodes may use through this machine, as declared.
    pub fn services(&self) -> Result<Vec<tod_sandbox::service::Service>> {
        self.config.services()
    }

    /// Replaces the declared services and saves; nothing changes if one is invalid.
    pub fn replace_services(&mut self, services: Vec<tod_sandbox::service::Service>) -> Result<()> {
        self.config.set_services(services)?;
        self.save()
    }

    /// Declares `service` (replacing the one of its name) and saves.
    pub fn set_service(&mut self, service: tod_sandbox::service::Service) -> Result<()> {
        self.config.upsert_service(service)?;
        self.save()
    }

    /// Forgets the service of that name and saves; whether there was one.
    pub fn remove_service(&mut self, name: &str) -> Result<bool> {
        let removed = self.config.remove_service(name);
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Forgets the database of that name and saves; whether there was one.
    pub fn remove_database(&mut self, name: &str) -> Result<bool> {
        let removed = self.config.remove_database(name);
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Deletes a node's sandbox in Blaxel and forgets it here
    /// ([`Self::forget`]). The only way this layer deletes a node sandbox:
    /// it takes the [`Cleared`] that `provision::secure_sandbox_commits`
    /// returns, which nothing else can make, so a delete without the commit
    /// guard does not compile. (Goldens and `tod-sandbox delete` are not node
    /// sandboxes and call `Blaxel::delete` themselves.)
    pub fn delete(&mut self, bx: &Blaxel, cleared: &Cleared) -> Result<()> {
        delete_cleared(bx, cleared)?;
        self.forget(cleared.name())
    }

    /// Deletes a node sandbox the caller found asleep (`STANDBY`), with no
    /// guard: a sleeping sandbox holds nothing that was not already pushed or
    /// checkpointed before it slept, and the guard would wake it.
    pub fn delete_asleep(&mut self, bx: &Blaxel, name: &str) -> Result<()> {
        bx.delete_waiting_not_ready(name, tod_sandbox::blaxel::NOT_READY_WAIT)?;
        self.forget(name)
    }

    /// The one unguarded delete of a node sandbox: one this very call just
    /// made (forked or created seconds ago) that failed its own setup. Nothing
    /// has run a node's work in it, so no commit of the node's can be in it,
    /// and the guard (which needs the relay the failure may be about) would
    /// only keep a useless sandbox. Never for a sandbox that existed before.
    pub(super) fn delete_just_made(&mut self, bx: &Blaxel, name: &str) -> Result<()> {
        bx.delete_waiting_not_ready(name, tod_sandbox::blaxel::NOT_READY_WAIT)?;
        self.forget(name)
    }

    /// Drops the sandbox's entry (its URL, whether it has agents) from the
    /// config, as `tod-sandbox delete` does, so a deleted sandbox is not
    /// still listed as known.
    pub fn forget(&mut self, name: &str) -> Result<()> {
        forget(name);
        let before = self.config.sandboxes.len();
        self.config.sandboxes.retain(|s| s.name != name);
        if self.config.sandboxes.len() != before {
            self.save()?;
        }
        Ok(())
    }

    pub fn account(&self) -> Result<&Account> {
        self.config
            .blaxel
            .as_ref()
            .filter(|acct| !acct.workspace.trim().is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "cloud sandboxes are not set up: set the Blaxel workspace in \
                     Settings → Cloud sandboxes, or run `tod-sandbox setup`"
                )
            })
    }

    pub fn credentials(&self) -> CredentialStore {
        CredentialStore::from_data_root(&self.root)
    }

    pub fn token(&self) -> Result<String> {
        let acct = self.account()?;
        match acct.auth {
            AuthMode::ApiKey => self.credentials().get(CredentialKind::BlaxelApiKey).ok_or_else(|| {
                anyhow!(
                    "no Blaxel API key stored: enter one in Settings → Cloud sandboxes, \
                    or run `tod-sandbox setup --auth api-key`"
                )
            }),
            AuthMode::Bl => bl_token(&self.root, &acct.workspace),
        }
    }

    /// Forget a cached `bl` token (after signing in again).
    pub fn forget_token(&self) {
        let _ = std::fs::remove_file(self.root.join(TOKEN_CACHE));
    }

    pub fn blaxel(&self) -> Result<Blaxel> {
        Ok(Blaxel::new(self.account()?.workspace.clone(), self.token()?))
    }

    /// The sandbox's URL, from the config or else the control plane (neither
    /// wakes it).
    pub fn url(&mut self, bx: &Blaxel, name: &str) -> Result<String> {
        if let Some(url) = self.config.sandbox(name).and_then(|s| s.url.clone()) {
            return Ok(url);
        }
        let info = bx.get(name)?.ok_or_else(|| anyhow!("no sandbox named {name}"))?;
        let url = info
            .url
            .clone()
            .ok_or_else(|| anyhow!("sandbox {name} has no URL yet ({})", info.status))?;
        let mut entry = self.config.sandbox(name).cloned().unwrap_or(Sandbox {
            name: name.to_string(),
            image: info.image.clone(),
            url: None,
            agents: false,
        });
        entry.url = Some(url.clone());
        self.config.upsert(entry);
        self.save()?;
        Ok(url)
    }

    /// Make the sandbox ready for tod (idempotent; one round trip when it
    /// is) and return its URL. `progress` hears about each slow step.
    pub fn ensure(&mut self, bx: &Blaxel, name: &str, progress: &mut dyn FnMut(&str)) -> Result<String> {
        self.ensure_as(bx, name, provision::Mode::Install, progress)
    }

    /// [`Self::ensure`], with `mode` saying whether a sandbox that lacks tod's
    /// packages gets them installed (a plain image) or is only checked (a
    /// fork of a prepared sandbox).
    ///
    /// Refuses a node's sandbox (its `tod-kind` label) that is not already
    /// ready: only the node's own provisioning ([`Self::ensure_node_as`])
    /// installs into one, so a git or Files call on a half-made node sandbox
    /// never turns it into a plain one.
    pub fn ensure_as(
        &mut self,
        bx: &Blaxel,
        name: &str,
        mode: provision::Mode,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        self.ensure_inner(bx, name, mode, false, progress)
    }

    /// [`Self::ensure_as`] for the node's own provisioning of its sandbox.
    pub fn ensure_node_as(
        &mut self,
        bx: &Blaxel,
        name: &str,
        mode: provision::Mode,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        self.ensure_inner(bx, name, mode, true, progress)
    }

    fn ensure_inner(
        &mut self,
        bx: &Blaxel,
        name: &str,
        mode: provision::Mode,
        by_node: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        let info = bx.get(name)?.ok_or_else(|| anyhow!("no sandbox named {name}"))?;
        let info = if info.status == "DEPLOYED" {
            info
        } else {
            bx.wait_deployed(name, Duration::from_secs(180))?
        };
        let url = info.url.clone().unwrap_or_default();
        let node_kind = provision::is_node_kind(info.label("tod-kind"));
        let refuse = !by_node && mode != provision::Mode::ForceInstall && node_kind;
        if node_kind && mode != provision::Mode::ForceInstall {
            // A node's sandbox whose relay is down but whose node files are
            // there needs only its relay started with the supervisor's
            // environment. Done here, the one place every git, Files,
            // checkpoint and delete call makes a sandbox ready through, so
            // none of them is a dead end while the relay is down.
            let creds = self.node_credentials(Vec::new());
            let env = tod_sandbox::node::supervisor_env(&creds, self.claude_token_via());
            provision::revive_node_relay(bx, &url, &env, progress)
                .with_context(|| format!("start {name}'s relay again"))?;
        }
        let agents = self.config.sandbox(name).is_some_and(|s| s.agents);
        let relay_bin = relay_binary()?;
        let payload = payload(&relay_bin, agents);
        let started = Instant::now();
        let outcome = provision::ensure_with(bx, &url, &payload, mode, refuse.then_some(name), progress)
            .with_context(|| format!("make sandbox {name} ready for tod"))?;
        if outcome != provision::Outcome::AlreadyReady {
            progress(&format!("{name}: ready ({outcome:?}, {:.1}s)", started.elapsed().as_secs_f64()));
        }
        let mut entry = self.config.sandbox(name).cloned().unwrap_or(Sandbox {
            name: name.to_string(),
            image: info.image,
            url: None,
            agents,
        });
        if entry.url.as_deref() != Some(url.as_str()) {
            entry.url = Some(url.clone());
            self.config.upsert(entry);
            self.save()?;
        }
        Ok(url)
    }
}

/// What a new sandbox starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewSandboxSource {
    /// A cold start from an image; empty means the account's default. An
    /// image not built for Blaxel is wrapped first (a build on Blaxel, with
    /// `bl`).
    Image(String),
    /// A copy of another sandbox's current state (Blaxel's fork; not every
    /// workspace has it).
    Fork(String),
}

impl Sandboxes {
    /// The user's credentials for a node sandbox's proxy and agent
    /// launch, as autonomous nodes get them: GitHub, Linear, and the Claude
    /// subscription token from the credential store, with `custom` (the
    /// node's Environment secrets with hosts). There is no Blaxel token: no
    /// supervisor runs there. Reads the credential store (the OS keyring):
    /// never on the UI thread.
    pub fn node_credentials(&self, custom: Vec<tod_sandbox::node::CustomCredential>) -> tod_sandbox::node::NodeCredentials {
        let store = self.credentials();
        // The apps the user signed in to behind Cloudflare Access, then their own entries.
        let mut custom = custom;
        custom.extend(crate::cloudflare_access::credentials(&store));
        tod_sandbox::node::NodeCredentials {
            github_token: store.get(CredentialKind::GithubToken),
            linear_api_key: store.get(CredentialKind::LinearApiKey),
            blaxel_token: String::new(),
            claude_oauth_token: store.get(CredentialKind::ClaudeOauthToken),
            codex_api_key: (!self.config.codex_cached_sign_in)
                .then(|| store.get(CredentialKind::CodexCloudApiKey)).flatten(),
            codex_subscription_token: (!self.config.codex_cached_sign_in)
                .then(|| store.codex_cloud_subscription_token()).flatten(),
            custom,
        }
    }

    /// Where the Claude token goes (`claude_token_via`); the proxy by default.
    pub fn claude_token_via(&self) -> tod_sandbox::config::ClaudeTokenVia {
        self.config.blaxel.as_ref().map(|a| a.claude_token_via).unwrap_or_default()
    }

    /// Create a workspace sandbox `name` from `source` (`tod-sandbox create`
    /// and `fork`: a base or golden the user manages by hand, not a node's
    /// sandbox: those are made only by `provision::make_sandbox`), wait for
    /// it, and make it ready for tod. Returns its URL. Slow (seconds for a
    /// fork or a baked image, a minute or more when an image is wrapped and
    /// set up): never on the UI thread. `inherit_output` shows `bl`'s build
    /// output on this process's terminal; otherwise it is only reported on
    /// failure.
    pub fn create(
        &mut self,
        name: &str,
        source: &NewSandboxSource,
        agents: bool,
        inherit_output: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        validate_name(name)?;
        // Before anything is made: a sandbox cannot be used without it.
        relay_path()?;
        let acct = self.account()?.clone();
        let bx = self.blaxel()?;
        if let Some(info) = bx.get(name)?
            && info.status != "TERMINATED"
        {
            bail!("a sandbox named {name} already exists ({})", info.status);
        }
        let started = Instant::now();
        let source = match source {
            NewSandboxSource::Fork(name) if name == tod_sandbox::config::GOLDEN => bail!(
                "`{name}` stands for a repository's golden, and none is named here: fork the golden sandbox \
                 by its name (`tod-sandbox golden <owner/name>` prints it)"
            ),
            other => other,
        };
        let image = match source {
            NewSandboxSource::Image(image) => {
                let runtime_image = self.runtime_image(image, inherit_output, progress)?;
                let owner = acct.owner.as_deref().map(label_value).unwrap_or_default();
                let mut labels = vec![("tod", "1")];
                if !owner.is_empty() {
                    labels.push(("tod-owner", owner.as_str()));
                }
                progress(&format!("creating {name} from {runtime_image}…"));
                bx.create(&NewSandbox {
                    name,
                    image: &runtime_image,
                    region: &acct.region,
                    memory_mb: acct.memory_mb,
                    labels: &labels,
                    proxy: None,
                })?;
                runtime_image
            }
            NewSandboxSource::Fork(source) => {
                validate_name(source)?;
                let source_info = bx.get(source)?.ok_or_else(|| anyhow!("no sandbox named {source} to fork"))?;
                if let Some(why) = provision::fork_source_refusal(source, source_info.label("tod-kind")) {
                    bail!("{why}");
                }
                let image = source_info.image;
                progress(&format!("forking {source} into {name}…"));
                // A fork's proxy variables come back as an unresolved
                // `{{file(..)}}` template that curl, git, and npm reject; the
                // sandbox's local proxy (what a new sandbox gets) works.
                let proxy_env = "http://localhost:49152".to_string();
                bx.fork_with_envs(
                    source,
                    name,
                    &[("HTTPS_PROXY", proxy_env.clone()), ("HTTP_PROXY", proxy_env)],
                )?;
                image
            }
        };
        let info = bx.wait_deployed(name, Duration::from_secs(300))?;
        progress(&format!("{name}: deployed in {:.1}s", started.elapsed().as_secs_f64()));
        self.config.upsert(Sandbox { name: name.to_string(), image, url: info.url, agents });
        self.save()?;
        forget(name);
        let mode = match source {
            NewSandboxSource::Fork(_) => provision::Mode::Fork,
            NewSandboxSource::Image(_) => provision::Mode::Install,
        };
        // Blaxel copied the source's labels (a golden's kind and its
        // keep-when-idle=true); a plain fork is neither. Before anything uses
        // it, and under the same cleanup as a failed readying below.
        let relabelled = match source {
            NewSandboxSource::Fork(_) => bx
                .set_labels(name, &provision::plain_fork_labels())
                .and_then(|()| bx.wait_deployed(name, Duration::from_secs(300)).map(|_| ()))
                .with_context(|| format!("relabel the fork {name}")),
            NewSandboxSource::Image(_) => Ok(()),
        };
        match relabelled.and_then(|()| self.ensure_as(&bx, name, mode, progress)) {
            Ok(url) => Ok(url),
            Err(err) => {
                // Nothing has used it yet: leaving it would leak a sandbox
                // per attempt (each one costs money and clutters the list).
                let removed = match self.delete_just_made(&bx, name) {
                    Ok(()) => format!("{name} was deleted"),
                    Err(del) => format!("{name} could not be deleted either ({del:#}); `tod-sandbox delete {name}` removes it"),
                };
                Err(err.context(removed))
            }
        }
    }

    /// The image Blaxel runs for `image` (empty: the account's default): its
    /// own and workspace images as they are; any other is wrapped (a build on
    /// Blaxel with `bl`, which adds Blaxel's sandbox API) as
    /// `sandbox/tod-<image>:latest`, which is returned. Slow when it wraps.
    pub fn runtime_image(
        &mut self,
        image: &str,
        inherit_output: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        let acct = self.account()?.clone();
        let image = match image.trim() {
            "" => acct.default_image.as_str(),
            image => image,
        };
        if runs_as_is(image) {
            return Ok(image.to_string());
        }
        let wrapped = format!("tod-{}", label_value(short_image(image)));
        progress(&format!(
            "{image} is not built for Blaxel; wrapping it as sandbox/{wrapped} (adds Blaxel's sandbox API)…"
        ));
        let build = build_dir(&wrapped)?;
        let dir = build.path();
        std::fs::write(dir.join("Dockerfile"), provision::wrap_dockerfile(image))?;
        std::fs::write(dir.join("blaxel.toml"), provision::blaxel_toml(&wrapped, acct.memory_mb))?;
        self.bl_push(dir, inherit_output, progress)?;
        Ok(format!("sandbox/{wrapped}:latest"))
    }

    /// The sandbox the name `golden` stands for for `repo` (normalized as
    /// `cloud_nodes::normalize_repo` does): its entry in `[blaxel.goldens]`.
    /// `wsx-golden-*` stands for the newest sandbox with that prefix (the
    /// names carry a timestamp, so they sort oldest first).
    pub fn resolve_golden(&self, bx: &Blaxel, repo: &str) -> Result<String> {
        let setting = self.account()?.golden_for(repo).ok_or_else(|| {
            anyhow!(
                "no golden sandbox is set for {repo}: run `tod-sandbox golden refresh {repo}` to make one, or \
                 `tod-sandbox golden {repo} <sandbox>` to point at one"
            )
        })?;
        self.resolve_golden_setting(bx, setting)
    }

    pub fn resolve_golden_setting(&self, bx: &Blaxel, golden: &str) -> Result<String> {
        Ok(match golden.trim().strip_suffix('*') {
            Some(prefix) => {
                let all: Vec<_> = bx
                    .list()?
                    .into_iter()
                    .filter(|i| i.name.starts_with(prefix) && !matches!(i.status.as_str(), "TERMINATED" | "DELETING"))
                    .collect();
                // A golden is marked `ready` once it passed its checks; a
                // half-made one (left in place after a failure) is skipped
                // unless nothing is marked.
                let ready = all.iter().filter(|i| i.label("ready") == Some("true")).count();
                all.into_iter()
                    .filter(|i| ready == 0 || i.label("ready") == Some("true"))
                    .map(|i| i.name)
                    .max()
                    .ok_or_else(|| anyhow!("no sandbox named {prefix}* exists to be the golden"))?
            }
            None => golden.trim().to_string(),
        })
    }

    /// Builds `base_image` with tod's dependencies installed and `repos`
    /// cloned into it, as the workspace image `sandbox/<name>:latest`, which
    /// is returned. The build runs on Blaxel (see [`Self::bl_push`]).
    pub fn bake(
        &self,
        base_image: &str,
        name: &str,
        agents: bool,
        repos: &[provision::BakeRepo],
        inherit_output: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<String> {
        validate_name(name)?;
        let acct = self.account()?;
        let relay_bin = relay_binary()?;
        let payload = payload(&relay_bin, agents);
        let build = build_dir(name)?;
        let dir = build.path();
        std::fs::write(dir.join("Dockerfile"), provision::bake_dockerfile_with_repos(base_image, &payload, repos))?;
        std::fs::write(dir.join("bootstrap.sh"), bootstrap())?;
        std::fs::write(dir.join("tod-relay"), &relay_bin)?;
        std::fs::write(dir.join("tod-cli"), payload.tod_cli)?;
        std::fs::write(dir.join("blaxel.toml"), provision::blaxel_toml(name, acct.memory_mb))?;
        let with = match repos.len() {
            0 => String::new(),
            1 => " and 1 repository".to_string(),
            n => format!(" and {n} repositories"),
        };
        progress(&format!("baking {base_image} with tod's dependencies{with} into sandbox/{name}…"));
        self.bl_push(dir, inherit_output, progress)?;
        Ok(format!("sandbox/{name}:latest"))
    }

    /// Build `dir` (a Dockerfile and blaxel.toml) into the workspace's
    /// registry. The build runs on Blaxel; no local Docker is needed.
    pub fn bl_push(
        &self,
        dir: &Path,
        inherit_output: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let acct = self.account()?;
        let mut cmd = Command::new("bl");
        // `bl` does not find blaxel.toml through `-d` with a Windows path; run it there.
        // `--yes` keeps `bl` from its interactive "Deploy this image" picker, which
        // would otherwise take over the terminal after the push has succeeded.
        cmd.args(["-w", &acct.workspace, "push", "--skip-version-warning", "--yes"]).current_dir(dir);
        if acct.auth == AuthMode::ApiKey {
            cmd.env("BL_API_KEY", self.token()?).env("BL_WORKSPACE", &acct.workspace);
        }
        let missing = || {
            anyhow!(
                "building an image needs the Blaxel CLI (`bl`); \
                 see https://docs.blaxel.ai/cli-reference/introduction"
            )
        };
        let started = Instant::now();
        let (status, detail) = if inherit_output {
            (cmd.status().map_err(|_| missing())?, String::new())
        } else {
            no_window(&mut cmd);
            let out = cmd.output().map_err(|_| missing())?;
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = text.lines().collect();
            let tail = lines[lines.len().saturating_sub(15)..].join("\n");
            (out.status, tail)
        };
        if !status.success() {
            bail!(
                "`bl push` failed ({status}); the build context is in {}\n{detail}",
                dir.display()
            );
        }
        progress(&format!("built in {}s", started.elapsed().as_secs()));
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }
}

/// Why Blaxel's record of a sandbox says it can no longer run, if it does:
/// its deployment `status` or its running `state` is a terminal one. A
/// sandbox that expired can stay `DEPLOYED` for an hour while its `state`
/// already says so.
pub fn dead_reason(info: &tod_sandbox::blaxel::SandboxInfo) -> Option<String> {
    const DEAD: [&str; 6] = ["FAILED", "TERMINATED", "DELETING", "DELETED", "EXPIRED", "EXPIRING"];
    reason_among(info, &DEAD)
}

/// Whether the sandbox is **certainly** past running anything, so there is
/// nothing in it to inspect: [`dead_reason`] without `EXPIRING`, which is
/// still running (and holding its work) until its TTL ends. Only the commit
/// guard asks this; an expiring sandbox must be inspected.
pub fn is_past_inspection(info: &tod_sandbox::blaxel::SandboxInfo) -> bool {
    const PAST: [&str; 5] = ["FAILED", "TERMINATED", "DELETING", "DELETED", "EXPIRED"];
    reason_among(info, &PAST).is_some()
}

fn reason_among(info: &tod_sandbox::blaxel::SandboxInfo, states: &[&str]) -> Option<String> {
    let field = |what: &str, value: &str| {
        states.contains(&value.to_ascii_uppercase().as_str()).then(|| format!("sandbox {} has {what} {value}", info.name))
    };
    field("status", &info.status).or_else(|| info.state.as_deref().and_then(|state| field("state", state)))
}

/// Proof that the commit guard (`provision::secure_sandbox_commits`) ran for
/// the node sandbox `name` and passed. Only `provision` can make one, and
/// [`Sandboxes::delete`] / [`delete_cleared`] need one, so no node sandbox is
/// deleted without the guard.
#[derive(Debug)]
pub struct Cleared {
    name: String,
}

impl Cleared {
    pub(super) fn new(name: &str) -> Self {
        Self { name: name.to_string() }
    }

    /// The sandbox the guard cleared.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Deletes the node sandbox the guard cleared, in Blaxel only.
pub fn delete_cleared(bx: &Blaxel, cleared: &Cleared) -> Result<()> {
    bx.delete_waiting_not_ready(cleared.name(), tod_sandbox::blaxel::NOT_READY_WAIT)?;
    Ok(())
}

/// Whether a node sandbox's proxy was made with exactly the rules
/// `creds` gives now (its `tod-creds` label, a fingerprint of every rule
/// and secret; a sandbox from before the label counts as having none).
pub fn interactive_proxy_is_current(
    info: &tod_sandbox::blaxel::SandboxInfo,
    creds: &tod_sandbox::node::NodeCredentials,
    claude_via: tod_sandbox::config::ClaudeTokenVia,
) -> bool {
    info.label(tod_sandbox::node::CREDS_LABEL).unwrap_or("none")
        == tod_sandbox::node::credentials_fingerprint(creds, claude_via)
}

/// Whether `info`'s proxy was made with exactly `custom` (its `tod-env`
/// label; a sandbox from before the label counts as having none). For
/// autonomous nodes, whose proxy is made by `tod_sandbox::node::create`.
pub fn proxy_is_current(info: &tod_sandbox::blaxel::SandboxInfo, custom: &[tod_sandbox::node::CustomCredential]) -> bool {
    info.label(tod_sandbox::node::ENV_LABEL).unwrap_or("none") == tod_sandbox::node::env_fingerprint(custom)
}

/// A fresh directory to build an image in. It is removed, with everything in
/// it, when the returned guard is dropped, so the caller holds it for the
/// build's duration (success or error).
pub fn build_dir(name: &str) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(&format!("tod-sandbox-build-{name}-"))
        .tempdir()
        .with_context(|| format!("make a build directory for {name}"))
}

/// A label value Blaxel accepts: lowercase alphanumerics and dashes.
pub fn label_value(s: &str) -> String {
    let v: String = s
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    v.trim_matches('-').chars().take(63).collect()
}

/// `ubuntu:24.04` for `docker.io/library/ubuntu:24.04`, for naming images after it.
pub fn short_image(image: &str) -> &str {
    let image = image.strip_prefix("docker.io/").unwrap_or(image);
    image.strip_prefix("library/").unwrap_or(image)
}

/// Images Blaxel can run as they are: its own and ones built in the workspace.
pub fn runs_as_is(image: &str) -> bool {
    image.starts_with("blaxel/") || image.starts_with("sandbox/")
}

/// A sandbox in the workspace, for choosing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedSandbox {
    pub name: String,
    /// Whether it is running or in standby (`RUNNING`, `STANDBY`, …) when
    /// Blaxel says, else its deployment status (`DEPLOYED`, …).
    pub status: String,
    pub image: String,
    /// Who created it (the `tod-owner` label).
    pub owner: Option<String>,
    /// In this data root's `sandboxes.toml`.
    pub known: bool,
    /// The repository it holds (`owner/name`): its `tod-repo` label, or for
    /// the `golden` entry, the repository it is the golden of. A label that
    /// is not a repository is the error saying so.
    pub repo: std::result::Result<Option<String>, String>,
}

/// Every sandbox in the workspace, by name. Asks Blaxel (which does not wake
/// any): never on the UI thread.
pub fn list(root: &Path) -> Result<Vec<ListedSandbox>> {
    let sandboxes = Sandboxes::load(root)?;
    let mut all: Vec<ListedSandbox> = sandboxes
        .blaxel()?
        .list()?
        .into_iter()
        .filter(|info| !matches!(info.status.as_str(), "TERMINATED" | "DELETING"))
        // A node's sandbox is never a source to fork (`fork_source_refusal`).
        .filter(|info| !tod_sandbox::provision::is_node_kind(info.label("tod-kind")))
        .map(|info| ListedSandbox {
            status: info.state_or_status().to_string(),
            owner: info.label("tod-owner").map(str::to_string),
            known: sandboxes.config.sandbox(&info.name).is_some(),
            repo: tod_sandbox::golden::info_repo(&info).map_err(|err| format!("{err:#}")),
            name: info.name,
            image: info.image,
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    // The fixed name a node can fork, ahead of the sandboxes it stands for:
    // one per repository.
    let settings: Vec<(String, String)> =
        sandboxes.config.blaxel.as_ref().map(|a| a.goldens.clone().into_iter().collect()).unwrap_or_default();
    for (repo, golden) in settings.into_iter().rev() {
        all.insert(
            0,
            ListedSandbox {
                name: tod_sandbox::config::GOLDEN.to_string(),
                status: format!("for {repo}"),
                image: golden,
                owner: None,
                known: true,
                repo: Ok(Some(repo)),
            },
        );
    }
    Ok(all)
}

/// The tod-managed sandboxes with their billing state (see
/// [`tod_sandbox::vms`]), the golden one marked. Asks Blaxel: never on the UI
/// thread.
pub fn list_vms(root: &Path) -> Result<Vec<tod_sandbox::vms::Vm>> {
    let sandboxes = Sandboxes::load(root)?;
    let bx = sandboxes.blaxel()?;
    // No golden set is fine; one set that cannot be resolved is an error.
    let mut goldens = Vec::new();
    for setting in sandboxes.config.blaxel.as_ref().map(|a| a.goldens.values().cloned().collect::<Vec<_>>()).unwrap_or_default() {
        goldens.push(sandboxes.resolve_golden_setting(&bx, &setting)?);
    }
    tod_sandbox::vms::list_managed(&bx, &goldens)
}

/// The real sandbox a fork source names: `golden` is an alias for `repo`'s
/// golden ([`Sandboxes::resolve_golden`]; `repo` is a GitHub URL or
/// `owner/name`), any other name is itself. `golden` with no repository, or
/// a golden that cannot be resolved, is an error saying why, never the
/// literal name `golden` (no sandbox is called that). Asks Blaxel: never on
/// the UI thread.
pub fn resolve_fork_source(root: &Path, name: &str, repo: Option<&str>) -> Result<String> {
    fork_source_with(name, || {
        let repo = repo.ok_or_else(|| anyhow!("the location names no repository, so it is not known whose golden to fork"))?;
        let slug = crate::cloud_nodes::normalize_repo(repo).ok_or_else(|| anyhow!("{repo:?} is not a GitHub repository"))?;
        let sandboxes = Sandboxes::load(root)?;
        let bx = sandboxes.blaxel()?;
        sandboxes.resolve_golden(&bx, &slug)
    })
}

fn fork_source_with(name: &str, resolve_golden: impl FnOnce() -> Result<String>) -> Result<String> {
    if name != tod_sandbox::config::GOLDEN {
        return Ok(name.to_string());
    }
    resolve_golden().with_context(|| "resolve the golden sandbox that \"golden\" stands for".to_string())
}

/// The Blaxel workspace and the image new sandboxes start from, as set up
/// in this data root. Reads the file only.
pub fn account_settings(root: &Path) -> (String, String) {
    let acct = Sandboxes::load(root).ok().and_then(|s| s.config.blaxel);
    match acct {
        Some(acct) => (acct.workspace, acct.default_image),
        None => (String::new(), config::DEFAULT_IMAGE.to_string()),
    }
}

/// Record the workspace and the default image. How to sign in carries over
/// (an API key when nothing was set up). An empty image means Blaxel's base
/// image.
pub fn set_account_settings(root: &Path, workspace: &str, default_image: &str) -> Result<()> {
    let mut sandboxes = Sandboxes::load(root)?;
    let workspace = workspace.trim();
    let default_image = match default_image.trim() {
        "" => config::DEFAULT_IMAGE,
        image => image,
    };
    let previous = sandboxes.config.blaxel.take();
    let auth = previous.as_ref().map_or(AuthMode::ApiKey, |acct| acct.auth);
    let mut acct = match previous {
        // Clearing the workspace, or setting it again, keeps the rest.
        Some(acct) if workspace.is_empty() || acct.workspace.is_empty() || acct.workspace == workspace => acct,
        _ => Account { auth, ..Account::new(workspace) },
    };
    if acct.workspace != workspace {
        sandboxes.forget_token();
    }
    acct.workspace = workspace.to_string();
    acct.default_image = default_image.to_string();
    sandboxes.config.blaxel = Some(acct);
    sandboxes.save()
}

/// The machine and orchestrator settings of the Blaxel account
/// (`doc/redesign/settings.md`, Cloud sandboxes). Empty text means unset
/// where the account allows it (`owner`, `orchestrator_volume`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub region: String,
    pub memory_mb: u32,
    pub owner: String,
    pub scheduler: tod_sandbox::config::SchedulerKind,
    pub orchestrator: String,
    pub orchestrator_volume: String,
    pub claude_token_via: tod_sandbox::config::ClaudeTokenVia,
}

impl Default for Machine {
    fn default() -> Self {
        Self::of(&Account::new(""), tod_sandbox::config::SchedulerKind::default())
    }
}

impl Machine {
    fn of(acct: &Account, scheduler: tod_sandbox::config::SchedulerKind) -> Self {
        Self {
            region: acct.region.clone(),
            memory_mb: acct.memory_mb,
            owner: acct.owner.clone().unwrap_or_default(),
            scheduler,
            orchestrator: acct.orchestrator.clone(),
            orchestrator_volume: acct.orchestrator_volume.clone().unwrap_or_default(),
            claude_token_via: acct.claude_token_via,
        }
    }
}

/// The machine settings set up in this data root; the account's defaults when
/// there is none. Reads the file only.
pub fn machine_settings(root: &Path) -> Machine {
    let sandboxes = Sandboxes::load(root).ok();
    match sandboxes {
        Some(s) => match s.config.blaxel.as_ref() {
            Some(acct) => Machine::of(acct, s.config.scheduler),
            None => Machine { scheduler: s.config.scheduler, ..Machine::default() },
        },
        None => Machine::default(),
    }
}

/// Record the machine settings, refusing an empty region or orchestrator and a
/// memory under 1,024 MB. Needs a workspace set up, like the rest of the account.
pub fn set_machine_settings(root: &Path, machine: &Machine) -> Result<()> {
    if machine.region.trim().is_empty() {
        bail!("the region is empty");
    }
    if machine.orchestrator.trim().is_empty() {
        bail!("the orchestrator needs a name");
    }
    if machine.memory_mb < 1024 {
        bail!("memory is under 1,024 MB");
    }
    let mut sandboxes = Sandboxes::load(root)?;
    let scheduler = machine.scheduler;
    let Some(acct) = sandboxes.config.blaxel.as_mut() else {
        if machine == &Machine::default() {
            return Ok(());
        }
        bail!("set up a Blaxel workspace above first: these are kept with it");
    };
    let blank = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
    acct.region = machine.region.trim().to_string();
    acct.memory_mb = machine.memory_mb;
    acct.owner = blank(&machine.owner);
    acct.orchestrator = machine.orchestrator.trim().to_string();
    acct.orchestrator_volume = blank(&machine.orchestrator_volume);
    acct.claude_token_via = machine.claude_token_via;
    sandboxes.config.scheduler = scheduler;
    sandboxes.save()
}

/// The command redirects set up in this data root, as the Settings field
/// shows them: `COMMAND=PATH` entries joined by `; `. Reads the file only.
pub fn command_redirects(root: &Path) -> String {
    let acct = Sandboxes::load(root).ok().and_then(|s| s.config.blaxel);
    acct.map(|a| a.command_redirects.join("; ")).unwrap_or_default()
}

/// Records the command redirects (`COMMAND=PATH`, separated by `;` or new
/// lines; none clears them), refusing a bad entry before anything is saved.
/// True when they changed: only a golden refreshed (and a sandbox made) after
/// that has them. Needs a workspace set up, like the rest of the account.
pub fn set_command_redirects(root: &Path, text: &str) -> Result<bool> {
    let specs: Vec<String> = text.split([';', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    let parsed = tod_sandbox::config::CommandRedirect::parse_all(&specs)?;
    let specs: Vec<String> = parsed.iter().map(|r| format!("{}={}", r.command, r.path)).collect();
    let mut sandboxes = Sandboxes::load(root)?;
    let Some(acct) = sandboxes.config.blaxel.as_mut() else {
        if specs.is_empty() {
            return Ok(false);
        }
        bail!("set up a Blaxel workspace above first: command redirects are kept with it");
    };
    if acct.command_redirects == specs {
        return Ok(false);
    }
    acct.command_redirects = specs;
    sandboxes.save()?;
    Ok(true)
}

/// The repositories (`owner/name`) that have a golden sandbox of their own
/// in this data root: what a change to what sandboxes are given must refresh.
pub fn golden_repos(root: &Path) -> Vec<String> {
    Sandboxes::load(root)
        .ok()
        .and_then(|s| s.config.blaxel)
        .map(|a| a.goldens.keys().cloned().collect())
        .unwrap_or_default()
}

/// How this data root signs in to Blaxel (an API key when nothing is set up
/// yet). Reads the file only.
pub fn sign_in_mode(root: &Path) -> AuthMode {
    Sandboxes::load(root).ok().and_then(|s| s.config.blaxel).map_or(AuthMode::ApiKey, |acct| acct.auth)
}

/// Whether a Blaxel API key is stored. Reads the OS keyring, which can
/// prompt: never on the UI thread.
pub fn has_api_key(root: &Path) -> bool {
    CredentialStore::from_data_root(root).get(CredentialKind::BlaxelApiKey).is_some()
}

/// Where the Claude subscription token for autonomous nodes' sandboxes is
/// kept, if anywhere. Reads the OS keyring, which can prompt: never on the
/// UI thread.
pub fn claude_token_backend(root: &Path) -> Option<CredentialBackend> {
    CredentialStore::from_data_root(root).backend(CredentialKind::ClaudeOauthToken)
}

/// Store the Claude subscription token (from `claude setup-token`), as a kind
/// agents cannot read. Touches the keyring: never on the UI thread.
pub fn set_claude_token(root: &Path, token: &str) -> Result<CredentialBackend> {
    CredentialStore::from_data_root(root)
        .set(CredentialKind::ClaudeOauthToken, token)
        .map_err(|e| anyhow!("could not store the token: {e}"))
}

/// Forget the stored Claude subscription token. Returns where one is still
/// found (the environment tod was started from, which it cannot clear).
/// Touches the keyring: never on the UI thread.
pub fn clear_claude_token(root: &Path) -> Result<Option<CredentialBackend>> {
    let store = CredentialStore::from_data_root(root);
    store
        .delete(CredentialKind::ClaudeOauthToken)
        .map_err(|e| anyhow!("could not remove the token: {e}"))?;
    Ok(store.backend(CredentialKind::ClaudeOauthToken))
}

/// Sign in with `auth` from now on, storing `api_key` when one is given (in
/// the credential store, as a kind agents cannot read). Touches the keyring:
/// never on the UI thread.
pub fn set_sign_in(root: &Path, auth: AuthMode, api_key: Option<&str>) -> Result<()> {
    let mut sandboxes = Sandboxes::load(root)?;
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        sandboxes
            .credentials()
            .set(CredentialKind::BlaxelApiKey, key)
            .map_err(|e| anyhow!("could not store the API key: {e}"))?;
    }
    sandboxes.config.blaxel.get_or_insert_with(|| Account::new("")).auth = auth;
    sandboxes.forget_token();
    sandboxes.save()
}

/// Sign in and count the workspace's sandboxes, to show that the sign-in
/// works. Network, and maybe `bl`: never on the UI thread.
pub fn check_sign_in(root: &Path) -> Result<usize> {
    Ok(Sandboxes::load(root)?.blaxel()?.list()?.len())
}

/// A name for a new sandbox for the node `node_slug`.
pub fn suggested_name(node_slug: &str) -> String {
    let name: String = label_value(node_slug).chars().take(48).collect();
    let name = name.trim_matches('-');
    if name.is_empty() { "sandbox".into() } else { name.to_string() }
}

/// What gets installed into a sandbox.
pub fn payload(relay_bin: &[u8], agents: bool) -> Payload<'_> {
    Payload {
        bootstrap: bootstrap(),
        relay: relay_bin,
        tod_cli: crate::fleet::cli_relay::SHIM_SCRIPT.as_bytes(),
        agents,
    }
}

/// A `bl login` token, cached until five minutes before it expires (asking
/// `bl` costs a quarter second, and Zed and git connect often).
fn bl_token(root: &Path, workspace: &str) -> Result<String> {
    let cache = root.join(TOKEN_CACHE);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if let Ok(text) = std::fs::read_to_string(&cache) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if v["workspace"] == workspace {
                if let Some(token) = v["token"].as_str() {
                    if tod_sandbox::blaxel::jwt_expiry(token).is_some_and(|exp| exp > now + 300) {
                        return Ok(token.to_string());
                    }
                }
            }
        }
    }
    let mut command = Command::new("bl");
    command.args(["-w", workspace, "token", "--skip-version-warning"]);
    no_window(&mut command);
    let out = command.output().map_err(|_| {
        anyhow!(
            "signing in with `bl login` needs the Blaxel CLI (`bl`), which is not installed; \
            install it (https://docs.blaxel.ai/cli-reference/introduction), or sign in with \
            an API key in Settings → Cloud sandboxes"
        )
    })?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let token = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .last()
        .unwrap_or_default()
        .to_string();
    if !out.status.success() || token.is_empty() || token.contains(' ') {
        bail!(
            "could not get a Blaxel token; run `bl login {workspace}`, or sign in with an API \
            key in Settings → Cloud sandboxes ({})",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let _ = std::fs::write(&cache, serde_json::json!({ "workspace": workspace, "token": token }).to_string());
    Ok(token)
}

#[cfg(windows)]
pub(crate) fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn no_window(_command: &mut Command) {}

fn exe_dir() -> PathBuf {
    crate::install::program_dir().unwrap_or_default()
}

/// A tod executable installed next to the running one (`tod-sandbox`,
/// `tod-zed-shim`).
pub fn sibling_exe(name: &str) -> PathBuf {
    exe_dir().join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// The Linux relay binary: `TOD_RELAY_BIN`, the install's `sandbox/tod-relay`,
/// `target/sandbox/tod-relay` (built by `scripts/build-sandbox-binaries.sh`),
/// or, in a dev build, the cross-compiled one in `target/`.
pub fn relay_path() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("TOD_RELAY_BIN") {
        return Ok(PathBuf::from(p));
    }
    let dir = exe_dir();
    let installed = dir.join("sandbox").join("tod-relay");
    if installed.is_file() {
        return Ok(installed);
    }
    for ancestor in dir.ancestors() {
        // `scripts/build-sandbox-binaries.sh` builds every sandbox binary
        // (whichever way it managed to cross-compile it) into this one
        // directory, so prefer it over the raw per-target cargo output.
        let built = ancestor.join("sandbox").join("tod-relay");
        if built.is_file() {
            return Ok(built);
        }
        let dev = ancestor.join("x86_64-unknown-linux-musl").join("release").join("tod-relay");
        if dev.is_file() {
            return Ok(dev);
        }
    }
    bail!(
        "tod-relay not found ({}); build it with \
         `scripts/build-sandbox-binaries.sh` or \
         `cargo build --release -p tod-relay --target x86_64-unknown-linux-musl`",
        installed.display()
    )
}

pub fn relay_binary() -> Result<Vec<u8>> {
    let path = relay_path()?;
    std::fs::read(&path).with_context(|| format!("read {}", path.display()))
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(f)
}

/// Where a sandbox is reached, once this process has made sure it is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    pub url: String,
    pub token: String,
}

/// The data root the app's sandboxes are read from. Set once at startup by
/// the app (and in tests); `TOD_DATA_ROOT` otherwise.
static DATA_ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn set_data_root(root: &Path) {
    let _ = DATA_ROOT.set(root.to_path_buf());
}

fn data_root() -> Result<PathBuf> {
    if let Some(root) = DATA_ROOT.get() {
        return Ok(root.clone());
    }
    std::env::var_os("TOD_DATA_ROOT")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("no data root for cloud sandboxes"))
}

/// Sandboxes this process has made ready, with when.
type Ready = HashMap<String, (Connection, Instant)>;

fn ready() -> &'static Mutex<Ready> {
    static READY: OnceLock<Mutex<Ready>> = OnceLock::new();
    READY.get_or_init(Default::default)
}

/// The lock that serializes making sandbox `name` ready: the same one for the
/// same name, another for another.
fn ready_gate(name: &str) -> std::sync::Arc<Mutex<()>> {
    static GATES: OnceLock<Mutex<std::collections::HashMap<String, std::sync::Arc<Mutex<()>>>>> = OnceLock::new();
    GATES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(name.to_string())
        .or_default()
        .clone()
}

thread_local! {
    static NODE_PROVISIONING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Marks the current thread as a node's own provisioning (`ensure_supervisor`,
/// which Start and Reset environment run) while alive: [`connect`] then makes
/// the node's sandbox ready the way that provisioning may (installing into
/// it), instead of refusing it as a plain provisioning would. Without this the
/// provisioning's own first git call on a node's sandbox whose relay is down
/// was refused, so nothing could ever set it up again.
pub struct NodeProvisioningScope(());

impl NodeProvisioningScope {
    pub fn enter() -> Self {
        NODE_PROVISIONING.with(|c| c.set(c.get() + 1));
        Self(())
    }
}

impl Drop for NodeProvisioningScope {
    fn drop(&mut self) {
        NODE_PROVISIONING.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Whether this thread is inside a [`NodeProvisioningScope`].
pub fn node_provisioning_active() -> bool {
    NODE_PROVISIONING.with(|c| c.get() > 0)
}

/// How long a check that a sandbox is ready stands (its relay could restart
/// after that, and a token expires).
const READY_TTL: Duration = Duration::from_secs(600);

/// The sandbox `name`, made ready for tod. Cached for a while, so a burst of
/// git commands costs one check. Talks to Blaxel: never on the UI thread.
pub fn connect(name: &str) -> Result<Connection> {
    let cached = |name: &str| {
        ready().lock().expect("sandbox cache").get(name).filter(|(_, at)| at.elapsed() < READY_TTL).map(|(conn, _)| conn.clone())
    };
    if let Some(conn) = cached(name) {
        return Ok(conn);
    }
    // One caller at a time makes a sandbox ready: they all upload the relay to
    // the same `/opt/tod/tod-relay.new` and move it into place, so three at
    // once (three nodes' sandboxes replaced together, each asking the same
    // golden for its git remote) leave the others without a file to move.
    let gate = ready_gate(name);
    let _one_at_a_time = gate.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(conn) = cached(name) {
        return Ok(conn);
    }
    let mut sandboxes = Sandboxes::load(&data_root()?)?;
    let bx = sandboxes.blaxel()?;
    let mut say = |m: &str| tracing::info!(sandbox = name, "{m}");
    // A node's own provisioning may install into its node's sandbox; any
    // other caller only revives its relay or is refused with the way out.
    let url = if node_provisioning_active() {
        sandboxes.ensure_node_as(&bx, name, provision::Mode::Install, &mut say)?
    } else {
        sandboxes.ensure(&bx, name, &mut say)?
    };
    let conn = Connection { url, token: bx.token().to_string() };
    ready()
        .lock()
        .expect("sandbox cache")
        .insert(name.to_string(), (conn.clone(), Instant::now()));
    Ok(conn)
}

/// Drops the cached readiness of `name` (it is gone).
pub fn forget_cached(name: &str) {
    forget(name)
}

fn forget(name: &str) {
    ready().lock().expect("sandbox cache").remove(name);
}

/// Runs commands in a sandbox through its relay, the way a process tod
/// started there would.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxExec {
    pub name: String,
}

impl SandboxExec {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    /// Run `program args…` in `dir` and collect its output. A relay that
    /// cannot be reached is made ready again, once.
    pub fn output(&self, dir: &str, program: &str, args: &[&str]) -> Result<Output> {
        self.output_within(Duration::from_secs(600), dir, program, args)
    }

    /// [`Self::output`], giving up after `limit` for a call that should be
    /// quick, so a wedged relay or a command that never finishes is an error
    /// the caller can show rather than a wait of minutes. A timeout is not
    /// retried.
    pub fn output_within(&self, limit: Duration, dir: &str, program: &str, args: &[&str]) -> Result<Output> {
        let mut cmd = format!("cd {} && exec {}", relay::shell_quote(dir), relay::shell_quote(program));
        for arg in args {
            cmd.push(' ');
            cmd.push_str(&relay::shell_quote(arg));
        }
        let timed_out = || format!("timed out after {}s in sandbox {}: {program}", limit.as_secs(), self.name);
        let run = |conn: &Connection| {
            block_on(async {
                tokio::time::timeout(limit, relay::run_capture(&relay::ws_url(&conn.url, "/exec"), &conn.token, &cmd))
                    .await
                    .map_err(|_| anyhow!(timed_out()))?
            })
        };
        let conn = connect(&self.name)?;
        let started = Instant::now();
        let (code, stdout, stderr) = match run(&conn) {
            Ok(result) => result,
            Err(err) if started.elapsed() >= limit => return Err(err),
            Err(_) => {
                forget(&self.name);
                run(&connect(&self.name)?)?
            }
        };
        Ok(Output { status: exit_status(code), stdout, stderr: stderr.into_bytes() })
    }

    /// Writes a file in one go through Blaxel's filesystem API: gzipped here,
    /// sent in 4 MB parts, unpacked and renamed into place in the sandbox (so
    /// a cut-off copy is never at `path`). One round trip per part, where a
    /// command per few KB cost one process and one relay call each.
    pub fn upload_compressed(&self, path: &str, bytes: &[u8], mode: &str) -> Result<()> {
        let conn = connect(&self.name)?;
        let bx = Sandboxes::load(&data_root()?)?.blaxel()?;
        bx.upload_large_compressed(&conn.url, path, bytes, mode)
            .with_context(|| format!("upload {path} to sandbox {}", self.name))
    }

    /// Copies the file at `path` in the sandbox to `local` on this machine,
    /// byte for byte, through Blaxel's filesystem API; a copy cut off part
    /// way is never at `local`. Returns how many bytes it copied.
    pub fn download_to_file(&self, path: &str, local: &std::path::Path) -> Result<u64> {
        let conn = connect(&self.name)?;
        let bx = Sandboxes::load(&data_root()?)?.blaxel()?;
        bx.download_to_file(&conn.url, path, local)
            .with_context(|| format!("download {path} from sandbox {} to {}", self.name, local.display()))
    }

    /// Whether `path` is a directory in the sandbox.
    pub fn is_dir(&self, path: &str) -> Result<bool> {
        Ok(self.output("/", "test", &["-d", path])?.status.success())
    }

    /// Where `program` is in the sandbox: on the relay's `PATH`, else on the
    /// one a login shell sets up.
    pub fn find_program(&self, program: &str) -> Result<Option<String>> {
        const FIND: &str = r#"command -v "$1""#;
        for (shell, flag) in [("sh", "-c"), ("sh", "-lc")] {
            let Ok(out) = self.output("/", shell, &[flag, FIND, shell, program]) else {
                continue;
            };
            if !out.status.success() {
                continue;
            }
            let found = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .rfind(|line| line.starts_with('/'))
                .map(str::to_string);
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }
}

#[cfg(unix)]
fn exit_status(code: i32) -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    std::process::ExitStatus::from_raw((code & 0xff) << 8)
}

#[cfg(windows)]
fn exit_status(code: i32) -> std::process::ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(code as u32)
}

/// The sandboxes this data root knows, for choosing one. Reads the file only.
pub fn known(root: &Path) -> Vec<String> {
    Sandboxes::load(root)
        .map(|s| s.config.sandboxes.iter().map(|s| s.name.clone()).collect())
        .unwrap_or_default()
}

/// A sandbox name is written into URLs and shell commands, so only Blaxel's
/// own name characters are accepted.
pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-');
    if !ok {
        bail!("sandbox names are lowercase letters, digits, and dashes (at most 128): {name:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_node_provisioning_scope_is_per_thread_and_nests() {
        use super::{NodeProvisioningScope, node_provisioning_active};
        assert!(!node_provisioning_active());
        let outer = NodeProvisioningScope::enter();
        let inner = NodeProvisioningScope::enter();
        assert!(node_provisioning_active());
        assert!(!std::thread::spawn(node_provisioning_active).join().unwrap(), "another thread is not in it");
        drop(inner);
        assert!(node_provisioning_active(), "the outer scope still holds");
        drop(outer);
        assert!(!node_provisioning_active());
    }

    #[test]
    fn saves_at_once_each_write_a_whole_file_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(tod_sandbox::config::FILE_NAME);
        std::thread::scope(|s| {
            for i in 0..8 {
                let path = path.clone();
                s.spawn(move || {
                    let mut config = tod_sandbox::config::Config::default();
                    config.upsert(tod_sandbox::config::Sandbox {
                        name: format!("sb-{i}"),
                        image: "img".into(),
                        url: None,
                        agents: false,
                    });
                    for _ in 0..20 {
                        config.save(&path).unwrap();
                    }
                });
            }
        });
        let loaded = tod_sandbox::config::Config::load(&path).unwrap();
        assert_eq!(loaded.sandboxes.len(), 1);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    }

    #[test]
    fn the_golden_alias_is_resolved_not_looked_up_as_a_sandbox_name() {
        use super::fork_source_with;
        assert_eq!(
            fork_source_with("golden", || Ok("wsx-golden-2026".into())).unwrap(),
            "wsx-golden-2026"
        );
        assert_eq!(fork_source_with("other", || panic!("not an alias")).unwrap(), "other");
        let err = fork_source_with("golden", || Err(anyhow!("no golden sandbox is set"))).unwrap_err();
        assert!(format!("{err:#}").contains("no golden sandbox is set"), "{err:#}");
    }

    #[test]
    fn an_interactive_proxy_is_current_only_with_all_its_credentials() {
        use tod_sandbox::config::ClaudeTokenVia::Proxy;
        use tod_sandbox::node::{CREDS_LABEL, NodeCredentials, credentials_fingerprint};
        let creds = NodeCredentials {
            github_token: Some("ghp_a".into()),
            claude_oauth_token: Some("sk-ant-oat01-a".into()),
            ..Default::default()
        };
        let mut info = tod_sandbox::blaxel::SandboxInfo {
            name: "tod-x".into(),
            status: "DEPLOYED".into(),
            state: None,
            url: None,
            image: String::new(),
            labels: Vec::new(),
            volumes: Vec::new(),
            node_env: Vec::new(),
        };
        assert!(interactive_proxy_is_current(&info, &NodeCredentials::default(), Proxy));
        assert!(!interactive_proxy_is_current(&info, &creds, Proxy), "no label, but credentials now");
        info.labels = vec![(CREDS_LABEL.to_string(), credentials_fingerprint(&creds, Proxy))];
        assert!(interactive_proxy_is_current(&info, &creds, Proxy));
        let changed = NodeCredentials { claude_oauth_token: Some("sk-ant-oat01-b".into()), ..creds.clone() };
        assert!(!interactive_proxy_is_current(&info, &changed, Proxy));
        let added = NodeCredentials { linear_api_key: Some("lin".into()), ..creds };
        assert!(!interactive_proxy_is_current(&info, &added, Proxy));
    }

    #[test]
    fn an_interactive_sandbox_proxy_is_current_only_with_its_credentials() {
        use tod_sandbox::node::{CustomCredential, ENV_LABEL, custom_proxy_rules, env_fingerprint, proxy_spec};
        let cred = CustomCredential {
            name: "growth-book".into(),
            hosts: vec!["api.growthbook.io".into()],
            header: "Authorization".into(),
            template: "Bearer {value}".into(),
            secret_value: "sekrit".into(),
        };
        let mut info = tod_sandbox::blaxel::SandboxInfo {
            name: "tod-x".into(),
            status: "DEPLOYED".into(),
            state: None,
            url: None,
            image: String::new(),
            labels: Vec::new(),
            volumes: Vec::new(),
            node_env: Vec::new(),
        };
        assert!(proxy_is_current(&info, &[]), "a sandbox with no label has no credentials");
        assert!(!proxy_is_current(&info, std::slice::from_ref(&cred)));
        info.labels = vec![(ENV_LABEL.to_string(), env_fingerprint(std::slice::from_ref(&cred)))];
        assert!(proxy_is_current(&info, std::slice::from_ref(&cred)));
        // The proxy holds only the Environment's rule, secret out of the headers.
        let spec = proxy_spec(&custom_proxy_rules(std::slice::from_ref(&cred)));
        let routing = spec["routing"].as_array().unwrap();
        assert_eq!(routing.len(), 1);
        assert_eq!(routing[0]["destinations"][0], "api.growthbook.io");
        assert_eq!(routing[0]["headers"]["Authorization"], "Bearer {{SECRET:env_growth_book}}");
        assert_eq!(routing[0]["secrets"]["env_growth_book"], "sekrit");
    }

    use super::*;

    #[test]
    fn suggested_names_are_valid() {
        for slug in ["fix-login", "Big Task: v2!", "", "---", &"x".repeat(80)] {
            let name = suggested_name(slug);
            assert!(validate_name(&name).is_ok(), "{slug:?} -> {name:?}");
        }
        assert_eq!(suggested_name("fix-login"), "fix-login");
    }

    #[test]
    fn a_creation_that_takes_minutes_does_not_put_back_a_golden_changed_meanwhile() {
        let root = tod_test_util::scratch_dir(format!("tod-sbx-race-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut seed = Sandboxes::load(&root).unwrap();
        seed.config.blaxel = Some(Account::new("w"));
        seed.config.blaxel.as_mut().unwrap().set_golden("a/b", "golden-old");
        seed.save().unwrap();

        // The creator loads; `golden refresh` (another Sandboxes, as another process) changes the golden.
        let mut creator = Sandboxes::load(&root).unwrap();
        let mut refresher = Sandboxes::load(&root).unwrap();
        refresher.config.blaxel.as_mut().unwrap().set_golden("a/b", "golden-new");
        refresher.save().unwrap();

        creator.config.upsert(config::Sandbox { name: "tod-x-abc123".into(), image: "i".into(), url: None, agents: true });
        creator.save().unwrap();

        let back = Sandboxes::load(&root).unwrap();
        assert_eq!(back.config.blaxel.as_ref().unwrap().goldens.get("a/b").map(String::as_str), Some("golden-new"));
        assert!(back.config.sandbox("tod-x-abc123").is_some());
        // The creator now sees the refreshed golden too.
        assert_eq!(creator.config.blaxel.as_ref().unwrap().goldens.get("a/b").map(String::as_str), Some("golden-new"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_forgotten_sandbox_leaves_the_config() {
        let root = tod_test_util::scratch_dir(format!("tod-sbx-forget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut sandboxes = Sandboxes::load(&root).unwrap();
        for name in ["keep", "node-x"] {
            sandboxes.config.upsert(config::Sandbox {
                name: name.into(),
                image: "img".into(),
                url: Some(format!("https://{name}")),
                agents: false,
            });
        }
        sandboxes.save().unwrap();
        sandboxes.forget("node-x").unwrap();
        sandboxes.forget("never-known").unwrap();
        let names: Vec<_> = Sandboxes::load(&root).unwrap().config.sandboxes.into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["keep"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn command_redirects_round_trip_and_say_when_they_changed() {
        let root = tod_test_util::scratch_dir(format!("tod-redirects-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // Nothing to clear without an account; a redirect needs one.
        assert!(!set_command_redirects(&root, "").unwrap());
        assert!(set_command_redirects(&root, "a=/b").is_err());
        set_account_settings(&root, "team", "").unwrap();
        assert!(set_command_redirects(&root, " db-query = /usr/local/bin/db-query ;\nx=/y").unwrap());
        assert_eq!(command_redirects(&root), "db-query=/usr/local/bin/db-query; x=/y");
        assert!(!set_command_redirects(&root, "db-query=/usr/local/bin/db-query; x=/y").unwrap());
        assert!(set_command_redirects(&root, "bad").is_err());
        assert_eq!(command_redirects(&root), "db-query=/usr/local/bin/db-query; x=/y");
        assert!(set_command_redirects(&root, "").unwrap());
        assert_eq!(command_redirects(&root), "");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn account_settings_round_trip() {
        let root = tod_test_util::scratch_dir(format!("tod-sbx-acct-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(account_settings(&root), (String::new(), config::DEFAULT_IMAGE.to_string()));
        assert!(Sandboxes::load(&root).unwrap().account().is_err());
        set_account_settings(&root, " team ", "sandbox/baked:latest").unwrap();
        // Nothing set up before: an API key.
        assert_eq!(sign_in_mode(&root), AuthMode::ApiKey);
        assert_eq!(account_settings(&root), ("team".into(), "sandbox/baked:latest".into()));
        // An empty image goes back to the default; the account stays.
        set_account_settings(&root, "team", "").unwrap();
        assert_eq!(account_settings(&root).1, config::DEFAULT_IMAGE);
        assert_eq!(Sandboxes::load(&root).unwrap().account().unwrap().workspace, "team");
        // No workspace is not set up, whatever else is there.
        set_account_settings(&root, "", "x").unwrap();
        assert!(Sandboxes::load(&root).unwrap().account().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exit_codes_round_trip() {
        assert_eq!(exit_status(0).code(), Some(0));
        assert_eq!(exit_status(3).code(), Some(3));
        assert!(!exit_status(128).success());
    }

    #[test]
    fn names_are_checked() {
        assert!(validate_name("tod-dev-1").is_ok());
        assert!(validate_name(&"a".repeat(128)).is_ok());
        assert!(validate_name(&"a".repeat(129)).is_err());
        for bad in ["", "-x", "Dev", "a b", "a;b", "a/b"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    /// Against a real sandbox: `TOD_TEST_SANDBOX` (its name) and
    /// `TOD_TEST_SANDBOX_ROOT` (a data root set up with `tod-sandbox setup`),
    /// with `tod-sandbox` and `tod-cli` built. Git runs there through the
    /// relay, and an agent started the way the app starts one reaches this
    /// machine's `tod-cli` through the tunnel.
    #[test]
    fn a_sandbox_runs_git_and_bridges_an_agent_with_tod_cli() {
        use crate::fleet::{Workdir, cli_relay};
        use std::io::{BufRead, BufReader, Write};

        let (Ok(name), Ok(root)) = (
            std::env::var("TOD_TEST_SANDBOX"),
            std::env::var("TOD_TEST_SANDBOX_ROOT"),
        ) else {
            eprintln!("skipped: set TOD_TEST_SANDBOX and TOD_TEST_SANDBOX_ROOT");
            return;
        };
        let root = std::fs::canonicalize(root).unwrap();
        set_data_root(&root);

        let repo = "/root/tod-e2e-repo";
        let exec = SandboxExec::new(&name);
        let setup = format!(
            "rm -rf {repo} && mkdir -p {repo} && cd {repo} && git init -q -b main \
             && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init"
        );
        let out = exec.output("/", "sh", &["-c", &setup]).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let dir = Workdir::sandbox(&name, repo);
        let top = dir.output("git", &["rev-parse", "--show-toplevel"]).unwrap();
        assert_eq!(String::from_utf8_lossy(&top.stdout).trim(), repo);

        // The built binaries: in a directory above this test's.
        let exe_name = |n: &str| format!("{n}{}", std::env::consts::EXE_SUFFIX);
        let test_exe = std::env::current_exe().unwrap();
        let bin_dir = test_exe
            .ancestors()
            .find(|dir| dir.join(exe_name("tod-sandbox")).is_file())
            .expect("build tod-sandbox and tod-cli first")
            .to_path_buf();
        let exe = |n: &str| bin_dir.join(exe_name(n));
        let relay = cli_relay::start(root.clone(), exe("tod-cli")).unwrap();
        let launch = tod_agent::sandbox::SandboxLaunch {
            launcher: exe("tod-sandbox"),
            data_root: root.clone(),
            sandbox: name.clone(),
            directory: repo.into(),
            env: vec![("TOD_E2E".into(), "yes".into())],
            cli_relay: relay.env(),
        };
        // How the provider finds the agent to start there.
        assert!(launch.find_program(&["sh"]).unwrap().is_some_and(|p| p.starts_with('/')));
        assert_eq!(launch.find_program(&["no-such-program-tod"]).unwrap(), None);
        let script = r#"while read -r line; do printf 'cli:%s\n' "$(tod-cli help 2>&1 | head -1)"; echo "got $line $TOD_E2E $(pwd)"; done"#;
        let mut child = launch
            .agent_command("sh", &["-c".into(), script.into()], &[])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "hello").unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let cli = lines.next().unwrap().unwrap();
        let got = lines.next().unwrap().unwrap();
        assert_eq!(got, format!("got hello yes {repo}"));
        assert!(cli.starts_with("cli:") && cli.contains("tod-cli"), "{cli}");
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn the_payload_carries_the_tod_cli_script() {
        let p = payload(b"relay", true);
        assert!(std::str::from_utf8(p.tod_cli).unwrap().contains("tod-cli-relay 1"));
        assert_ne!(p.manifest(), payload(b"relay", false).manifest());
    }
}


#[cfg(test)]
mod ready_gate_tests {
    use super::ready_gate;
    use std::sync::Arc;

    #[test]
    fn one_gate_per_sandbox_name() {
        assert!(Arc::ptr_eq(&ready_gate("a"), &ready_gate("a")), "callers for one sandbox share a gate");
        assert!(!Arc::ptr_eq(&ready_gate("a"), &ready_gate("b")), "another sandbox has its own");
    }

    #[test]
    fn a_second_caller_waits_for_the_first() {
        let first = ready_gate("c");
        let held = first.lock().unwrap();
        let second = ready_gate("c");
        assert!(second.try_lock().is_err(), "the gate is taken while a caller makes the sandbox ready");
        drop(held);
        assert!(second.try_lock().is_ok());
    }
}

#[cfg(test)]
mod machine_settings_tests {
    use super::*;

    #[test]
    fn the_machine_settings_are_kept_with_the_account_and_refused_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(machine_settings(root), Machine::default());
        let mut machine = Machine { region: "us-pdx-1".into(), memory_mb: 8192, ..Machine::default() };
        assert!(set_machine_settings(root, &machine).unwrap_err().to_string().contains("workspace"));
        set_account_settings(root, "acme", "").unwrap();
        machine.scheduler = tod_sandbox::config::SchedulerKind::Blaxel;
        machine.orchestrator_volume = "orch-data".into();
        machine.claude_token_via = tod_sandbox::config::ClaudeTokenVia::Env;
        set_machine_settings(root, &machine).unwrap();
        assert_eq!(machine_settings(root), machine);
        machine.orchestrator_volume = String::new();
        machine.owner = String::new();
        set_machine_settings(root, &machine).unwrap();
        assert_eq!(machine_settings(root), machine, "an empty volume or owner is unset");
        assert!(set_machine_settings(root, &Machine { memory_mb: 512, ..machine.clone() }).is_err());
        assert!(set_machine_settings(root, &Machine { region: " ".into(), ..machine }).is_err());
    }
}
