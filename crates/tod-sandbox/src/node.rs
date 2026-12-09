//! An autonomous node's own sandbox: created with proxy rules that inject the
//! user's credentials, then given the node's branch, the relay, the HTTP
//! `tod-cli` shim, and the supervisor.
//!
//! This crate is a leaf: the caller reads the user's `CredentialStore` and
//! passes the values in ([`NodeCredentials`]); they go only into the
//! sandbox's proxy rules, never into its environment or files. The one
//! exception is the Claude subscription token with
//! [`ClaudeTokenVia::Env`], which goes into the supervisor's environment
//! alone ([`supervisor_env`]).
//!
//! Design: `doc/cloud-sandboxes/autonomous-nodes.md` (Credentials).

use crate::blaxel::{Blaxel, RELAY_PORT};
pub use crate::config::{ClaudeTokenVia, SchedulerKind};
use crate::provision::{MANIFEST_PATH, RELAY_PATH, RELAY_PROCESS, TOD_CLI_PATH, TOD_DIR, node_manifest};
use crate::relay::shell_quote;
use anyhow::{Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::path::Path;

/// Where the supervisor is installed in a node's sandbox.
pub const SUPERVISOR_PATH: &str = "/opt/tod/tod-supervisor";
/// The supervisor's name in the sandbox's process API.
pub const SUPERVISOR_PROCESS: &str = "tod-supervisor";
/// Where the node's repository is cloned when the sandbox has no checkout.
pub const WORKSPACE_DIR: &str = "/workspace/repo";
/// Where a sandbox forked from a golden already has the repository (and its
/// submodules), so nothing is cloned.
pub const FORKED_WORKSPACE_DIR: &str = "/workspace";
/// A shell expression for the node's checkout in its sandbox: [`WORKSPACE_DIR`]
/// when it is a checkout, else [`FORKED_WORKSPACE_DIR`]. The relay's and the
/// supervisor's defaults (`tod-relay`, `tod-supervisor`) pick the same way.
pub const WORKSPACE_PROBE: &str =
    "$(if [ -d /workspace/repo/.git ]; then echo /workspace/repo; else echo /workspace; fi)";
/// What `gh` sees as its token; the proxy replaces the header it sends.
pub const GH_TOKEN_PLACEHOLDER: &str = "placeholder-injected-by-proxy";
/// Set to [`GITHUB_AUTH_PROXY`] in a node's sandbox whose proxy injects the
/// user's GitHub token: tod's own GitHub client (`tod_store::github`) then
/// sends no token of its own, through the proxy, trusting its CA.
pub const GITHUB_AUTH_ENV: &str = "TOD_GITHUB_AUTH";
pub const GITHUB_AUTH_PROXY: &str = "proxy";

/// Set to `1` in a node's sandbox whose proxy adds credentials to requests
/// for the hosts of the node's Environment secrets. A script that would
/// otherwise insist on a key in its environment (`ddapi`) sends none and lets
/// the proxy authenticate. Not tied to any one service.
pub const PROXY_AUTH_ENV: &str = "PROXY_AUTH";
/// Set to this in the orchestrator's process: its proxy holds one GitHub
/// token per name ([`keyed_secrets_spec`]) and the client chooses one per
/// repository by sending its placeholder ([`secret_placeholder`]).
pub const GITHUB_AUTH_ROUTED: &str = "routed";
/// Where the real `tod-cli` is installed in a node's sandbox, beside the
/// HTTP shim at `TOD_CLI_PATH`: the shim runs the nouns that reach GitHub
/// with it (`tod_store::fleet::cli_relay::HTTP_SHIM_SCRIPT`).
pub const LOCAL_CLI_PATH: &str = "/opt/tod/tod-cli-local";
/// Where tod's `db-query` is installed in a node's sandbox
/// (`assets/sandbox/db-query.sh`), linked as `/usr/local/bin/db-query`: the
/// workspace's own script needs the aws CLI to sign a prod login, which a
/// sandbox never has, so this one gets the login from `tod-cli db`.
pub const DB_QUERY_PATH: &str = "/opt/tod/bin/db-query";
/// The script installed at [`DB_QUERY_PATH`].
pub const DB_QUERY_SHIM: &str = include_str!("../../../assets/sandbox/db-query.sh");
/// The supervisor keeps its copy of the user's database in
/// `<this>/<node>` (its default `--state-dir`).
pub const SUPERVISOR_STATE_ROOT: &str = "/var/lib/tod-supervisor";
/// What Claude Code sees as `CLAUDE_CODE_OAUTH_TOKEN` with
/// [`ClaudeTokenVia::Proxy`], so it believes it is signed in; the proxy
/// replaces the `Authorization` header it sends to `api.anthropic.com`.
pub const CLAUDE_TOKEN_PLACEHOLDER: &str = "sk-ant-oat01-placeholder-injected-by-proxy";
/// The variable Claude Code reads its subscription token from.
pub const CLAUDE_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// The relay takes each `TOD_SUPERVISOR_ENV_<NAME>` out of its own
/// environment and gives it to the supervisor it starts, as `<NAME>`
/// (`tod-relay`'s `SUPERVISOR_ENV_PREFIX`). Nothing else it starts sees it.
pub const RELAY_SUPERVISOR_ENV_PREFIX: &str = "TOD_SUPERVISOR_ENV_";
/// Which [`SchedulerKind`] the node's supervisor uses (`orchestrator` or `blaxel`).
pub const SCHEDULER_ENV: &str = "TOD_SCHEDULER";
/// The Blaxel workspace the node's sandbox is in.
pub const BLAXEL_WORKSPACE_ENV: &str = "TOD_BLAXEL_WORKSPACE";
/// What the supervisor sends Blaxel as its token: the proxy replaces the
/// `Authorization` header for `api.blaxel.ai` with the real one.
pub const BLAXEL_TOKEN_PLACEHOLDER: &str = "placeholder-injected-by-proxy";

/// The user's credentials for a node's proxy rules.
#[derive(Clone, Default)]
pub struct NodeCredentials {
    pub github_token: Option<String>,
    pub linear_api_key: Option<String>,
    /// The Blaxel token (for `api.blaxel.ai` and the orchestrator's host).
    pub blaxel_token: String,
    /// The user's Claude subscription token (`claude setup-token`), for the
    /// node's Claude Code. Where it goes is [`ClaudeTokenVia`].
    pub claude_oauth_token: Option<String>,
    pub codex_api_key: Option<String>,
    pub codex_subscription_token: Option<String>,
    /// Credentials the user defined in the node's Environment, with hosts.
    pub custom: Vec<CustomCredential>,
}

/// The label a node sandbox carries with [`env_fingerprint`] of the custom
/// credentials its proxy was made with, so the app can tell when the user's
/// Environment has a credential the proxy lacks (tod does not yet update an
/// autonomous node's proxy in place, as it does a Files sandbox's).
pub const ENV_LABEL: &str = "tod-env";

/// A short fingerprint of `custom` (names, hosts, header, template, and
/// values: a changed value changes it); `none` without any. Safe as a label
/// value, and reveals nothing of the values.
pub fn env_fingerprint(custom: &[CustomCredential]) -> String {
    use sha2::{Digest, Sha256};
    if custom.is_empty() {
        return "none".to_string();
    }
    let mut sorted: Vec<&CustomCredential> = custom.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut h = Sha256::new();
    for c in sorted {
        for part in [c.name.as_str(), &c.hosts.join(","), &c.header, &c.template, &c.secret_value] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
    }
    let digest = h.finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A user-defined credential applied by the proxy on `hosts`.
#[derive(Clone)]
pub struct CustomCredential {
    /// Unique among the node's credentials; names the proxy secret.
    pub name: String,
    pub hosts: Vec<String>,
    pub header: String,
    /// The header value with `{value}` for the secret.
    pub template: String,
    /// What the proxy substitutes (already encoded for the auth style).
    pub secret_value: String,
}

impl std::fmt::Debug for NodeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeCredentials")
            .field("github_token", &self.github_token.as_ref().map(|_| "<set>"))
            .field("linear_api_key", &self.linear_api_key.as_ref().map(|_| "<set>"))
            .field("claude_oauth_token", &self.claude_oauth_token.as_ref().map(|_| "<set>"))
            .field("codex_api_key", &self.codex_api_key.as_ref().map(|_| "<set>"))
            .field("codex_subscription_token", &self.codex_subscription_token.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

/// One proxy rule: requests to `destination` get `header: value`, where
/// `value` references `secret` as `{{SECRET:<name>}}`.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyRule {
    pub destination: String,
    pub header: String,
    /// The header value template, e.g. `Bearer {{SECRET:github}}`.
    pub value: String,
    pub secret_name: String,
    pub secret_value: String,
}

impl std::fmt::Debug for ProxyRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyRule")
            .field("destination", &self.destination)
            .field("header", &self.header)
            .field("value", &self.value)
            .field("secret_name", &self.secret_name)
            .finish_non_exhaustive()
    }
}

fn rule(destination: &str, secret: &str, value_prefix: &str, secret_value: String) -> ProxyRule {
    ProxyRule {
        destination: destination.to_string(),
        header: "Authorization".to_string(),
        value: format!("{value_prefix}{{{{SECRET:{secret}}}}}"),
        secret_name: secret.to_string(),
        secret_value,
    }
}

/// The rules a node's sandbox is created with: GitHub's API (Bearer) and git
/// (Basic `x-access-token:<token>`), Linear (the bare key), Anthropic's API
/// (Bearer Claude subscription token, with [`ClaudeTokenVia::Proxy`]),
/// `api.blaxel.ai` and the orchestrator's host (Bearer Blaxel token).
/// Destinations are exact hosts, never wildcards: a destination that echoes
/// headers would hand the secret back. A missing GitHub, Linear, or Claude
/// credential just leaves its rule out.
pub fn proxy_rules(creds: &NodeCredentials, orchestrator_host: &str, claude_via: ClaudeTokenVia) -> Vec<ProxyRule> {
    let mut rules = credential_rules(creds, claude_via);
    rules.push(rule("api.blaxel.ai", "blaxel", "Bearer ", creds.blaxel_token.clone()));
    rules.push(rule(orchestrator_host, "blaxel", "Bearer ", creds.blaxel_token.clone()));
    rules
}

/// The label an interactive (Files) sandbox carries with
/// [`credentials_fingerprint`] of everything its proxy was made with.
pub const CREDS_LABEL: &str = "tod-creds";

/// A short fingerprint of `rules` (destinations, headers, templates, secret
/// values: a changed value changes it); `none` without any. Safe as a label
/// value, and reveals nothing of the values.
pub fn rules_fingerprint(rules: &[ProxyRule]) -> String {
    use sha2::{Digest, Sha256};
    if rules.is_empty() {
        return "none".to_string();
    }
    let mut sorted: Vec<&ProxyRule> = rules.iter().collect();
    sorted.sort_by(|a, b| (&a.destination, &a.secret_name).cmp(&(&b.destination, &b.secret_name)));
    let mut h = Sha256::new();
    for r in sorted {
        for part in [&r.destination, &r.header, &r.value, &r.secret_name, &r.secret_value] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
    }
    let digest = h.finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// [`rules_fingerprint`] of [`credential_rules`]: what an interactive
/// sandbox's proxy holds.
pub fn credentials_fingerprint(creds: &NodeCredentials, claude_via: ClaudeTokenVia) -> String {
    rules_fingerprint(&credential_rules(creds, claude_via))
}

/// Where Terraform keeps downloaded providers in every node sandbox. A
/// sandbox's disk is RAM, and each `terraform init` in a fresh copy of a
/// module otherwise downloads ~750 MB of providers into it; with the cache,
/// copies link to one download. `assets/sandbox/bootstrap.sh` creates it.
pub const TF_PLUGIN_CACHE_DIR: &str = "/root/.terraform.d/plugin-cache";

/// The Terraform provider-cache environment for every process in a node's
/// sandbox ([`TF_PLUGIN_CACHE_DIR`]). `MAY_BREAK_DEPENDENCY_LOCK_FILE` lets a
/// module whose lock file lacks this platform's hashes use the cache.
pub fn terraform_cache_env() -> Vec<(&'static str, String)> {
    vec![
        ("TF_PLUGIN_CACHE_DIR", TF_PLUGIN_CACHE_DIR.to_string()),
        ("TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE", "1".to_string()),
    ]
}

/// The environment an agent launched by the app in a node's sandbox (not a
/// supervised node) needs to use [`credential_rules`]: `NODE_USE_ENV_PROXY`
/// (Node's fetch otherwise ignores the proxy), the GitHub placeholders, and
/// the Claude token: a placeholder with [`ClaudeTokenVia::Proxy`], the real
/// token with [`ClaudeTokenVia::Env`]. Passed to the agent process alone
/// (`tod-sandbox agent --env`), never stored in the sandbox.
pub fn agent_env(creds: &NodeCredentials, claude_via: ClaudeTokenVia) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> =
        terraform_cache_env().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    if !credential_rules(creds, claude_via).is_empty() {
        env.push(("NODE_USE_ENV_PROXY".to_string(), "1".to_string()));
        env.push((PROXY_AUTH_ENV.to_string(), "1".to_string()));
    }
    if github_token(creds).is_some() {
        env.push(("GH_TOKEN".to_string(), GH_TOKEN_PLACEHOLDER.to_string()));
        env.push((GITHUB_AUTH_ENV.to_string(), GITHUB_AUTH_PROXY.to_string()));
    }
    if let Some(token) = claude_token(creds) {
        match claude_via {
            ClaudeTokenVia::Proxy => env.push((CLAUDE_TOKEN_ENV.to_string(), CLAUDE_TOKEN_PLACEHOLDER.to_string())),
            ClaudeTokenVia::Env => env.push((CLAUDE_TOKEN_ENV.to_string(), token.to_string())),
        }
    }
    env
}

