//! The findings made on a node's pull request outside tod, for the `learn`
//! retrospective (`doc/lifecycle/find-it-first.md`, section 11).
//!
//! A review thread someone else opened, or a review a person or a bot
//! submitted, is a defect tod's own phases did not find first. The `learn`
//! agent is given each one, and records which phase should have caught it and
//! why that phase missed it. The counts per pull request (findings made
//! outside tod, findings per review round, rounds until a clean review) go
//! with them.
//!
//! This reads GitHub, so it runs only where an agent's opening is assembled
//! (off the UI thread), and never inside a store read. GitHub failing, or the
//! account tod acts as being unknown, is an error the run surfaces, never a
//! section that quietly comes back empty.

use std::fmt::Write as _;

use anyhow::{Context, Result};
use chrono::DateTime;
use tod_store::fleet::FleetStore;
use tod_store::github::{NodePr, PrSnapshot};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::uuid_blob::now_ms;
use tod_store::outside_findings::{self as store, Finding, Scan};
use uuid::Uuid;

use crate::pr_readiness::PrFeed;

/// How many characters of a finding's text the retrospective is shown.
const SHOWN: usize = 400;

/// What the retrospective's section holds for `node`: the findings on its
/// linked pull requests that did not come from tod, and the counts. Empty
/// when the node has no linked pull request. `Err` when a pull request or the
/// account tod acts as cannot be read.
pub fn for_node(fleet: &FleetStore, feed: &dyn PrFeed, node: Uuid) -> Result<String> {
    let (links, since, rounds) = fleet.read(|conn| {
        let links = tod_store::github::NodePrRepo::new(conn).read(node)?;
        let since = tod_store::learn::LearnRepo::new(conn).current_pass_start(node)?;
        Ok((links, since, review_rounds(conn, node, since)?))
    })?;
    if links.prs.is_empty() {
        return Ok(String::new());
    }
    let own_login = match feed.viewer_login() {
        Ok(login) => login,
        Err(error) => {
            let message = format!("could not learn which GitHub account tod posts as: {error}");
            record_failures(fleet, node, &links.prs, &message)?;
            anyhow::bail!(message);
        }
    };
    for pr in &links.prs {
        let checked_at = now_ms();
        let result = feed
            .snapshot(pr)
            .map_err(anyhow::Error::msg)
            .and_then(|snapshot| outside(&own_login, &snapshot, since))
            .with_context(|| format!("could not read {} for findings made outside tod", pr.url));
        match result {
            Ok(findings) => record(
                fleet,
                Scan {
                    node,
                    pr: pr.url.clone(),
                    checked_at,
                    findings,
                    error: None,
                },
            )?,
            Err(error) => {
                record(
                    fleet,
                    Scan {
                        node,
                        pr: pr.url.clone(),
                        checked_at,
                        findings: Vec::new(),
                        error: Some(format!("{error:#}")),
                    },
                )?;
                return Err(anyhow::anyhow!("{error:#}"));
            }
        }
    }
    let saved = fleet.read(|conn| {
        links
            .prs
            .iter()
            .map(|pr| Ok((pr, store::for_pr(conn, node, &pr.url, since)?)))
            .collect::<Result<Vec<_>>>()
    })?;
    Ok(render(&saved, &rounds))
}

fn record(fleet: &FleetStore, scan: Scan) -> Result<()> {
    let context = scan.error.as_deref().map_or_else(
        || format!("storing findings on {}", scan.pr),
        |error| format!("storing source failure on {}: {error}", scan.pr),
    );
    fleet
        .interview(ACTOR_USER, InterviewCommand::RecordOutsideFindings { scan })
        .context(context)?;
    Ok(())
}

fn record_failures(fleet: &FleetStore, node: Uuid, prs: &[NodePr], error: &str) -> Result<()> {
    for pr in prs {
        record(
            fleet,
            Scan {
                node,
                pr: pr.url.clone(),
                checked_at: now_ms(),
                findings: Vec::new(),
                error: Some(error.into()),
            },
        )?;
    }
    Ok(())
}

/// Read using the app's GitHub credentials.
pub fn for_node_in(fleet: &FleetStore, data_root: &std::path::Path, node: Uuid) -> Result<String> {
    let prs = fleet.read(|conn| Ok(tod_store::github::NodePrRepo::new(conn).read(node)?.prs))?;
    let mut text = if prs.is_empty() {
        String::new()
    } else {
        let Some(feed) = crate::pr_readiness::feed_for(data_root) else {
            let error = "no GitHub token configured (see `tod-cli secrets`), so the outside findings cannot be read";
            record_failures(fleet, node, &prs, error)?;
            anyhow::bail!(error);
        };
        for_node(fleet, feed.as_ref(), node)?
    };
    let lessons = fleet.read(|conn| tod_store::lessons::outside_needing_attribution(conn, node))?;
    if !lessons.is_empty() {
        text.push_str("\n### Outside findings awaiting attribution\n\n");
        for lesson in lessons {
            let _ = writeln!(text, "- {} · {}", lesson.id, shorten(&lesson.summary));
        }
    }
    Ok(text)
}

