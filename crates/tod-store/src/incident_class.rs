//! Classifying a failure the app sees, for cross-node incidents
//! (`doc/requests/design.md` 4.1, `doc/lifecycle/incidents.md`): its kind
//! and a stable signature, so fifty nodes failing the same way are one
//! incident. Conservative by design: what is not recognised is `work`, the
//! change's own failure, which climbs the ladder as before and never parks.
//!
//! The signature is `<kind>:<stable key>`. A known cause has a named key
//! (`auth:github`: a 401 and "token not configured" are one cause); anything
//! else keys on [`crate::failure_signature::of_text`], so ids, timestamps and
//! node-specific paths do not make two nodes' identical failures differ.

use crate::failure_signature::of_text;

/// What kind of failure it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The job's infrastructure, not the change: rerun, bounded (design 4.2).
    CiInfra,
    /// A credential is rejected or missing: one request, never per-node work.
    Auth,
    /// A service cannot be reached.
    ServiceDown,
    /// The model API is overloaded or rate limited.
    Provider,
    /// `tod-cli` or a tod shim fails with one message.
    ToolBroken,
    /// Something this machine provides is down: Docker, a dev container, a
    /// program tod runs. tod checks for it itself (no node is tried for it)
    /// and starts a stopped container once (`tod_core::incident::environment`).
    Environment,
    /// Everything else: the change's own failure.
    Work,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::CiInfra => "ci_infra",
            Kind::Auth => "auth",
            Kind::ServiceDown => "service_down",
            Kind::Provider => "provider",
            Kind::ToolBroken => "tool_broken",
            Kind::Environment => "environment",
            Kind::Work => "work",
        }
    }

    pub fn parse(text: &str) -> Option<Kind> {
        [Kind::CiInfra, Kind::Auth, Kind::ServiceDown, Kind::Provider, Kind::ToolBroken, Kind::Environment, Kind::Work]
            .into_iter()
            .find(|k| k.as_str() == text)
    }

    /// Whether a node failing this way is parked on an incident. A CI
    /// infrastructure failure is rerun per job (it is one job's failure, not a
    /// shared dependency), and `work` is the change's own.
    pub fn parks(self) -> bool {
        matches!(self, Kind::Auth | Kind::ServiceDown | Kind::Provider | Kind::ToolBroken | Kind::Environment)
    }
}

/// Where a failure was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A read or operation on GitHub.
    Github,
    /// An agent turn (the model API, the agent's own login).
    Agent,
    /// The `--error` of an agent-filed request.
    AgentRequest,
    /// `tod-cli` or a tod shim.
    Tool,
    Other,
}

/// What a failure is, and how to recognise the same one again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub kind: Kind,
    /// `<kind>:<key>`; empty for `work` with nothing to key on.
    pub signature: String,
    /// One line for the status bar and the node's "who": "GitHub auth failing".
    pub summary: String,
}

fn named(kind: Kind, key: &str, summary: &str) -> Classification {
    Classification { kind, signature: format!("{}:{key}", kind.as_str()), summary: summary.to_string() }
}

fn has(lower: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| lower.contains(n))
}

/// What this machine provides that a failure says is down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Down {
    Docker,
    /// A dev container that is stopped, or gone.
    Container(String),
    /// Docker (`None`), or a dev container that runs, does not answer: frozen,
    /// as OrbStack's are while the Mac sleeps. Starting it would do nothing.
    NoAnswer(Option<String>),
    /// `program` is not found here, or in a dev container.
    Program { program: String, container: Option<String> },
}

impl Down {
    /// Whether waiting is likely to end it (the machine wakes up), so the user
    /// is asked much later than for something stopped or missing.
    pub fn clears_by_itself(signature: &str) -> bool {
        matches!(Down::of_signature(signature), Some(Down::NoAnswer(_)))
    }

    pub fn signature(&self) -> String {
        match self {
            Down::Docker => "environment:docker".into(),
            Down::Container(name) => format!("environment:container:{name}"),
            Down::NoAnswer(None) => "environment:no-answer".into(),
            Down::NoAnswer(Some(name)) => format!("environment:no-answer:{name}"),
            Down::Program { program, container: None } => format!("environment:program:{program}"),
            Down::Program { program, container: Some(c) } => format!("environment:program:{program}:{c}"),
        }
    }

    /// The thing a signature names, for the recovery check.
    pub fn of_signature(signature: &str) -> Option<Down> {
        let rest = signature.strip_prefix("environment:")?;
        if rest == "docker" {
            return Some(Down::Docker);
        }
        if rest == "no-answer" {
            return Some(Down::NoAnswer(None));
        }
        if let Some(name) = rest.strip_prefix("no-answer:") {
            return Some(Down::NoAnswer(Some(name.into())));
        }
        if let Some(name) = rest.strip_prefix("container:") {
            return Some(Down::Container(name.into()));
        }
        let rest = rest.strip_prefix("program:")?;
        Some(match rest.split_once(':') {
            Some((program, container)) => Down::Program { program: program.into(), container: Some(container.into()) },
            None => Down::Program { program: rest.into(), container: None },
        })
    }

