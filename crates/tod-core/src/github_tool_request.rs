//! A `broken` or `access` request about one tool's GitHub read failing.
//!
//! An agent reads GitHub through several routes: its GitHub connector (MCP),
//! `gh`, `git` in its checkout, `tod-cli pr`. When one of them fails (a
//! connector's 404 on a pull request `gh pr view` reads, `gh run view` hitting
//! HTTP 403 "API rate limit exceeded", a 5xx) the user cannot help: the
//! failure is that route's, and it clears by itself or by taking another one.
//! Two requests were filed anyway (shepherd gaps 136 and 137: ENG-2552's
//! evaluator on `Cofactr/infra` pull request 576, a connector 404 on a pull
//! request tod itself reads and updates; ENG-3094's phase agent on a `gh`
//! rate limit that reset within the hour, the request staying open eight
//! hours), and each stopped a run for nothing.
//!
//! [`refusal`] is the guard, at the one point every agent request passes
//! (`tod-cli decisions ask`, next to [`crate::missing_tool_request`]). It
//! refuses back to the agent, naming the fallbacks:
//!
//! - a **rate limit** is a wait, not a question: the limit resets by itself
//!   and no person can lift it, so it needs no proof;
//! - a **404 or 5xx** is refused only when tod's own GitHub access reads the
//!   pull request the request names (`probe`). If tod's read fails too, or the
//!   request names no pull request, the failure may be real (a token that
//!   cannot see the repository) and the request reaches the user as before.
//!   Nothing is hidden: the refusal says what to do instead.
//!
//! A rejected credential (401, "Bad credentials", SSO, a missing permission)
//! is never matched: that is the user's.

/// A pull request a request names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: i64,
}

impl std::fmt::Display for PrRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// What failed about the GitHub read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    RateLimit,
    NotFound,
    Server,
}

/// Words that say a credential or permission is the problem: the user's.
/// Checked before anything else, a rate limit included: GitHub's
/// unauthenticated "API rate limit exceeded for <ip>. Authenticated requests
/// get a higher rate limit" means there is no token.
const CREDENTIAL: &[&str] = &[
    "401",
    "bad credentials",
    "rejected the token",
    "requires authentication",
    "must authenticate",
    "authenticated requests",
    "unauthenticated",
    "resource not accessible",
    "saml",
    "sso",
    "token expired",
    "token has expired",
    "not logged in",
    "gh auth login",
    "insufficient scope",
    "missing scope",
    "permission denied",
    "no token",
    "token not configured",
    "refresh token",
    "login expired",
    "expired login",
    "session expired",
    "credential expired",
    "credentials expired",
    "fresh login",
    // Gap 152: a missing scope or permission, a read-only login, a key the
    // person has not supplied.
    // Narrow on purpose (gap 154): a bare "lacks the" or "not authorized" also
    // reads in a tod capability ask ("tod-cli lacks the verb X") that a deploy
    // fixes, so only the GitHub workflow scope and AWS IAM phrasings count.
    "workflow scope",
    "`workflow` scope",
    "create or update workflow",
    "iam:passrole",
    "is not authorized to perform",
    "read-only login",
    "read-only prod",
    "datadog_api_key",
    "datadog_app_key",
    "fresh prod login",
];

/// Signatures of a tod tool failing (a command missing, a shim refusing, an
/// environment variable unset). A deploy can fix these, so they win over every
/// other word in the request: an "aws sso login" hint next to "aws CLI not
/// found" is still tod's. Each is the *message* a failing tool prints
/// (`tod-cli: error ...`, `db-query: ...`, `<tool>: command not found`), never
/// a command line an agent echoed ("I ran `tod-cli db psql`"): the bare tool
/// name is not one, since an expired login's request that echoes the command
/// that hit it is the person's (gap 152: 020e2928, 1c308d7b, 2abf23ee).
const TOD_TOOL_FAILURE: &[&str] = &[
    "db-query:",
    "tod-cli:",
    "tod-sandbox:",
    "command not found",
    "not found (required",
    "aws cli not found",
    "missing prod_",
    "(add to .env)",
];