/// The rules for the user's own credentials: GitHub, Linear, Claude (with
/// the proxy), and the node's Environment. Everything [`proxy_rules`] has
/// except the Blaxel ones, which only a supervised node needs.
pub fn credential_rules(creds: &NodeCredentials, claude_via: ClaudeTokenVia) -> Vec<ProxyRule> {
    let mut rules = Vec::new();
    if let Some(token) = github_token(creds) {
        rules.push(rule("api.github.com", "github", "Bearer ", token.to_string()));
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
        rules.push(rule("github.com", "github_basic", "Basic ", basic));
    }
    // An Environment entry for Linear's host is the user's own and wins over
    // the app-wide key: two rules for one host would fight.
    let linear_in_environment = creds.custom.iter().any(|c| c.hosts.iter().any(|h| h == "api.linear.app"));
    if let Some(key) = creds.linear_api_key.as_deref().filter(|k| !k.is_empty())
        && !linear_in_environment
    {
        rules.push(rule("api.linear.app", "linear", "", key.to_string()));
    }
    if claude_via == ClaudeTokenVia::Proxy
        && let Some(token) = claude_token(creds)
    {
        rules.push(rule("api.anthropic.com", "claude", "Bearer ", token.to_string()));
    }
    match managed_codex_auth(creds) {
        Some(CodexAuth::Subscription(token)) => {
            rules.push(rule("auth.openai.com", "codex_subscription", "Bearer ", token.into()));
            rules.push(rule("chatgpt.com", "codex_subscription", "Bearer ", token.into()));
        }
        Some(CodexAuth::ApiKey(key)) => {
            rules.push(rule("api.openai.com", "codex", "Bearer ", key.into()));
        }
        None => {}
    }
    rules.extend(custom_proxy_rules(&creds.custom));
    rules
}

enum CodexAuth<'a> {
    Subscription(&'a str),
    ApiKey(&'a str),
}

fn managed_codex_auth(creds: &NodeCredentials) -> Option<CodexAuth<'_>> {
    let custom_auth = |host: &str| creds.custom.iter().any(|rule| {
        rule.header.eq_ignore_ascii_case("Authorization") && rule.hosts.iter().any(|destination| destination == host)
    });
    if let Some(token) = creds.codex_subscription_token.as_deref().map(str::trim).filter(|token| !token.is_empty()) {
        // Both routes are needed for PAT metadata and ChatGPT inference. A
        // node override must not cause a subscription session to use API billing.
        if !custom_auth("auth.openai.com") && !custom_auth("chatgpt.com") {
            return Some(CodexAuth::Subscription(token));
        }
        return None;
    }
    creds.codex_api_key.as_deref().map(str::trim)
        .filter(|key| !key.is_empty() && !custom_auth("api.openai.com"))
        .map(CodexAuth::ApiKey)
}

/// Set the launch mode in the VM. Only the proxy receives the actual credential.
pub fn sync_codex_auth(bx: &Blaxel, url: &str, creds: &NodeCredentials) -> Result<()> {
    let api = format!("{TOD_DIR}/codex-cloud-api");
    let subscription = format!("{TOD_DIR}/codex-cloud-subscription");
    let command = match managed_codex_auth(creds) {
        Some(CodexAuth::Subscription(_)) => {
            format!("mkdir -p {TOD_DIR} && touch {subscription} && rm -f {api}")
        }
        Some(CodexAuth::ApiKey(_)) => {
            format!("mkdir -p {TOD_DIR} && rm -f {subscription} && touch {api}")
        }
        None => format!("rm -f {api} {subscription}"),
    };
    let result = bx.run(url, &command, 30)?;
    if result.exit_code != 0 {
        bail!("could not update managed Codex sign-in: {}", result.output().trim());
    }
    Ok(())
}

/// The rules for the Environment's credentials (`NodeCredentials::custom`) alone (the Environment's
/// secrets with hosts), for a sandbox whose proxy holds nothing else.
pub fn custom_proxy_rules(custom: &[CustomCredential]) -> Vec<ProxyRule> {
    let mut rules = Vec::new();
    for c in custom {
        let secret: String = c
            .name
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect();
        let secret = format!("env_{secret}");
        for host in &c.hosts {
            rules.push(ProxyRule {
                destination: host.clone(),
                header: c.header.clone(),
                value: c.template.replace("{value}", &format!("{{{{SECRET:{secret}}}}}")),
                secret_name: secret.clone(),
                secret_value: c.secret_value.clone(),
            });
        }
    }
    rules
}

fn claude_token(creds: &NodeCredentials) -> Option<&str> {
    creds.claude_oauth_token.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// What the supervisor's environment adds to the sandbox's: the Terraform
/// provider cache ([`terraform_cache_env`]) and the Claude
/// token with [`ClaudeTokenVia::Env`] (Claude Code, the supervisor's child,
/// inherits it); nothing with the proxy, or without a token. The relay is
/// given these as `TOD_SUPERVISOR_ENV_<NAME>` ([`relay_env`]).
pub fn supervisor_env(creds: &NodeCredentials, claude_via: ClaudeTokenVia) -> Vec<(String, String)> {
    // Explicit, not left to the sandbox's own environment: the relay hands
    // this to the supervisor, whose agents inherit it.
    let mut out: Vec<(String, String)> =
        terraform_cache_env().into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    if let (ClaudeTokenVia::Env, Some(token)) = (claude_via, claude_token(creds)) {
        out.push((CLAUDE_TOKEN_ENV.to_string(), token.to_string()));
    }
    out
}

/// The relay process's own environment for [`supervisor_env`]: each variable
/// under [`RELAY_SUPERVISOR_ENV_PREFIX`], which the relay passes on to the
/// supervisor alone.
pub fn relay_env(supervisor_env: &[(String, String)]) -> Vec<(String, String)> {
    supervisor_env
        .iter()
        .map(|(name, value)| (format!("{RELAY_SUPERVISOR_ENV_PREFIX}{name}"), value.clone()))
        .collect()
}

/// `spec.network.proxy` for [`proxy_rules`].
///
/// Verified live against a Blaxel workspace (2026-09-30, `e2e_env_proxy`
/// example in `tod-store`): a sandbox created with this shape (routing rules
/// per destination adding a header, the secret given with the rule and
/// referenced as `{{SECRET:name}}`) is accepted, a request from inside it to a
/// header-echo host arrives carrying the injected header, the secret is in
/// none of the sandbox's environment or files, and traffic to other hosts
/// (github.com, pypi.org) is unaffected.
pub fn proxy_spec(rules: &[ProxyRule]) -> Value {
    let routing: Vec<Value> = rules
        .iter()
        .map(|r| {
            json!({
                "destinations": [r.destination],
                "headers": { r.header.clone(): r.value },
                "secrets": { r.secret_name.clone(): r.secret_value },
            })
        })
        .collect();
    json!({ "enabled": true, "routing": routing })
}

/// The destination whose rule holds the orchestrator's GitHub tokens.
pub const GITHUB_API_HOST: &str = "api.github.com";

/// A secret the proxy holds under `name`, to be chosen by a client that
/// sends [`secret_placeholder`].
#[derive(Clone, PartialEq, Eq)]
pub struct KeyedSecret {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for KeyedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyedSecret").field("name", &self.name).finish_non_exhaustive()
    }
}

/// A secret name the proxy accepts: letters, digits and `_`.
pub fn secret_name(raw: &str) -> String {
    raw.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

/// What a client sends in a header for the proxy to replace with the secret
/// `name` (measured, 2026-10-23: the proxy substitutes it in a request's own
/// headers, for any secret of a rule on the request's host, and leaves the
/// placeholder of another host's secret alone).
pub fn secret_placeholder(name: &str) -> String {
    format!("{{{{SECRET:{name}}}}}")
}

/// The secret a proxy with nothing else to hold carries. Blaxel drops a proxy
/// with no rules (measured, 2026-10-23: the sandbox comes back with none, and
/// can never take one), so there is always one rule.
pub const UNUSED_SECRET: &str = "tod_unused";

/// `spec.network.proxy` for a sandbox that adds nothing itself: a rule on
/// `destination` that only holds `secrets`, for its clients to choose among
/// by placeholder. With none, a rule holding [`UNUSED_SECRET`], so the proxy
/// exists (every sandbox that may later be given secrets is made with one:
/// only then can it take rules).
pub fn keyed_secrets_spec(destination: &str, secrets: &[KeyedSecret]) -> Value {
    let mut held: serde_json::Map<String, Value> =
        secrets.iter().map(|s| (s.name.clone(), Value::String(s.value.clone()))).collect();
    if held.is_empty() {
        held.insert(UNUSED_SECRET.to_string(), Value::String("unused".to_string()));
    }
    json!({
        "enabled": true,
        "routing": [{ "destinations": [destination], "headers": {}, "secrets": held }],
    })
}

/// Whether a sandbox (as `Blaxel::get_json` returns it) has a proxy with
/// rules: the only kind that can be given others.
pub fn has_proxy(sandbox: &Value) -> bool {
    sandbox["spec"]["network"]["proxy"]["routing"].as_array().is_some_and(|rules| !rules.is_empty())
}

/// The environment of every process in a node's sandbox. No secrets.
/// `agent` (`claude` or `mock`) becomes the supervisor's `TOD_SUPERVISOR_AGENT`;
/// `None` leaves it to the supervisor's default, Claude. `claude_placeholder`
/// (the proxy holds a Claude token) sets `CLAUDE_CODE_OAUTH_TOKEN` to
/// [`CLAUDE_TOKEN_PLACEHOLDER`], so Claude Code starts signed in.
/// `github_via_proxy` (the proxy holds a GitHub token) sets
/// [`GITHUB_AUTH_ENV`], so tod's own GitHub client relies on the proxy.
/// `TOD_SCHEDULER` ([`SchedulerKind`]) and `TOD_BLAXEL_WORKSPACE` (for
/// the Blaxel scheduler's calls, whose token the proxy adds) say how the
/// supervisor schedules its wakes (`tod_core::scheduler::from_env`).
pub fn node_env(spec: &NodeSandboxSpec, claude_placeholder: bool, github_via_proxy: bool) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("GH_TOKEN", GH_TOKEN_PLACEHOLDER.to_string()),
        // Node's fetch ignores HTTP(S)_PROXY without it, and so gets nothing injected.
        ("NODE_USE_ENV_PROXY", "1".to_string()),
        (PROXY_AUTH_ENV, "1".to_string()),
        ("TOD_SANDBOX", spec.name.to_string()),
        ("TOD_USER", spec.user.to_string()),
        ("TOD_NODE", spec.node.to_string()),
        ("TOD_ORCHESTRATOR_CLI_URL", spec.orchestrator_cli_url.to_string()),
        (SCHEDULER_ENV, spec.scheduler.as_str().to_string()),
        (BLAXEL_WORKSPACE_ENV, spec.workspace.to_string()),
    ];
    env.extend(terraform_cache_env());
    if let Some(agent) = spec.agent.filter(|a| !a.is_empty()) {
        env.push(("TOD_SUPERVISOR_AGENT", agent.to_string()));
    }
    if claude_placeholder {
        env.push((CLAUDE_TOKEN_ENV, CLAUDE_TOKEN_PLACEHOLDER.to_string()));
    }
    if github_via_proxy {
        env.push((GITHUB_AUTH_ENV, GITHUB_AUTH_PROXY.to_string()));
    }
    env
}

