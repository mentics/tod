use anyhow::{Context, Result};
use tod_agent::{Session, SessionEventKind};
use tod_store::backfill::{Batch, Event, Profile, Source};
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind};
use tod_store::conversation_usage::TurnUsage;
use tod_store::fleet::FleetStore;
use tod_store::improvement_runs::{Run, Scope};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::node_timeline::{KIND_PHASE, TimelineEntry, TimelineRepo};
use tod_store::review::ReviewRepo;
use tod_store::review_capture::Stay;
use uuid::Uuid;

use super::CompletedUnit;
use crate::era::Eras;

const REVIEW_GAP: i64 = 6 * 3_600_000;

fn contained(scope: &Scope, at: i64) -> bool {
    (scope.from..scope.to).contains(&at)
}

fn review_phase(conversation: &Conversation) -> Option<&str> {
    (conversation.protocol == ProtocolKind::Review)
        .then(|| conversation.from_state.as_deref().unwrap_or("review"))
}

fn stays(
    node: Uuid,
    timeline: &[TimelineEntry],
    sessions: &[Conversation],
    scope: &Scope,
) -> Vec<(Stay, bool)> {
    let mut changes: Vec<_> = timeline
        .iter()
        .filter(|entry| entry.kind == KIND_PHASE)
        .collect();
    changes.sort_by_key(|entry| entry.at);
    let mut spans = Vec::new();
    for (index, start) in changes.iter().enumerate() {
        if !matches!(start.phase.as_str(), "review" | "pr_draft" | "pr_review") {
            continue;
        }
        let end = changes.get(index + 1).map_or(scope.to, |entry| entry.at);
        let end = end.min(scope.to).saturating_sub(1);
        let start_at = start.at.max(scope.from);
        if start_at <= end {
            spans.push((
                Stay {
                    id: start.id,
                    node,
                    phase: start.phase.clone(),
                    start_at,
                    end_at: end,
                },
                false,
            ));
        }
    }
    let mut inferred = Vec::<Stay>::new();
    let mut review_sessions: Vec<_> = sessions
        .iter()
        .filter(|session| contained(scope, session.created_at))
        .collect();
    review_sessions.sort_by_key(|session| session.created_at);
    for session in review_sessions {
        let Some(phase) = review_phase(session) else {
            continue;
        };
        let at = session.created_at;
        if spans
            .iter()
            .any(|(stay, _)| stay.phase == phase && (stay.start_at..=stay.end_at).contains(&at))
        {
            continue;
        }
        if let Some(stay) = inferred.last_mut()
            && stay.phase == phase
            && at <= stay.end_at.saturating_add(REVIEW_GAP)
        {
            stay.end_at = session.updated_at.max(at).min(scope.to - 1);
        } else {
            inferred.push(Stay {
                id: session.id,
                node,
                phase: phase.into(),
                start_at: at,
                end_at: session.updated_at.max(at).min(scope.to - 1),
            });
        }
    }
    spans.extend(inferred.into_iter().map(|stay| (stay, true)));
    spans.sort_by_key(|(stay, _)| stay.start_at);
    spans
}