/// Phrases that say a pull request or change in another repository is itself
/// still waiting on a person. A change described as already merged never counts.
const CHANGE_STILL_WAITS: &[&str] = &[
    "still open",
    "still a draft",
    "still draft",
    "is a draft",
    "is draft",
    "in draft",
    "unmerged",
    "not merged",
    "not yet merged",
    "awaiting review",
    "awaiting approval",
    "awaiting merge",
    "needs review",
    "need review",
    "needs approval",
    "needs to be merged",
    "need to be merged",
    "needs merge",
    "need merge",
    "to be reviewed",
    "to be approved",
    "waiting for review",
    "waiting on review",
];

/// Phrases that say the change is already merged; removed before looking for
/// [`CHANGE_STILL_WAITS`] and the "needs ... merged" form.
const ALREADY_MERGED: &[&str] = &["is merged", "was merged", "are merged", "been merged", "already merged", "merged pr", "is now merged"];

/// Whether the change `lower` names is itself still waiting on a person:
/// "until X is merged", "X needs kb#2914 merged", "still open", "awaiting review".
fn change_still_waits(lower: &str) -> bool {
    if let Some(at) = lower.find("until") {
        if lower[at..].chars().take(120).collect::<String>().contains("merged") {
            return true;
        }
    }
    let mut stripped = lower.to_string();
    for p in ALREADY_MERGED {
        stripped = stripped.replace(p, " ");
    }
    if CHANGE_STILL_WAITS.iter().any(|p| stripped.contains(p)) {
        return true;
    }
    // "needs kb#2914 merged": needs/must, then within a short span "merge".
    ["needs", "need", "must be", "waiting for"].iter().any(|w| {
        stripped.match_indices(w).any(|(at, _)| {
            let span: String = stripped[at + w.len()..].chars().take(30).collect();
            span.contains("merge")
        })
    })
}

/// Whether `lower` names a pull request or a change in another repository
/// (`kb#2914`, `owner/repo#12`, "pull request 12", "PR 12").
fn names_a_change(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let hash = lower.match_indices('#').any(|(at, _)| {
        at > 0 && bytes[at - 1].is_ascii_alphanumeric() && bytes.get(at + 1).is_some_and(|b| b.is_ascii_digit())
    });
    hash || lower.contains("pull request") || contains_word(lower, "pr")
}

/// Whether the cause `text` describes is outside tod and only a person can
/// clear it: a login, token or credential of theirs that expired or was
/// rejected ([`CREDENTIAL`]), or a change in another repository that is itself
/// still waiting on their review or merge (never one described as already
/// merged). A tod tool failure ([`TOD_TOOL_FAILURE`]) always wins: a deploy
/// can fix it. A deploy of tod changes neither, so the deploy sweep
/// ([`crate::decision_recheck`]) leaves such a request pending.
pub fn needs_a_person(text: &str) -> bool {
    let lower = text.to_lowercase();
    if TOD_TOOL_FAILURE.iter().any(|w| lower.contains(w)) {
        return false;
    }
    credential_failing(&lower) || (names_a_change(&lower) && change_still_waits(&lower))
}

/// A [`CREDENTIAL`] word that says the credential is the problem. "SSO" next to
/// a word saying it works ("AWS SSO itself works", "SSO session is valid") is
/// an agent ruling the login out, so the failure is elsewhere (a db-query
/// connection closing), and a deploy may fix it.
fn credential_failing(lower: &str) -> bool {
    const WORKING: &[&str] = &["valid", "work", "active", "succeed", "is fine"];
    CREDENTIAL.iter().any(|w| {
        lower.match_indices(w).any(|(at, _)| {
            let before = at.saturating_sub(40);
            let around = || {
                let start = (before..=at).find(|i| lower.is_char_boundary(*i)).unwrap_or(at);
                let mut end = (at + w.len() + 100).min(lower.len());
                while !lower.is_char_boundary(end) {
                    end -= 1;
                }
                &lower[start..end]
            };
            let word_alone = contains_word(lower, w) && {
                let before_c = lower[..at].chars().next_back();
                let after_c = lower[at + w.len()..].chars().next();
                !before_c.is_some_and(|c| c.is_alphanumeric()) && !after_c.is_some_and(|c| c.is_alphanumeric())
            };
            word_alone && !(*w == "sso" && WORKING.iter().any(|k| around().contains(k)))
        })
    })
}

