//! Read-only attribution of one batch from a completed review round.
use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Context, Result};
use tod_store::attribution::{self, Batch};
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::{Workdir, provision};
use tod_store::review_capture::Evidence;

use super::protocol::{Next, Protocol, ProtocolEnv, Stop, TurnContext, cap_or_stall, scratch_dir};
use crate::context_manifest::OpeningContext;
use crate::dynamic::DynamicContext;

pub struct AttributionProtocol;

pub const STARTER: &str = "Attribute each of the review findings in this batch.";

impl Protocol for AttributionProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Attribution
    }

    fn surface(&self) -> &'static str {
        "attribution"
    }

    fn starter(&self) -> Option<&'static str> {
        Some(STARTER)
    }

    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        let name = format!("attribution/{}", env.conversation_id);
        scratch_dir(env.data_root, &name).map(Workdir::Host)
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV};
        let mut vars = vec![
            (
                tod_store::interview::ACTOR_ENV.into(),
                tod_store::conversation::actor_for(env.conversation_id),
            ),
            (
                IMPLEMENT_CONVERSATION_ENV.into(),
                env.conversation_id.to_string(),
            ),
        ];
        if let Some(node) = env.focus.node_id() {
            vars.push((IMPLEMENT_NODE_ENV.into(), node.to_string()));
        }
        vars
    }

    fn loops(&self) -> bool {
        true
    }

    fn progress(&self, env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        Ok(Some(
            env.fleet
                .read(|conn| attribution::remaining(conn, env.conversation_id))?
                .len()
                .to_string(),
        ))
    }

    fn next(&self, turn: &TurnContext<'_>) -> Result<Next> {
        let remaining = turn
            .env
            .fleet
            .read(|conn| attribution::remaining(conn, turn.env.conversation_id))?;
        if remaining.is_empty() {
            return Ok(Next::Done(Stop::Complete));
        }
        if let Some(done) = cap_or_stall(turn) {
            return Ok(done);
        }
        let ids = remaining
            .iter()
            .map(|lesson| lesson.id.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Ok(Next::Continue {
            message: format!("Record the remaining lesson judgments: {ids}."),
            reason: format!("{} lessons still need attribution", remaining.len()),
        })
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        let batch = env
            .fleet
            .read(|conn| attribution::get(conn, env.conversation_id))?
            .context("the conversation has no attribution batch")?;
        let text = render(env, &batch)?;
        let context = DynamicContext {
            data_root: Some(env.data_root),
            attribution: &text,
            ..Default::default()
        };
        crate::context_recipes::build_message(
            env.media,
            &crate::context_recipes::ATTRIBUTION,
            None,
            &context,
            "",
        )
    }

    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        self.opening(env)
    }
}

fn render(env: &ProtocolEnv<'_>, batch: &Batch) -> Result<String> {
    let node = batch.node;
    let fleet = env.fleet;
    let mut text = String::new();
    let _ = write!(
        text,
        "\n## Design\n\n{}\n",
        fleet
            .get_extra_content(node, tod_store::outline::EXTRA_CONTENT_DETAILS)?
            .unwrap_or_default()
    );
    let _ = write!(text, "\n## Plan\n\n");
    for step in fleet.list_plan_steps_for_node(node)? {
        let _ = writeln!(text, "- {}", step.body);
    }
    let _ = write!(text, "\n## Obligations\n\n");
    for obligation in fleet.list_obligations_for_node(node)? {
        let _ = writeln!(text, "- {}", obligation.body);
    }
    let (pending, revisions) = fleet.read(|conn| {
        let pending = attribution::remaining(conn, batch.conversation)?;
        let mut revisions = Vec::new();
        for lesson in &pending {
            let finding = if let Some(id) = lesson.attribution.review_finding_id {
                tod_store::review::ReviewRepo::new(conn).get(id)?
            } else {
                None
            };
            let file = finding.as_ref().and_then(|f| f.file.clone());
            let evidence = match finding.as_ref() {
                Some(f) => tod_store::review_capture::revision_before(
                    conn,
                    f.conversation_id.unwrap_or(batch.round),
                    f.created_at,
                )?,
                None => None,
            };
            revisions.push((file, evidence));
        }
        Ok((pending, revisions))
    })?;
    let _ = write!(text, "\n## Findings to attribute\n\n");
    for lesson in pending {
        let _ = writeln!(
            text,
            "- {} ({}): {}",
            lesson.id, lesson.target, lesson.summary
        );
        if let Some(why) = lesson.attribution.attribution_reason {
            let _ = writeln!(text, "  Evidence: {why}");
        }
    }
    let _ = write!(text, "\n## Diff at the reviewed revision\n\n");
    if revisions.is_empty() {
        return Ok(text);
    }
    match provision::launch_cwd_if_made_checked(fleet, &node.to_string()) {
        Ok(Some(checkout)) => render_diffs(&mut text, &checkout, revisions),
        Ok(None) => text.push_str("Unavailable: the node has no checkout.\n"),
        Err(err) => {
            let _ = writeln!(text, "Unavailable: {err:#}");
        }
    }
    Ok(text)
}