    fn summary(&self) -> String {
        match self {
            Down::Docker => "Docker is not running".into(),
            Down::Container(name) => format!("Dev container {name} is not running"),
            Down::NoAnswer(None) => "Docker is not answering".into(),
            Down::NoAnswer(Some(name)) => format!("Dev container {name} is not answering"),
            Down::Program { program, container: None } => format!("{program} was not found on this machine"),
            Down::Program { program, container: Some(c) } => format!("{program} was not found in dev container {c}"),
        }
    }
}

/// The text up to the next backtick after `before`.
fn name_after<'a>(text: &'a str, before: &str) -> Option<&'a str> {
    let rest = &text[text.find(before)? + before.len()..];
    let name = &rest[..rest.find('`')?];
    (!name.is_empty()).then_some(name)
}

/// What is down, from the words tod's own container and worktree code says it
/// in (`tod_agent::devcontainer`, `fleet::worktree`). Docker comes first: with
/// it down every container reads as missing.
fn down(error: &str, lower: &str) -> Option<Down> {
    if has(
        lower,
        &[
            "failed to connect to the docker api",
            "cannot connect to the docker daemon",
            "docker desktop is unable to start",
            "run docker (is docker installed and running?)",
        ],
    ) {
        return Some(Down::Docker);
    }
    if let Some(name) = name_after(error, "Dev container `").filter(|_| error.contains("` is not running")) {
        return Some(Down::Container(name.into()));
    }
    if let Some(name) = name_after(error, "Dev container `").filter(|_| error.contains("` is not answering")) {
        return Some(Down::NoAnswer(Some(name.into())));
    }
    if lower.contains("s: docker is not answering") {
        return Some(Down::NoAnswer(None));
    }
    if let Some(name) = name_after(error, "No container named `").filter(|_| lower.contains("no such container")) {
        return Some(Down::Container(name.into()));
    }
    if error.contains("spawn treehouse") && lower.contains("no such file or directory") {
        return Some(Down::Program { program: "treehouse".into(), container: None });
    }
    if let Some((_, rest)) = error.split_once("No `treehouse` on the PATH where ")
        && let Some((dir, _)) = rest.split_once(" is (")
        && let Some((_, container)) = dir.rsplit_once(" (in ")
        && !container.starts_with("sandbox ")
    {
        let container = container.trim_end_matches(')').to_string();
        return Some(Down::Program { program: "treehouse".into(), container: Some(container) });
    }
    None
}

/// The JSON data Claude's ACP bridge includes after the human error message,
/// possibly following a parenthesized time zone or an error-chain prefix.
fn acp_rate_limit_data(error: &str) -> Option<serde_json::Value> {
    let (_, response) = error.split_once("ACP error")?;
    let response = response.trim_end().strip_suffix(')')?;
    response.match_indices(" ({").find_map(|(at, _)| {
        let data = serde_json::from_str::<serde_json::Value>(&response[at + 2..]).ok()?;
        (data.get("errorKind")?.as_str()? == "rate_limit").then_some(data)
    })
}

fn acp_reset_ms(data: &serde_json::Value) -> Option<i64> {
    data.get("rateLimit")?.get("resetsAt")?.as_i64()?.checked_mul(1000).filter(|at| *at > 0)
}

/// A launch setting the provider refused ("OpenAI does not offer model
/// `tier:opus` for this session"): a configuration fault shared by every
/// node that launches it, never one node's work (gap 167).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotOffered {
    /// The provider's label as the error gives it ("OpenAI").
    pub host: String,
    /// `model` or `effort`.
    pub what: String,
    pub value: String,
}

/// The refusal named in `error`, if it is one.
pub fn not_offered(error: &str) -> Option<NotOffered> {
    let at = error.find(" does not offer ")?;
    let host = error[..at].split_whitespace().last()?.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    let rest = &error[at + " does not offer ".len()..];
    let (what, rest) = rest.split_once(' ')?;
    if what != "model" && what != "effort" {
        return None;
    }
    let rest = rest.strip_prefix('`')?;
    let value = rest[..rest.find('`')?].to_string();
    (!host.is_empty() && !value.is_empty()).then(|| NotOffered { host, what: what.to_string(), value })
}

/// The rate-limit reset Claude ACP reported, in Unix milliseconds.
pub fn acp_rate_limit_reset_ms(error: &str) -> Option<i64> {
    acp_reset_ms(&acp_rate_limit_data(error)?)
}