/// Whole words and names that say the failing thing is GitHub's: `gh`, a
/// GitHub host, a GitHub connector or MCP tool, GitHub's own error text. A
/// pull request or "connector" alone is not.
const GITHUB_WORDS: &[&str] = &["github", "gh", "fetch_pr", "githubusercontent", "pullrequest"];

/// Words of a model provider's own limit: never GitHub's.
const PROVIDER: &[&str] = &["anthropic", "claude", "openai", "rate_limit_error", "overloaded", "tokens per minute", "model api"];

/// Failures that are a command missing, not GitHub answering.
const NOT_GITHUB_FAILURE: &[&str] = &["command not found", "no such file", "executable file not found"];

fn mentions_github(lower: &str) -> bool {
    GITHUB_WORDS.iter().any(|w| contains_word(lower, w))
        || lower.contains("api.github.com")
        || lower.contains("github.com")
        || lower.contains("mcp__github")
        || lower.contains("github mcp")
}

/// The kind of GitHub read failure `text` describes, if it is one of a single
/// tool's and not a credential's.
pub fn classify(text: &str) -> Option<Failure> {
    let lower = text.to_lowercase();
    if !mentions_github(&lower) {
        return None;
    }
    if CREDENTIAL.iter().any(|w| contains_word(&lower, w)) {
        return None;
    }
    if lower.contains("rate limit") || lower.contains("abuse detection") {
        if PROVIDER.iter().any(|w| lower.contains(w)) {
            return None;
        }
        return Some(Failure::RateLimit);
    }
    if NOT_GITHUB_FAILURE.iter().any(|w| lower.contains(w)) {
        return None;
    }
    if contains_word(&lower, "404") || lower.contains("not found") || lower.contains("could not resolve to a pullrequest") {
        return Some(Failure::NotFound);
    }
    if ["500", "502", "503", "504"].iter().any(|c| contains_word(&lower, c))
        || lower.contains("bad gateway")
        || lower.contains("service unavailable")
        || lower.contains("internal server error")
        || lower.contains("something went wrong")
    {
        return Some(Failure::Server);
    }
    None
}

/// `needle` in `haystack` not inside a longer run of letters or digits, so
/// "401" is not found in "14015" and "sso" not in "assorted".
fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(at, _)| {
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + needle.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric()) && !after.is_some_and(|c| c.is_alphanumeric())
    })
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')
}

fn is_simple(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_name_char)
}