/// One of the node's own code-review rounds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Round {
    findings: usize,
}

fn review_rounds(
    conn: &rusqlite::Connection,
    node: Uuid,
    since: Option<i64>,
) -> Result<Vec<Round>> {
    let node = tod_store::outline::repos::NodeRepo::new(conn)
        .get(node)?
        .with_context(|| format!("review node {node} not found"))?;
    let rounds = tod_store::measures::review_rounds(
        conn,
        tod_store::measures::Filter {
            node_slug: Some(&node.slug),
            since_ms: since.map(|start| start.saturating_add(1)),
            before_ms: None,
        },
    )?;
    Ok(rounds
        .into_iter()
        .map(|round| Round {
            findings: round.findings.len(),
        })
        .collect())
}

fn source_time(time: &str) -> (Option<i64>, Option<String>) {
    match DateTime::parse_from_rfc3339(time) {
        Ok(time) => (Some(time.timestamp_millis()), None),
        Err(error) => (
            None,
            Some(format!("invalid GitHub timestamp {time:?}: {error}")),
        ),
    }
}

fn author_kind(kind: Option<&str>) -> Option<String> {
    match kind {
        Some("Bot") => Some("bot".into()),
        Some("User") => Some("person".into()),
        _ => None,
    }
}

fn outside(own_login: &str, snapshot: &PrSnapshot, since: Option<i64>) -> Result<Vec<Finding>> {
    let own =
        |author: Option<&str>| author.is_some_and(|author| author.eq_ignore_ascii_case(own_login));
    let during = |time: Option<i64>| since.zip(time).is_none_or(|(since, time)| time > since);
    let mut found = Vec::new();
    for thread in &snapshot.threads {
        let first = thread.comments.first();
        let author = first.and_then(|comment| comment.author.clone());
        if own(author.as_deref()) {
            continue;
        }
        let (created_at, source_problem) = match first {
            Some(comment) => source_time(&comment.created_at),
            None => (
                None,
                Some("GitHub returned the thread without its opening comment".into()),
            ),
        };
        if !during(created_at) {
            continue;
        }
        anyhow::ensure!(
            !thread.id.is_empty(),
            "GitHub returned a review thread without its ID"
        );
        found.push(Finding {
            kind: store::THREAD.into(),
            github_id: format!("thread:{}", thread.id),
            author,
            author_kind: author_kind(first.and_then(|c| c.author_kind.as_deref())),
            path: thread.path.clone(),
            line: thread.line,
            resolved: Some(thread.resolved),
            body: first
                .map(|comment| comment.body.clone())
                .unwrap_or_default(),
            created_at,
            source_problem,
        });
    }
    for review in &snapshot.reviews {
        let says_something = !review.body.trim().is_empty() || review.state == "CHANGES_REQUESTED";
        if own(review.author.as_deref()) || !says_something || review.state == "PENDING" {
            continue;
        }
        let (created_at, source_problem) = source_time(&review.submitted_at);
        if !during(created_at) {
            continue;
        }
        let id = review
            .id
            .context("GitHub returned a submitted review without its ID")?;
        found.push(Finding {
            kind: store::REVIEW.into(),
            github_id: format!("review:{id}"),
            author: review.author.clone(),
            author_kind: author_kind(review.author_kind.as_deref()),
            path: None,
            line: None,
            resolved: None,
            body: if review.body.trim().is_empty() {
                review.state.clone()
            } else {
                review.body.clone()
            },
            created_at,
            source_problem,
        });
    }
    Ok(found)
}

