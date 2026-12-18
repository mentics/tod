//! `tod-cli pr` — opening and driving a node's pull request, from the `pr`
//! lifecycle state's conversation.
//!
//! Inside a `pr` conversation the app sets `TOD_IMPLEMENT_NODE` and
//! `TOD_IMPLEMENT_CONVERSATION`, so `--node` defaults to the node the
//! conversation is running on. `mergeable`/`merged` are how the app learns
//! the protocol's job is done — `pr → approved` and `approved → merged` are
//! app-checked gates, not agent-decided, so the agent's job ends at
//! `mergeable`. `list` works anywhere: it shows the pull requests of the
//! node's repository and its submodules.

use crate::Invocation;
use crate::args::Args;
use tod_core::conversation::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV};
use tod_core::conversation::pr::{blocked_report, merged_report, mergeable_report};
use tod_core::pull_requests::{
    NodePulls, PullScope, RepoPulls, RepoSection, load_node_pulls, read_target,
};
use tod_store::conversation::ConversationRepo;
use tod_store::credentials::{CredentialBackend, CredentialKind, CredentialStore, resolve_github_auth};
use tod_store::github_token::TokenStatus;
use tod_store::github::{Github, GithubError, NodePrRepo, PrLinks, parse_pr_link};
use tod_store::interview::{InterviewCommand, short_id};
use tod_store::review::{FINDING_FIXED, FINDING_REJECTED};
use uuid::Uuid;

pub(crate) const USAGE: &str = "\
tod-cli pr — opening and driving a node's pull request

Inside a `pr` conversation --node defaults to the node under work.

COMMANDS:
    list                              [--node <UUID>] [--all-open]
    open                              [--node <UUID>] --owner <OWNER> --repo <REPO> --head <BRANCH> --base <BRANCH> --title <TEXT> [--body <TEXT>]
    link <LINK>                       [--node <UUID>]
    unlink <LINK>                     [--node <UUID>]
    status                            [--node <UUID>]
    comment reply <COMMENT_ID> <TEXT> [--node <UUID>] [--pr <LINK>]
    threads                           [--node <UUID>] [--pr <LINK>] [--all]
    threads answer <THREAD_ID>        (--fixed | --rejected) --reply <TEXT> [--node <UUID>] [--pr <LINK>]
    checks                            [--node <UUID>] [--pr <LINK>]
    checks unrelated <CHECK>          --reason <TEXT> [--node <UUID>] [--pr <LINK>]
    mergeable                         [--note <TEXT>]
    merged                            [--note <TEXT>]
    blocked                           --why <TEXT>
    brief                             --head <SHA> --summary <TEXT> [--diagram <JSON>]