/// A renewable subscription window Claude ACP reports even when it omits
/// the absolute reset. A request-rate error need not be a usage window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpUsageWindow {
    FiveHour,
    Weekly,
}

pub fn acp_usage_window_without_reset(error: &str) -> Option<AcpUsageWindow> {
    let data = acp_rate_limit_data(error)?;
    if acp_reset_ms(&data).is_some() {
        return None;
    }
    let kind = data.get("rateLimit").and_then(|limit| limit.get("rateLimitType")).or_else(|| data.get("rateLimitType"));
    match kind.and_then(serde_json::Value::as_str) {
        Some("five_hour") => return Some(AcpUsageWindow::FiveHour),
        Some("seven_day") => return Some(AcpUsageWindow::Weekly),
        Some(_) => return None,
        None => {}
    }
    let message = error.split_once("ACP error")?.1.split(" ({").next()?.to_ascii_lowercase();
    if has(&message, &["you've hit your 5-hour limit", "5-hour limit reached"]) {
        Some(AcpUsageWindow::FiveHour)
    } else if has(&message, &["you've hit your weekly limit", "weekly limit reached"]) {
        Some(AcpUsageWindow::Weekly)
    } else {
        None
    }
}

/// The first host-like word of `text` (`api.github.com`), when it has one.
fn host_of(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let after_scheme = lower.find("://").map(|i| &lower[i + 3..]).unwrap_or(&lower);
    after_scheme
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .find(|w| w.contains('.') && w.chars().any(|c| c.is_ascii_alphabetic()) && !w.starts_with('.') && !w.ends_with('.'))
        .map(str::to_string)
}

/// Where a failed Postgres connection was aimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PgTarget {
    /// A named remote server: the same VPN or allowlist closes every one.
    Remote,
    /// This machine, its container, a compose service or a unix socket: the
    /// node's own environment, never a service that is down for everyone.
    Local,
}

/// A host that is this machine or its container, not a remote server:
/// loopback, a Docker host alias, or a one-word name (a compose service such
/// as `db` or `postgres`; a real remote database has a dotted name or an IP).
fn is_local_pg_host(host: &str) -> bool {
    let h = host.trim_matches(|c| c == '[' || c == ']');
    h.starts_with('/')
        || h == "localhost"
        || h.ends_with(".localhost")
        || h.starts_with("127.")
        || h == "::1"
        || h == "0.0.0.0"
        || h == "host.docker.internal"
        || h == "host.containers.internal"
        || h == "gateway.docker.internal"
        || (!h.contains('.') && !h.contains(':') && !h.is_empty())
}

/// The text between the first `"` after `key` and the next `"`.
fn quoted_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let rest = &text[text.find(key)? + key.len()..];
    let rest = &rest[rest.find('"')? + 1..];
    Some(&rest[..rest.find('"')?])
}

/// A Postgres client (`psql`, libpq, `db-query`) that could not get a session
/// because the connection was closed, reset, refused or timed out, and where it
/// was aimed. `None` when the text is not that, or when it names no host.
///
/// It keys on the failure, not the remote host: the same VPN or allowlist
/// policy closes every database from one machine, so three nodes asking about
/// different hosts are one cause. Three limits keep it from parking nodes that
/// have a problem of their own:
/// - Only a connection line that names its target counts. A bare "server closed
///   the connection unexpectedly" or "SSL SYSCALL error: EOF detected" is what a
///   dev container's local test Postgres says too, and with no host nothing
///   shows the failure is remote, so it stays work (an incident parks every
///   node, so it needs evidence, not a guess).
/// - A local target (see [`PgTarget::Local`]) is the node's environment: work.
/// - The reason (closed, refused, timed out) is read only from that connection
///   line and the two after it (libpq's older format continues there), so an
///   unrelated "timed out" elsewhere in the output does not count. And only a
///   `FATAL:` on that line itself, the server's answer to this connection (a
///   login or grant problem), excludes it; a `FATAL:` from other output does not.
fn postgres_failure(lower: &str) -> Option<PgTarget> {
    let lines: Vec<&str> = lower.lines().collect();
    let start = lines.iter().position(|l| {
        has(l, &["connection to server at", "connection to server on socket", "could not connect to server", "could not connect to postgres"])
    })?;
    let window = lines[start..lines.len().min(start + 3)].join("\n");
    // The server's answer to this connection is on the connection line itself.
    if lines[start].contains("fatal:") {
        return None;
    }
    let cannot = has(
        &window,
        &[
            "server closed the connection",
            "ssl syscall error: eof",
            "ssl connection has been closed unexpectedly",
            "connection refused",
            "connection timed out",
            "timeout expired",
            "timed out",
            "no route to host",
            "network is unreachable",
            "connection reset",
        ],
    );
    if !cannot {
        return None;
    }
    if has(&window, &["on socket", "unix domain socket", "running locally"]) {
        return Some(PgTarget::Local);
    }
    let host = quoted_after(&window, "connection to server at").or_else(|| quoted_after(&window, "running on host"))?;
    if is_local_pg_host(host) {
        return Some(PgTarget::Local);
    }
    // `at "host" (addr)`: a loopback address behind a name is local too.
    if let Some(addr) = window.split_once("\" (").and_then(|(_, r)| r.split(')').next()) {
        if addr.starts_with("127.") || addr == "::1" {
            return Some(PgTarget::Local);
        }
    }
    Some(PgTarget::Remote)
}