fn render_diffs(
    text: &mut String,
    checkout: &Workdir,
    revisions: Vec<(Option<String>, Option<Evidence>)>,
) {
    let mut seen = BTreeSet::new();
    for (file, revision) in revisions {
        let heads = match revision {
            Some(Evidence::Heads(heads)) => heads,
            Some(Evidence::Unavailable(why)) => {
                let _ = writeln!(
                    text,
                    "- No revision for {}: {why}",
                    file.as_deref().unwrap_or("finding without a path")
                );
                continue;
            }
            None => {
                let _ = writeln!(
                    text,
                    "- No revision recorded for {}.",
                    file.as_deref().unwrap_or("finding without a path")
                );
                continue;
            }
        };
        let Some((repo, head)) = heads
            .iter()
            .filter(|(repo, _)| {
                repo.is_empty()
                    || file
                        .as_deref()
                        .and_then(|path| path.strip_prefix(repo.as_str()))
                        .is_some_and(|tail| tail.starts_with('/'))
            })
            .max_by_key(|(repo, _)| repo.len())
        else {
            continue;
        };
        if !seen.insert((repo.clone(), head.clone(), file.clone())) {
            continue;
        }
        let directory = if repo.is_empty() {
            checkout.clone()
        } else {
            checkout.join(repo)
        };
        let path = file.as_deref().map(|path| {
            if repo.is_empty() {
                path
            } else {
                &path[repo.len() + 1..]
            }
        });
        let name = file.as_deref().unwrap_or("whole checkout");
        match round_diff(&directory, head, path) {
            Ok(diff) => {
                let _ = writeln!(text, "\n### {name}\n\n````diff");
                let limit = 6_000;
                let chars = diff
                    .char_indices()
                    .nth(limit)
                    .map(|(i, _)| i)
                    .unwrap_or(diff.len());
                text.push_str(&diff[..chars]);
                if chars < diff.len() {
                    text.push_str("\n… diff excerpt truncated");
                }
                text.push_str("\n````\n");
            }
            Err(err) => {
                let _ = writeln!(text, "- Diff for {name} unavailable: {err:#}");
            }
        }
    }
}

fn round_diff(directory: &Workdir, head: &str, file: Option<&str>) -> Result<String> {
    anyhow::ensure!(
        crate::kickbacks::is_commit(head),
        "saved review revision is invalid"
    );
    anyhow::ensure!(
        file.is_none_or(crate::kickbacks::safe_path),
        "finding path is not relative to the repository"
    );
    let base = crate::lost_work::default_ref_opt(directory)?
        .context("the checkout has no recorded default branch ref")?;
    let ancestor = directory.git(&["merge-base", &base, head])?;
    let mut args = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        &ancestor,
        head,
        "--",
    ];
    args.extend(file);
    directory.git(&args)
}

/// Stand-in judgments for the mock runner. Test messages can supply explicit
/// attribution directives; the normal starter gives each pending row a
/// deterministic judgment through the same mutation.
pub fn mock_turn(access: &impl super::mock::Access, conversation: uuid::Uuid) -> Result<String> {
    let (directives, remaining) = access.read(|conn| {
        let turns = tod_store::conversation::ConversationRepo::new(conn).turns(conversation)?;
        let message = turns
            .iter()
            .rev()
            .find(|turn| turn.role == tod_store::conversation::TurnRole::User)
            .map(|turn| turn.body.as_str())
            .unwrap_or(STARTER);
        let directives = message
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("attribute "))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok((directives, attribution::remaining(conn, conversation)?))
    })?;
    if !directives.is_empty() {
        return Ok(super::mock::reply(access, &[directives.join("\n")])?.text);
    }
    for lesson in remaining {
        access.interview(tod_store::interview::InterviewCommand::Lessons(
            tod_store::lessons::Op::Attribute {
                id: lesson.id,
                origin: "active".into(),
                cause: "missing_rule".into(),
                missed_by: Vec::new(),
            },
        ))?;
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribution_diff_uses_the_reviewed_commit_even_after_the_checkout_has_moved() {
        use tod_store::lifecycle_config as config;
        assert_eq!(
            config::default_agent(config::ATTRIBUTION),
            Some(("haiku", "low"))
        );
        let root = tod_test_util::scratch_dir("attribution-review-head");
        let workdir = Workdir::Host(root.clone());
        workdir.git(&["init", "-q"]).unwrap();
        workdir.git(&["config", "user.name", "Fixture"]).unwrap();
        workdir
            .git(&["config", "user.email", "fixture@example.invalid"])
            .unwrap();
        std::fs::write(root.join("sample"), "base\n").unwrap();
        workdir.git(&["add", "sample"]).unwrap();
        workdir.git(&["commit", "-qm", "base"]).unwrap();
        workdir
            .git(&["config", "remote.origin.url", "/unused"])
            .unwrap();
        workdir
            .git(&["update-ref", "refs/remotes/origin/main", "HEAD"])
            .unwrap();
        std::fs::write(root.join("sample"), "reviewed\n").unwrap();
        workdir.git(&["commit", "-qam", "reviewed"]).unwrap();
        let reviewed = workdir.git(&["rev-parse", "HEAD"]).unwrap();
        std::fs::write(root.join("sample"), "later\n").unwrap();
        workdir.git(&["commit", "-qam", "later"]).unwrap();
        let diff = round_diff(&workdir, &reviewed, Some("sample")).unwrap();
        assert!(
            diff.contains("+reviewed") && !diff.contains("+later"),
            "{diff}"
        );
    }
}