A node's pull requests are the links in its Ticket capability
(`capabilities set <NODE> ticket --pr <URL>`), which the user can also edit;
the `pr → approved` and `approved → merged` gates check every one.
`list` shows every pull request, in any state, from the node's branch in each
repository its work spans: the one its Files capability names and every
submodule in it (all on the same branch), plus every one linked; with
--all-open, every open pull request in those repositories instead,
whichever branch it is from.
`open` creates a draft pull request via the GitHub API (or finds the one already
open from --head) and links it to the node, enabling Ticket if it is off. A
node may link several pull requests in one repository (one per branch it pushed,
a prerequisite change beside the main one); opening for a --head that already
has an open pull request only links that one.
`link` attaches an existing pull request (a URL or <OWNER>/<REPO>#<NUMBER>) to the
node, after any it already links, enabling Ticket if it is off; `unlink` removes
one and leaves the others. Neither touches GitHub.
`status` fetches each linked PR's live mergeable flag, combined check status,
and merged flag.
`comment reply` posts a reply to a review comment thread by its numeric id
(shown by GitHub, not tod's short ids), on the linked PR --pr names (its URL
or <OWNER>/<REPO>#<NUMBER>) — needed only when the node links more than one.
`threads` lists the review threads still open (human and bot alike, with the
file and line, every comment, and roughly how many rounds it has had),
or all of them with --all. `threads answer` answers one by its id: it
posts --reply (which must say what you did, or why you did not) and resolves
the thread, all as the user. --fixed says you changed
code for it (push first, so the reply can name the commit); --rejected says
you did not, and why. If you cannot decide a thread, ask the user with
`decisions ask` instead.
`checks` lists each linked PR's failing checks by name, with where the user's
decision stands for any you called unrelated. `checks unrelated` says a failing
check is not caused by this change: --reason is your evidence (the file or log
line, and where else the check fails: the base branch, other branches). tod
checks the claim itself by comparing the check with the base branch's latest
run: when the same failure is there, tod waives the check for this pull request
by itself (nobody is asked) and takes it off your list; end your turn after it.
When the comparison cannot confirm the claim it is refused as an error and the
failure is your work. It also refuses a check that is not failing and one the
user decided to fix in this pull request.
`mergeable` records that the PR is ready for the `pr → approved` gate to
check (checks green, reviews satisfied) — it does not itself approve
anything. `blocked` records that you cannot make further progress without the
user (an unresolvable conflict, a requested change you cannot judge) and
hands back with why.
`merged` records the terminal state when it was merged out of
band. Both only work inside a `pr` conversation.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    match command.as_str() {
        "list" => {
            let args = Args::parse(&rest)?;
            list(&inv, &args)
        }
        "open" => {
            let args = Args::parse(&rest)?;
            open(&inv, &args)
        }
        "link" | "unlink" => link(&inv, &command, &rest),
        "status" => {
            let args = Args::parse(&rest)?;
            status(&inv, &args)
        }
        "comment" => comment(&inv, &rest),
        "threads" => threads(&inv, &rest),
        "checks" => checks(&inv, &rest),
        "mergeable" => {
            let args = Args::parse(&rest)?;
            mergeable(&inv, &args)
        }
        "merged" => {
            let args = Args::parse(&rest)?;
            merged(&inv, &args)
        }
        "brief" => {
            let args = Args::parse(&rest)?;
            brief(&inv, &args)
        }
        "blocked" => {
            let args = Args::parse(&rest)?;
            blocked(&inv, &args)
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
    }
}

fn node(args: &Args) -> anyhow::Result<Uuid> {
    if let Some(node) = args.uuid("--node")? {
        return Ok(node);
    }
    env_uuid(IMPLEMENT_NODE_ENV)?
        .ok_or_else(|| anyhow::anyhow!("--node <UUID> is required outside a pr conversation"))
}

fn env_uuid(name: &str) -> anyhow::Result<Option<Uuid>> {
    match std::env::var(name) {
        Ok(raw) if !raw.trim().is_empty() => Uuid::parse_str(raw.trim())
            .map(Some)
            .map_err(|_| anyhow::anyhow!("{name} is not a UUID (`{raw}`)")),
        _ => Ok(None),
    }
}

fn github(inv: &Invocation) -> anyhow::Result<Github> {
    let store = CredentialStore::from_data_root(&inv.data_root);
    match resolve_github_auth(&store) {
        Some(auth) => Ok(Github::new(auth)),
        None => {
            let status =
                TokenStatus::Missing { keyring_problem: store.keyring_problem(CredentialKind::GithubToken) };
            Err(broken(inv, "no GitHub token is available to `tod-cli pr`", &status.for_agent()))
        }
    }
}

/// A fault the agent cannot fix: file it for the user (so it is captured even
/// if the agent never reports it) and word the error so the agent stops.
fn broken(inv: &Invocation, what: &str, message: &str) -> anyhow::Error {
    let filed = match crate::decisions::report_broken(inv, what) {
        Ok(true) => " tod has filed this for the user already; do not file it again.".to_string(),
        Ok(false) => " Report it to the user yourself.".to_string(),
        Err(err) => format!(" Filing it for the user failed ({err:#}); report it to the user yourself."),
    };
    anyhow::anyhow!("{message}{filed}")
}

/// A GitHub failure as the agent sees it. A rejected token is the user's to
/// fix, so the message says so and tells the agent to stop, not retry.
fn gh_err(inv: &Invocation, context: &str, err: GithubError) -> anyhow::Error {
    match err {
        // In a cloud sandbox there is no token here: the proxy adds the one
        // it was made with, which the user's later change to the token does
        // not reach until the sandbox's proxy is refreshed. The app's banner
        // checks the user's own token, so it may not be showing.
        GithubError::Unauthorized if tod_store::github::proxy_authenticated() => broken(
            inv,
            "GitHub rejects the token this cloud sandbox's credentials proxy holds",
            &format!(
                "{context}: {err}. This sandbox's credentials proxy holds a GitHub token that GitHub \
                 no longer accepts (expired, revoked, or replaced since the sandbox was made). The \
                 user must replace the token in tod and refresh this node's sandbox. Stop the work \
                 that needs GitHub; do not retry or look for other tokens."
            ),
        ),
        GithubError::Unauthorized => {
            let rejected = TokenStatus::Rejected { source: CredentialBackend::Keyring };
            broken(
                inv,
                "GitHub rejects the token tod holds",
                &format!("{context}: {err}. {}", rejected.for_agent()),
            )
        }
        other => anyhow::anyhow!("{context}: {other}"),
    }
}

fn list(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let node = node(args)?;
    let scope = if args.has("--all-open") {
        PullScope::AllOpen
    } else {
        PullScope::Branch
    };
    let target = inv.client().read(|conn| read_target(conn, node))?;
    let pulls =
        load_node_pulls(target, scope, &inv.data_root).map_err(|err| anyhow::anyhow!(err))?;
    if inv.json {
        return Ok(serde_json::to_string(&pulls_json(&pulls))?);
    }
    Ok(pulls_text(&pulls))
}

fn section_label(section: &RepoSection) -> String {
    match (&section.github, section.path.is_empty()) {
        (Some(repo), true) => repo.to_string(),
        (Some(repo), false) => format!("{} ({repo})", section.path),
        (None, true) => "(superproject)".to_string(),
        (None, false) => section.path.clone(),
    }
}

fn pulls_text(pulls: &NodePulls) -> String {
    let branch = pulls.branch.as_deref().unwrap_or("(no branch)");
    let mut lines = vec![match pulls.scope {
        PullScope::Branch => format!("branch {branch}"),
        PullScope::AllOpen => "every open pull request".to_string(),
    }];
    for section in &pulls.sections {
        lines.push(String::new());
        lines.push(section_label(section));
        match &section.pulls {
            RepoPulls::Listed(list) if list.is_empty() => lines.push(match pulls.scope {
                PullScope::Branch => format!("  no pull request from {branch}"),
                PullScope::AllOpen => "  no open pull request".to_string(),
            }),
            RepoPulls::Listed(list) => {
                for pull in list {
                    lines.push(format!(
                        "  #{} {} {} → {}  {}",
                        pull.number,
                        pull.state.as_str(),
                        pull.head,
                        pull.base,
                        pull.title
                    ));
                    lines.push(format!("     {}", pull.url));
                }
            }
            RepoPulls::NotGithub { remote: Some(url) } => {
                lines.push(format!("  not on GitHub: {url}"));
            }
            RepoPulls::NotGithub { remote: None } => lines.push("  no remote".to_string()),
            RepoPulls::NoBranch => lines.push("  not on a branch".to_string()),
            RepoPulls::Failed(err) => lines.push(format!("  failed: {err}")),
        }
    }
    for warning in &pulls.warnings {
        lines.push(format!("warning: {warning}"));
    }
    lines.join("\n")
}

fn pulls_json(pulls: &NodePulls) -> serde_json::Value {
    let sections: Vec<_> = pulls
        .sections
        .iter()
        .map(|section| {
            let (status, detail, list) = match &section.pulls {
                RepoPulls::Listed(list) => ("listed", None, list.as_slice()),
                RepoPulls::NotGithub { remote } => ("not_github", remote.clone(), &[][..]),
                RepoPulls::NoBranch => ("no_branch", None, &[][..]),
                RepoPulls::Failed(err) => ("failed", Some(err.clone()), &[][..]),
            };
            let pulls: Vec<_> = list
                .iter()
                .map(|pull| {
                    serde_json::json!({
                        "number": pull.number,
                        "title": pull.title,
                        "url": pull.url,
                        "state": pull.state.as_str(),
                        "author": pull.author,
                        "head": pull.head,
                        "base": pull.base,
                        "updated_at": pull.updated_at,
                    })
                })
                .collect();
            serde_json::json!({
                "path": section.path,
                "github": section.github.as_ref().map(ToString::to_string),
                "status": status,
                "detail": detail,
                "pulls": pulls,
            })
        })
        .collect();
    serde_json::json!({
        "scope": match pulls.scope {
            PullScope::Branch => "branch",
            PullScope::AllOpen => "all_open",
        },
        "branch": pulls.branch,
        "sections": sections,
        "warnings": pulls.warnings,
    })
}

/// The pull requests linked to `node`, refusing when there are none.
fn linked(inv: &Invocation, node: Uuid) -> anyhow::Result<PrLinks> {
    let links = inv.client().read(|conn| NodePrRepo::new(conn).read(node))?;
    if links.prs.is_empty() {
        match links.unrecognized.first() {
            Some(link) => anyhow::bail!(
                "node {node} links `{link}`, which does not say which pull request it is — \
                 give its URL or <OWNER>/<REPO>#<NUMBER>"
            ),
            None => anyhow::bail!("no pull request is linked to node {node} — run `pr open`"),
        }
    }
    Ok(links)
}

fn open(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let node = node(args)?;
    let owner = args.require("--owner")?.to_string();
    let repo = args.require("--repo")?.to_string();
    let head = args.require("--head")?.to_string();
    let base = args.require("--base")?.to_string();
    let title = args.require("--title")?.to_string();
    let body = args.get("--body").unwrap_or_default().to_string();
    let github = github(inv)?;
    // GitHub itself is the source of truth for whether one already exists —
    // not just the node's links checked above — so a retry after the local
    // write below failed (the PR now orphaned from tod's perspective) finds
    // the existing PR instead of opening a duplicate.
    let pr = match github.find_open_pr(&owner, &repo, &head)
        .map_err(|err| gh_err(inv, "GitHub", err))?
    {
        Some(pr) => pr,
        None => github.create_pr(&owner, &repo, &head, &base, &title, &body)
            .map_err(|err| gh_err(inv, "GitHub", err))?,
    };
    inv.client()
        .interview(InterviewCommand::RecordNodePr {
            node_id: node,
            owner,
            repo,
            pr_number: pr.number,
            url: pr.url.clone(),
        })
        .map_err(|err| {
            anyhow::anyhow!(
                "{} is open on GitHub but could not be linked to the node: {err}. \
                 Re-run `pr open` once fixed — it will find this PR rather than opening \
                 a duplicate.",
                pr.url
            )
        })?;
    Ok(format!("ok {}", pr.url))
}

/// `link <LINK>` / `unlink <LINK>`: the node's own list of pull requests,
/// edited one at a time.
fn link(inv: &Invocation, command: &str, rest: &[String]) -> anyhow::Result<String> {
    let [target, flags @ ..] = rest else {
        anyhow::bail!("`pr {command}` needs a pull request: a URL or <OWNER>/<REPO>#<NUMBER>");
    };
    let args = Args::parse(flags)?;
    let node = node(&args)?;
    let pr = parse_pr_link(target).ok_or_else(|| {
        anyhow::anyhow!("`{target}` is not a pull request URL or <OWNER>/<REPO>#<NUMBER>")
    })?;
    if command == "link" {
        inv.client().interview(InterviewCommand::RecordNodePr {
            node_id: node,
            owner: pr.owner,
            repo: pr.repo,
            pr_number: pr.pr_number,
            url: pr.url.clone(),
        })?;
        return Ok(format!("ok {}", pr.url));
    }
    let out = inv.client().interview(InterviewCommand::UnlinkNodePr {
        node_id: node,
        owner: pr.owner,
        repo: pr.repo,
        pr_number: pr.pr_number,
    })?;
    if out["removed"].as_bool() != Some(true) {
        anyhow::bail!("node {node} does not link {}", pr.url);
    }
    Ok(format!("ok unlinked {}", pr.url))
}

fn status(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let node = node(args)?;
    let links = linked(inv, node)?;
    let github = github(inv)?;
    let mut lines = Vec::new();
    let mut pulls = Vec::new();
    for pr in &links.prs {
        let status = github
            .get_pr_status(&pr.owner, &pr.repo, pr.pr_number)
            .map_err(|err| gh_err(inv, &format!("GitHub ({})", pr.url), err))?;
        lines.push(format!(
            "{} mergeable={:?} mergeable_state={:?} merged={} checks={:?}",
            pr.url, status.mergeable, status.mergeable_state, status.merged, status.checks
        ));
        if !status.failing_checks.is_empty() {
            lines.push(format!("  failing checks: {}", status.failing_checks.join(", ")));
        }
        pulls.push(serde_json::json!({
            "url": pr.url,
            "mergeable": status.mergeable,
            "mergeable_state": status.mergeable_state,
            "merged": status.merged,
            "checks": status.checks,
            "failing_checks": status.failing_checks,
        }));
    }
    if inv.json {
        return Ok(serde_json::to_string(&serde_json::json!({
            "pulls": pulls,
            "unrecognized_links": links.unrecognized,
        }))?);
    }
    for link in &links.unrecognized {
        lines.push(format!(
            "warning: the link `{link}` does not say which pull request it is"
        ));
    }
    Ok(lines.join("\n"))
}

fn comment(inv: &Invocation, rest: &[String]) -> anyhow::Result<String> {
    if rest.first().map(String::as_str) != Some("reply") {
        anyhow::bail!("unknown `pr comment` command — expected `reply`\n\n{}", USAGE.trim_end());
    }
    let rest = &rest[1..];
    if rest.len() < 2 {
        anyhow::bail!("usage: pr comment reply <COMMENT_ID> <TEXT> [--node <UUID>] [--pr <LINK>]");
    }
    let comment_id: i64 = rest[0]
        .parse()
        .map_err(|_| anyhow::anyhow!("comment id must be a number (`{}`)", rest[0]))?;
    let args = Args::parse(&rest[2..])?;
    let text = rest[1].clone();
    let node = node(&args)?;
    let mut prs = linked(inv, node)?.prs;
    let pr = match args.get("--pr") {
        Some(link) => {
            let wanted = parse_pr_link(link).ok_or_else(|| {
                anyhow::anyhow!("--pr `{link}` is not a pull request URL or <OWNER>/<REPO>#<NUMBER>")
            })?;
            prs.into_iter()
                .find(|pr| pr.same_as(&wanted))
                .ok_or_else(|| anyhow::anyhow!("node {node} does not link {}", wanted.url))?
        }
        None if prs.len() == 1 => prs.remove(0),
        None => anyhow::bail!(
            "node {node} links {} pull requests — say which with --pr <LINK>",
            prs.len()
        ),
    };
    github(inv)?
        .reply_to_comment(&pr.owner, &pr.repo, pr.pr_number, comment_id, &text)
        .map_err(|err| gh_err(inv, "GitHub", err))?;
    Ok("ok".to_string())
}

/// The one linked pull request `--pr` names, or the only one linked.
fn pick_pr(
    mut prs: Vec<tod_store::github::NodePr>,
    args: &Args,
    node: Uuid,
) -> anyhow::Result<tod_store::github::NodePr> {
    match args.get("--pr") {
        Some(link) => {
            let wanted = parse_pr_link(link).ok_or_else(|| {
                anyhow::anyhow!("--pr `{link}` is not a pull request URL or <OWNER>/<REPO>#<NUMBER>")
            })?;
            prs.into_iter()
                .find(|pr| pr.same_as(&wanted))
                .ok_or_else(|| anyhow::anyhow!("node {node} does not link {}", wanted.url))
        }
        None if prs.len() == 1 => Ok(prs.remove(0)),
        None => anyhow::bail!("node {node} links {} pull requests — say which with --pr <LINK>", prs.len()),
    }
}

fn threads(inv: &Invocation, rest: &[String]) -> anyhow::Result<String> {
    if rest.first().map(String::as_str) == Some("answer") {
        return answer_thread(inv, &rest[1..]);
    }
    let args = Args::parse(rest)?;
    let node = node(&args)?;
    let pr = pick_pr(linked(inv, node)?.prs, &args, node)?;
    let all = args.has("--all");
    let found = github(inv)?
        .list_review_threads(&pr.owner, &pr.repo, pr.pr_number)
        .map_err(|err| gh_err(inv, "GitHub", err))?;
    let shown: Vec<_> = found.iter().filter(|t| all || (!t.resolved && !t.outdated)).collect();
    if inv.json {
        let list: Vec<_> = shown
            .iter()
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "resolved": t.resolved,
                    "outdated": t.outdated,
                    "path": t.path,
                    "line": t.line,
                    "rounds": tod_core::pr_readiness::rounds(t),
                    "comments": t.comments.iter().map(|c| serde_json::json!({
                        "author": c.author,
                        "body": c.body,
                        "created_at": c.created_at,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        return Ok(serde_json::to_string(&list)?);
    }
    if shown.is_empty() {
        return Ok(format!("no open review threads on {}", pr.url));
    }
    let mut out = Vec::new();
    for t in shown {
        let state = if t.resolved { "resolved" } else if t.outdated { "outdated" } else { "open" };
        out.push(format!(
            "thread {}  {}  {}:{}  answered {}x",
            t.id,
            state,
            t.path.as_deref().unwrap_or("(no file)"),
            t.line.map_or_else(|| "?".to_string(), |l| l.to_string()),
            tod_core::pr_readiness::rounds(t)
        ));
        if let Some(hunk) = t.comments.first().and_then(|c| c.diff_hunk.as_deref()) {
            out.push(format!("  code:\n{}", indent(hunk, "    ")));
        }
        for c in &t.comments {
            out.push(format!(
                "  {}:\n{}",
                c.author.as_deref().unwrap_or("?"),
                indent(c.body.trim(), "    ")
            ));
        }
    }
    Ok(out.join("\n"))
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines().map(|l| format!("{prefix}{l}")).collect::<Vec<_>>().join("\n")
}

fn answer_thread(inv: &Invocation, rest: &[String]) -> anyhow::Result<String> {
    let Some(thread_id) = rest.first().filter(|a| !a.starts_with("--")) else {
        anyhow::bail!("usage: pr threads answer <THREAD_ID> (--fixed | --rejected) --reply <TEXT>");
    };
    let args = Args::parse(&rest[1..])?;
    let fixed = args.has("--fixed");
    if fixed == args.has("--rejected") {
        anyhow::bail!("say which: --fixed (you changed code) or --rejected (you did not)");
    }
    let reply = args.require("--reply")?.trim().to_string();
    if reply.is_empty() {
        anyhow::bail!("--reply must say what you did, or why you did not");
    }
    let node = node(&args)?;
    let pr = pick_pr(linked(inv, node)?.prs, &args, node)?;
    let github = github(inv)?;
    let found = github
        .list_review_threads(&pr.owner, &pr.repo, pr.pr_number)
        .map_err(|err| gh_err(inv, "GitHub", err))?;
    let thread = found
        .iter()
        .find(|t| &t.id == thread_id)
        .ok_or_else(|| anyhow::anyhow!("{} has no review thread {thread_id}", pr.url))?;
    if thread.resolved {
        return Ok(format!("thread {thread_id} is already resolved"));
    }
    github
        .reply_to_thread(thread_id, &reply)
        .map_err(|err| gh_err(inv, "GitHub (reply)", err))?;
    github
        .resolve_thread(thread_id)
        .map_err(|err| gh_err(inv, "replied, but could not resolve the thread: GitHub", err))?;
    // A thread tod's own review posted (`tod_core::pr_draft_review`) carries a
    // finding: the answer is the finding's too.
    let status = if fixed { FINDING_FIXED } else { FINDING_REJECTED };
    let finding = inv
        .client()
        .read(|conn| tod_store::review::ReviewRepo::new(conn).find_by_pr_thread(node, thread_id))?;
    if let Some(finding) = finding.filter(|f| f.is_open()) {
        inv.client()
            .interview(InterviewCommand::RespondReviewFinding {
                finding_id: finding.id,
                status: status.to_string(),
                response: Some(reply.clone()),
            })
            .map_err(|err| anyhow::anyhow!("answered the thread, but could not answer its finding {}: {err}", finding.id))?;
        return Ok(format!("ok {thread_id} ({status}; finding {})", short_id(finding.id)));
    }
    Ok(format!("ok {} ({})", thread_id, status))
}

fn conversation(inv: &Invocation) -> anyhow::Result<Uuid> {
    let conversation = env_uuid(IMPLEMENT_CONVERSATION_ENV)?.ok_or_else(|| {
        anyhow::anyhow!(
            "this only works inside a pr conversation: {IMPLEMENT_CONVERSATION_ENV} is not set"
        )
    })?;
    inv.client().read(|conn| {
        ConversationRepo::new(conn)
            .get(conversation)?
            .map(|_| ())
            .ok_or_else(|| anyhow::anyhow!("conversation {conversation} not found"))
    })?;
    Ok(conversation)
}

fn mergeable(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let conversation = conversation(inv)?;
    let note = args.get("--note").map(str::to_string);
    inv.client()
        .interview(InterviewCommand::RecordConversationReport {
            conversation_id: conversation,
            body: mergeable_report(note),
        })?;
    Ok(format!("ok mergeable ({})", short_id(conversation)))
}

fn merged(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let conversation = conversation(inv)?;
    let note = args.get("--note").map(str::to_string);
    inv.client()
        .interview(InterviewCommand::RecordConversationReport {
            conversation_id: conversation,
            body: merged_report(note),
        })?;
    Ok(format!("ok recorded ({})", short_id(conversation)))
}

/// What changed in the draft at `--head`, for the user who marks it ready.
fn brief(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let conversation = conversation(inv)?;
    let node = inv
        .client()
        .read(|conn| {
            ConversationRepo::new(conn)
                .get(conversation)?
                .and_then(|c| c.focus.node_id())
                .ok_or_else(|| anyhow::anyhow!("conversation {conversation} is not about a task"))
        })?;
    let diagram = args.get("--diagram").map(tod_store::brief_diagram::Diagram::parse).transpose()?;
    inv.client().interview(InterviewCommand::DraftBrief {
        node_id: node,
        head: args.require("--head")?.to_string(),
        summary: args.require("--summary")?.to_string(),
        diagram,
    })?;
    Ok(format!("ok brief ({})", short_id(node)))
}

fn blocked(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let conversation = conversation(inv)?;
    let why = args.require("--why")?.to_string();
    inv.client()
        .interview(InterviewCommand::RecordConversationReport {
            conversation_id: conversation,
            body: blocked_report(why),
        })?;
    Ok(format!("ok blocked ({})", short_id(conversation)))
}

/// `checks` and `checks unrelated <CHECK>`: the failing checks of the node's
/// pull requests, and the agent's way to say one is not the change's
/// (`tod_core::check_unrelated`).
fn checks(inv: &Invocation, rest: &[String]) -> anyhow::Result<String> {
    use tod_core::check_unrelated as cu;
    use tod_store::settings::UnrelatedStanding;
    if rest.first().map(String::as_str) == Some("unrelated") {
        return checks_unrelated(inv, &rest[1..]);
    }
    let args = Args::parse(rest)?;
    let node = node(&args)?;
    let all = linked(inv, node)?.prs;
    let prs = if args.get("--pr").is_some() { vec![pick_pr(all, &args, node)?] } else { all };
    let standings = inv.client().read(|conn| cu::standings(conn, node))?;
    let github = github(inv)?;
    let mut lines = Vec::new();
    let mut json = Vec::new();
    for pr in &prs {
        let label = tod_core::pr_readiness::pr_label(pr);
        let status = github
            .get_pr_status(&pr.owner, &pr.repo, pr.pr_number)
            .map_err(|err| gh_err(inv, &format!("GitHub ({})", pr.url), err))?;
        lines.push(format!("{label} ({}) checks={:?}", pr.url, status.checks));
        if status.failing_checks.is_empty() && status.checks.as_deref() == Some("failure") {
            lines.push("  a check is failing and GitHub named none".to_string());
        }
        let mut failing = Vec::new();
        for check in &status.failing_checks {
            let head = status.head_sha.as_deref().unwrap_or_default();
            let standing = tod_store::settings::unrelated_standing(
                &standings,
                &label,
                check,
                head,
                &status.failure_signature_of(check),
            );
            let words = match standing {
                None => "failing",
                Some(UnrelatedStanding::Pending) => "failing; you said it is not this change's, the user has been asked",
                Some(UnrelatedStanding::Waived) => "failing; the user said to carry on without it",
                Some(UnrelatedStanding::FixHere) => "failing; the user said to fix it in this pull request",
            };
            lines.push(format!("  \"{check}\": {words}"));
            let note = status.signature_notes.iter().find(|(n, _)| n.eq_ignore_ascii_case(check)).map(|(_, w)| w.clone());
            if let Some(why) = &note {
                lines.push(format!("    note: tod could not tell how it fails, so an answer about it cannot carry across pushes: {why}"));
            }
            failing.push(serde_json::json!({
                "check": check,
                "signature_note": note,
                "standing": standing.map(|s| match s {
                    UnrelatedStanding::Pending => "pending",
                    UnrelatedStanding::Waived => "waived",
                    UnrelatedStanding::FixHere => "fix_here",
                }),
            }));
        }
        json.push(serde_json::json!({ "url": pr.url, "checks": status.checks, "failing": failing }));
    }
    if inv.json {
        return Ok(serde_json::to_string(&serde_json::json!({ "pulls": json }))?);
    }
    Ok(lines.join("\n"))
}

fn checks_unrelated(inv: &Invocation, rest: &[String]) -> anyhow::Result<String> {
    use tod_core::check_unrelated as cu;
    use tod_store::settings::UnrelatedStanding;
    let [check, flags @ ..] = rest else {
        anyhow::bail!("usage: pr checks unrelated <CHECK> --reason <TEXT> [--node <UUID>] [--pr <LINK>]");
    };
    let args = Args::parse(flags)?;
    let reason = args.require("--reason")?.trim().to_string();
    if reason.is_empty() {
        anyhow::bail!("--reason must be your evidence: the file or log line, and where else the check fails");
    }
    let node = node(&args)?;
    // Only this node's pull request agent may raise the user's question: a
    // shell given `--node` is refused, as the other verbs that record for a
    // conversation are.
    let conversation = conversation(inv)?;
    let in_node = inv
        .client()
        .read(|conn| Ok(ConversationRepo::new(conn).get(conversation)?.and_then(|c| c.focus.node_id())))?;
    if in_node != Some(node) {
        anyhow::bail!(
            "this pr conversation is not about node {node}: only that node's pull request agent may record a check as unrelated"
        );
    }
    let pr = pick_pr(linked(inv, node)?.prs, &args, node)?;
    let label = tod_core::pr_readiness::pr_label(&pr);
    // The claim is checked, not forwarded: the snapshot compares each failing
    // check with the base branch.
    let status = github(inv)?
        .get_pr_snapshot(&pr.owner, &pr.repo, pr.pr_number)
        .map_err(|err| gh_err(inv, &format!("GitHub ({})", pr.url), err))?
        .status;
    let Some(head) = status.head_sha.clone().filter(|h| !h.is_empty()) else {
        anyhow::bail!("GitHub did not name {label}'s head commit: try again (the answer is for one head)");
    };
    let Some(name) = status.failing_checks.iter().find(|c| c.eq_ignore_ascii_case(check)) else {
        anyhow::bail!(
            "`{check}` is not failing on {label}: {} (see `pr checks`)",
            if status.failing_checks.is_empty() {
                "no check names are failing".to_string()
            } else {
                format!("failing: {}", status.failing_checks.join(", "))
            }
        );
    };
    let signature = status.failure_signature_of(name);
    match inv.client().read(|conn| cu::standing(conn, node, &label, name, &head, &signature))? {
        Some(UnrelatedStanding::Pending) => {
            return Ok(format!("ok: the user has already been asked about \"{name}\" on {label}; end your turn"));
        }
        Some(UnrelatedStanding::Waived) => {
            return Ok(format!("ok: the user already said to carry on without \"{name}\" on {label}; nothing more to do for it"));
        }
        Some(UnrelatedStanding::FixHere) => anyhow::bail!(
            "the user decided \"{name}\" on {label} is to be fixed in this pull request: fix it, whoever caused it"
        ),
        None => {}
    }
    // Confirmed: the same failure is on the base branch. tod itself waives the
    // check when the babysitter next reads the pull request (recording the
    // request as answered by tod, with this comparison as the rationale).
    if let Some(found) = status.base_failures.iter().find(|b| b.check.eq_ignore_ascii_case(name)) {
        return Ok(format!(
            "ok: tod compared \"{name}\" on {label} with the base branch and confirmed the claim ({}). \
             tod waives the check for this pull request itself and no longer sends you back for it while it fails the same way; nobody is asked. End your turn (do not fix it in this pull request).",
            found.describe()
        ));
    }
    let why = match status.base_notes.iter().find(|(c, _)| c.eq_ignore_ascii_case(name)) {
        Some((_, why)) => format!("it could not compare them: {why}"),
        None => "the base branch's latest run of the check does not fail the same way (it passes, has no run, or fails differently)".to_string(),
    };
    anyhow::bail!(
        "tod compared \"{name}\" on {label} with the base branch and could not confirm that it is not this change's: {why}. \
         The claim is refused and nobody is asked: treat the failure as your work and fix it (read its log; if it is the infrastructure's, tod reruns such jobs itself). Your evidence was: {reason}"
    )
}

#[cfg(test)]
mod unrelated_tests {
    use super::*;

    /// A shell (no pr conversation) given `--node` cannot put a question to
    /// the user: refused before anything is read or written.
    #[test]
    fn recording_a_check_as_unrelated_is_refused_outside_a_pr_conversation() {
        // Only meaningful when the test process is not itself a pr conversation.
        if std::env::var(IMPLEMENT_CONVERSATION_ENV).is_ok() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let node = Uuid::new_v4().to_string();
        let inv = Invocation {
            data_root: root.path().to_path_buf(),
            json: false,
            rest: ["checks", "unrelated", "terraform", "--reason", "x", "--node", node.as_str()]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        };
        let err = run(inv).unwrap_err().to_string();
        assert!(err.contains("only works inside a pr conversation"), "{err}");
    }
}