/// What a brokered `tod-cli` noun (`db`, `access`) says when it runs outside a
/// cloud sandbox. It is an agent using the wrong tool for its environment, not a
/// broken tool: it never opens an incident ([`is_wrong_environment`]).
pub fn wrong_environment_message(noun: &str) -> String {
    let how = if noun == "db" {
        "query the database directly with the `db-query` skill (requires AWS SSO login)".to_string()
    } else {
        "reach the service directly with the project's own tooling, such as the `db-query` skill for a database \
         (requires AWS SSO login)"
            .to_string()
    };
    format!("`tod-cli {noun}` is only for cloud sandboxes; on this machine or in a dev container, {how}")
}

/// Whether `error` is [`wrong_environment_message`]'s.
pub fn is_wrong_environment(error: &str) -> bool {
    error.contains("is only for cloud sandboxes; on this machine or in a dev container")
}

/// Classifies `error` seen at `source`.
/// The remote a failed git call could not reach, when its output says the
/// transport failed (a dropped connection, a name that did not resolve, a
/// timeout, a 5xx) rather than the remote refusing it: `github` for github.com.
/// Auth, a missing repository or ref, and conflicts are not here.
pub fn git_transport_failure(error: &str, lower: &str) -> Option<String> {
    if !lower.contains("git ") || !tod_sandbox::git_retry::is_transient_network_error(error) {
        return None;
    }
    if lower.contains("github.com") {
        return Some("github".into());
    }
    Some(host_of(error).unwrap_or_else(|| "git-remote".into()))
}

