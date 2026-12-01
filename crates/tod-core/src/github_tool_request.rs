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
const CREDENTIAL: &[&str] = &[
    "401",
    "bad credentials",
    "rejected the token",
    "requires authentication",
    "must authenticate",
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
];

/// Words that say the failing thing is GitHub.
const GITHUB: &[&str] = &["github", "gh ", "gh:", "api.github.com", "fetch_pr", "pull request", "connector"];

/// The kind of GitHub read failure `text` describes, if it is one of a single
/// tool's and not a credential's.
pub fn classify(text: &str) -> Option<Failure> {
    let lower = text.to_lowercase();
    if !GITHUB.iter().any(|w| lower.contains(w)) {
        return None;
    }
    if lower.contains("rate limit") || lower.contains("abuse detection") {
        // A model provider's limit is not GitHub's.
        let github_rate = lower.contains("api rate limit")
            || lower.contains("secondary rate limit")
            || lower.contains("github")
            || lower.contains("gh ");
        return github_rate.then_some(Failure::RateLimit);
    }
    if CREDENTIAL.iter().any(|w| contains_word(&lower, w)) {
        return None;
    }
    if contains_word(&lower, "404") || lower.contains("not found") {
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

/// The refusal text for a rate limit.
pub const RATE_LIMIT_REFUSAL: &str = "not recorded: a GitHub rate limit is a wait, not a question. It resets by itself (the \
    reset time is in the error, or `gh api rate_limit`) and nobody can lift it for you. Do the work that does not need that \
    call; read what you need with `git` in your checkout (`git fetch origin`, `git log`, `git diff <base>...HEAD`) or \
    `tod-cli pr` (tod reads GitHub itself, with its own budget) instead of `gh`; if the call is the last thing blocking you, \
    end your turn saying it is waiting on the rate limit and run it again when the next turn starts.";

/// The refusal text for a 404 or 5xx that tod's own access did not share.
pub fn tool_refusal(pr: &PrRef) -> String {
    format!(
        "not recorded: tod's own GitHub access reads {pr} (it exists and is readable), so the failure is in the one tool \
         you used (a connector's 404 or 5xx, a stale or mis-scoped connector), not something the user can supply. Read it \
         another way and carry on: `gh pr view {number} -R {owner}/{repo}` (and `gh pr diff`), `tod-cli pr`, or `git fetch \
         origin pull/{number}/head` in your checkout, then `git diff`. Say in your notes that the connector failed. Ask only \
         if every one of those fails too.",
        number = pr.number,
        owner = pr.owner,
        repo = pr.repo,
    )
}

/// The refusal for a request with `reason`, whose text is `fields` (question,
/// need, command, error, tried, joined), if it is one an agent may not raise.
///
/// `probe` reads the named pull request with tod's own GitHub access and is
/// called only for a 404 or 5xx that names one; `Err` (tod's own read failed)
/// leaves the request to reach the user.
pub fn refusal(reason: &str, fields: &str, probe: &dyn Fn(&PrRef) -> Result<(), String>) -> Option<String> {
    if !matches!(reason, "broken" | "access") {
        return None;
    }
    match classify(fields)? {
        Failure::RateLimit => Some(RATE_LIMIT_REFUSAL.to_string()),
        Failure::NotFound | Failure::Server => {
            let pr = pr_ref(fields)?;
            probe(&pr).ok().map(|()| tool_refusal(&pr))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTOR: &str = "The GitHub connector must be able to read Cofactr/infra pull request 576 for the independent \
        design evaluation. fetch_pr returned 404 Not Found";
    const RATE: &str = "gh run view 123 failed: HTTP 403: API rate limit exceeded for user ID 5 (https://api.github.com/repos/Cofactr/x/actions/runs/123)";

    fn ok(_: &PrRef) -> Result<(), String> {
        Ok(())
    }
    fn fails(_: &PrRef) -> Result<(), String> {
        Err("pull request not found".into())
    }

    #[test]
    fn connector_404_while_tod_reads_the_pr_is_refused_with_fallbacks() {
        let why = refusal("broken", CONNECTOR, &ok).unwrap();
        assert!(why.contains("gh pr view 576 -R Cofactr/infra"), "{why}");
        assert!(why.contains("tod-cli pr"));
    }

    #[test]
    fn a_rate_limit_is_a_wait_without_any_probe() {
        let why = refusal("broken", RATE, &|_| panic!("a rate limit needs no proof")).unwrap();
        assert!(why.contains("rate limit is a wait"));
        assert!(refusal("access", RATE, &fails).is_some());
    }

    #[test]
    fn when_tods_own_read_fails_too_the_request_reaches_the_user() {
        assert_eq!(refusal("broken", CONNECTOR, &fails), None);
    }

    #[test]
    fn a_404_naming_no_pull_request_is_not_provably_a_tool_fault() {
        assert_eq!(refusal("broken", "the GitHub connector returned 404 for the repository", &ok), None);
    }

    #[test]
    fn server_errors_are_refused_only_with_tod_able_to_read() {
        let text = "gh pr view 12 -R acme/app: GitHub returned HTTP 502 Bad Gateway";
        assert!(refusal("broken", text, &ok).is_some());
        assert_eq!(refusal("broken", text, &fails), None);
    }

    #[test]
    fn credentials_and_other_reasons_pass() {
        for text in [
            "GitHub connector: 401 Bad credentials reading Cofactr/infra pull request 576",
            "gh pr view 576 -R Cofactr/infra: Resource not accessible by integration (HTTP 403), SAML enforcement",
            "the model API is rate limited",
        ] {
            assert_eq!(refusal("broken", text, &ok), None, "{text}");
        }
        assert_eq!(refusal("intent", CONNECTOR, &ok), None);
        assert_eq!(refusal("other", RATE, &ok), None);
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
