//! The review-attribution pass is separate from the node's lifecycle run.
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use tod_store::attribution::{self, Batch};
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::now_ms;
use uuid::Uuid;

use super::Autopilot;
use crate::conversation::attribution::STARTER;
use crate::conversation::{
    AgentAccess, ConversationConfig, ConversationDriver, ConversationEvent, RunNotice,
};

impl Autopilot {
    /// The daemon's background pass. Never called from a phase or gate
    /// transition. A failed session leaves its undecided lessons for retry.
    pub fn attribution_step<A: AgentAccess + ?Sized>(
        fleet: &FleetStore,
        config: ConversationConfig,
        agent: &mut A,
    ) -> Result<()> {
        let settings = match config.settings_path.as_ref() {
            Some(path) => tod_store::TodSettings::load_from_path(path)?,
            None => tod_store::TodSettings::default(),
        };
        let at = now_ms();
        let Some((batch, create)) = next_batch(fleet, settings.attribution.max_findings, at)?
        else {
            return Ok(());
        };
        if create {
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::CreateAttributionBatch {
                    batch: batch.clone(),
                },
            )?;
        }
        let claimed = fleet.interview(
            ACTOR_USER,
            InterviewCommand::ClaimAttributionBatch {
                conversation: batch.conversation,
                at,
            },
        )?;
        if claimed["claimed"]
            .as_bool()
            .context("missing attribution claim result")?
        {
            let result = run(fleet, config, agent, &batch);
            let error = result.err().map(|err| format!("{err:#}"));
            fleet
                .interview(
                    ACTOR_USER,
                    InterviewCommand::RecordAttributionResult {
                        conversation: batch.conversation,
                        error: error.clone(),
                    },
                )
                .with_context(|| match error {
                    Some(err) => format!("could not record the failed attribution session: {err}"),
                    None => "could not record completion of the attribution session".into(),
                })?;
        }
        Ok(())
    }
}

fn next_batch(fleet: &FleetStore, maximum: usize, at: i64) -> Result<Option<(Batch, bool)>> {
    fleet.read(|conn| {
        for (node, round) in attribution::pending_rounds(conn)? {
            let mut waiting = tod_store::lessons::needs_attribution(conn, node, round)?;
            let prior = attribution::round_batches(conn, node, round)?;
            let split = waiting.len() > maximum
                || prior.len() > 1
                || prior.first().is_some_and(|(batch, _)| {
                    let unassigned = waiting
                        .iter()
                        .filter(|lesson| !batch.lessons.contains(&lesson.id))
                        .count();
                    batch.lessons.len() + unassigned > maximum
                });
            for (batch, retry) in prior {
                let has_work = waiting
                    .iter()
                    .any(|lesson| batch.lessons.contains(&lesson.id));
                if has_work && retry <= at {
                    return Ok(Some((batch, false)));
                }
                waiting.retain(|lesson| !batch.lessons.contains(&lesson.id));
            }
            if waiting.is_empty() {
                continue;
            }
            if split {
                let repo = tod_store::review::ReviewRepo::new(conn);
                let mut files = Vec::with_capacity(waiting.len());
                for lesson in &waiting {
                    let finding = match lesson.attribution.review_finding_id {
                        Some(id) => repo.get(id)?,
                        None => None,
                    };
                    files.push(finding.and_then(|finding| finding.file));
                }
                let first = &files[0];
                waiting = waiting
                    .into_iter()
                    .zip(&files)
                    .filter_map(|(lesson, file)| (file == first).then_some(lesson))
                    .collect();
            }
            let lessons = waiting
                .into_iter()
                .take(maximum)
                .map(|lesson| lesson.id)
                .collect();
            let batch = Batch {
                conversation: Uuid::new_v4(),
                node,
                round,
                lessons,
            };
            return Ok(Some((batch, true)));
        }
        Ok(None)
    })
}

fn run<A: AgentAccess + ?Sized>(
    fleet: &FleetStore,
    config: ConversationConfig,
    agent: &mut A,
    batch: &Batch,
) -> Result<()> {
    let mut driver = ConversationDriver::open(config, fleet, batch.conversation)?;
    let result = drive(fleet, agent, &mut driver);
    if driver.status().running
        && let Err(cleanup) = driver.cancel(fleet, agent)
    {
        return match result {
            Ok(()) => Err(cleanup),
            Err(err) => Err(err.context(format!("canceling attribution also failed: {cleanup:#}"))),
        };
    }
    agent.with(|provider| {
        provider.close_session(&ConversationDriver::session_key(batch.conversation))
    });
    result?;
    let outstanding = fleet.read(|conn| attribution::remaining(conn, batch.conversation))?;
    if !outstanding.is_empty() {
        bail!(
            "attribution ended with {} undecided lesson(s)",
            outstanding.len()
        );
    }
    Ok(())
}