pub fn classify(source: Source, error: &str) -> Classification {
    if is_wrong_environment(error) {
        return Classification { kind: Kind::Work, signature: String::new(), summary: String::new() };
    }
    let lower = error.to_lowercase();
    // What this machine provides comes first: a push or a turn that failed
    // because its container is stopped names GitHub or git too.
    // An agent's own words are not it: Docker may just be missing where it runs.
    if source != Source::AgentRequest
        && let Some(down) = down(error, &lower)
    {
        return Classification { kind: Kind::Environment, signature: down.signature(), summary: down.summary() };
    }
    let github = source == Source::Github || lower.contains("github");

    // Credentials first: a rejected token is never a service being down.
    if github
        && has(
            &lower,
            &[
                "rejected the token",
                "http 401",
                "bad credentials",
                "github token not configured",
                "credentials are not set up",
                "requires authentication",
            ],
        )
    {
        return named(Kind::Auth, "github", "GitHub auth failing");
    }
    if has(
        &lower,
        &[
            "expiredtoken",
            "security token included in the request is expired",
            "sso session associated with this profile has expired",
            "unable to locate credentials",
        ],
    ) {
        return named(Kind::Auth, "aws", "AWS auth failing");
    }
    if lower.contains("blaxel") && has(&lower, &["401", "unauthorized", "authentication", "invalid api key"]) {
        return named(Kind::Auth, "blaxel", "Blaxel auth failing");
    }
    if matches!(source, Source::Agent | Source::AgentRequest)
        && has(
            &lower,
            &[
                "invalid api key",
                "invalid x-api-key",
                "authentication_error",
                "please run /login",
                "oauth token has expired",
                "not logged in",
                "not signed in",
                "failed to authenticate",
            ],
        )
    {
        return named(Kind::Auth, "agent", "The agent's login is failing");
    }

    // A spent GitHub rate limit has its own wait until the reset
    // (`autopilot::github_wait`): it is not an incident.
    // `gh`'s own words for it ("API rate limit exceeded") count too: an
    // agent's tool hitting the limit is a wait, never a `tool_broken` incident
    // (shepherd gap 137).
    let gh_rate_limit = lower.contains("api rate limit exceeded") || lower.contains("secondary rate limit");
    if (github && crate::github::is_rate_limited_message(error)) || gh_rate_limit {
        return Classification { kind: Kind::Work, signature: String::new(), summary: String::new() };
    }

    if source == Source::Agent {
        if let Some(refused) = not_offered(error) {
            let provider_key = match refused.host.to_lowercase().as_str() {
                "codex" => "openai".to_string(),
                host => host.to_string(),
            };
            return Classification {
                kind: Kind::Provider,
                signature: format!(
                    "provider:not_offered:{}:{}:{}",
                    provider_key, refused.what, refused.value.to_lowercase()
                ),
                summary: format!(
                    "{} does not offer {} `{}` (a launch or failover setting is wrong)",
                    refused.host, refused.what, refused.value
                ),
            };
        }
        if acp_rate_limit_data(error).is_some() {
            return named(Kind::Provider, "rate_limit", "The model API is rate limiting");
        }
        if has(&lower, &["overloaded_error", "overloaded", "529"]) {
            return named(Kind::Provider, "overloaded", "The model API is overloaded");
        }
        if has(&lower, &["rate_limit_error", "rate limit", "usage limit", "too many requests", "429"]) {
            return named(Kind::Provider, "rate_limit", "The model API is rate limiting");
        }
    }

    if github && (crate::github::is_transient_message(error) || has(&lower, &["github is unavailable"])) {
        return named(Kind::ServiceDown, "github", "GitHub unreachable");
    }
    // A git fetch, clone or push whose connection to the remote failed
    // (shepherd gap 135): the remote or the network, never the node's work.
    if let Some(key) = git_transport_failure(error, &lower) {
        return Classification {
            kind: Kind::ServiceDown,
            signature: format!("service_down:{key}"),
            summary: format!("{key} unreachable by git"),
        };
    }
    match postgres_failure(&lower) {
        Some(PgTarget::Remote) => return named(Kind::ServiceDown, "postgres", "A Postgres database refuses connections from here"),
        // The node's own database: work, not the generic "network" incident below.
        Some(PgTarget::Local) => return Classification { kind: Kind::Work, signature: String::new(), summary: String::new() },
        None => {}
    }
    if has(
        &lower,
        &[
            "connection refused",
            "dns error",
            "failed to lookup address",
            "could not resolve host",
            "name or service not known",
            "connection reset by peer",
            "temporary failure in name resolution",
        ],
    ) {
        let key = host_of(error).unwrap_or_else(|| match source {
            Source::Github => "github".into(),
            Source::Agent => "agent-network".into(),
            _ => "network".into(),
        });
        return Classification {
            kind: Kind::ServiceDown,
            signature: format!("service_down:{key}"),
            summary: format!("{key} unreachable"),
        };
    }

    if source == Source::Tool {
        let sig = of_text(error);
        if !sig.is_empty() {
            let first = error.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            let first: String = first.chars().take(80).collect();
            return Classification {
                kind: Kind::ToolBroken,
                signature: format!("tool_broken:{sig}"),
                summary: format!("A tod tool is failing: {first}"),
            };
        }
    }

    if crate::github::infra_kind("failure", error).is_some() {
        let kind = crate::github::infra_kind("failure", error).unwrap_or("infrastructure");
        return named(Kind::CiInfra, &kind.replace(' ', "_"), &format!("CI {kind}"));
    }

    let sig = of_text(error);
    Classification {
        kind: Kind::Work,
        signature: if sig.is_empty() { String::new() } else { format!("work:{sig}") },
        summary: String::new(),
    }
}