/// `owner/repo` as one token, or `None` (paths with more slashes or a dotted
/// owner are not repositories).
fn repo_token(token: &str) -> Option<(String, String)> {
    let token = token.trim_matches(|c: char| !(is_name_char(c) || c == '/'));
    let (owner, repo) = token.split_once('/')?;
    if repo.contains('/') || owner.contains('.') || !is_simple(owner) || !is_simple(repo) {
        return None;
    }
    let repo = repo.trim_end_matches('.');
    if repo.is_empty() {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

fn leading_number(s: &str) -> Option<i64> {
    let digits: String = s.trim_start_matches('#').chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

/// The pull request `text` names: a `github.com/o/r/pull/N` or `/pulls/N`
/// path, `o/r#N`, or an `o/r` token within a few words of "pull request N",
/// "PR N" or "#N".
pub fn pr_ref(text: &str) -> Option<PrRef> {
    let tokens: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\'' | '`'))
        .filter(|t| !t.is_empty())
        .collect();
    for token in &tokens {
        let parts: Vec<&str> = token.split('/').collect();
        for w in parts.windows(4) {
            if matches!(w[2], "pull" | "pulls")
                && is_simple(w[0])
                && is_simple(w[1])
                && let Some(number) = leading_number(w[3])
            {
                return Some(PrRef { owner: w[0].to_string(), repo: w[1].to_string(), number });
            }
        }
        if let Some((left, right)) = token.split_once('#')
            && let Some((owner, repo)) = repo_token(left)
            && let Some(number) = leading_number(right)
        {
            return Some(PrRef { owner, repo, number });
        }
    }
    for (i, token) in tokens.iter().enumerate() {
        let lower = token.to_lowercase();
        let number = if lower.starts_with('#') {
            leading_number(&lower)
        } else if matches!(lower.as_str(), "pr" | "pull" | "request" | "pulls") {
            tokens[i + 1..].iter().take(2).find_map(|t| leading_number(t))
        } else {
            None
        };
        let Some(number) = number else { continue };
        let lo = i.saturating_sub(5);
        let hi = (i + 6).min(tokens.len());
        if let Some((owner, repo)) = tokens[lo..hi].iter().find_map(|t| repo_token(t)) {
            return Some(PrRef { owner, repo, number });
        }
    }
    None
}

/// How long, from the first refusal of a streak, a rate limit is a wait
/// before the request reaches the user: a limit that is still not cleared
/// after this is no longer "resets by itself".
pub const RATE_LIMIT_WAIT_MS: i64 = 60 * 60 * 1000;

/// How many refusals of a streak, at most, before the request goes through.
pub const RATE_LIMIT_MAX_REFUSALS: usize = 12;

/// Refusals older than this belong to an earlier streak.
pub const RATE_LIMIT_STREAK_MS: i64 = 3 * RATE_LIMIT_WAIT_MS;

/// The title of the node-timeline entry each rate-limit refusal leaves, which
/// is the record [`rate_limit_exhausted`] counts.
pub const REFUSAL_NOTE_TITLE: &str = "Request refused: GitHub rate limit";

/// The refusal text for a rate limit.
pub const RATE_LIMIT_REFUSAL: &str = "not recorded: a GitHub rate limit is a wait, not a question. It resets by itself (the \
    reset time is in the error, or `gh api rate_limit`) and nobody can lift it for you. Do the work that does not need that \
    call; read what you need with `git` in your checkout (`git fetch origin`, `git log`, `git diff <base>...HEAD`) or \
    `tod-cli pr` (the app reads GitHub itself, with its own budget) instead of `gh`; if the call is the last thing blocking \
    you, end your turn saying it is waiting on the rate limit and run it again when the next turn starts. This is not \
    unbounded: if the limit is still not clear an hour after the first refusal on this task, the request is recorded and \
    reaches the user.";

/// Whether the rate limit has lasted past the bound, given the times (ms) of
/// this node's earlier rate-limit refusals: the request then goes to the user.
pub fn rate_limit_exhausted(now_ms: i64, refused_at: &[i64]) -> bool {
    let streak: Vec<i64> = refused_at.iter().copied().filter(|t| now_ms - t <= RATE_LIMIT_STREAK_MS).collect();
    let Some(first) = streak.iter().min() else { return false };
    now_ms - first > RATE_LIMIT_WAIT_MS || streak.len() >= RATE_LIMIT_MAX_REFUSALS
}

/// The refusal text for a 404 or 5xx that the app's own access did not share.
pub fn tool_refusal(pr: &PrRef) -> String {
    format!(
        "not recorded: the app's own GitHub access reads {pr} (it exists and is readable), so the failure is in the one tool \
         you used (a connector's 404 or 5xx, a stale or mis-scoped connector), not something the user can supply. Read it \
         another way and carry on: `gh pr view {number} -R {owner}/{repo}` (and `gh pr diff`), `tod-cli pr`, or `git fetch \
         origin pull/{number}/head` in your checkout, then `git diff`. Say in your notes that the connector failed. Ask only \
         if every one of those fails too.",
        number = pr.number,
        owner = pr.owner,
        repo = pr.repo,
    )
}

/// A request refused back to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The error the agent is sent.
    pub text: String,
    /// It was a rate limit: the caller records it (the count behind
    /// [`rate_limit_exhausted`]).
    pub rate_limit: bool,
}