fn render(prs: &[(&NodePr, Vec<Finding>)], rounds: &[Round]) -> String {
    let mut out = String::from("\n### Findings made outside tod\n\n");
    out.push_str(
        "Review threads and reviews on the pull request that tod's own review did not make: \
         a defect no phase found first. For each, say which phase should have caught it and why \
         that phase missed it.\n",
    );
    for (pr, found) in prs {
        let threads = found.iter().filter(|f| f.kind == store::THREAD).count();
        let _ = writeln!(
            out,
            "\n{}: {} finding(s) made outside tod ({threads} review thread(s), {} review(s)).",
            pr.url,
            found.len(),
            found.len() - threads
        );
        for f in found {
            let location = f
                .path
                .as_deref()
                .map(|path| match f.line {
                    Some(line) => format!(" at {path}:{line}"),
                    None => format!(" at {path}"),
                })
                .unwrap_or_default();
            let state = match f.resolved {
                Some(true) => ", resolved",
                Some(false) => ", open",
                None => "",
            };
            let author = f.author.as_deref().unwrap_or("unknown");
            let _ = writeln!(
                out,
                "- {} by {author}{location}{state}: {}",
                f.kind,
                shorten(&f.body)
            );
            if let Some(problem) = &f.source_problem {
                let _ = writeln!(out, "  Source problem: {problem}");
            }
        }
    }
    let counts: Vec<String> = rounds.iter().map(|r| r.findings.to_string()).collect();
    if rounds.is_empty() {
        out.push_str("\ntod's own code review: no round recorded in this pass.\n");
    } else {
        let clean = rounds.iter().position(|r| r.findings == 0).map(|i| i + 1);
        let _ = writeln!(
            out,
            "\ntod's own code review: {} round(s), findings per round: {}; rounds until a clean review: {}.",
            rounds.len(),
            counts.join(", "),
            clean.map_or("none was clean".to_string(), |n| n.to_string()),
        );
    }
    out
}

