//! Capture lessons from completed review stays using recorded Git evidence.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use anyhow::{Context, Result, ensure};
use tod_store::conversation::{ConversationRepo, ProtocolKind};
use tod_store::fleet::{FleetStore, Workdir, provision};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::lessons::{self, Attribution, NewLesson, misses::Miss};
use tod_store::measures::{self, ReviewRound};
use tod_store::outline::now_ms;
use tod_store::outline::repos::node::NodeRepo;
use tod_store::review::{
    self, ReviewFinding,
    coverage::{self, CoveragePass, CoverageResult},
};
use tod_store::review_capture::{self, Evidence, FindingLesson, Stay, TurnHead};
use uuid::Uuid;

fn checkout_heads(cwd: &Workdir, review: bool) -> Result<BTreeMap<String, String>> {
    let paths = cwd.git(&[
        "submodule",
        "foreach",
        "--quiet",
        "--recursive",
        "echo \"$displaypath\"",
    ])?;
    let mut heads = BTreeMap::new();
    for path in std::iter::once("").chain(paths.lines().filter(|p| !p.is_empty())) {
        ensure!(
            path.is_empty() || safe_path(path),
            "invalid submodule path {path:?}"
        );
        let repo = if path.is_empty() {
            cwd.clone()
        } else {
            cwd.join(path)
        };
        if review {
            let changes = repo.git(&[
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--ignore-submodules=all",
            ])?;
            ensure!(
                changes.is_empty(),
                "tracked files in {repo} differed from the review commit"
            );
        }
        let head = repo.git(&["rev-parse", "--verify", "HEAD"])?;
        ensure!(is_commit(&head), "invalid commit in {repo}");
        heads.insert(path.to_owned(), head);
    }
    Ok(heads)
}

pub(crate) fn record_turn(
    fleet: &FleetStore,
    node: Option<Uuid>,
    kind: ProtocolKind,
    conversation: Uuid,
    seq: i64,
    after: bool,
    cwd: &Workdir,
) -> Result<()> {
    let Some(node) = node else { return Ok(()) };
    let review = kind == ProtocolKind::Review;
    if (!review && !matches!(kind, ProtocolKind::Fix | ProtocolKind::QuickFix)) || (review && after)
    {
        return Ok(());
    }
    let evidence = match checkout_heads(cwd, review) {
        Ok(heads) => Evidence::Heads(heads),
        Err(err) => Evidence::Unavailable(format!("{err:#}")),
    };
    let head = TurnHead {
        node,
        conversation,
        seq,
        after,
        at: now_ms(),
        evidence,
    };
    fleet.interview(ACTOR_USER, InterviewCommand::RecordReviewTurnHead { head })?;
    Ok(())
}

pub(crate) fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn is_commit(head: &str) -> bool {
    matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit())
}

fn ancestor(repo: &Workdir, old: &str, new: &str) -> Result<bool> {
    let out = repo.git_output(&["merge-base", "--is-ancestor", old, new])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => anyhow::bail!(
            "could not compare {old} with {new} in {repo}: {}",
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}

enum Blame {
    Fixer,
    PredatesFixes,
    Undecided(String),
}

fn latest_review_head<'a>(
    turns: &'a [(TurnHead, String)],
    conversation: Uuid,
    at: i64,
) -> Result<&'a BTreeMap<String, String>> {
    let (turn, _) = turns
        .iter()
        .rev()
        .find(|(turn, _)| turn.conversation == conversation && !turn.after && turn.at <= at)
        .context("no revision was recorded before the finding")?;
    match &turn.evidence {
        Evidence::Heads(heads) => Ok(heads),
        Evidence::Unavailable(reason) => anyhow::bail!("review revision unavailable: {reason}"),
    }
}

fn replay_evidence(
    cwd: &Workdir, born: &BTreeMap<String, String>, finding: &ReviewFinding,
    first: &ReviewRound, turns: &[(TurnHead, String)], title: &str,
) -> Result<tod_store::improvement_cases::Evidence> {
    use tod_store::improvement_cases::{Evidence, Finding, Pin};
    let heads = turns.iter().find_map(|(turn, _)| match &turn.evidence {
        review_capture::Evidence::Heads(heads) if !turn.after && turn.conversation == first.lead => Some(heads),
        _ => None,
    }).context("the missed round has no recorded revision")?;
    let mut repositories = BTreeMap::new();
    for (path, head) in heads {
        let repo = if path.is_empty() { cwd.clone() } else { cwd.join(path) };
        let remote = repo.git(&["remote", "get-url", "origin"])?;
        let project = tod_store::github::parse_remote_url(&remote).context("unsupported replay repository origin")?;
        let base = born.get(path).with_context(|| format!("no recorded branch base for {path:?}"))?;
        repositories.insert(path.clone(), Pin { repository: project.to_string(), base: base.clone(), head: head.clone() });
    }
    let evidence = Evidence {
        repositories, brief: title.into(), platform: first.dimensions.platform.clone(),
        expected: vec![Finding {
            path: finding.file.clone().context("the missed finding has no path")?,
            line: finding.line, summary: finding.summary.clone(),
        }],
    };
    evidence.validate()?;
    Ok(evidence)
}