fn github_token(creds: &NodeCredentials) -> Option<&str> {
    creds.github_token.as_deref().filter(|t| !t.is_empty())
}

/// What a node's sandbox is created as.
#[derive(Clone, Copy)]
pub struct NodeSandboxSpec<'a> {
    pub name: &'a str,
    pub image: &'a str,
    pub region: &'a str,
    pub memory_mb: u32,
    pub user: &'a str,
    pub node: &'a str,
    /// The orchestrator's host name, e.g. `<name>-<ws>.bl.run`.
    pub orchestrator_host: &'a str,
    /// The orchestrator's full `/cli` URL.
    pub orchestrator_cli_url: &'a str,
    /// The supervisor's agent (`claude`, `mock`); `None` for its default.
    pub agent: Option<&'a str>,
    /// Where the Claude subscription token goes (`sandboxes.toml`'s
    /// `claude_token_via`).
    pub claude_via: ClaudeTokenVia,
    /// Who wakes the node when it waits (`sandboxes.toml`'s `scheduler`).
    pub scheduler: SchedulerKind,
    /// The Blaxel workspace, for the supervisor's own Blaxel calls.
    pub workspace: &'a str,
}

/// The variables [`node_env`] gives a node for `spec` and `creds`.
pub fn env_for(spec: &NodeSandboxSpec, creds: &NodeCredentials) -> Vec<(&'static str, String)> {
    let claude_placeholder = spec.claude_via == ClaudeTokenVia::Proxy && claude_token(creds).is_some();
    let github_via_proxy = github_token(creds).is_some();
    node_env(spec, claude_placeholder, github_via_proxy)
}

/// [`rules_fingerprint`] of every rule a node's proxy is made with
/// ([`proxy_rules`]): the `tod-creds` label every node sandbox carries, so one
/// comparison says whether its proxy holds the credentials it should.
pub fn node_creds_fingerprint(spec: &NodeSandboxSpec, creds: &NodeCredentials) -> String {
    rules_fingerprint(&proxy_rules(creds, spec.orchestrator_host, spec.claude_via))
}

/// The `POST /sandboxes` body for a node's sandbox.
pub fn create_body(spec: &NodeSandboxSpec, creds: &NodeCredentials) -> Value {
    let envs: Vec<Value> = env_for(spec, creds)
        .into_iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect();
    json!({
        "metadata": {
            "name": spec.name,
            "labels": {
                "tod-kind": if spec.node.is_empty() { "node-base" } else { "node" },
                "tod-user": spec.user,
                "tod-node": spec.node,
                ENV_LABEL: env_fingerprint(&creds.custom),
                CREDS_LABEL: node_creds_fingerprint(spec, creds),
                (crate::blaxel::LABEL_KEEP_WHEN_IDLE): crate::blaxel::KEEP_WHEN_IDLE_NO,
            },
        },
        "spec": {
            "region": spec.region,
            "runtime": {
                "image": spec.image,
                "memory": spec.memory_mb,
                "ports": [{ "name": "tod-relay", "target": RELAY_PORT, "protocol": "HTTP" }],
                "envs": envs,
            },
            "network": { "proxy": proxy_spec(&proxy_rules(creds, spec.orchestrator_host, spec.claude_via)) },
        },
    })
}

/// Creates a node's sandbox. The proxy cannot be added later, so a node's
/// sandbox is always made with one. Wait with [`Blaxel::wait_deployed`].
pub fn create(bx: &Blaxel, spec: &NodeSandboxSpec, creds: &NodeCredentials) -> Result<()> {
    bx.create_from_body(&create_body(spec, creds))
}

/// What gets installed into a node's sandbox.
pub struct NodePayload<'a> {
    pub relay: &'a [u8],
    /// `tod_store::fleet::cli_relay::HTTP_SHIM_SCRIPT`.
    pub shim: &'a [u8],
    /// The real `tod-cli` (Linux), installed at [`LOCAL_CLI_PATH`] for the
    /// nouns the shim runs here. `None` when not built yet: installing goes
    /// on without it, with a warning.
    pub local_cli: Option<&'a [u8]>,
    /// `None` when not built yet: installing goes on without it, with a warning.
    pub supervisor: Option<&'a [u8]>,
    /// The repository's HTTPS URL (git goes through the proxy).
    pub repo_url: &'a str,
    pub branch: &'a str,
    /// Who the node's commits are by: the user's own git identity, set in
    /// the checkout (a fresh sandbox has none, and `git commit` refuses to
    /// run without one).
    pub git_identity: &'a GitIdentity,
    /// The supervisor's bundles, as `(path relative to /opt/tod, contents)`:
    /// `process/...`, `media/...` and `skills/...`, found beside its executable (it builds
    /// the agent's context from them). See [`bundle_files`].
    pub bundles: &'a [(String, Vec<u8>)],
    /// [`supervisor_env`]: handed to the relay at each start, which gives it
    /// to the supervisor alone. Kept off every command line.
    pub supervisor_env: &'a [(String, String)],
}