pub fn mechanical(fleet: &FleetStore, run: &Run, node: Uuid) -> Result<CompletedUnit> {
    let scope = &run.request.scope;
    let eras = Eras::load()?;
    let (timeline, sessions) = fleet.read(|conn| {
        Ok((
            TimelineRepo::new(conn).list(node)?,
            ConversationRepo::new(conn).conversations_for_focus(Focus::Node(node))?,
        ))
    })?;
    let mut output = Batch {
        run: run.id,
        node,
        events: Vec::new(),
        profiles: Vec::new(),
        notes: Vec::new(),
        skipped: Vec::new(),
    };
    let cwd = match tod_store::fleet::provision::launch_cwd_if_made(fleet, &node.to_string()) {
        Ok(Some(cwd @ tod_store::fleet::Workdir::Host(_))) => Some(cwd),
        Ok(Some(_)) => {
            output
                .notes
                .push("review blame unavailable outside a host checkout".into());
            None
        }
        Ok(None) => None,
        Err(error) => {
            output.skipped.push(format!("review blame: {error:#}"));
            None
        }
    };
    for (stay, inferred) in stays(node, &timeline, &sessions, scope) {
        if inferred {
            output.notes.push(format!(
                "{} stay at {} inferred from gaps between review sessions",
                stay.phase, stay.start_at
            ));
        }
        for mut write in crate::kickbacks::derive_stay(fleet, node, &stay, cwd.as_ref(), true)? {
            if let Some(platform) = &scope.platform
                && write.lesson.attribution.platform.as_ref() != Some(platform)
            {
                continue;
            }
            let finding = write
                .lesson
                .attribution
                .review_finding_id
                .context("review evidence has no finding")?;
            let finding = fleet
                .read(|conn| ReviewRepo::new(conn).get(finding))?
                .context("the review evidence disappeared")?;
            if !contained(scope, finding.created_at) {
                continue;
            }
            if inferred {
                let provenance = write
                    .lesson
                    .attribution
                    .attribution_reason
                    .take()
                    .unwrap_or_default();
                write.lesson.attribution.attribution_reason = Some(
                    format!("stay inferred from sessions. {provenance}")
                        .trim()
                        .into(),
                );
            }
            add_event(
                &eras,
                scope,
                &mut output,
                finding.created_at,
                Source::Finding(Box::new(write)),
            );
        }
    }
    read_task_events(fleet, &eras, scope, &sessions, &mut output)?;
    for conversation in &sessions {
        if matches!(
            conversation.protocol,
            ProtocolKind::Attribution | ProtocolKind::Efficiency
        ) || !contained(scope, conversation.updated_at)
            || !platform_matches(scope, &sessions, Some(conversation.id))
        {
            continue;
        }
        let (observation, parsed) = crate::efficiency::observe_session(
            fleet.paths().root(),
            conversation,
            conversation.updated_at,
            Some(scope.from..scope.to),
        );
        output.skipped.extend(
            observation
                .problems
                .iter()
                .map(|reason| format!("{}: {reason}", conversation.id)),
        );
        let usage = parsed
            .as_ref()
            .map(|session| transcript_usage(conversation, session, scope))
            .unwrap_or_default();
        if parsed.is_some() && usage.is_empty() {
            output.notes.push(format!(
                "{} has no timestamped usage in the range",
                conversation.id
            ));
        }
        output.profiles.push(Profile { observation, usage });
    }
    let report = fleet.interview(ACTOR_USER, InterviewCommand::RecordBackfill(output))?;
    Ok(CompletedUnit {
        report: serde_json::from_value(report)?,
        spent_micros: 0,
    })
}

fn platform_matches(scope: &Scope, sessions: &[Conversation], id: Option<Uuid>) -> bool {
    scope.platform.as_ref().is_none_or(|platform| {
        sessions
            .iter()
            .find(|session| Some(session.id) == id)
            .and_then(|session| session.platform.as_ref())
            == Some(platform)
    })
}

fn add_event(eras: &Eras, scope: &Scope, output: &mut Batch, at: i64, source: Source) {
    if contained(scope, at) {
        if let Some(commit) = eras.at(at) {
            output.events.push(Event {
                at,
                era: commit.into(),
                source,
            });
        } else {
            output
                .skipped
                .push(format!("no tod era covers the event at {at}"));
        }
    }
}

fn read_task_events(
    fleet: &FleetStore,
    eras: &Eras,
    scope: &Scope,
    sessions: &[Conversation],
    output: &mut Batch,
) -> Result<()> {
    fleet.read(|conn| {
        for row in tod_store::send_back::SendBackRepo::new(conn).list_for_node(output.node)? {
            if row.moved() && platform_matches(scope, sessions, row.conversation_id) {
                add_event(
                    eras,
                    scope,
                    output,
                    row.created_at,
                    Source::SendBack(row.id),
                );
            }
        }
        for fix in tod_store::quick_fixes::list_for_node(conn, output.node)? {
            if fix.outcome == tod_store::quick_fixes::OUTCOME_ESCALATED
                && platform_matches(scope, sessions, fix.conversation_id)
            {
                add_event(
                    eras,
                    scope,
                    output,
                    fix.finished_at.unwrap_or(fix.started_at),
                    Source::QuickFix(fix.id),
                );
            }
        }
        for incident in tod_store::incidents::list_all(conn)? {
            if incident.kind != tod_store::incident_class::Kind::ToolBroken
                || !platform_matches(scope, sessions, incident.investigation_conversation)
            {
                continue;
            }
            let members = tod_store::incidents::members(conn, incident.id)?;
            let owner = incident
                .samples
                .first()
                .map(|sample| sample.node)
                .or_else(|| members.first().map(|member| member.node_id));
            if owner == Some(output.node) {
                add_event(
                    eras,
                    scope,
                    output,
                    incident.first_seen,
                    Source::Incident {
                        id: incident.id,
                        resolved: false,
                    },
                );
                if let Some(at) = incident.resolved_at {
                    add_event(
                        eras,
                        scope,
                        output,
                        at,
                        Source::Incident {
                            id: incident.id,
                            resolved: true,
                        },
                    );
                }
            }
        }
        Ok(())
    })
}