fn blame(
    cwd: &Workdir,
    finding: &ReviewFinding,
    first: &ReviewRound,
    turns: &[(TurnHead, String)],
) -> Result<Blame> {
    let path = finding
        .file
        .as_deref()
        .filter(|p| safe_path(p))
        .context("finding has no valid repository-relative file")?;
    let line = finding
        .line
        .filter(|line| *line > 0)
        .context("finding has no valid line")?;
    let conversation = finding
        .conversation_id
        .context("finding has no review conversation")?;
    let heads = latest_review_head(turns, conversation, finding.created_at)?;
    let (submodule, head) = heads
        .iter()
        .filter(|(repo, _)| {
            repo.is_empty()
                || path
                    .strip_prefix(repo.as_str())
                    .is_some_and(|tail| tail.starts_with('/'))
        })
        .max_by_key(|(repo, _)| repo.len())
        .context("no revision for the finding's repository")?;
    ensure!(is_commit(head), "invalid revision recorded for the finding");
    let (repo, file) = if submodule.is_empty() {
        (cwd.clone(), path)
    } else {
        (cwd.join(submodule), &path[submodule.len() + 1..])
    };
    // --literal-pathspecs prevents a filename supplied by a reviewer from
    // selecting a different file. Blame one line because review stores one.
    let blamed = repo.git(&[
        "--literal-pathspecs",
        "blame",
        "--line-porcelain",
        "-L",
        &format!("{line},{line}"),
        head,
        "--",
        file,
    ])?;
    let commit = blamed
        .split_whitespace()
        .next()
        .filter(|id| is_commit(id))
        .context("blame returned no commit")?;
    for (after, protocol) in turns.iter().filter(|(turn, protocol)| {
        turn.after
            && turn.at <= finding.created_at
            && matches!(protocol.as_str(), "fix" | "quick_fix")
    }) {
        let Some((before, _)) = turns.iter().find(|(turn, kind)| {
            !turn.after
                && kind == protocol
                && turn.conversation == after.conversation
                && turn.seq == after.seq
        }) else {
            continue;
        };
        let (Evidence::Heads(start), Evidence::Heads(end)) = (&before.evidence, &after.evidence)
        else {
            continue;
        };
        let (Some(start), Some(end)) = (start.get(submodule), end.get(submodule)) else {
            continue;
        };
        if start != end && is_commit(start) && is_commit(end) && ancestor(&repo, start, end)? {
            let range = format!("{start}..{end}");
            let commits = repo.git(&["rev-list", "--first-parent", "--no-merges", &range])?;
            if commits.lines().any(|fix| fix == commit) {
                return Ok(Blame::Fixer);
            }
        }
    }
    let (first_turn, _) = turns
        .iter()
        .find(|(turn, _)| turn.conversation == first.lead && !turn.after)
        .context("the first review has no saved revision")?;
    let Evidence::Heads(first_heads) = &first_turn.evidence else {
        return Ok(Blame::Undecided(
            "the first review's revision was unavailable".into(),
        ));
    };
    if let Some(first_head) = first_heads.get(submodule)
        && is_commit(first_head)
        && ancestor(&repo, commit, first_head)?
    {
        return Ok(Blame::PredatesFixes);
    }
    Ok(Blame::Undecided(
        "the blamed commit is outside the observed fixes and first review".into(),
    ))
}

fn review_miss(
    phase: &str,
    round: i64,
    reviewer: Option<String>,
    lens: Option<String>,
    cause: &str,
) -> Miss {
    Miss {
        phase: phase.into(),
        round: Some(round),
        reviewer,
        lens,
        cause: cause.into(),
    }
}

fn same_finding(before: &ReviewFinding, after: &ReviewFinding) -> bool {
    before.file.is_some()
        && before.line.is_some()
        && before.file == after.file
        && before.line == after.line
        && before.summary == after.summary
        && !after.dismissed()
        && after.status != review::FINDING_REJECTED
}