/// `text` on one line, cut to [`SHOWN`] characters.
fn shorten(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= SHOWN {
        return line;
    }
    let cut: String = line.chars().take(SHOWN).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tod_store::github::{PrReview, PrStatus, ReviewThread, ThreadComment};

    fn comment(author: &str, body: &str) -> ThreadComment {
        ThreadComment {
            author_kind: Some(
                if author.ends_with("[bot]") {
                    "Bot"
                } else {
                    "User"
                }
                .into(),
            ),
            id: 1,
            author: Some(author.into()),
            body: body.into(),
            created_at: "2026-11-18T10:00:00Z".into(),
            diff_hunk: None,
        }
    }

    fn thread(author: &str, body: &str, resolved: bool) -> ReviewThread {
        ReviewThread {
            id: format!("t-{author}-{body}"),
            resolved,
            outdated: false,
            path: Some("src/a.rs".into()),
            line: Some(7),
            comments: vec![comment(author, body)],
        }
    }

    fn review(id: i64, author: &str, state: &str, body: &str) -> PrReview {
        PrReview {
            id: Some(id),
            author_kind: Some(
                if author.ends_with("[bot]") {
                    "Bot"
                } else {
                    "User"
                }
                .into(),
            ),
            author: Some(author.into()),
            submitted_at: "2026-11-18T11:00:00Z".into(),
            state: state.into(),
            body: body.into(),
        }
    }

    fn snapshot() -> PrSnapshot {
        PrSnapshot {
            status: PrStatus::default(),
            threads: vec![
                thread("tod-user", "tod's own finding", false),
                thread("greptile-apps[bot]", "P1: the 404 is retried forever", true),
                thread("alice", "why not cache this?", false),
            ],
            comments: vec![],
            reviews: vec![
                review(1, "tod-user", "COMMENTED", "own review body"),
                review(2, "greptile-apps[bot]", "COMMENTED", "Confidence 3/5"),
                review(3, "alice", "APPROVED", ""),
                review(4, "bob", "CHANGES_REQUESTED", ""),
            ],
        }
    }

    #[test]
    fn only_findings_not_made_by_tods_account_are_listed_and_counted() {
        let pr = NodePr::new("o", "r", 1);
        let text = render(
            &[(&pr, outside("TOD-user", &snapshot(), None).unwrap())],
            &[
                Round { findings: 3 },
                Round { findings: 1 },
                Round { findings: 0 },
            ],
        );
        assert!(
            text.contains("4 finding(s) made outside tod (2 review thread(s), 2 review(s))"),
            "{text}"
        );
        assert!(
            text.contains("P1: the 404 is retried forever") && text.contains("resolved"),
            "{text}"
        );
        assert!(text.contains("why not cache this?"), "{text}");
        assert!(text.contains("Confidence 3/5"), "{text}");
        assert!(text.contains("review by bob: CHANGES_REQUESTED"), "{text}");
        assert!(
            !text.contains("tod's own finding") && !text.contains("own review body"),
            "{text}"
        );
        assert!(
            !text.contains("review by alice"),
            "an approval with no words is no finding: {text}"
        );
        assert!(
            text.contains(
                "3 round(s), findings per round: 3, 1, 0; rounds until a clean review: 3"
            ),
            "{text}"
        );
    }

    #[test]
    fn an_earlier_pass_is_not_counted() {
        let pr = NodePr::new("o", "r", 1);
        let since = DateTime::parse_from_rfc3339("2026-11-18T10:30:00Z")
            .unwrap()
            .timestamp_millis();
        let text = render(
            &[(&pr, outside("tod-user", &snapshot(), Some(since)).unwrap())],
            &[],
        );
        // The threads are from 10:00 (before), the reviews from 11:00 (after).
        assert!(
            text.contains("2 finding(s) made outside tod (0 review thread(s), 2 review(s))"),
            "{text}"
        );
        assert!(text.contains("no round recorded in this pass"), "{text}");
    }

    struct Feed {
        login: Result<String, String>,
        snapshot: Result<PrSnapshot, String>,
    }

    impl PrFeed for Feed {
        fn snapshot(&self, _: &NodePr) -> Result<PrSnapshot, String> {
            self.snapshot.clone()
        }
        fn viewer_login(&self) -> Result<String, String> {
            self.login.clone()
        }
    }

    fn linked_fixture() -> crate::interview::test_support::Fixture {
        use tod_store::fleet::FleetMutation;
        use tod_store::outline::{Capability, OutlineMutation};
        let fx = crate::interview::test_support::fixture();
        fx.fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: fx.node,
                capabilities: vec![Capability::Ticket],
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        fx.fleet
            .enqueue(FleetMutation::UpdateTaskLinkedPrs {
                id: fx.node.to_string(),
                linked_prs: vec!["https://github.com/o/r/pull/1".into()],
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        fx.fleet.reload_if_stale().ok();
        fx
    }

    #[test]
    fn a_node_with_no_pull_request_has_no_section() {
        let fx = crate::interview::test_support::fixture();
        let feed = Feed {
            login: Err("never asked".into()),
            snapshot: Err("never read".into()),
        };
        assert_eq!(for_node(&fx.fleet, &feed, fx.node).unwrap(), "");
    }

    #[test]
    fn the_feed_gives_the_section_and_its_failures_are_errors() {
        let fx = linked_fixture();
        let ok = Feed {
            login: Ok("tod-user".into()),
            snapshot: Ok(snapshot()),
        };
        let text = for_node(&fx.fleet, &ok, fx.node).unwrap();
        assert!(
            text.contains("https://github.com/o/r/pull/1: 4 finding(s)"),
            "{text}"
        );

        for_node(&fx.fleet, &ok, fx.node).unwrap();
        fx.fleet
            .read(|conn| {
                let saved = store::for_pr(conn, fx.node, "https://github.com/o/r/pull/1", None)?;
                assert_eq!(saved.len(), 4);
                assert!(
                    saved
                        .iter()
                        .any(|f| f.github_id == "review:2"
                            && f.author_kind.as_deref() == Some("bot"))
                );
                let report = tod_store::measures::compute(conn, Default::default())?;
                let outside = report.outside.expect("one scanned PR");
                assert_eq!(outside.findings_per_pr, 4.0);
                let lessons = tod_store::lessons::list(conn, None, Some("outside"))?;
                assert_eq!(lessons.len(), 4);
                for lesson in lessons {
                    assert!(lesson.attribution.outside_finding_id.is_some());
                    let misses = tod_store::lessons::misses::list(conn, lesson.id)?;
                    assert_eq!(misses.len(), 1);
                    assert_eq!(misses[0].phase, "review");
                }
                Ok(())
            })
            .unwrap();

        let unreadable = Feed {
            login: Ok("tod-user".into()),
            snapshot: Err("HTTP 502".into()),
        };
        let err = for_node(&fx.fleet, &unreadable, fx.node)
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 502") && err.contains("pull/1"), "{err}");

        fx.fleet
            .read(|conn| {
                let seen: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM outside_finding_checks
                 WHERE node_id = ?1 AND pr = ?2 AND error LIKE '%HTTP 502%')",
                    rusqlite::params![fx.node.as_bytes(), "https://github.com/o/r/pull/1"],
                    |row| row.get(0),
                )?;
                assert!(seen);
                Ok(())
            })
            .unwrap();

        let no_login = Feed {
            login: Err("bad credentials".into()),
            snapshot: Ok(snapshot()),
        };
        let err = for_node(&fx.fleet, &no_login, fx.node)
            .unwrap_err()
            .to_string();
        assert!(err.contains("bad credentials"), "{err}");
    }

    #[test]
    fn the_learn_opening_carries_the_section_through_the_feed_override() {
        let fx = linked_fixture();
        crate::pr_readiness::set_feed_override(Some(Arc::new(Feed {
            login: Ok("tod-user".into()),
            snapshot: Ok(snapshot()),
        })));
        let text = for_node_in(&fx.fleet, &fx.root, fx.node);
        crate::pr_readiness::set_feed_override(None);
        let text = text.unwrap();
        assert!(text.contains("### Findings made outside tod"));
        assert!(text.contains("### Outside findings awaiting attribution"));
        fx.fleet.read(|conn| {
            let lessons = tod_store::lessons::outside_needing_attribution(conn, fx.node)?;
            assert_eq!(lessons.len(), 4);
            assert!(lessons.iter().all(|lesson| text.contains(&lesson.id.to_string())));
            Ok(())
        }).unwrap();
    }
}