fn drive<A: AgentAccess + ?Sized>(
    fleet: &FleetStore,
    agent: &mut A,
    driver: &mut ConversationDriver,
) -> Result<()> {
    driver.send(fleet, agent, STARTER)?;
    let began = Instant::now();
    loop {
        for event in driver.tick(fleet, agent) {
            match event {
                ConversationEvent::FilesBusy { message } => bail!("{message}"),
                ConversationEvent::TurnFinished { error: Some(error) } => bail!("{error}"),
                ConversationEvent::Notice(
                    RunNotice::Warning(message) | RunNotice::Error(message),
                ) => {
                    tracing::warn!(conversation = ?driver.conversation_id(), "{message}");
                }
                _ => {}
            }
        }
        let status = driver.status();
        if let Some(request) = status.permission {
            bail!("attribution requested permission: {}", request.title);
        }
        if !status.running {
            return status
                .last_error
                .map_or(Ok(()), |error| Err(anyhow!(error)));
        }
        if began.elapsed() >= Duration::from_secs(10 * 60) {
            bail!("attribution passed its ten-minute deadline");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
    use tod_store::lessons::{self, Attribution, NewLesson};
    use tod_store::outline::{OutlineMutation, repos::NodeRepo};
    use tod_store::review::{NewFinding, ReviewRepo};

    #[test]
    fn attribution_batches_wait_for_review_exit_and_retry_without_leasing_the_node() {
        let root = tod_test_util::scratch_dir("attribution-worker");
        let node = Uuid::new_v4();
        let (round, lessons) = {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            let nodes = NodeRepo::new(&conn);
            nodes
                .create_with_id(node, "attribution-task", "Attribution task")
                .unwrap();
            nodes.set_lifecycle(node, "review").unwrap();
            let review = ConversationRepo::new(&conn)
                .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
                .unwrap();
            let lessons = [("a.rs", 1), ("a.rs", 2), ("b.rs", 1)]
                .into_iter()
                .map(|(path, line)| {
                    let finding = ReviewRepo::new(&conn)
                        .add(
                            node,
                            Some(review.id),
                            &NewFinding {
                                file: Some(path.into()),
                                line: Some(line),
                                ..NewFinding::scored("major", "high", "simple", "finding")
                            },
                        )
                        .unwrap();
                    lessons::record(
                        &conn,
                        &NewLesson {
                            node_id: node,
                            conversation_id: Some(review.id),
                            source: lessons::SOURCE_REVIEW.into(),
                            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                            target: finding.location().unwrap(),
                            summary: format!("{path}:{line}"),
                            attribution: Attribution {
                                review_finding_id: Some(finding.id),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .id
                })
                .collect::<Vec<_>>();
            (review.id, lessons)
        };
        let fleet = FleetStore::open(&root).unwrap();
        let at = now_ms();
        assert!(next_batch(&fleet, 2, at).unwrap().is_none());
        fleet
            .enqueue_outline(OutlineMutation::SetLifecycle {
                node_id: node,
                state: "pr_draft".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();

        let (first, create) = next_batch(&fleet, 2, at).unwrap().unwrap();
        assert!(create);
        assert_eq!(first.lessons, lessons[..2]);
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateAttributionBatch {
                    batch: first.clone(),
                },
            )
            .unwrap();
        let claim = InterviewCommand::ClaimAttributionBatch {
            conversation: first.conversation,
            at,
        };
        assert_eq!(
            fleet.interview(ACTOR_USER, claim.clone()).unwrap()["claimed"],
            true
        );
        assert_eq!(
            fleet.interview(ACTOR_USER, claim).unwrap()["claimed"],
            false
        );
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::RecordAttributionResult {
                    conversation: first.conversation,
                    error: Some("provider unavailable".into()),
                },
            )
            .unwrap();
        let (second, create) = next_batch(&fleet, 2, at).unwrap().unwrap();
        assert!(create);
        assert_eq!(second.lessons, lessons[2..]);
        let (retry, create) = next_batch(&fleet, 2, at + 20 * 60 * 1_000)
            .unwrap()
            .unwrap();
        assert!(!create);
        assert_eq!(retry.conversation, first.conversation);

        fleet
            .read(|conn| {
                let phase = NodeRepo::new(conn).get_lifecycle(node)?;
                assert_eq!(phase.as_deref(), Some("pr_draft"));
                assert_eq!(lessons::needs_attribution(conn, node, round)?.len(), 3);
                let notes = tod_store::node_timeline::TimelineRepo::new(conn).list(node)?;
                assert!(
                    notes
                        .iter()
                        .any(|note| note.title == "Attribution will retry"
                            && note.detail.contains("provider unavailable"))
                );
                Ok(())
            })
            .unwrap();
    }
}