/// Every file under `dir`, as `(prefix/relative/path, contents)`, for
/// [`NodePayload::bundles`].
pub fn bundle_files(dir: &Path, prefix: &str) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            let rel = format!("{rel}/{name}");
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), &rel, out)?;
            } else {
                out.push((rel, std::fs::read(entry.path())?));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, prefix.trim_end_matches('/'), &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Reads the supervisor from `target/sandbox/` (built by
/// `scripts/build-sandbox-binaries.sh`), if present.
pub fn supervisor_from(sandbox_target_dir: &Path) -> Option<Vec<u8>> {
    std::fs::read(sandbox_target_dir.join("tod-supervisor")).ok()
}

/// Reads the Linux `tod-cli` from `target/sandbox/`, if present.
pub fn local_cli_from(sandbox_target_dir: &Path) -> Option<Vec<u8>> {
    std::fs::read(sandbox_target_dir.join("tod-cli")).ok()
}

/// A git author: `user.name` and `user.email`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    pub name: String,
    pub email: String,
}

impl GitIdentity {
    /// Used when the user has no git identity of their own configured.
    pub fn fallback() -> Self {
        Self {
            name: "tod".to_string(),
            email: "tod@localhost".to_string(),
        }
    }
}

/// Sets git's CA to the proxy's system-wide, then fetches the repository
/// where the sandbox already has it ([`WORKSPACE_DIR`], else the image's own
/// checkout at [`FORKED_WORKSPACE_DIR`], which is never cloned over), sets the
/// checkout's author to `identity`, and checks out
/// `branch`: from `origin/<branch>` when it exists, else the local branch
/// when there is one, else a new branch from the latest of origin's default
/// branch (`origin/HEAD`). With neither present it clones into
/// [`WORKSPACE_DIR`] when `allow_clone`, else fails: a fork of a golden that
/// lacks the repository is a broken golden, not something to patch up here.
///
/// The fetch prunes: a branch deleted on the remote (its pull request merged)
/// would otherwise leave a stale `origin/<branch>` here, and checking it out
/// asks the remote for a commit it no longer offers ("not our ref").
///
/// Every `git checkout` is quiet (`-q`): without it git lists the local
/// changes after switching, which runs `git status` in every submodule, and
/// in a fresh fork those (cold, every index entry looking changed) took about
/// 1.6 s of a 3 s checkout. Nothing here reads that listing.
///
/// It never recurses into submodules: the first fetch in a fork brings in
/// every branch, and git would then fetch, in each (blobless) submodule, the
/// commits those old branches point at, some of which the submodule's remote
/// no longer has ("not our ref"). The checkout does not need them: the
/// submodules are the image's, as they are.
pub fn checkout_script(repo_url: &str, branch: &str, identity: &GitIdentity, allow_clone: bool) -> String {
    let (repo, br) = (shell_quote(repo_url), shell_quote(branch));
    let (clone_dir, forked_dir) = (shell_quote(WORKSPACE_DIR), shell_quote(FORKED_WORKSPACE_DIR));
    let (name, email) = (shell_quote(&identity.name), shell_quote(&identity.email));
    let missing = if allow_clone {
        format!("mkdir -p \"$(dirname {clone_dir})\" && git clone {repo} {clone_dir} && dir={clone_dir}")
    } else {
        format!("echo \"no git checkout at {WORKSPACE_DIR} or {FORKED_WORKSPACE_DIR}: the golden this sandbox was forked from has no repository\" >&2; exit 1")
    };
    format!(
        "set -e\n\
         if [ -n \"$SSL_CERT_FILE\" ]; then git config --system http.sslCAInfo \"$SSL_CERT_FILE\"; fi\n\
         {retry}\
         if [ -d {clone_dir}/.git ]; then dir={clone_dir}; \
         elif [ -d {forked_dir}/.git ]; then dir={forked_dir}; \
         else {missing}; fi\n\
         if [ -d \"$dir/.git\" ]; then tod_fetch_retry git -C \"$dir\" fetch --quiet --prune --no-recurse-submodules origin || {{ echo \"updating origin in $dir failed: $out\" >&2; exit 1; }}; fi\n\
         cd \"$dir\"\n\
         git config --global user.name {name}\n\
         git config --global user.email {email}\n\
         git config user.name {name}\n\
         git config user.email {email}\n\
         if git show-ref --verify --quiet refs/remotes/origin/{br}; then \
         git checkout -q -B {br} origin/{br} && git branch --set-upstream-to=origin/{br}; \
         elif git show-ref --verify --quiet refs/heads/{br}; then git checkout -q {br}; \
         else git checkout -q --no-track -b {br} \"$(git symbolic-ref -q --short refs/remotes/origin/HEAD || echo origin/main)\"; fi\n",
        retry = crate::git_retry::FETCH_RETRY_SH,
    )
}

/// What every node's sandbox gets from an image (a fork of a golden has it
/// already, see [`install_into_fork`]): the relay,
/// the shim, the supervisor, the Linux `tod-cli`, and the bundles. A base
/// gets only this.
pub fn install(bx: &Blaxel, url: &str, payload: &NodePayload, progress: &mut dyn FnMut(&str)) -> Result<()> {
    upload_tod_files(bx, url, payload, progress)?;
    // Before any package manager runs (ensure_curl uses apt), the proxy CA is trusted.
    prepare_shell(bx, url, progress)?;
    ensure_curl(bx, url, progress)?;
    ensure_claude_adapter(bx, url, progress)?;
    install_bundles(bx, url, payload, progress)
}

/// The script that makes the sandbox proxy's CA trusted system-wide.
pub const TRUST_PROXY_CA_SCRIPT: &str = include_str!("../../../assets/sandbox/trust-proxy-ca.sh");

/// Makes the proxy's CA trusted system-wide (apt, pip, Java, ... ignore
/// `SSL_CERT_FILE`). Runs on every install and every fork: it is cheap, and a
/// fork whose lineage predates Blaxel's 2026-11-11 fix loses it on its proxy
/// update. A no-op without a proxy; with one, a missing CA
/// or a failed install is the error.
pub fn trust_proxy_ca(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    progress("trusting the sandbox proxy's CA system-wide…");
    let res = bx.run(url, &format!("sh -c {} 2>&1", shell_quote(TRUST_PROXY_CA_SCRIPT)), 120)?;
    if res.exit_code != 0 {
        bail!("trusting the proxy CA failed (exit {}): {}", res.exit_code, res.output().trim());
    }
    Ok(())
}

/// The script that shares Terraform providers across copies of a module.
pub const TERRAFORM_CACHE_SCRIPT: &str = include_str!("../../../assets/sandbox/terraform-cache.sh");

/// Writes the profile.d file that gives interactive shells the Terraform
/// provider cache ([`terraform_cache_env`]). A sandbox made before the cache
/// existed has none, and its shells would fill the RAM-backed root again.
pub fn ensure_terraform_cache(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    progress("sharing Terraform providers across copies in shells…");
    let res = bx.run(url, &format!("sh -c {} 2>&1", shell_quote(TERRAFORM_CACHE_SCRIPT)), 60)?;
    if res.exit_code != 0 {
        bail!("setting up the Terraform provider cache failed (exit {}): {}", res.exit_code, res.output().trim());
    }
    Ok(())
}

/// What every sandbox's shells need set up system-wide, on every install,
/// fork, adoption and readying (the one call all of them make): the proxy's
/// CA ([`trust_proxy_ca`]) and the Terraform provider cache
/// ([`ensure_terraform_cache`]). Add a new system-wide shell setup here, and
/// to the install stamp (`cloud_sync::refresh::install_of`) so existing
/// sandboxes get it.
pub fn prepare_shell(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    trust_proxy_ca(bx, url, progress)?;
    ensure_terraform_cache(bx, url, progress)
}

/// Free space an install needs on the sandbox's root filesystem, at least.
const INSTALL_MIN_FREE: u64 = 128 * 1024 * 1024;

fn upload_tod_files(bx: &Blaxel, url: &str, payload: &NodePayload, progress: &mut dyn FnMut(&str)) -> Result<()> {
    // Each binary is written beside its old copy, then renamed over it.
    let bytes = (payload.relay.len() + payload.supervisor.map_or(0, <[u8]>::len) + payload.local_cli.map_or(0, <[u8]>::len)) as u64;
    bx.ensure_free_space(url, "/", INSTALL_MIN_FREE.max(bytes * 3), url)?;
    // A sandbox that was never provisioned (fresh from an image, or one made
    // before Blaxel's 2026-11-11 fix whose network update dropped its files)
    // has no directory yet, and the large upload checks the space where it
    // will write.
    let made = bx.run(url, &format!("mkdir -p {TOD_DIR}/bin"), 30)?;
    if made.exit_code != 0 {
        bail!("making {TOD_DIR} failed: {}", made.output());
    }
    bx.upload_large(url, RELAY_PATH, payload.relay, "0755")?;
    bx.upload(url, TOD_CLI_PATH, payload.shim, "0755")?;
    bx.upload(url, DB_QUERY_PATH, DB_QUERY_SHIM.as_bytes(), "0755")?;
    match payload.supervisor {
        Some(bytes) => bx.upload_large_compressed(url, SUPERVISOR_PATH, bytes, "0755")?,
        None => progress("warning: tod-supervisor is not built (target/sandbox/); the node will not run on its own"),
    }
    match payload.local_cli {
        Some(bytes) => bx.upload_large_compressed(url, LOCAL_CLI_PATH, bytes, "0755")?,
        None => progress("warning: tod-cli is not built for Linux (target/sandbox/); `tod-cli pr` will not work in the node"),
    }
    // The node manifest keeps `tod-sandbox`'s own provisioning (a shell,
    // `exec`, Zed) from reinstalling over this relay and `tod-cli`.
    let res = bx.run(
        url,
        &format!(
            "mkdir -p {TOD_DIR}/bin && ln -sf {TOD_CLI_PATH} /usr/local/bin/tod-cli && ln -sf {DB_QUERY_PATH} /usr/local/bin/db-query && {LOOPBACK_HOSTS} && printf '%s\\n' {} > {MANIFEST_PATH}.tmp && mv -f {MANIFEST_PATH}.tmp {MANIFEST_PATH}",
            shell_quote(&node_manifest(payload.relay))
        ),
        30,
    )?;
    if res.exit_code != 0 {
        bail!("installing tod-cli failed: {}", res.output());
    }
    Ok(())
}


/// Where the command-redirect hook is installed, under [`TOD_DIR`]: a bundle
/// of its own (`hooks/`), so what it says is part of the install stamp and a
/// change to the settings makes a golden (and every older node sandbox) stale.
pub const REDIRECT_HOOK_REL: &str = "hooks/redirect.sh";

/// The Claude Code hook that turns an agent away from `redirects`' commands
/// (PreToolUse on Bash, installed in the sandbox's **user-level** settings by
/// [`install_bundles`]): a command that runs one of them by name, as a
/// command and not as an argument (`grep db-query` passes), is denied with
/// the path to run instead; a command that already names that path passes.
/// Hooks from every settings level run and a deny beats the project hook's
/// allow, so this holds where the project's own scripts, skills and hooks say
/// otherwise, and nothing about the project is in tod. (A managed settings
/// file does not work: an account's server-managed settings replace it.)
pub fn redirect_hook(redirects: &[crate::config::CommandRedirect]) -> String {
    let mut s = String::from(
        "#!/bin/sh\n# Written by tod from Settings -> Cloud sandboxes -> Command redirects.\n\
         cmd=$(jq -r '.tool_input.command // empty')\n",
    );
    for r in redirects {
        let (name, path) = (&r.command, &r.path);
        s.push_str(&format!(
            "case \"$cmd\" in *{path}*) ;; *{name}*)\n  \
             if printf '%s' \"$cmd\" | grep -Eq '(^|[;&|(]|\\$\\()[[:space:]]*{name}([[:space:]]|$)'; then\n    \
             jq -n '{{hookSpecificOutput:{{hookEventName:\"PreToolUse\",permissionDecision:\"deny\",permissionDecisionReason:\"In this sandbox run {path} instead of {name}.\"}}}}'\n    \
             exit 0\n  fi ;;\nesac\n"
        ));
    }
    s.push_str("exit 0\n");
    s
}

/// The `hooks/` bundle files for `redirects`: none when there are none.
pub fn redirect_bundle(redirects: &[crate::config::CommandRedirect]) -> Vec<(String, Vec<u8>)> {
    if redirects.is_empty() {
        return Vec::new();
    }
    vec![(REDIRECT_HOOK_REL.to_string(), redirect_hook(redirects).into_bytes())]
}

/// Puts the hook in (or takes it out of) the sandbox's user-level Claude
/// settings, keeping whatever else is there, once, by matching its command.
fn redirect_settings_script() -> String {
    redirect_settings_at(r#"${HOME:-/root}/.claude/settings.json"#)
}

fn redirect_settings_at(settings: &str) -> String {
    let hook = format!("{TOD_DIR}/{REDIRECT_HOOK_REL}");
    format!(r#"set -e
f="{settings}"
c='sh {hook}'
if [ -f {hook} ]; then
    command -v jq >/dev/null || {{ echo 'jq is not installed in this sandbox, so the command redirects cannot be set up' >&2; exit 1; }}
    mkdir -p "$(dirname "$f")"
    [ -f "$f" ] || echo '{{}}' > "$f"
    jq --arg c "$c" '.hooks.PreToolUse = ((.hooks.PreToolUse // []) | map(select(((.hooks // []) | map(.command) | index($c)) == null))) + [{{matcher:"Bash",hooks:[{{type:"command",command:$c}}]}}]' "$f" > "$f.tmp" && mv -f "$f.tmp" "$f"
elif [ -f "$f" ] && command -v jq >/dev/null; then
    jq --arg c "$c" 'if .hooks.PreToolUse then .hooks.PreToolUse |= map(select(((.hooks // []) | map(.command) | index($c)) == null)) else . end' "$f" > "$f.tmp" && mv -f "$f.tmp" "$f"
fi
"#)
}

fn install_bundles(bx: &Blaxel, url: &str, payload: &NodePayload, progress: &mut dyn FnMut(&str)) -> Result<()> {
    if !payload.bundles.is_empty() {
        progress(&format!("installing {} bundle files…", payload.bundles.len()));
        let res = bx.run(url, &format!("rm -rf {TOD_DIR}/process {TOD_DIR}/media {TOD_DIR}/skills {TOD_DIR}/hooks"), 30)?;
        if res.exit_code != 0 {
            bail!("clearing the old bundles failed: {}", res.output());
        }
        // One archive, one upload, one extract: a request per file made this
        // the slowest step of a fork (about 80 files, each a round trip).
        let archive = bundle_archive(payload.bundles)?;
        let remote = format!("{TOD_DIR}/bundles.tar");
        bx.upload_large(url, &remote, &archive, "0644")?;
        let res = bx.run(url, &format!("tar -xf {remote} -C {TOD_DIR} && rm -f {remote}"), 120)?;
        if res.exit_code != 0 {
            bail!("unpacking the bundles failed: {}", res.output());
        }
        // Codex loads the same hook as a managed system hook.
        let scripts = format!("{}\n{}", redirect_settings_script(), redirect_settings_at("/etc/codex/hooks.json"));
        let res = bx.run(url, &scripts, 30)?;
        if res.exit_code != 0 {
            bail!("setting up the command redirects failed: {}", res.output());
        }
    }
    Ok(())
}

/// The bundles as a ustar archive, each at `rel` (relative to `/opt/tod`).
/// Only what ustar's name fields hold; a longer path is an error, not a cut.
fn bundle_archive(bundles: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (rel, bytes) in bundles {
        let (name, prefix) = split_tar_name(rel).ok_or_else(|| anyhow::anyhow!("bundle path too long for a tar header: {rel}"))?;
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", bytes.len()).as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(bytes);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    Ok(out)
}

/// Splits `path` into a ustar `(name, prefix)`: the name at most 100 bytes,
/// the prefix at most 155, split at a `/`.
fn split_tar_name(path: &str) -> Option<(String, String)> {
    if path.len() <= 100 {
        return Some((path.to_string(), String::new()));
    }
    let split = path.match_indices('/').map(|(i, _)| i).filter(|i| *i <= 155 && path.len() - i - 1 <= 100).last()?;
    Some((path[split + 1..].to_string(), path[..split].to_string()))
}

/// [`install`] for a fork of a golden: tod's own files only (the relay,
/// `tod-cli`, the supervisor, the bundles). Installs no package: what the
/// golden lacks is an error naming it, not something to patch in here.
pub fn install_into_fork(bx: &Blaxel, url: &str, payload: &NodePayload, progress: &mut dyn FnMut(&str)) -> Result<()> {
    crate::provision::check_relay_arch(payload.relay)?;
    crate::provision::require_fork_prerequisites(bx, url, true, progress)?;
    upload_tod_files(bx, url, payload, progress)?;
    prepare_shell(bx, url, progress)?;
    install_bundles(bx, url, payload, progress)
}

/// Checks out `branch` in the node's sandbox at `url` ([`checkout_script`]):
/// the first half of a node's own setup. A sandbox forked from a golden holds
/// the repository (`allow_clone` false); one made from an image may clone it.
pub fn checkout(
    bx: &Blaxel,
    url: &str,
    repo_url: &str,
    branch: &str,
    identity: &GitIdentity,
    allow_clone: bool,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    progress(&format!("checking out {branch}…"));
    let script = format!("sh -c {} 2>&1", shell_quote(&checkout_script(repo_url, branch, identity, allow_clone)));
    checkout_with_auth_retry(&mut || bx.run(url, &script, 600), &mut |d| std::thread::sleep(d), url, branch, progress)
}

/// Starts the relay (killing a running one, so it runs the binary installed)
/// with `supervisor_env` ([`supervisor_env`], handed to the relay, which gives
/// it to the supervisor alone). It does **not** start the supervisor: that is
/// [`poke_script`], run when the node is to wake.
pub fn start_relay(bx: &Blaxel, url: &str, supervisor_env: &[(String, String)]) -> Result<()> {
    bx.kill(url, RELAY_PROCESS)?;
    let relay_env = relay_env(supervisor_env);
    let relay_env: Vec<(&str, &str)> = relay_env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    bx.start_with_env(url, RELAY_PROCESS, &crate::provision::relay_command(), true, &relay_env)?;
    Ok(())
}

/// How long the checkout waits before its one retry of an authentication
/// failure.
const CHECKOUT_AUTH_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether git's output says the proxy did not (yet) supply the credentials:
/// the request went out unauthenticated and git had nobody to ask.
fn is_auth_failure(output: &str) -> bool {
    output.contains("could not read Username") || output.contains("Authentication failed")
}

/// Runs the checkout, and once more after a short wait when it failed for
/// want of GitHub credentials: the proxy rule that adds them can still be
/// taking effect after [`wait_proxy_ready`] passed. Any other failure, and a
/// second authentication failure, is the error.
fn checkout_with_auth_retry(
    run: &mut dyn FnMut() -> Result<crate::blaxel::ProcessResult>,
    sleep: &mut dyn FnMut(std::time::Duration),
    site: &str,
    branch: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let mut attempt = 0;
    loop {
        let res = run()?;
        if res.exit_code == 0 {
            if attempt > 0 {
                crate::git_retry::report(site, "checkout", crate::git_retry::CLASS_AUTH, attempt, true, "");
            }
            return Ok(());
        }
        // git's own message is the last lines; a long ref listing before it
        // must not hide it.
        let out = res.output();
        let lines: Vec<&str> = out.lines().collect();
        let tail = lines[lines.len().saturating_sub(30)..].join("\n");
        if attempt == 0 && is_auth_failure(&tail) {
            attempt += 1;
            progress(&format!(
                "checking out {branch} got an authentication failure; retrying in {}s…",
                CHECKOUT_AUTH_RETRY_WAIT.as_secs()
            ));
            sleep(CHECKOUT_AUTH_RETRY_WAIT);
            continue;
        }
        if attempt > 0 {
            crate::git_retry::report(site, "checkout", crate::git_retry::CLASS_AUTH, attempt, false, &tail);
        }
        bail!("checking out {branch} failed (exit {}): {}", res.exit_code, tail);
    }
}

/// Waits between probes of [`wait_proxy_ready`] for a sandbox forked from a
/// golden (about 90 s in all): its proxy rules are replaced after the fork.
pub const FORK_PROBE_DELAYS: &[u64] = &[1, 2, 4, 8, 15, 15, 15, 15, 15];
/// The same for a sandbox made from an image, whose rules went in with its
/// creation: a short check that they work.
pub const IMAGE_PROBE_DELAYS: &[u64] = &[1, 2, 4, 8];

/// Exit code of [`probe_script`] when the node's environment is not there.
pub(crate) const PROBE_NO_NODE_ENV: i32 = 41;

/// What the checkout needs, tried once: the node's environment (so a fork's
/// environment update has landed) and an authenticated read of the repository
/// through the sandbox's proxy, at the URL the checkout uses.
pub fn probe_script(repo_url: &str, node: &str) -> String {
    format!(
        "if [ \"$TOD_NODE\" != {} ]; then echo \"TOD_NODE is '$TOD_NODE' in the sandbox environment\"; exit {PROBE_NO_NODE_ENV}; fi\n\
         if [ -n \"$SSL_CERT_FILE\" ]; then git config --system http.sslCAInfo \"$SSL_CERT_FILE\"; fi\n\
         GIT_TERMINAL_PROMPT=0 git ls-remote --exit-code {} HEAD 2>&1\n",
        shell_quote(node),
        shell_quote(repo_url)
    )
}

/// Waits until the sandbox at `url` can do what the checkout will: it has
/// `node`'s environment and reads `repo_url` through its proxy with the
/// node's GitHub credentials. A fork's proxy rules and environment are
/// replaced after the fork call returns, and the checkout has failed
/// ("could not read Username") when it ran first. Probes after each of
/// `delays` (seconds); the error names what was still missing.
pub fn wait_proxy_ready(
    bx: &Blaxel,
    url: &str,
    node: &str,
    repo_url: &str,
    delays: &[u64],
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let script = format!("sh -c {}", shell_quote(&probe_script(repo_url, node)));
    wait_proxy_ready_with(&mut || bx.run(url, &script, 60), &mut |d| std::thread::sleep(d), delays, progress)
}

fn wait_proxy_ready_with(
    run: &mut dyn FnMut() -> Result<crate::blaxel::ProcessResult>,
    sleep: &mut dyn FnMut(std::time::Duration),
    delays: &[u64],
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let mut waited = 0;
    let mut last;
    let mut attempt = 0;
    loop {
        match run() {
            Ok(res) if res.exit_code == 0 => return Ok(()),
            Ok(res) => {
                let what = if res.exit_code == PROBE_NO_NODE_ENV { "the node's environment" } else { "GitHub access through the proxy" };
                last = format!("{what} (exit {}): {}", res.exit_code, res.output().trim());
            }
            // A sandbox still coming up fails the call itself.
            Err(err) => last = format!("the sandbox's process API: {err:#}"),
        }
        let Some(delay) = delays.get(attempt) else { break };
        progress(&format!("the sandbox is not ready yet ({}); trying again in {delay}s…", last.lines().next().unwrap_or("")));
        sleep(std::time::Duration::from_secs(*delay));
        waited += delay;
        attempt += 1;
    }
    bail!("the sandbox was still not ready after {waited}s: {last}")
}

/// Forks `spec`'s sandbox from the golden `source` and gives the fork the
/// node's own proxy rules and labels: a fork carries its source's proxy, which
/// does not hold this node's credentials (or, with a Blaxel one, any a
/// supervised node needs). Fails, leaving the fork to the caller to remove,
/// when the golden was made without a proxy: that one cannot take rules.
/// Wait with [`Blaxel::wait_deployed`] before the caller goes on.
pub fn fork_golden(bx: &Blaxel, source: &str, spec: &NodeSandboxSpec, creds: &NodeCredentials) -> Result<()> {
    let current = bx.get_json(source)?.ok_or_else(|| anyhow::anyhow!("no sandbox named {source} to fork"))?;
    let routes = current["spec"]["network"]["proxy"]["routing"].as_array().map_or(0, Vec::len);
    // A tod golden holds no routes (a fork keeps none) and does not need any:
    // it is a fork of an original that had them, and only the node's own
    // fork is ever given the node's rules.
    let source_kind = current["metadata"]["labels"]["tod-kind"].as_str();
    // Never a node's sandbox: its work and credentials are not for another node.
    if let Some(why) = crate::provision::fork_source_refusal(source, source_kind) {
        bail!("{why}");
    }
    let tod_golden = source_kind == Some(crate::golden::KIND_GOLDEN)
        && current["metadata"]["labels"][crate::golden::LABEL_FROM].as_str().is_some();
    if routes == 0 && !tod_golden {
        bail!(
            "{source} was made without a proxy, so a fork of it cannot carry the node's credentials; \
             rebuild it with one (`blaxel-sbx golden refresh`)"
        );
    }
    // A fork's proxy variables come back as an unrendered template; the
    // sandbox's local proxy is what works.
    let mut envs = env_for(spec, creds);
    envs.extend(crate::provision::local_proxy_env().into_iter().map(|(k, v)| (k, v.to_string())));
    bx.fork_with_envs(source, spec.name, &envs)?;
    bx.wait_deployed(spec.name, std::time::Duration::from_secs(300))?;
    let proxy = proxy_spec(&proxy_rules(creds, spec.orchestrator_host, spec.claude_via));
    let env_label = env_fingerprint(&creds.custom);
    let creds_label = node_creds_fingerprint(spec, creds);
    let [ready, origin] = crate::provision::golden_state_not_inherited();
    let labels = [
        ready,
        origin,
        ("tod-kind", "node"),
        ("tod-user", spec.user),
        ("tod-node", spec.node),
        (ENV_LABEL, env_label.as_str()),
        (CREDS_LABEL, creds_label.as_str()),
        // The fork has the golden's `true`; a node's sandbox is left to the
        // workspace's idle prune (only goldens and the orchestrator are kept).
        (crate::blaxel::LABEL_KEEP_WHEN_IDLE, crate::blaxel::KEEP_WHEN_IDLE_NO),
    ];
    bx.update_proxy(spec.name, &proxy, &labels)
        .map_err(|err| err.context(format!("give {} the node's credentials (its proxy is {source}'s)", spec.name)))
}

/// Names `localhost` in `/etc/hosts` when the image left it out (Blaxel's
/// images ship it empty). curl resolves `localhost` by itself; most programs
/// do not, and the sandbox's proxy is `http://localhost:49152`.
const LOOPBACK_HOSTS: &str = "{ grep -qw localhost /etc/hosts 2>/dev/null || \
     printf '127.0.0.1 localhost\\n::1 localhost ip6-localhost ip6-loopback\\n' >> /etc/hosts; }";

/// The Claude ACP adapter's npm package: the only adapter tod runs Claude on
/// (`tod_agent::claude_adapter`).
const CLAUDE_ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";

/// Installs the Claude adapter globally when the image lacks it, as an image
/// baked before it replaced `claude-code-acp` does; otherwise a Claude node
/// fails every step with "the Claude ACP adapter is not installed". Exits 0
/// at once when it is there, 3 when there is no npm to install it with.
fn claude_adapter_script() -> String {
    format!(
        "command -v claude-agent-acp >/dev/null 2>&1 && exit 0; \
         command -v npm >/dev/null 2>&1 || {{ echo 'no npm in the image'; exit 3; }}; \
         echo installing; npm install -g --silent --prefix /usr/local {CLAUDE_ADAPTER_PACKAGE} 2>&1"
    )
}

/// See [`claude_adapter_script`]. A sandbox that cannot have it still runs
/// a node on the mock agent, so failing is only a warning.
/// The poke that starts the supervisor, and every wake, runs `curl` in the
/// sandbox, which Blaxel's own base image does not ship.
fn ensure_curl(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    let check = bx.run(url, "command -v curl >/dev/null 2>&1", 30)?;
    if check.exit_code == 0 {
        return Ok(());
    }
    progress("installing curl (the image lacks it)…");
    let res = bx.run(url, &format!("sh -c {} 2>&1", shell_quote(CURL_INSTALL_SCRIPT)), 300)?;
    if res.exit_code != 0 {
        bail!("installing curl failed (exit {}): {}", res.exit_code, res.output().trim());
    }
    Ok(())
}

/// Installs curl with whichever package manager the image has.
const CURL_INSTALL_SCRIPT: &str = "set -e\n\
    if command -v apk >/dev/null 2>&1; then apk add --no-cache curl ca-certificates\n\
    elif command -v apt-get >/dev/null 2>&1; then apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq curl ca-certificates\n\
    elif command -v dnf >/dev/null 2>&1; then dnf install -y curl\n\
    elif command -v microdnf >/dev/null 2>&1; then microdnf install -y curl\n\
    elif command -v yum >/dev/null 2>&1; then yum install -y curl\n\
    else echo 'no package manager to install curl with'; exit 1; fi\n";

fn ensure_claude_adapter(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    let check = bx.run(url, "command -v claude-agent-acp >/dev/null 2>&1", 30)?;
    if check.exit_code == 0 {
        return Ok(());
    }
    progress("installing the Claude agent adapter (the image lacks it)…");
    let res = bx.run(url, &format!("sh -c {}", shell_quote(&claude_adapter_script())), 600)?;
    if res.exit_code != 0 {
        progress(&format!(
            "warning: could not install {CLAUDE_ADAPTER_PACKAGE} (exit {}), so the node cannot run Claude: {}",
            res.exit_code,
            res.output().trim()
        ));
    }
    Ok(())
}

/// Install or refresh the managed adapter for Codex in a cloud node.
pub fn ensure_codex_adapter(bx: &Blaxel, url: &str, progress: &mut dyn FnMut(&str)) -> Result<()> {
    let script = include_str!("../../../assets/agent/codex-adapter.sh");
    progress("checking the Codex ACP adapter…");
    let result = bx.run(url, &format!("sh -lc {}", shell_quote(script)), 240)?;
    if result.exit_code != 0 {
        bail!("could not install or update Codex ACP (exit {}): {}", result.exit_code, result.output().trim());
    }
    Ok(())
}

/// The command the relay runs to start the supervisor (its default
/// `--supervisor-cmd`).
pub fn supervisor_command() -> String {
    format!("{SUPERVISOR_PATH} wake --workspace \"{WORKSPACE_PROBE}\"")
}

/// What a wake's Blaxel schedule runs in the node's sandbox: a poke of the
/// relay, which starts the supervisor (with the environment only it is
/// given) or signals the one running, exactly as a poke from outside does.
/// Should the relay not be running (the sandbox was restarted, not just
/// woken), the supervisor is started directly. The process API runs it
/// with a shell.
///
/// Why the fallback does not start the relay: the relay's environment (the
/// supervisor's secrets, `relay_env`) is handed to it by the process API when
/// `start` starts it and is deliberately written to no file, so nothing in
/// the sandbox can reconstruct it. Instead the fallback runs the supervisor
/// detached (`setsid`, its own session and process group, output discarded)
/// and returns at once: the process API's 120 s timeout (`schedule_body`)
/// kills only the shell, not the supervisor. It still runs untracked, and
/// the relay adopts it when it is back (`tod-relay`'s `liveness`).
pub fn wake_command() -> String {
    format!(
        "curl -fsS -m 20 -X POST http://127.0.0.1:{RELAY_PORT}/poke || \
         {{ nohup setsid {} </dev/null >/dev/null 2>&1 & }}",
        supervisor_command()
    )
}

/// Pokes the relay on loopback, retrying while it starts listening.
pub fn poke_script() -> String {
    format!(
        "for i in 1 2 3 4 5 6 7 8 9 10; do \
         curl -fsS -X POST http://127.0.0.1:{RELAY_PORT}/poke && exit 0; sleep 1; done; exit 1"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_never_forked_from_another_nodes_sandbox() {
        let posts = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = posts.clone();
        let bx = crate::fake::blaxel(move |method, path| {
            if method != "GET" {
                seen.lock().unwrap().push(format!("{method} {path}"));
            }
            (200, r#"{"metadata":{"name":"other","labels":{"tod-kind":"node"}},"status":"DEPLOYED","spec":{}}"#.to_string())
        });
        let spec = NodeSandboxSpec {
            name: "tod-new-1",
            image: "",
            region: "us",
            memory_mb: 1024,
            user: "u",
            node: "n",
            orchestrator_host: "h",
            orchestrator_cli_url: "u",
            agent: None,
            claude_via: Default::default(),
            scheduler: Default::default(),
            workspace: "ws",
        };
        let err = fork_golden(&bx, "other", &spec, &NodeCredentials::default()).unwrap_err();
        assert!(format!("{err:#}").contains("is a node's sandbox"), "{err:#}");
        assert!(posts.lock().unwrap().is_empty(), "nothing was forked: {:?}", posts.lock().unwrap());
    }

    fn result(exit_code: i32, logs: &str) -> crate::blaxel::ProcessResult {
        crate::blaxel::ProcessResult { exit_code, logs: Some(logs.to_string()), status: None }
    }

    #[test]
    fn probe_retries_until_the_proxy_works() {
        let mut replies = vec![
            result(128, "fatal: could not read Username for 'https://github.com'"),
            result(PROBE_NO_NODE_ENV, "TOD_NODE is ''"),
            result(0, "abc\tHEAD"),
        ]
        .into_iter();
        let mut slept = Vec::new();
        let mut said = Vec::new();
        wait_proxy_ready_with(
            &mut || Ok(replies.next().unwrap()),
            &mut |d| slept.push(d.as_secs()),
            &[1, 2, 4],
            &mut |m| said.push(m.to_string()),
        )
        .unwrap();
        assert_eq!(slept, [1, 2]);
        assert_eq!(said.len(), 2);
    }

    #[test]
    fn probe_failure_after_the_budget_names_what_was_missing() {
        let mut slept = 0;
        let err = wait_proxy_ready_with(
            &mut || Ok(result(128, "fatal: could not read Username")),
            &mut |d| slept += d.as_secs(),
            &[1, 2],
            &mut |_| {},
        )
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("after 3s") && msg.contains("GitHub access through the proxy") && msg.contains("could not read Username"), "{msg}");
        assert_eq!(slept, 3);
        let err = wait_proxy_ready_with(&mut || Ok(result(PROBE_NO_NODE_ENV, "x")), &mut |_| {}, &[], &mut |_| {}).unwrap_err();
        assert!(format!("{err:#}").contains("the node's environment"));
    }

    #[test]
    fn probe_script_checks_env_and_reads_the_repo_without_prompting() {
        let s = probe_script("https://github.com/o/r.git", "n-1");
        assert!(s.contains("TOD_NODE") && s.contains("n-1"), "{s}");
        assert!(s.contains("GIT_TERMINAL_PROMPT=0 git ls-remote --exit-code"), "{s}");
        assert!(s.contains("https://github.com/o/r.git"), "{s}");
    }

    #[test]
    fn checkout_retries_one_authentication_failure_then_fails() {
        let auth = "fatal: could not read Username for 'https://github.com'";
        let mut replies = vec![result(128, auth), result(0, "")].into_iter();
        let mut slept = 0;
        checkout_with_auth_retry(&mut || Ok(replies.next().unwrap()), &mut |_| slept += 1, "u", "b", &mut |_| {}).unwrap();
        assert_eq!(slept, 1);

        let mut calls = 0;
        let err = checkout_with_auth_retry(
            &mut || {
                calls += 1;
                Ok(result(128, auth))
            },
            &mut |_| {},
            "u",
            "b",
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(calls, 2);
        assert!(format!("{err:#}").contains("checking out b failed (exit 128)"));

        let mut calls = 0;
        checkout_with_auth_retry(
            &mut || {
                calls += 1;
                Ok(result(1, "fatal: not our ref"))
            },
            &mut |_| {},
            "u",
            "b",
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(calls, 1);
    }

    #[test]
    fn curl_install_script_covers_the_common_package_managers() {
        for pm in ["apk add", "apt-get install", "dnf install", "microdnf install", "yum install"] {
            assert!(CURL_INSTALL_SCRIPT.contains(pm), "{pm}");
        }
        assert!(CURL_INSTALL_SCRIPT.starts_with("set -e"));
    }

    #[test]
    fn claude_adapter_script_names_the_adapter_package() {
        let s = claude_adapter_script();
        assert!(s.starts_with("command -v claude-agent-acp"), "{s}");
        assert!(s.contains("npm install -g --silent --prefix /usr/local @agentclientprotocol/claude-agent-acp"));
        assert!(!s.contains("claude-code-acp"));
    }

    /// Runs the script with only `bin` on `PATH`; `npm` there records that
    /// it ran.
    #[cfg(unix)]
    fn run_adapter_script(adapter: bool, npm: bool) -> (i32, bool) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-adapter-{}-{adapter}-{npm}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = |name: &str, body: &str| {
            let p = bin.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        if adapter {
            script("claude-agent-acp", "exit 0");
        }
        if npm {
            script("npm", &format!(": > {}", dir.join("npm-ran").display()));
        }
        let status = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(claude_adapter_script())
            .env("PATH", &bin)
            .status()
            .unwrap();
        let ran = dir.join("npm-ran").exists();
        let _ = std::fs::remove_dir_all(&dir);
        (status.code().unwrap_or(-1), ran)
    }

    #[cfg(unix)]
    #[test]
    fn claude_adapter_script_installs_only_when_missing() {
        assert_eq!(run_adapter_script(true, true), (0, false));
        assert_eq!(run_adapter_script(false, true), (0, true));
        assert_eq!(run_adapter_script(false, false), (3, false));
    }

    /// Runs the `db-query` shim with fake `tod-cli`, `psql` and a workspace
    /// `db-query` on `PATH`; returns (exit code, stdout, stderr, calls made).
    #[cfg(unix)]
    fn run_db_query(tag: &str, args: &[&str], list: &str, psql_row: &str) -> (i32, String, String, String) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-dbq-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        let real = dir.join("workspace-bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        let calls = dir.join("calls");
        let script = |at: &std::path::Path, name: &str, body: &str| {
            let p = at.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let log = calls.display();
        script(
            &bin,
            "tod-cli",
            &format!(
                "echo \"tod-cli $*\" >> {log}\nif [ \"$2\" = list ]; then printf '%s\\n' '{list}'; exit 0; fi\nshift 2; shift 1; [ \"$1\" = -- ] && shift; echo \"opts=$PGOPTIONS\" >> {log}; exec \"$@\""
            ),
        );
        script(&bin, "psql", &format!("echo \"psql $*\" >> {log}\nprintf '%s\\n' '{psql_row}' 'Time: 2.5 ms'"));
        script(&real, "db-query", &format!("echo \"real $*\" >> {log}"));
        std::fs::write(bin.join("db-query"), DB_QUERY_SHIM).unwrap();
        std::fs::set_permissions(bin.join("db-query"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}:{}", bin.display(), real.display(), std::env::var("PATH").unwrap());
        let out = std::process::Command::new(bin.join("db-query"))
            .args(args)
            .env("PATH", path)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let calls = std::fs::read_to_string(&calls).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            calls,
        )
    }

    #[cfg(unix)]
    #[test]
    fn db_query_shim_routes_a_prod_id_through_tod_cli_db_read_only() {
        if std::process::Command::new("jq").arg("--version").output().is_err() {
            return;
        }
        let (code, out, err, calls) = run_db_query(
            "prod",
            &["prod-kb", "select 1 as n;"],
            "prod-kb (database kb, user u@x)",
            r#"[{"n":1}]"#,
        );
        assert_eq!(code, 0, "{err}");
        let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["success"], true);
        assert_eq!(v["data"]["rows"][0]["n"], 1);
        assert_eq!(v["data"]["db"], "prod-kb");
        assert_eq!(v["data"]["execution_time_ms"], 2.5);
        assert!(calls.contains("tod-cli db run prod-kb -- psql"), "{calls}");
        assert!(calls.contains("default_transaction_read_only=on"), "{calls}");
        assert!(!calls.contains("real "), "{calls}");
    }

    #[cfg(unix)]
    #[test]
    fn db_query_shim_names_what_to_do_for_a_database_that_is_not_set_up() {
        let (code, _out, err, calls) = run_db_query("missing", &["prod-platform", "select 1"], "prod-kb (database kb, user u)", "[]");
        assert_eq!(code, 1);
        assert!(err.contains("'prod-platform' is not set up"), "{err}");
        assert!(err.contains("prod-kb"), "{err}");
        assert!(err.contains("request"), "{err}");
        assert!(!calls.contains("db run"), "{calls}");
        // The `-postgres` maintenance database is not a declared one either.
        let (code, _out, err, _) = run_db_query("pg", &["prod-kb-postgres", "select 1"], "prod-kb (database kb, user u)", "[]");
        assert_eq!(code, 1);
        assert!(err.contains("'prod-kb-postgres' is not set up"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn db_query_shim_leaves_local_databases_to_the_workspace_script() {
        let (code, _out, err, calls) = run_db_query("local", &["local-kb", "select 1"], "", "[]");
        assert_eq!(code, 0, "{err}");
        assert!(calls.contains("real local-kb select 1"), "{calls}");
        assert!(!calls.contains("tod-cli"), "{calls}");
    }

    /// Runs the redirect hook on a Bash `command`; the hook's stdout.
    fn run_redirect_hook(tag: &str, command: &str) -> String {
        let dir = tod_test_util::scratch_dir(format!("tod-redirect-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hook = dir.join("redirect.sh");
        let redirects = crate::config::CommandRedirect::parse_all(&["db-query=/usr/local/bin/db-query"]).unwrap();
        std::fs::write(&hook, redirect_hook(&redirects)).unwrap();
        let input = serde_json::json!({ "tool_input": { "command": command } }).to_string();
        let mut child = std::process::Command::new("sh")
            .arg(&hook)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let _ = std::fs::remove_dir_all(&dir);
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn the_redirect_hook_turns_away_the_command_but_not_a_mention_of_it() {
        for denied in [
            "db-query --list",
            "cd /workspace && db-query prod-kb 'select 1'",
            "export PATH=x:$PATH && db-query --list",
            "echo hi; db-query --list",
            "(db-query --list)",
            "ls | db-query --list",
        ] {
            let out = run_redirect_hook("deny", denied);
            let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{denied}: {e}: {out}"));
            assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny", "{denied}");
            assert!(out.contains("/usr/local/bin/db-query instead of db-query"), "{denied}: {out}");
        }
        for passed in [
            "/usr/local/bin/db-query --list",
            "grep -rn db-query .claude/skills",
            "cat scripts/db-query.md",
            "ls",
        ] {
            assert_eq!(run_redirect_hook("pass", passed).trim(), "", "{passed}");
        }
    }

    #[test]
    fn no_redirects_make_no_hook_files() {
        assert!(redirect_bundle(&[]).is_empty());
        let r = crate::config::CommandRedirect::parse_all(&["a=/b"]).unwrap();
        assert_eq!(redirect_bundle(&r)[0].0, "hooks/redirect.sh");
    }

    #[test]
    fn the_settings_step_adds_the_hook_once_and_takes_it_out_keeping_the_rest() {
        let dir = tod_test_util::scratch_dir(format!("tod-redirect-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::write(dir.join(".claude/settings.json"), r#"{"model":"x","hooks":{"PreToolUse":[{"matcher":"Edit","hooks":[{"type":"command","command":"keep"}]}]}}"#).unwrap();
        // The script names /opt/tod/hooks/redirect.sh: point it at a scratch copy.
        let hook = dir.join("redirect.sh");
        let script = redirect_settings_script().replace(&format!("{TOD_DIR}/{REDIRECT_HOOK_REL}"), hook.to_str().unwrap());
        let run = || {
            let out = std::process::Command::new("sh").arg("-c").arg(&script).env("HOME", &dir).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(".claude/settings.json")).unwrap()).unwrap();
            v
        };
        std::fs::write(&hook, "#!/bin/sh\n").unwrap();
        run();
        let v = run();
        let pre = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2, "{v}");
        assert_eq!(v["model"], "x");
        assert!(pre.iter().any(|h| h["hooks"][0]["command"] == format!("sh {}", hook.display())));
        std::fs::remove_file(&hook).unwrap();
        let v = run();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn db_query_is_installed_beside_tod_cli() {
        assert!(DB_QUERY_SHIM.starts_with("#!/usr/bin/env bash"));
        assert!(DB_QUERY_PATH.starts_with(TOD_DIR));
    }

    #[test]
    fn managed_codex_key_is_only_in_the_openai_proxy_rule() {
        let first = NodeCredentials { codex_api_key: Some("test-key-1".into()), ..Default::default() };
        let second = NodeCredentials { codex_api_key: Some("test-key-2".into()), ..Default::default() };
        let empty = NodeCredentials::default();
        let rules = credential_rules(&first, ClaudeTokenVia::Proxy);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].destination, "api.openai.com");
        assert_eq!(rules[0].header, "Authorization");
        assert_eq!(rules[0].value, "Bearer {{SECRET:codex}}");
        assert_eq!(rules[0].secret_value, "test-key-1");
        assert!(credential_rules(&empty, ClaudeTokenVia::Proxy).is_empty());
        assert_ne!(
            credentials_fingerprint(&first, ClaudeTokenVia::Proxy),
            credentials_fingerprint(&second, ClaudeTokenVia::Proxy),
        );
        assert!(!format!("{first:?} {rules:?}").contains("test-key-1"));
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &first);
        assert!(!body["spec"]["runtime"]["envs"].to_string().contains("test-key-1"));
        assert!(!agent_env(&first, ClaudeTokenVia::Proxy).iter().any(|(_, val)| val == "test-key-1"));
        assert!(!supervisor_env(&first, ClaudeTokenVia::Proxy).iter().any(|(_, val)| val == "test-key-1"));

        let overridden = NodeCredentials {
            custom: vec![CustomCredential {
                name: "node-openai".into(),
                hosts: vec!["api.openai.com".into()],
                header: "authorization".into(),
                template: "Bearer {value}".into(),
                secret_value: "node-key".into(),
            }],
            ..first
        };
        let rules = credential_rules(&overridden, ClaudeTokenVia::Proxy);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].secret_value, "node-key");
    }

    #[test]
    fn codex_subscription_routes_metadata_and_chatgpt_and_rotates_without_api_fallback() {
        let before = NodeCredentials {
            codex_subscription_token: Some("at-fixture-old".into()),
            codex_api_key: Some("sk-fixture-key".into()),
            ..Default::default()
        };
        let rules = credential_rules(&before, ClaudeTokenVia::Proxy);
        assert_eq!(rules.iter().map(|rule| rule.destination.as_str()).collect::<Vec<_>>(), [
            "auth.openai.com", "chatgpt.com",
        ]);
        assert!(rules.iter().all(|rule| rule.secret_value == "at-fixture-old"));
        assert!(!format!("{before:?} {rules:?}").contains("at-fixture-old"));
        let rotated = NodeCredentials { codex_subscription_token: Some("at-fixture-new".into()), ..before.clone() };
        assert_ne!(
            credentials_fingerprint(&before, ClaudeTokenVia::Proxy),
            credentials_fingerprint(&rotated, ClaudeTokenVia::Proxy)
        );
        let overridden = NodeCredentials {
            custom: vec![CustomCredential {
                name: "node-auth".into(),
                hosts: vec!["auth.openai.com".into()],
                header: "Authorization".into(),
                template: "Bearer {value}".into(),
                secret_value: "node-token".into(),
            }],
            ..before
        };
        let overridden = credential_rules(&overridden, ClaudeTokenVia::Proxy);
        assert_eq!(overridden.len(), 1);
        assert_eq!(overridden[0].secret_value, "node-token");
    }

    fn creds() -> NodeCredentials {
        NodeCredentials {
            github_token: Some("ghp_x".into()),
            linear_api_key: Some("lin_y".into()),
            blaxel_token: "bl_z".into(),
            claude_oauth_token: Some("sk-ant-oat01-real".into()),
            codex_api_key: None,
            codex_subscription_token: None,
            custom: Vec::new(),
        }
    }

    fn spec(claude_via: ClaudeTokenVia) -> NodeSandboxSpec<'static> {
        NodeSandboxSpec {
            name: "node-1",
            image: "img",
            region: "us-was-1",
            memory_mb: 4096,
            user: "u1",
            node: "n1",
            orchestrator_host: "orch.bl.run",
            orchestrator_cli_url: "https://orch.bl.run/port/8090/cli",
            agent: Some("mock"),
            claude_via,
            scheduler: SchedulerKind::Blaxel,
            workspace: "ws-1",
        }
    }

    #[test]
    fn the_node_is_told_its_scheduler_and_workspace() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        assert_eq!(env_value(&body, SCHEDULER_ENV).as_deref(), Some("blaxel"));
        assert_eq!(env_value(&body, BLAXEL_WORKSPACE_ENV).as_deref(), Some("ws-1"));
        let orch = NodeSandboxSpec { scheduler: SchedulerKind::Orchestrator, ..spec(ClaudeTokenVia::Proxy) };
        assert_eq!(env_value(&create_body(&orch, &creds()), SCHEDULER_ENV).as_deref(), Some("orchestrator"));
    }

    #[test]
    fn a_base_is_labelled_apart_from_nodes() {
        let node = spec(ClaudeTokenVia::Proxy);
        assert_eq!(create_body(&node, &creds())["metadata"]["labels"]["tod-kind"], "node");
        let base = NodeSandboxSpec { name: "tod-node-base", node: "", ..node };
        assert_eq!(create_body(&base, &creds())["metadata"]["labels"]["tod-kind"], "node-base");
    }

    /// Only goldens and the orchestrator are kept through the workspace's
    /// idle prune; a node's sandbox is left to it.
    #[test]
    fn a_node_sandbox_is_left_to_the_idle_prune() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        assert_eq!(
            body["metadata"]["labels"][crate::blaxel::LABEL_KEEP_WHEN_IDLE],
            crate::blaxel::KEEP_WHEN_IDLE_NO
        );
    }

    #[test]
    fn a_wake_pokes_the_relay_and_falls_back_to_a_detached_supervisor() {
        let cmd = wake_command();
        assert!(cmd.starts_with("curl -fsS -m 20 -X POST http://127.0.0.1:2222/poke || "), "{cmd}");
        assert!(!cmd.contains("exec "), "the fallback must not run the supervisor in the timed shell: {cmd}");
        assert!(cmd.contains(&format!("nohup setsid {} </dev/null >/dev/null 2>&1 &", supervisor_command())), "{cmd}");
    }

    #[test]
    fn rules_name_exact_hosts_with_the_right_headers() {
        let rules = proxy_rules(&creds(), "orch-ws.bl.run", ClaudeTokenVia::Proxy);
        let hosts: Vec<&str> = rules.iter().map(|r| r.destination.as_str()).collect();
        assert_eq!(
            hosts,
            ["api.github.com", "github.com", "api.linear.app", "api.anthropic.com", "api.blaxel.ai", "orch-ws.bl.run"]
        );
        assert_eq!(rules[0].value, "Bearer {{SECRET:github}}");
        assert_eq!(rules[1].value, "Basic {{SECRET:github_basic}}");
        assert_eq!(rules[1].secret_value, "eC1hY2Nlc3MtdG9rZW46Z2hwX3g="); // x-access-token:ghp_x
        assert_eq!(rules[2].value, "{{SECRET:linear}}");
        assert_eq!(rules[3].header, "Authorization");
        assert_eq!(rules[3].value, "Bearer {{SECRET:claude}}");
        assert_eq!(rules[3].secret_value, "sk-ant-oat01-real");
        assert!(rules.iter().all(|r| !r.destination.contains('*')));
    }

    #[test]
    fn missing_credentials_leave_their_rules_out() {
        let creds = NodeCredentials { blaxel_token: "b".into(), ..Default::default() };
        let rules = proxy_rules(&creds, "o.bl.run", ClaudeTokenVia::Proxy);
        assert_eq!(rules.len(), 2);
        // A blank Claude token is no token.
        let creds = NodeCredentials { claude_oauth_token: Some("  ".into()), ..creds };
        assert_eq!(proxy_rules(&creds, "o.bl.run", ClaudeTokenVia::Proxy).len(), 2);
        assert_eq!(supervisor_env(&creds, ClaudeTokenVia::Env), tf_only());
    }

    #[test]
    fn secrets_are_only_in_the_proxy_spec() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        let runtime = body["spec"]["runtime"].to_string();
        assert!(!runtime.contains("ghp_x") && !runtime.contains("lin_y") && !runtime.contains("bl_z"));
        assert!(!runtime.contains("sk-ant-oat01-real"));
        assert!(runtime.contains("NODE_USE_ENV_PROXY"));
        assert!(runtime.contains(GH_TOKEN_PLACEHOLDER));
        assert!(runtime.contains("TOD_SUPERVISOR_AGENT"));
        let proxy = body["spec"]["network"]["proxy"].to_string();
        assert!(proxy.contains("ghp_x") && proxy.contains("{{SECRET:github}}"));
        assert!(!format!("{:?}", creds()).contains("ghp_x"));
    }

    #[test]
    fn debug_never_shows_a_credential() {
        let shown = format!("{:?}", creds());
        for secret in ["ghp_x", "lin_y", "bl_z", "sk-ant-oat01-real"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert!(shown.contains("claude_oauth_token: Some(\"<set>\")"), "{shown}");
        let rules = proxy_rules(&creds(), "o.bl.run", ClaudeTokenVia::Proxy);
        assert!(!format!("{rules:?}").contains("sk-ant-oat01-real"));
    }

    fn env_value(body: &Value, name: &str) -> Option<String> {
        body["spec"]["runtime"]["envs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["name"] == name)
            .map(|e| e["value"].as_str().unwrap().to_string())
    }

    #[test]
    fn github_through_the_proxy_is_flagged_only_with_a_token() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        assert_eq!(env_value(&body, GITHUB_AUTH_ENV).as_deref(), Some(GITHUB_AUTH_PROXY));
        let none = NodeCredentials { github_token: None, ..creds() };
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &none);
        assert_eq!(env_value(&body, GITHUB_AUTH_ENV), None);
        // `gh` gets its placeholder either way.
        assert_eq!(env_value(&body, "GH_TOKEN").as_deref(), Some(GH_TOKEN_PLACEHOLDER));
    }

    #[test]
    fn proxy_mode_gives_the_sandbox_only_a_placeholder() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        assert_eq!(env_value(&body, CLAUDE_TOKEN_ENV).as_deref(), Some(CLAUDE_TOKEN_PLACEHOLDER));
        assert!(!body["spec"]["runtime"].to_string().contains("sk-ant-oat01-real"));
        let routing = body["spec"]["network"]["proxy"]["routing"].as_array().unwrap();
        let claude = routing.iter().find(|r| r["destinations"][0] == "api.anthropic.com").unwrap();
        assert_eq!(claude["headers"]["Authorization"], "Bearer {{SECRET:claude}}");
        assert_eq!(claude["secrets"]["claude"], "sk-ant-oat01-real");
        // Nothing goes to the supervisor beyond the sandbox's environment.
        assert_eq!(supervisor_env(&creds(), ClaudeTokenVia::Proxy), tf_only());
    }

    #[test]
    fn env_mode_gives_the_token_to_the_supervisor_alone() {
        let body = create_body(&spec(ClaudeTokenVia::Env), &creds());
        // Neither the token nor a placeholder in the sandbox-wide
        // environment, and no proxy rule for it.
        assert_eq!(env_value(&body, CLAUDE_TOKEN_ENV), None);
        assert!(!body.to_string().contains("sk-ant-oat01-real"));
        assert!(!body.to_string().contains("api.anthropic.com"));
        let sup = supervisor_env(&creds(), ClaudeTokenVia::Env);
        assert_eq!(sup[sup.len() - 1], (CLAUDE_TOKEN_ENV.to_string(), "sk-ant-oat01-real".to_string()));
        assert!(sup.iter().any(|(k, _)| k == "TF_PLUGIN_CACHE_DIR"));
        assert!(relay_env(&sup).contains(&(
            "TOD_SUPERVISOR_ENV_CLAUDE_CODE_OAUTH_TOKEN".to_string(),
            "sk-ant-oat01-real".to_string()
        )));
    }

    fn tf_only() -> Vec<(String, String)> {
        terraform_cache_env().into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn the_supervisor_and_so_its_agents_get_the_terraform_cache_through_the_relay() {
        // The relay takes `TOD_SUPERVISOR_ENV_<NAME>` and gives `<NAME>` to the
        // supervisor alone, whose agents inherit it.
        let relay = relay_env(&supervisor_env(&NodeCredentials::default(), ClaudeTokenVia::Proxy));
        assert!(relay.contains(&("TOD_SUPERVISOR_ENV_TF_PLUGIN_CACHE_DIR".to_string(), TF_PLUGIN_CACHE_DIR.to_string())));
        assert!(relay.iter().any(|(k, v)| k == "TOD_SUPERVISOR_ENV_TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE" && v == "1"));
    }

    #[test]
    fn the_env_fingerprint_follows_credentials_and_hides_values() {
        let c = |value: &str| CustomCredential {
            name: "a".into(),
            hosts: vec!["h.io".into()],
            header: "Authorization".into(),
            template: "Bearer {value}".into(),
            secret_value: value.into(),
        };
        assert_eq!(env_fingerprint(&[]), "none");
        assert_eq!(env_fingerprint(&[c("x")]), env_fingerprint(&[c("x")]));
        assert_ne!(env_fingerprint(&[c("x")]), env_fingerprint(&[c("y")]));
        assert!(!env_fingerprint(&[c("x")]).contains('x') || env_fingerprint(&[c("x")]).len() == 16);
    }

    #[test]
    fn an_interactive_sandbox_gets_the_builtin_rules_without_blaxel_ones() {
        let rules = credential_rules(&creds(), ClaudeTokenVia::Proxy);
        let dests: Vec<&str> = rules.iter().map(|r| r.destination.as_str()).collect();
        assert_eq!(dests, ["api.github.com", "github.com", "api.linear.app", "api.anthropic.com"]);
        let env_mode = credential_rules(&creds(), ClaudeTokenVia::Env);
        assert!(!env_mode.iter().any(|r| r.destination == "api.anthropic.com"));
        // proxy_rules is these plus the two Blaxel ones.
        assert_eq!(proxy_rules(&creds(), "o.bl.run", ClaudeTokenVia::Proxy).len(), rules.len() + 2);
    }

    #[test]
    fn the_credentials_fingerprint_covers_builtin_secrets_and_hides_them() {
        let via = ClaudeTokenVia::Proxy;
        assert_eq!(credentials_fingerprint(&NodeCredentials::default(), via), "none");
        let base = credentials_fingerprint(&creds(), via);
        assert_eq!(base.len(), 16);
        assert!(!base.contains("ghp"));
        let changed = NodeCredentials { claude_oauth_token: Some("sk-ant-oat01-new".into()), ..creds() };
        assert_ne!(base, credentials_fingerprint(&changed, via));
        let no_gh = NodeCredentials { github_token: None, ..creds() };
        assert_ne!(base, credentials_fingerprint(&no_gh, via));
        // Env mode keeps the token out of the proxy, so its change is not a recreate.
        assert_eq!(
            credentials_fingerprint(&creds(), ClaudeTokenVia::Env),
            credentials_fingerprint(&changed, ClaudeTokenVia::Env)
        );
    }

    #[test]
    fn an_interactive_agent_gets_placeholders_or_the_token_by_mode() {
        let get = |env: &[(String, String)], k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let proxy = agent_env(&creds(), ClaudeTokenVia::Proxy);
        assert_eq!(get(&proxy, CLAUDE_TOKEN_ENV).as_deref(), Some(CLAUDE_TOKEN_PLACEHOLDER));
        assert_eq!(get(&proxy, "GH_TOKEN").as_deref(), Some(GH_TOKEN_PLACEHOLDER));
        assert_eq!(get(&proxy, GITHUB_AUTH_ENV).as_deref(), Some(GITHUB_AUTH_PROXY));
        assert_eq!(get(&proxy, "NODE_USE_ENV_PROXY").as_deref(), Some("1"));
        assert!(!proxy.iter().any(|(_, v)| v.contains("real") || v == "ghp_x"));
        let env = agent_env(&creds(), ClaudeTokenVia::Env);
        assert_eq!(get(&env, CLAUDE_TOKEN_ENV).as_deref(), Some("sk-ant-oat01-real"));
        // No credentials: only the provider cache, which every sandbox process gets.
        let bare = agent_env(&NodeCredentials::default(), ClaudeTokenVia::Proxy);
        assert_eq!(get(&bare, "TF_PLUGIN_CACHE_DIR").as_deref(), Some(TF_PLUGIN_CACHE_DIR));
        assert_eq!(bare.len(), terraform_cache_env().len());
        assert_eq!(get(&proxy, "TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE").as_deref(), Some("1"));
    }

    #[test]
    fn the_supervised_node_env_shares_terraform_providers() {
        let body = create_body(&spec(ClaudeTokenVia::Proxy), &creds());
        assert_eq!(env_value(&body, "TF_PLUGIN_CACHE_DIR").as_deref(), Some(TF_PLUGIN_CACHE_DIR));
        assert_eq!(env_value(&body, "TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE").as_deref(), Some("1"));
    }

    #[test]
    fn a_linear_environment_entry_replaces_the_app_wide_linear_rule() {
        let rules_for = |creds: &NodeCredentials| credential_rules(creds, ClaudeTokenVia::Proxy);
        let linear_rules = |rules: &[ProxyRule]| -> Vec<(String, String)> {
            rules
                .iter()
                .filter(|r| r.destination == "api.linear.app")
                .map(|r| (r.value.clone(), r.secret_value.clone()))
                .collect()
        };
        // The app-wide key alone: its rule.
        let app_wide = NodeCredentials { linear_api_key: Some("lin_app".into()), ..Default::default() };
        assert_eq!(linear_rules(&rules_for(&app_wide)), [("{{SECRET:linear}}".to_string(), "lin_app".to_string())]);
        // An Environment entry for the host: only that rule, never two for one host.
        let with_entry = NodeCredentials {
            custom: vec![CustomCredential {
                name: "linear_api_key".into(),
                hosts: vec!["api.linear.app".into()],
                header: "Authorization".into(),
                template: "{value}".into(),
                secret_value: "lin_env".into(),
            }],
            ..app_wide
        };
        let rules = linear_rules(&rules_for(&with_entry));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].1, "lin_env");
    }

    #[test]
    fn custom_credentials_become_proxy_rules_and_nothing_reaches_the_supervisor() {
        let creds = NodeCredentials {
            custom: vec![CustomCredential {
                name: "grow-book".into(),
                hosts: vec!["api.growthbook.io".into()],
                header: "Authorization".into(),
                template: "Bearer {value}".into(),
                secret_value: "gb_secret".into(),
            }],
            ..creds()
        };
        let rules = proxy_rules(&creds, "orch.example", ClaudeTokenVia::Proxy);
        let r = rules.iter().find(|r| r.destination == "api.growthbook.io").unwrap();
        assert_eq!(r.header, "Authorization");
        assert_eq!(r.value, "Bearer {{SECRET:env_grow_book}}");
        assert_eq!(r.secret_value, "gb_secret");
        let sup = supervisor_env(&creds, ClaudeTokenVia::Proxy);
        assert_eq!(sup, tf_only());
    }

    #[test]
    fn no_claude_token_means_no_placeholder_and_no_rule() {
        let creds = NodeCredentials { claude_oauth_token: None, ..creds() };
        for via in [ClaudeTokenVia::Proxy, ClaudeTokenVia::Env] {
            let body = create_body(&spec(via), &creds);
            assert_eq!(env_value(&body, CLAUDE_TOKEN_ENV), None);
            assert!(!body.to_string().contains("api.anthropic.com"));
            assert_eq!(supervisor_env(&creds, via), tf_only());
        }
    }

    #[test]
    fn the_supervisor_command_is_the_relays_default() {
        // tod-relay's `--supervisor-cmd` default (crates/tod-relay/src/server.rs).
        assert_eq!(supervisor_command(), format!("/opt/tod/tod-supervisor wake --workspace \"{WORKSPACE_PROBE}\""));
        assert!(poke_script().contains("http://127.0.0.1:2222/poke"));
    }

    #[test]
    fn checkout_sets_git_ca_and_tracks_origin() {
        let me = GitIdentity {
            name: "Ada O'Neil".into(),
            email: "ada@example.com".into(),
        };
        let s = checkout_script("https://github.com/o/r.git", "feat/x", &me, true);
        assert!(s.contains(r"git config user.name 'Ada O'\''Neil'"), "{s}");
        assert!(s.contains("git config user.email ada@example.com"), "{s}");
        // Global too: a submodule's own config does not inherit the checkout's,
        // so its commits would otherwise carry whatever the image baked in.
        assert!(s.contains(r"git config --global user.name 'Ada O'\''Neil'"), "{s}");
        assert!(s.contains("git config --global user.email ada@example.com"), "{s}");
        assert!(s.contains("git config --system http.sslCAInfo \"$SSL_CERT_FILE\""));
        assert!(s.contains("git clone https://github.com/o/r.git /workspace/repo"));
        assert!(s.contains("refs/remotes/origin/feat/x"));
        assert!(s.contains("git checkout -q -B feat/x origin/feat/x"));
        // A new branch starts from origin's default branch, never a stale HEAD.
        assert!(s.contains("git checkout -q --no-track -b feat/x \"$(git symbolic-ref -q --short refs/remotes/origin/HEAD"));
        assert!(!s.contains("else git checkout -q -B feat/x;"));
        // A branch needing quotes stays one word after `origin/`.
        assert!(checkout_script("u", "a b", &me, true).contains("origin/'a b'"));
    }

    #[test]
    fn the_fetch_prunes_so_a_deleted_branch_is_not_checked_out_stale() {
        let me = GitIdentity::fallback();
        let s = checkout_script("https://github.com/o/r.git", "feat/x", &me, true);
        assert_eq!(s.matches("fetch --quiet --prune --no-recurse-submodules origin").count(), 1, "{s}");
        assert!(!s.contains("fetch --quiet origin"), "{s}");
    }

    #[test]
    fn the_fetch_never_recurses_into_submodules() {
        // A golden's blobless submodules cannot supply the commits that old
        // superproject branches point at; recursing failed every first checkout.
        let me = GitIdentity::fallback();
        for allow_clone in [true, false] {
            let s = checkout_script("https://github.com/o/r.git", "feat/x", &me, allow_clone);
            assert_eq!(s.matches("fetch ").count(), s.matches("--no-recurse-submodules").count(), "{s}");
        }
    }

    #[test]
    fn a_fork_uses_the_images_checkout_and_never_clones() {
        let me = GitIdentity::fallback();
        let s = checkout_script("https://github.com/o/r.git", "feat/x", &me, false);
        assert!(!s.contains("git clone"), "{s}");
        // The golden's own checkout is fetched and used where the clone would be.
        assert!(s.contains("elif [ -d /workspace/.git ]; then dir=/workspace; "), "{s}");
        assert!(s.contains("tod_fetch_retry git -C \"$dir\" fetch --quiet --prune --no-recurse-submodules origin"), "{s}");
        // With neither, it fails loudly instead.
        assert!(s.contains("has no repository\" >&2; exit 1"), "{s}");
        assert!(checkout_script("https://github.com/o/r.git", "feat/x", &me, true).contains("git clone"));
    }

    #[test]
    fn the_supervisor_workspace_is_the_clone_else_the_images_checkout() {
        assert!(supervisor_command().contains(WORKSPACE_PROBE));
        assert!(WORKSPACE_PROBE.contains("/workspace/repo/.git") && WORKSPACE_PROBE.contains("echo /workspace;"));
    }
}

#[cfg(test)]
mod bundle_archive_tests {
    use super::*;

    #[test]
    fn the_archive_extracts_to_the_same_files_with_system_tar() {
        let long = format!("process/{}/{}.md", "d".repeat(90), "e".repeat(60));
        let bundles = vec![
            ("process/a.md".to_string(), b"alpha".to_vec()),
            ("media/context/b.md".to_string(), vec![b'b'; 1000]),
            (long.clone(), b"deep".to_vec()),
        ];
        let archive = bundle_archive(&bundles).unwrap();
        assert_eq!(archive.len() % 512, 0);
        let dir = tod_test_util::scratch_dir(format!("tod-bundle-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tar = dir.join("bundles.tar");
        std::fs::write(&tar, &archive).unwrap();
        let out = std::process::Command::new("tar").arg("-xf").arg(&tar).arg("-C").arg(&dir).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        for (rel, bytes) in &bundles {
            assert_eq!(std::fs::read(dir.join(rel)).unwrap(), *bytes, "{rel}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