/// The refusal for a request with `reason`, whose text is `fields` (question,
/// need, command, error, tried, joined), if it is one an agent may not raise.
///
/// `probe` reads the named pull request with the app's own GitHub access and
/// is called only for a 404 or 5xx that names one; `Err` (the app's own read
/// failed, or it has no credential for the repository) leaves the request to
/// reach the user. `refused_at` is when this node's rate-limit requests were
/// refused before, `now_ms` the time now.
pub fn refusal(
    reason: &str,
    fields: &str,
    probe: &dyn Fn(&PrRef) -> Result<(), String>,
    now_ms: i64,
    refused_at: &[i64],
) -> Option<Refusal> {
    if !matches!(reason, "broken" | "access") {
        return None;
    }
    match classify(fields)? {
        Failure::RateLimit => (!rate_limit_exhausted(now_ms, refused_at))
            .then(|| Refusal { text: RATE_LIMIT_REFUSAL.to_string(), rate_limit: true }),
        Failure::NotFound | Failure::Server => proven(fields, probe),
    }
}

/// A 404 or 5xx whose pull request the app's own access reads: the proof that
/// it is the tool's. For requests of any reason (triage's escalation), since
/// a judgment's text may mention a rate limit but cannot be proven one.
pub fn proven(fields: &str, probe: &dyn Fn(&PrRef) -> Result<(), String>) -> Option<Refusal> {
    if !matches!(classify(fields)?, Failure::NotFound | Failure::Server) {
        return None;
    }
    let pr = pr_ref(fields)?;
    probe(&pr).ok().map(|()| Refusal { text: tool_refusal(&pr), rate_limit: false })
}

/// The text of a filed request that [`classify`] and [`pr_ref`] read: the same
/// fields the guard reads when the request is filed (`tod-cli decisions ask`).
pub fn request_text(d: &tod_store::decisions::Decision) -> String {
    [d.question.as_str(), &d.brief.need, &d.brief.command, &d.brief.error, &d.brief.tried.join("\n"), &d.brief.after]
        .join("\n")
}

/// Whether tod's own GitHub access reads `pr`: the proof that a failure an
/// agent reports is its tool's, or has cleared. `Err` says why tod could not
/// (no credential, 404 for tod too, rate limited).
pub fn tod_reads_pull(data_root: &std::path::Path, pr: &PrRef) -> Result<(), String> {
    let store = tod_store::credentials::CredentialStore::from_data_root(data_root);
    let auth = tod_store::credentials::resolve_github_auth(&store).ok_or_else(|| "tod has no GitHub credential".to_string())?;
    let repo = tod_store::github::GithubRepo { owner: pr.owner.clone(), repo: pr.repo.clone() };
    tod_store::github::Github::new(auth).get_pull(&repo, pr.number).map(|_| ()).map_err(|e| e.to_string())
}

/// What tod can read itself to tell whether a request's GitHub failure has
/// cleared (`decision_recheck::sweep_github`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A rate limit: `GET /rate_limit`, whose graphql quota counts only when
    /// the request names graphql.
    RateLimit { graphql: bool },
    Pull(PrRef),
    Run { owner: String, repo: String, run_id: i64 },
    Repo { owner: String, repo: String },
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimit { graphql: false } => write!(f, "GitHub's rate limit"),
            Self::RateLimit { graphql: true } => write!(f, "GitHub's core and graphql rate limits"),
            Self::Pull(pr) => write!(f, "{pr}"),
            Self::Run { owner, repo, run_id } => write!(f, "{owner}/{repo} run {run_id}"),
            Self::Repo { owner, repo } => write!(f, "{owner}/{repo}"),
        }
    }
}