/// The signature a failing tool's text would be an incident under, for an
/// agent-filed `broken` request whose error is that tool's (the request itself
/// is `AgentRequest`, which names no tool).
pub fn tool_signature(error: &str) -> Option<String> {
    if is_wrong_environment(error) {
        return None;
    }
    let sig = of_text(error);
    (!sig.is_empty()).then(|| format!("tool_broken:{sig}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_model_is_one_provider_cause_whichever_node_hits_it() {
        let error = "OpenAI does not offer model `gpt-5.6-sol` for this session";
        let class = classify(Source::Agent, error);
        assert_eq!(class.kind, Kind::Provider);
        assert_eq!(class.signature, "provider:not_offered:openai:model:gpt-5.6-sol");
        let renamed = classify(Source::Agent, &error.replace("OpenAI", "Codex"));
        assert_eq!(renamed.signature, class.signature);
        assert!(renamed.summary.starts_with("Codex"));
        assert!(class.summary.contains("gpt-5.6-sol"), "{}", class.summary);
        assert_eq!(not_offered(&format!("{error}; it offers: a, b|1796272200000")).unwrap().value, "gpt-5.6-sol");
        assert!(not_offered("the agent does not offer the model asked for; it keeps its own").is_none());
    }

    #[test]
    fn what_this_machine_provides_is_an_environment_cause_named_by_what_is_down() {
        for (error, signature) in [
            (
                "find out whether the branch changed (and the branch push could not be recorded: No container named \
                 `dev-1` (docker: failed to connect to the docker API at unix:///x/docker.sock))",
                "environment:docker",
            ),
            (
                "the branch could not be pushed to GitHub (after 5 of 5 tries): Dev container `dev-1` is not running \
                 — start it, then try again",
                "environment:container:dev-1",
            ),
            (
                "No container named `dev-1` (docker: Error response from daemon: No such container: dev-1)",
                "environment:container:dev-1",
            ),
            (
                "this node's files are not available: spawn treehouse get --lease: No such file or directory (os error 2)",
                "environment:program:treehouse",
            ),
            (
                "No `treehouse` on the PATH where /w/repo (in dev-1) is (tod looked with `sh -c` and `bash -lc`)",
                "environment:program:treehouse:dev-1",
            ),
            (
                "fetch origin: Dev container `dev-1` is not answering (`git` in /w was stopped)",
                "environment:no-answer:dev-1",
            ),
            (
                "No container named `dev-1`: docker inspect --type container dev-1 timed out after 8s: Docker is not answering",
                "environment:no-answer",
            ),
        ] {
            let c = classify(Source::Agent, error);
            assert_eq!((c.kind, c.signature.as_str()), (Kind::Environment, signature), "{error}");
            assert_eq!(Down::of_signature(signature).unwrap().signature(), signature);
        }
        let sandbox = "No `treehouse` on the PATH where /w (in sandbox s1) is (tod looked)";
        assert_ne!(classify(Source::Agent, sandbox).kind, Kind::Environment);
        assert_ne!(classify(Source::Agent, "Dev container `x` has no sshd").kind, Kind::Environment);
    }

    #[test]
    fn credentials_are_auth_whatever_their_wording() {
        for text in [
            "GitHub rejected the token (HTTP 401): it is expired, revoked, or mistyped",
            "GitHub credentials are not set up",
            "GitHub API error: Bad credentials",
        ] {
            let c = classify(Source::Github, text);
            assert_eq!((c.kind, c.signature.as_str()), (Kind::Auth, "auth:github"), "{text}");
        }
        assert_eq!(classify(Source::Other, "An error occurred (ExpiredToken) when calling").signature, "auth:aws");
        assert_eq!(classify(Source::Agent, "Invalid API key · Please run /login").signature, "auth:agent");
        // The same login texts in an agent-filed request (Claude's and Codex's).
        for text in ["Invalid API key · Please run /login", "Codex: you are not signed in. Run `codex login`", "Failed to authenticate. API Error: 401"] {
            let c = classify(Source::AgentRequest, text);
            assert_eq!((c.kind, c.signature.as_str()), (Kind::Auth, "auth:agent"), "{text}");
        }
    }

    #[test]
    fn a_brokered_noun_outside_a_cloud_sandbox_is_agent_work_not_a_broken_tool() {
        for noun in ["db", "access"] {
            let text = wrong_environment_message(noun);
            for source in [Source::Tool, Source::AgentRequest, Source::Agent, Source::Other] {
                let c = classify(source, &text);
                assert_eq!(c.kind, Kind::Work, "{text}");
                assert!(!c.kind.parks() && c.signature.is_empty());
            }
            assert_eq!(tool_signature(&text), None);
        }
    }

    #[test]
    fn a_postgres_connection_the_server_closes_is_one_service_down_whatever_the_host() {
        let kb = r#"psql: error: connection to server at "prod-kb-rds.cv9iw2uvo9td.us-gov-east-1.rds.amazonaws.com" (10.200.111.161), port 5432 failed: server closed the connection unexpectedly. This probably means the server terminated abnormally before or while processing the request."#;
        let platform = r#"psql: error: connection to server at "prod-monolith-replica-rds.cv9iw2uvo9td.us-gov-east-1.rds.amazonaws.com" (10.200.100.136), port 5432 failed: server closed the connection unexpectedly"#;
        for source in [Source::AgentRequest, Source::Tool, Source::Other] {
            let a = classify(source, kb);
            let b = classify(source, platform);
            assert_eq!((a.kind, a.signature.as_str()), (Kind::ServiceDown, "service_down:postgres"), "{source:?}");
            assert_eq!(a.signature, b.signature);
        }
        // A rejected login is a grant problem, not an unreachable server.
        let fatal = r#"psql: error: connection to server at "h" (1.2.3.4), port 5432 failed: FATAL: password authentication failed for user "x""#;
        assert_eq!(classify(Source::AgentRequest, fatal).kind, Kind::Work);
    }

    #[test]
    fn a_postgres_failure_against_this_machine_or_its_container_is_work_not_an_incident() {
        let locals = [
            r#"psql: error: connection to server at "localhost" (127.0.0.1), port 5432 failed: Connection refused"#,
            r#"psql: error: connection to server at "127.0.0.1", port 5432 failed: Connection refused"#,
            r#"psql: error: connection to server at "localhost" (::1), port 5432 failed: Connection refused"#,
            r#"psql: error: connection to server at "host.docker.internal" (192.168.65.254), port 5432 failed: Connection refused"#,
            r#"psql: error: connection to server at "db" (172.18.0.2), port 5432 failed: Connection refused"#,
            r#"psql: error: connection to server at "postgres" (172.18.0.3), port 5432 failed: server closed the connection unexpectedly"#,
            r#"psql: error: connection to server on socket "/var/run/postgresql/.s.PGSQL.5432" failed: No such file or directory"#,
            "psql: error: connection to server on socket \"/var/run/postgresql/.s.PGSQL.5432\" failed: Connection refused\n\tIs the server running locally and accepting connections on that socket?",
            "psql: could not connect to server: Connection refused\n\tIs the server running on host \"localhost\" (127.0.0.1) and accepting\n\tTCP/IP connections on port 5432?",
            // No host at all: nothing shows the failure is remote.
            "server closed the connection unexpectedly",
            "SSL SYSCALL error: EOF detected",
        ];
        for text in locals {
            for source in [Source::AgentRequest, Source::Tool, Source::Other] {
                let c = classify(source, text);
                assert!(!c.kind.parks() || c.signature != "service_down:postgres", "{text}");
                assert_ne!(c.signature, "service_down:postgres", "{text}");
            }
        }
        // A refused local connection stays work, not the generic "network" incident.
        let c = classify(Source::AgentRequest, locals[0]);
        assert_eq!((c.kind, c.signature.as_str()), (Kind::Work, ""));
        // A remote server is still one incident, old libpq format included.
        let remote = "psql: could not connect to server: Connection refused\n\tIs the server running on host \"prod-kb.rds.amazonaws.com\" (10.200.1.2) and accepting\n\tTCP/IP connections on port 5432?";
        assert_eq!(classify(Source::AgentRequest, remote).signature, "service_down:postgres");
        let timeout = r#"psql: error: connection to server at "prod-kb.rds.amazonaws.com" (10.200.1.2), port 5432 failed: timeout expired"#;
        assert_eq!(classify(Source::Tool, timeout).signature, "service_down:postgres");
    }

    #[test]
    fn only_the_servers_fatal_answer_to_this_connection_excludes_a_postgres_reset() {
        let reset = r#"psql: error: connection to server at "prod-kb.rds.amazonaws.com" (10.200.1.2), port 5432 failed: server closed the connection unexpectedly"#;
        // An unrelated FATAL elsewhere in the output does not hide the reset.
        for noise in [
            format!("FATAL: unrelated worker crashed\n{reset}"),
            format!("{reset}\nthread 'main' panicked\nFATAL: something else"),
        ] {
            assert_eq!(classify(Source::AgentRequest, &noise).signature, "service_down:postgres", "{noise}");
        }
        // The server's own FATAL on the connection line is a login problem.
        let fatal = r#"psql: error: connection to server at "prod-kb.rds.amazonaws.com" (10.200.1.2), port 5432 failed: FATAL:  no pg_hba.conf entry for host"#;
        assert_eq!(classify(Source::AgentRequest, fatal).kind, Kind::Work);
    }

    #[test]
    fn a_timeout_elsewhere_in_the_output_is_not_a_postgres_timeout() {
        let text = "psql: error: connection to server at \"prod-kb.rds.amazonaws.com\" (10.200.1.2), port 5432 failed: FATAL:  password authentication failed\n\
                    curl: (28) Operation timed out after 30000 milliseconds\nanother step timed out\nfoo\nbar";
        assert_ne!(classify(Source::AgentRequest, text).signature, "service_down:postgres");
        let far = "connection to server at \"prod-kb.rds.amazonaws.com\" (10.200.1.2), port 5432 failed: some other thing\nx\ny\nrequest timed out";
        assert_ne!(classify(Source::AgentRequest, far).signature, "service_down:postgres");
    }

    #[test]
    fn a_gh_rate_limit_is_a_wait_not_an_incident() {
        let text = "gh run view 9: HTTP 403: API rate limit exceeded for user ID 5";
        for source in [Source::AgentRequest, Source::Tool] {
            let c = classify(source, text);
            assert_eq!(c.kind, Kind::Work, "{source:?}");
            assert!(!c.kind.parks());
        }
    }

    #[test]
    fn provider_service_down_and_tool_failures() {
        assert_eq!(classify(Source::Agent, "API Error: 529 overloaded_error").signature, "provider:overloaded");
        assert_eq!(classify(Source::Agent, "rate_limit_error: slow down").kind, Kind::Provider);
        assert_eq!(classify(Source::Github, "GitHub is unavailable (HTTP 503)").signature, "service_down:github");
        let down = classify(Source::Other, "error sending request for url (https://db.internal.example/x): connection refused");
        assert_eq!((down.kind, down.signature.as_str()), (Kind::ServiceDown, "service_down:db.internal.example"));
        let a = classify(Source::Tool, "tod-cli: no such table foo (pid 4411)");
        let b = classify(Source::Tool, "tod-cli: no such table foo (pid 98)");
        assert_eq!(a.kind, Kind::ToolBroken);
        assert_eq!(a.signature, b.signature);
    }

    #[test]
    fn claude_acp_rate_limit_data_is_classified_even_without_a_reset() {
        let bare = r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 8:10pm (UTC) ({"errorKind":"rate_limit"})"#;
        let timed = r#"opening session: ACP error -32603: Internal error: You've hit your weekly limit · resets 2am (America/Los_Angeles) ({"errorKind":"rate_limit","rateLimit":{"status":"rejected","resetsAt":1795514400,"rateLimitType":"seven_day","unifiedWindows":{"five_hour":{"status":"allowed","resetsAt":1795436400},"seven_day":{"status":"rejected","resetsAt":1795514400}}}})"#;
        for error in [bare, timed] {
            assert_eq!(classify(Source::Agent, error).signature, "provider:rate_limit");
        }
        assert_eq!(acp_rate_limit_reset_ms(timed), Some(1_795_514_400_000));
        assert_eq!(acp_rate_limit_reset_ms(bare), None);
        let unrelated = r#"ACP error -32603: Internal error ({"errorKind":"other","rateLimit":{"resetsAt":1795205400}})"#;
        assert_eq!(acp_rate_limit_reset_ms(unrelated), None);
        assert_eq!(classify(Source::Agent, unrelated).kind, Kind::Work);
        assert_eq!(acp_usage_window_without_reset(bare), Some(AcpUsageWindow::FiveHour));
        assert_eq!(acp_usage_window_without_reset(timed), None);
    }

    #[test]
    fn only_identified_acp_usage_windows_have_slow_retries() {
        let weekly = r#"opening session: ACP error -32603: Internal error: You've hit your weekly limit · resets 10am (UTC) ({"errorKind":"rate_limit"})"#;
        let typed = r#"ACP error -32603: Usage exhausted ({"errorKind":"rate_limit","rateLimit":{"rateLimitType":"seven_day"}})"#;
        for error in [weekly, typed] {
            assert_eq!(acp_usage_window_without_reset(error), Some(AcpUsageWindow::Weekly), "{error}");
        }
        for error in [
            r#"ACP error -32603: Too many requests ({"errorKind":"rate_limit"})"#,
            r#"ACP error -32603: You've hit your weekly limit ({"errorKind":"auth"})"#,
            r#"ACP error -32603: You've hit your weekly limit ({"errorKind":"rate_limit","rateLimitType":"monthly"})"#,
            "You've hit your weekly limit · resets 10am (UTC)",
        ] {
            assert_eq!(acp_usage_window_without_reset(error), None, "{error}");
        }
    }

    #[test]
    fn unknown_failures_are_the_changes_own_work_and_never_park() {
        for text in ["error[E0308]: mismatched types", "assertion failed: left == right", ""] {
            let c = classify(Source::Agent, text);
            assert_eq!(c.kind, Kind::Work, "{text}");
            assert!(!c.kind.parks());
        }
        // A GitHub rate limit has its own wait to the reset.
        let limited = "GitHub rate limit reached (secondary); the token and its access are fine (epoch 1900000000)";
        assert_eq!(classify(Source::Github, limited).kind, Kind::Work);
        // CI infrastructure is rerun per job, not parked.
        let infra = classify(Source::Other, "The runner has received a shutdown signal.");
        assert_eq!(infra.kind, Kind::CiInfra);
        assert!(!infra.kind.parks());
    }

    #[test]
    fn kinds_round_trip_through_their_names() {
        for kind in [Kind::CiInfra, Kind::Auth, Kind::ServiceDown, Kind::Provider, Kind::ToolBroken, Kind::Work] {
            assert_eq!(Kind::parse(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn a_git_call_whose_connection_drops_is_github_service_down_and_a_refusal_is_not() {
        let dropped = "refresh the remote refs of /home/vscode/w/flagship (in workspace-dev-app-1) (git fetch origin): git fetch --quiet --no-recurse-submodules origin failed: Connection to github.com closed by remote host.\nfatal: Could not read from remote repository.";
        for source in [Source::Tool, Source::Other, Source::Github] {
            let c = classify(source, dropped);
            assert_eq!((c.kind, c.signature.as_str()), (Kind::ServiceDown, "service_down:github"), "{source:?}");
            assert!(c.kind.parks());
        }
        for refused in [
            "git fetch origin failed: git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "git fetch origin failed: ERROR: Repository not found.\nfatal: Could not read from remote repository.",
            "git fetch origin failed: fatal: couldn't find remote ref main",
        ] {
            assert_ne!(classify(Source::Tool, refused).kind, Kind::ServiceDown, "{refused}");
        }
    }
}