/// Captures the explicit window once. Old rounds with no observation at
/// launch are skipped, including when an in-flight stay predates the upgrade.
pub fn capture_stay(
    fleet: &FleetStore,
    node: Uuid,
    stay: &Stay,
    cwd: Option<&Workdir>,
) -> Result<()> {
    let writes = derive_stay(fleet, node, stay, cwd, false)?;
    fleet.interview(ACTOR_USER, InterviewCommand::FinishReviewStay { stay: stay.clone(), writes })?;
    Ok(())
}

/// Historical stays may predate head snapshots. Those findings still have
/// recorded evidence, with an explicit reason when blame is unavailable.
pub(crate) fn derive_stay(
    fleet: &FleetStore,
    node: Uuid,
    stay: &Stay,
    cwd: Option<&Workdir>,
    historical: bool,
) -> Result<Vec<FindingLesson>> {
    ensure!(stay.node == node, "review stay is for a different node");
    fleet.read_detached(|conn| {
        let task = NodeRepo::new(conn).get(node)?.context("review stay's node vanished")?;
        let slug = &task.slug;
        let files = tod_store::fleet::node_actions::resolve_files_for_node(conn, &node.to_string())?;
        let born = if let Some(branch) = files.as_ref().and_then(|entry| entry.branch()) {
            tod_store::branch_starts::get(conn, &node.to_string(), branch)?.born
        } else {
            BTreeMap::new()
        };
        let turns = review_capture::heads(conn, stay)?;
        let rounds: Vec<_> = measures::review_rounds(
            conn,
            measures::Filter {
                node_slug: Some(&slug),
                since_ms: Some(stay.start_at),
                before_ms: Some(stay.end_at.saturating_add(1)),
            },
        )?
        .into_iter()
        .filter(|round| {
            round.dimensions.phase == stay.phase
                && (historical || turns
                    .iter()
                    .any(|(turn, _)| turn.conversation == round.lead && !turn.after))
        })
        .collect();
        let mut writes = Vec::new();
        for (index, round) in rounds.iter().enumerate() {
            let number = index as i64 + 1;
            for finding in &round.findings {
                let (fix_rejected, user_reopened) =
                    review_capture::approvals(conn, finding.id, stay)?;
                let mut misses = Vec::new();
                let mut attribution = Attribution {
                    review_finding_id: Some(finding.id),
                    platform: round.dimensions.platform.clone(),
                    context_version: round.dimensions.context_version.clone(),
                    ..Default::default()
                };
                if let Some(id) = finding.conversation_id {
                    if let Some(conversation) = ConversationRepo::new(conn).get(id)? {
                        attribution.platform = conversation.platform.or(attribution.platform);
                        attribution.model = conversation.model;
                    }
                    let version = tod_store::context_versions::opening_version(conn, id)?;
                    attribution.context_version = version.or(attribution.context_version);
                }
                let reaffirmed = fix_rejected
                    && (user_reopened
                        || rounds[index + 1..]
                            .iter()
                            .flat_map(|later| &later.findings)
                            .any(|later| same_finding(finding, later)));
                if reaffirmed {
                    misses.push(review_miss("fix", number, None, None, "shallow_review"));
                }
                if finding.status == review::FINDING_REJECTED && !reaffirmed {
                    attribution.cause = Some("noise".into());
                    misses.push(review_miss(
                        &stay.phase,
                        number,
                        finding.reviewer.map(|r| r.as_str().into()),
                        None,
                        "noise",
                    ));
                } else if index > 0 {
                    let blamed = match cwd {
                        Some(cwd) => blame(cwd, finding, &rounds[0], &turns)
                            .unwrap_or_else(|err| Blame::Undecided(format!("{err:#}"))),
                        None => Blame::Undecided("the checkout is unavailable for blame".into()),
                    };
                    match blamed {
                        Blame::Fixer => {
                            attribution.origin_phase = Some("fix".into());
                            attribution.cause = Some("fixer_regression".into());
                        }
                        Blame::PredatesFixes => {
                            attribution.attribution_reason = Some(
                                "the line predates the fixes; its origin needs attribution".into(),
                            );
                            for (earlier_index, earlier) in rounds[..index].iter().enumerate() {
                                let earlier_number = earlier_index as i64 + 1;
                                misses.push(review_miss(
                                    &stay.phase,
                                    earlier_number,
                                    None,
                                    None,
                                    "shallow_review",
                                ));
                                for reviewer in review::round::conversations(conn, earlier.lead)? {
                                    let role = ConversationRepo::new(conn)
                                        .get(reviewer)?
                                        .and_then(|c| c.reviewer);
                                    for entry in coverage::for_conversation(conn, reviewer)? {
                                        if let CoveragePass::Lens(lens) = entry.pass
                                            && !matches!(
                                                entry.result,
                                                CoverageResult::NotApplicable(_)
                                            )
                                            && finding
                                                .file
                                                .as_ref()
                                                .is_some_and(|path| entry.files.contains(path))
                                        {
                                            misses.push(review_miss(
                                                &stay.phase,
                                                earlier_number,
                                                role.map(|r| r.as_str().into()),
                                                Some(lens),
                                                "shallow_review",
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        Blame::Undecided(why) => attribution.attribution_reason = Some(why),
                    }
                } else {
                    attribution.attribution_reason =
                        Some("the first review found it; the origin needs attribution".into());
                }
                let replay = if !historical
                    && misses.iter().any(|miss| miss.phase == stay.phase && miss.cause == "shallow_review")
                    && let Some(cwd) = cwd
                {
                    match replay_evidence(cwd, &born, finding, &rounds[0], &turns, &task.title) {
                        Ok(evidence) => Some(evidence),
                        Err(error) => {
                            tracing::warn!(%node, finding = %finding.id, "review replay evidence unavailable: {error:#}");
                            None
                        }
                    }
                } else {
                    None
                };
                writes.push(FindingLesson {
                    replay,
                    key: format!("finding:{}", finding.id),
                    lesson: NewLesson {
                        node_id: node,
                        source: lessons::SOURCE_REVIEW.into(),
                        conversation_id: finding.conversation_id,
                        category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                        target: finding.location().unwrap_or_default(),
                        summary: finding.summary.clone(),
                        attribution,
                        ..Default::default()
                    },
                    misses,
                });
            }
        }
        Ok(writes)
    })
}

pub fn capture_pending(fleet: &FleetStore, node: Uuid, cwd: Option<&Workdir>) -> Result<()> {
    for stay in fleet.read(|conn| review_capture::pending(conn, Some(node)))? {
        capture_stay(fleet, node, &stay, cwd)?;
    }
    Ok(())
}

pub fn capture_in_checkout(fleet: &FleetStore, node: Uuid) -> Result<()> {
    if fleet
        .read(|conn| review_capture::pending(conn, Some(node)))?
        .is_empty()
    {
        return Ok(());
    }
    let checkout = provision::launch_cwd_if_made_checked(fleet, &node.to_string());
    match checkout {
        Ok(cwd) => capture_pending(fleet, node, cwd.as_ref()),
        Err(error) => {
            tracing::warn!(%node, "review capture could not open the checkout: {error:#}");
            capture_pending(fleet, node, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::conversation::Focus;
    use tod_store::node_timeline::TimelineRepo;
    use tod_store::outline::uuid_to_blob;
    use tod_store::review::{NewFinding, ReviewRepo, Reviewer};

    #[test]
    fn two_round_stay_records_noise_upheld_rejection_regression_and_earlier_miss_once() {
        let root = tod_test_util::scratch_dir("kickbacks");
        let tree = root.join("checkout");
        std::fs::create_dir(&tree).unwrap();
        let cwd = Workdir::Host(tree.clone());
        cwd.git(&["init", "-q"]).unwrap();
        cwd.git(&["config", "user.email", "fixture@example.invalid"])
            .unwrap();
        cwd.git(&["config", "user.name", "Fixture"]).unwrap();
        std::fs::write(tree.join("code.txt"), "original bug\ncorrect\n").unwrap();
        cwd.git(&["add", "code.txt"]).unwrap();
        cwd.git(&["commit", "-qm", "original"]).unwrap();
        let before = Evidence::Heads(checkout_heads(&cwd, true).unwrap());
        std::fs::write(tree.join("code.txt"), "original bug\nregression\n").unwrap();
        cwd.git(&["commit", "-qam", "fix"]).unwrap();
        let after = Evidence::Heads(checkout_heads(&cwd, true).unwrap());

        let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "review-fixture", "Review fixture")
            .unwrap();
        let timeline = TimelineRepo::new(&conn);
        timeline
            .record_phase_change(node, "active", "review", false, None)
            .unwrap();
        conn.execute("UPDATE node_timeline SET at = 1", []).unwrap();
        let repo = ConversationRepo::new(&conn);
        let session = |kind, at| {
            let c = repo
                .create(Focus::Node(node), kind, Some("claude"), None, None)
                .unwrap();
            repo.set_transition(c.id, "review", "review").unwrap();
            conn.execute(
                "UPDATE conversations SET created_at = ?2 WHERE id = ?1",
                rusqlite::params![uuid_to_blob(c.id), at],
            )
            .unwrap();
            c.id
        };
        let first = session(ProtocolKind::Review, 10);
        repo.set_reviewer(first, Reviewer::Main, None).unwrap();
        let fix = session(ProtocolKind::Fix, 20);
        let second = session(ProtocolKind::Review, 30);
        repo.set_reviewer(second, Reviewer::Main, None).unwrap();
        for (conversation, edge, at, evidence) in [
            (first, false, 11, before.clone()),
            (fix, false, 21, before),
            (fix, true, 25, after.clone()),
            (second, false, 31, after),
        ] {
            review_capture::record_head(
                &conn,
                &TurnHead {
                    node,
                    conversation,
                    seq: 1,
                    after: edge,
                    at,
                    evidence,
                },
            )
            .unwrap();
        }
        coverage::add(
            &conn,
            first,
            &coverage::NewCoverage {
                pass: CoveragePass::Lens("data-writes".into()),
                files: vec!["code.txt".into()],
                checked: Some("Read the whole file".into()),
                result: CoverageResult::None,
                read: Vec::new(),
            },
        )
        .unwrap();
        let findings = ReviewRepo::new(&conn);
        let finding = |conversation, summary, line: Option<i64>, at| {
            let new = NewFinding {
                file: line.map(|_| "code.txt".into()),
                line,
                ..NewFinding::scored("major", "high", "involved", summary)
            };
            let f = findings.add(node, Some(conversation), &new).unwrap();
            conn.execute(
                "UPDATE review_findings SET created_at = ?2 WHERE id = ?1",
                rusqlite::params![uuid_to_blob(f.id), at],
            )
            .unwrap();
            f.id
        };
        let noise = finding(first, "Wrong claim", None, 12);
        let upheld = finding(first, "Real finding reopened by user", None, 13);
        let missed = finding(second, "Original line still wrong", Some(1), 32);
        let regression = finding(second, "Fix broke correct line", Some(2), 33);
        for id in [noise, upheld] {
            let old = findings.get(id).unwrap().unwrap();
            findings
                .respond(id, review::FINDING_REJECTED, Some("not a problem"))
                .unwrap();
            review_capture::record_response(
                &conn,
                &tod_store::conversation::actor_for(fix),
                &old,
                review::FINDING_REJECTED,
            )
            .unwrap();
        }
        let old = findings.get(upheld).unwrap().unwrap();
        findings
            .respond(upheld, review::FINDING_OPEN, None)
            .unwrap();
        review_capture::record_response(&conn, ACTOR_USER, &old, review::FINDING_OPEN).unwrap();
        timeline
            .record_phase_change(node, "review", "pr_draft", false, None)
            .unwrap();
        let stay = review_capture::pending(&conn, Some(node))
            .unwrap()
            .pop()
            .unwrap();
        drop(conn);

        let fleet = FleetStore::open(&root).unwrap();
        capture_stay(&fleet, node, &stay, Some(&cwd)).unwrap();
        capture_stay(&fleet, node, &stay, Some(&cwd)).unwrap();
        fleet
            .read(|conn| {
                assert!(review_capture::pending(conn, Some(node))?.is_empty());
                let expected = [
                    (noise, None, Some("noise"), vec![("review", None, "noise")]),
                    (upheld, None, None, vec![("fix", None, "shallow_review")]),
                    (
                        missed,
                        None,
                        None,
                        vec![
                            ("review", None, "shallow_review"),
                            ("review", Some("data-writes"), "shallow_review"),
                        ],
                    ),
                    (regression, Some("fix"), Some("fixer_regression"), vec![]),
                ];
                assert_eq!(
                    lessons::list(conn, None, Some("review"))?.len(),
                    expected.len()
                );
                for (id, origin, cause, misses) in expected {
                    let lesson = lessons::by_event(conn, &format!("finding:{id}"))?.unwrap();
                    assert_eq!(
                        lesson.attribution.origin_phase.as_deref(),
                        origin,
                        "{}",
                        lesson.summary
                    );
                    assert_eq!(
                        lesson.attribution.cause.as_deref(),
                        cause,
                        "{}",
                        lesson.summary
                    );
                    let actual = lessons::misses::list(conn, lesson.id)?;
                    let actual: Vec<_> = actual
                        .iter()
                        .map(|miss| {
                            (
                                miss.phase.as_str(),
                                miss.lens.as_deref(),
                                miss.cause.as_str(),
                            )
                        })
                        .collect();
                    assert_eq!(actual, misses, "{}", lesson.summary);
                }
                Ok(())
            })
            .unwrap();
    }
}