/// The repository a request names outright: a `github.com/o/r` or
/// `repos/o/r` path, or `-R o/r` / `--repo o/r`. (A bare `o/r` is not enough:
/// `src/main` looks the same.)
fn named_repo(text: &str) -> Option<(String, String)> {
    let tokens: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\'' | '`'))
        .filter(|t| !t.is_empty())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        let parts: Vec<&str> = token.split('/').collect();
        for w in parts.windows(3) {
            if matches!(w[0], "github.com" | "repos") && is_simple(w[1]) && is_simple(w[2]) && w[1] != "repos" {
                return Some((w[1].to_string(), w[2].trim_end_matches('.').to_string()));
            }
        }
        if matches!(*token, "-R" | "--repo")
            && let Some((o, r)) = tokens.get(i + 1).and_then(|t| repo_token(t))
        {
            return Some((o, r));
        }
        if let Some(rest) = token.strip_prefix("--repo=")
            && let Some((o, r)) = repo_token(rest)
        {
            return Some((o, r));
        }
    }
    None
}

/// The run a request names: `actions/runs/<id>` or `gh run view <id>`, in the
/// repository the text names.
fn run_ref(text: &str) -> Option<(String, String, i64)> {
    let (owner, repo) = named_repo(text)?;
    let tokens: Vec<&str> = text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\'' | '`')).collect();
    for token in &tokens {
        let parts: Vec<&str> = token.split('/').collect();
        for w in parts.windows(3) {
            if w[0] == "actions"
                && w[1] == "runs"
                && let Some(id) = leading_number(w[2])
            {
                return Some((owner, repo, id));
            }
        }
    }
    for w in tokens.windows(3) {
        if w[0] == "run"
            && matches!(w[1], "view" | "watch" | "rerun" | "download")
            && let Some(id) = leading_number(w[2])
        {
            return Some((owner, repo, id));
        }
    }
    None
}

/// What to read to see whether the failure `text` describes has cleared, or
/// `None` when tod cannot check it (a credential's failure, text that is not a
/// GitHub read failure, a resource tod cannot name).
pub fn target(text: &str) -> Option<Target> {
    match classify(text)? {
        Failure::RateLimit => Some(Target::RateLimit { graphql: text.to_lowercase().contains("graphql") }),
        Failure::NotFound | Failure::Server => {
            if let Some(pr) = pr_ref(text) {
                Some(Target::Pull(pr))
            } else if let Some((owner, repo, run_id)) = run_ref(text) {
                Some(Target::Run { owner, repo, run_id })
            } else {
                named_repo(text).map(|(owner, repo)| Target::Repo { owner, repo })
            }
        }
    }
}

/// Whether the quotas `GET /rate_limit` reported leave room: each checked one
/// has requests remaining, or its reset time (epoch seconds) has passed.
pub fn rate_limits_clear(limits: &tod_store::github::RateLimits, graphql: bool, now_secs: i64) -> Result<(), String> {
    let open = |q: &tod_store::github::Quota| q.remaining > 0 || q.reset <= now_secs;
    if !open(&limits.core) {
        return Err(format!("the core quota is exhausted until {}", limits.core.reset));
    }
    if graphql && let Some(q) = &limits.graphql && !open(q) {
        return Err(format!("the graphql quota is exhausted until {}", q.reset));
    }
    Ok(())
}