fn transcript_usage(
    conversation: &Conversation,
    session: &Session,
    scope: &Scope,
) -> Vec<TurnUsage> {
    session
        .events
        .iter()
        .filter_map(|event| {
            let at_ms = event.timestamp?.timestamp_millis();
            if !contained(scope, at_ms) {
                return None;
            }
            let SessionEventKind::Usage { model, counts } = &event.kind else {
                return None;
            };
            if counts.prompt().saturating_add(counts.output) == 0 {
                return None;
            }
            Some(TurnUsage {
                conversation_id: conversation.id,
                at_ms,
                phase: conversation.from_state.clone(),
                model: model.clone().or_else(|| conversation.model.clone()),
                counts: counts.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_agent::SessionEvent;
    use tod_agent::TokenCounts;

    fn scope(node: Uuid) -> Scope {
        Scope {
            from: 10_000,
            to: 20_000,
            nodes: vec![node],
            under: None,
            platform: None,
        }
    }

    fn review(conn: &rusqlite::Connection, node: Uuid, at: i64) -> Conversation {
        let repo = ConversationRepo::new(conn);
        let review = repo
            .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
            .unwrap();
        conn.execute(
            "UPDATE conversations SET created_at = ?2, updated_at = ?2 WHERE id = ?1",
            rusqlite::params![review.id.as_bytes().to_vec(), at],
        )
        .unwrap();
        repo.get(review.id).unwrap().unwrap()
    }

    #[test]
    fn prefers_actual_stays_and_marks_sessions_outside_them_inferred() {
        let root = tod_test_util::scratch_dir("tod-miner-stays");
        let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        tod_store::outline::repos::NodeRepo::new(&conn)
            .create_with_id(node, "mine", "Mine")
            .unwrap();
        let entry = |phase: &str, at| {
            let mut row =
                TimelineEntry::new(node, KIND_PHASE, phase, "phase", false, String::new());
            row.at = at;
            row
        };
        let sessions = [
            review(&conn, node, 11_000),
            review(&conn, node, 13_000),
            review(&conn, node, 14_000),
        ];
        let found = stays(
            node,
            &[entry("review", 12_000), entry("pr", 18_000)],
            &sessions,
            &scope(node),
        );
        assert_eq!(found.len(), 2);
        assert!(found[0].1);
        assert_eq!(found[0].0.start_at, 11_000);
        assert!(!found[1].1);
        assert_eq!((found[1].0.start_at, found[1].0.end_at), (12_000, 17_999));
    }

    #[test]
    fn historical_findings_are_written_once_with_their_era() {
        use tod_store::improvement_runs::{self, ImportPaths, Kind, Pass, Request};
        let root = tod_test_util::scratch_dir("tod-miner-mechanical");
        let node = Uuid::new_v4();
        let now = tod_store::outline::now_ms();
        let (source, finding) = {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            tod_store::outline::repos::NodeRepo::new(&conn)
                .create_with_id(node, "mine", "Mine")
                .unwrap();
            let source = review(&conn, node, now - 2_000);
            let found = ReviewRepo::new(&conn)
                .add(
                    node,
                    Some(source.id),
                    &tod_store::review::NewFinding::scored(
                        "major",
                        "medium",
                        "involved",
                        "A stored historical finding",
                    ),
                )
                .unwrap();
            conn.execute(
                "UPDATE review_findings SET created_at = ?2 WHERE id = ?1",
                rusqlite::params![found.id.as_bytes().to_vec(), now - 1_000],
            )
            .unwrap();
            conn.execute(
                "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
                rusqlite::params![source.id.as_bytes().to_vec(), now - 500],
            )
            .unwrap();
            (source.id, found.id)
        };
        let fleet = FleetStore::open(&root).unwrap();
        let request = Request {
            kind: Kind::Mine,
            scope: Scope {
                from: now - 3_000,
                to: now + 1_000,
                nodes: vec![node],
                under: None,
                platform: None,
            },
            passes: vec![Pass::Mechanical],
            miner_version: 0,
            budget_micros: 0,
            then_review: false,
            imports: ImportPaths::default(),
        };
        let go = || {
            let run = super::super::start(&fleet, request.clone()).unwrap();
            assert!(
                super::super::run_next(&fleet, |job, unit| mechanical(
                    &fleet,
                    job,
                    unit.node.unwrap()
                ))
                .unwrap()
            );
            let report = fleet
                .read(|conn| {
                    Ok(improvement_runs::checkpoints(conn, run)?
                        .remove(0)
                        .report
                        .unwrap())
                })
                .unwrap();
            (run, report)
        };
        let (run, first) = go();
        assert_eq!(first.new, 2);
        assert!(first.notes.iter().any(|note| note.contains("inferred")));
        assert!(
            first
                .skipped
                .iter()
                .any(|reason| reason.contains("locating the transcript failed"))
        );
        use tod_store::improvement_audit::{Class, entries};
        let classes = |id| {
            fleet
                .read(|conn| {
                    Ok(entries(conn, id)?
                        .iter()
                        .map(|row| row.class)
                        .collect::<Vec<_>>())
                })
                .unwrap()
        };
        assert_eq!(classes(run), vec![Class::New]);
        let (repeat, second) = go();
        assert_eq!((second.new, second.known), (0, 2));
        assert_eq!(classes(repeat), vec![Class::Known]);
        assert!(first.mechanical_signature.is_some());
        assert_eq!(first.mechanical_signature, second.mechanical_signature);
        let summary = fleet
            .read(|conn| super::super::summary(conn, repeat))
            .unwrap();
        assert_eq!(summary.versions.prior.map(|prior| prior.id), Some(run));
        assert!(summary.versions.mechanical_defects.is_empty());
        assert_eq!(summary.run.audit_count, 0);
        let saved = fleet
            .read(|conn| {
                Ok(tod_store::lessons::by_event(conn, &format!("finding:{finding}"))?.unwrap())
            })
            .unwrap();
        assert!(saved.attribution.backfill && saved.attribution.era.is_some());
        assert!(saved.attribution.context_version.is_none());
        assert_eq!(saved.attribution.run_id, Some(run));
        assert_eq!(saved.created_at, now - 1_000);
        assert!(
            fleet
                .read(|conn| Ok(tod_store::session_profiles::get(conn, source)?
                    .unwrap()
                    .profile
                    .is_none()))
                .unwrap()
        );
        {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            conn.execute(
                "INSERT INTO improvement_capture_epochs (source, enabled_at) VALUES ('review', ?1)",
                [now - 2_000],
            )
            .unwrap();
            conn.execute(
                "DELETE FROM improvement_lessons WHERE id = ?1",
                [saved.id.as_bytes().to_vec()],
            )
            .unwrap();
        }
        let (deleted, _) = go();
        assert_eq!(classes(deleted), vec![Class::CaptureGap]);
        let summary = fleet
            .read(|conn| super::super::summary(conn, deleted))
            .unwrap();
        assert_eq!(summary.run.audit_count, 1);
        assert!(summary.versions.mechanical_defects.is_empty());
    }

    #[test]
    fn usage_comes_only_from_dated_provider_counts_within_the_range() {
        let root = tod_test_util::scratch_dir("tod-miner-usage");
        let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        tod_store::outline::repos::NodeRepo::new(&conn)
            .create_with_id(node, "mine", "Mine")
            .unwrap();
        let conversation = review(&conn, node, 11_000);
        let event = |at: Option<i64>| SessionEvent {
            timestamp: at.and_then(chrono::DateTime::from_timestamp_millis),
            kind: SessionEventKind::Usage {
                model: Some("recorded".into()),
                counts: TokenCounts {
                    input: 31,
                    output: 2,
                    ..Default::default()
                },
            },
        };
        let session = Session {
            events: vec![
                event(None),
                event(Some(9_999)),
                event(Some(10_000)),
                event(Some(20_000)),
            ],
            ..Default::default()
        };
        let usage = transcript_usage(&conversation, &session, &scope(node));
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].at_ms, 10_000);
        assert_eq!(usage[0].counts.input, 31);
    }
}