/// Read `target` with tod's own GitHub access. `Err` says why not (no
/// credential, still failing, still rate limited).
pub fn read_target(data_root: &std::path::Path, target: &Target) -> Result<(), String> {
    if let Target::Pull(pr) = target {
        return tod_reads_pull(data_root, pr);
    }
    let store = tod_store::credentials::CredentialStore::from_data_root(data_root);
    let auth = tod_store::credentials::resolve_github_auth(&store).ok_or_else(|| "tod has no GitHub credential".to_string())?;
    let gh = tod_store::github::Github::new(auth);
    let repo = |owner: &String, repo: &String| tod_store::github::GithubRepo { owner: owner.clone(), repo: repo.clone() };
    match target {
        Target::Pull(_) => unreachable!("read above"),
        Target::RateLimit { graphql } => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or_default();
            gh.rate_limits().map_err(|e| e.to_string()).and_then(|l| rate_limits_clear(&l, *graphql, now))
        }
        Target::Run { owner, repo: r, run_id } => gh.get_run(&repo(owner, r), *run_id).map_err(|e| e.to_string()),
        Target::Repo { owner, repo: r } => gh.get_repository(&repo(owner, r)).map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTOR: &str = "The GitHub connector must be able to read Cofactr/infra pull request 576 for the independent \
        design evaluation. fetch_pr returned 404 Not Found";
    const RATE: &str = "gh run view 123 failed: HTTP 403: API rate limit exceeded for user ID 5 (https://api.github.com/repos/Cofactr/x/actions/runs/123)";
    const NOW: i64 = 10_000_000_000;

    fn ok(_: &PrRef) -> Result<(), String> {
        Ok(())
    }
    fn fails(_: &PrRef) -> Result<(), String> {
        Err("pull request not found".into())
    }

    fn ask(reason: &str, text: &str, probe: &dyn Fn(&PrRef) -> Result<(), String>) -> Option<String> {
        refusal(reason, text, probe, NOW, &[]).map(|r| r.text)
    }

    #[test]
    fn connector_404_while_tod_reads_the_pr_is_refused_with_fallbacks() {
        let why = ask("broken", CONNECTOR, &ok).unwrap();
        assert!(why.contains("gh pr view 576 -R Cofactr/infra"), "{why}");
        assert!(why.contains("tod-cli pr"));
    }

    #[test]
    fn a_rate_limit_is_a_wait_without_any_probe() {
        let r = refusal("broken", RATE, &|_| panic!("a rate limit needs no proof"), NOW, &[]).unwrap();
        assert!(r.rate_limit && r.text.contains("rate limit is a wait") && r.text.contains("an hour"));
        assert!(ask("access", RATE, &fails).is_some());
    }

    #[test]
    fn a_rate_limit_that_never_clears_reaches_the_user() {
        let hour = RATE_LIMIT_WAIT_MS;
        assert!(refusal("broken", RATE, &ok, NOW, &[NOW - hour / 2]).is_some());
        assert_eq!(refusal("broken", RATE, &ok, NOW, &[NOW - hour - 1, NOW - 1000]), None);
        let many: Vec<i64> = (0..RATE_LIMIT_MAX_REFUSALS as i64).map(|i| NOW - i * 1000).collect();
        assert_eq!(refusal("broken", RATE, &ok, NOW, &many), None);
        assert!(refusal("broken", RATE, &ok, NOW, &[NOW - 100 * hour]).is_some());
    }

    #[test]
    fn when_tods_own_read_fails_too_the_request_reaches_the_user() {
        assert_eq!(ask("broken", CONNECTOR, &fails), None);
    }

    #[test]
    fn a_repository_the_app_has_no_credential_for_reaches_the_user() {
        let none = |_: &PrRef| Err("the app has no GitHub credential".to_string());
        assert_eq!(ask("broken", CONNECTOR, &none), None);
        assert_eq!(proven(CONNECTOR, &none), None);
    }

    #[test]
    fn a_404_naming_no_pull_request_is_not_provably_a_tool_fault() {
        assert_eq!(ask("broken", "the GitHub connector returned 404 for the repository", &ok), None);
    }

    #[test]
    fn server_errors_are_refused_only_with_tod_able_to_read() {
        let text = "gh pr view 12 -R acme/app: GitHub returned HTTP 502 Bad Gateway";
        assert!(ask("broken", text, &ok).is_some());
        assert_eq!(ask("broken", text, &fails), None);
    }

    #[test]
    fn credentials_other_reasons_and_other_providers_pass() {
        for text in [
            "GitHub connector: 401 Bad credentials reading Cofactr/infra pull request 576",
            "gh pr view 576 -R Cofactr/infra: Resource not accessible by integration (HTTP 403), SAML enforcement",
            "the model API is rate limited",
            "gh api repos/Cofactr/infra/pulls/576: HTTP 403: API rate limit exceeded for 1.2.3.4. (But here's the good news: Authenticated requests get a higher rate limit.)",
            "Claude API rate limit reached (rate_limit_error) while gh pr view 5 -R o/r ran",
        ] {
            assert_eq!(ask("broken", text, &ok), None, "{text}");
        }
        assert_eq!(ask("intent", CONNECTOR, &ok), None);
        assert_eq!(ask("other", RATE, &ok), None);
    }

    #[test]
    fn causes_only_a_person_can_clear_are_told_from_tod_faults() {
        for t in [
            "the stored refresh token expired 2026-11-26",
            "needs kb#2914 merged",
            "waiting for Cofactr/kb pull request 2914 to be reviewed",
            "aws sso login required",
            // Gap 152: the other live phrasings (cd5da19b, ec7967de, 93dfaf37, 86a90086).
            "gh push refused: the token lacks the workflow scope, needed to change .github/workflows",
            "the role is not authorized to perform iam:PassRole on the task execution role",
            "the read-only prod-kb login cannot run the migration; need a writable login",
            "DATADOG_API_KEY and DATADOG_APP_KEY must be set for the monitor lookup",
            // Gap 152: an expired login whose text echoes a command is still the person's.
            "AWS SSO expired; `tod-cli db psql prod-kb` needs a fresh aws sso login",
            "kb#2851 is still open as a draft",
            // Gap 154: the narrowed phrasings stay a person's.
            "refusing to allow an OAuth App to create or update workflow `.github/workflows/ci.yml` without `workflow` scope",
            "User: arn:aws:sts::123456789012:assumed-role/dev/jo is not authorized to perform: ecs:RunTask",
            "digikey-api must authenticate to prod-kb and cannot until kb#2914 (RDS IAM) is merged",
        ] {
            assert!(needs_a_person(t), "{t}");
        }
        // Gap 150 follow-up: live requests that name a merged PR beside a tod fault.
        for t in [
            "Release step needs prod access I don't have. The PR (Cofactr/kb#2845) is merged. I ran: db-query prod-kb ... got: 'db-query: aws CLI not found (required for prod-kb IAM auth)'",
            "Release steps need prod KB access I lack. PR kb#2833 is merged ... db-query: missing PROD_KB_HOST (add to .env)",
            "Post-release smoke blocked for kb#2840 (merged): aws CLI not found; run aws sso login",
            "tod-cli pr status fails on a merged PR",
            "Restore GitHub connector reads for the task's three linked pull requests, needed for the risk review",
            "Post-release smoke blocked: db-query prod-kb says the server closed the connection; aws --profile p sts get-caller-identity succeeds (SSO session is valid)",
            "db-query: aws CLI not found",
            "tod-cli: command not found",
            "tod-cli: error: could not open the database; aws sso login",
            "tod-sandbox: could not reach the sandbox; SSO login",
            // Gap 154: a tod capability ask is a deploy's to fix.
            "tod-cli lacks the verb `foo`",
            "the agent is not authorized by tod-cli to read the node",
            "the review command fails with exit 2",
            "assorted failures",
        ] {
            assert!(!needs_a_person(t), "{t}");
        }
    }

    #[test]
    fn words_that_only_contain_gh_or_mention_a_pull_request_are_not_github() {
        for text in [
            "I worked through it, though pnpm: command not found while on pull request 12 in acme/app",
            "the connector for Postgres returned 404 while checking PR 12 in acme/app",
            "pnpm: command not found (working on pull request 12 of acme/app)",
            "gh: command not found while reading acme/app pull request 12",
        ] {
            assert_eq!(ask("broken", text, &ok), None, "{text}");
        }
    }

    #[test]
    fn pull_requests_are_found_in_each_form() {
        let want = Some(PrRef { owner: "Cofactr".into(), repo: "infra".into(), number: 576 });
        for text in [
            "Cofactr/infra pull request 576",
            "https://github.com/Cofactr/infra/pull/576",
            "GET /repos/Cofactr/infra/pulls/576 -> 404",
            "Cofactr/infra#576 is unreadable",
            "gh pr view 576 -R Cofactr/infra",
            "PR #576 in Cofactr/infra",
        ] {
            assert_eq!(pr_ref(text), want, "{text}");
        }
        assert_eq!(pr_ref("this and/or that, see src/main.rs line 4"), None);
    }
}
