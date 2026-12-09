//! Mechanical observations from one mining checkpoint.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::conversation_usage::{self, TurnUsage};
use crate::improvement_audit::{self, Attribution};
use crate::improvement_runs::{self, Pass, Report};
use crate::lessons::{self, by_event};
use crate::outline::uuid_blob::{now_ms, uuid_to_blob};
use crate::review_capture::FindingLesson;
use crate::session_profiles::{self, Observation};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Source {
    Finding(Box<FindingLesson>),
    SendBack(Uuid),
    QuickFix(Uuid),
    Incident { id: Uuid, resolved: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub at: i64,
    pub era: String,
    pub source: Source,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub observation: Observation,
    pub usage: Vec<TurnUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub run: Uuid,
    pub node: Uuid,
    pub events: Vec<Event>,
    pub profiles: Vec<Profile>,
    pub notes: Vec<String>,
    pub skipped: Vec<String>,
}

pub(crate) fn apply(conn: &Connection, batch: &Batch) -> Result<Report> {
    let run = improvement_runs::get(conn, batch.run)?.context("the mining run is gone")?;
    let scope = &run.request.scope;
    ensure!(
        run.state == "running" && scope.nodes.contains(&batch.node),
        "this task is outside the running mining job"
    );
    let mut report = Report {
        notes: batch.notes.clone(),
        skipped: batch.skipped.clone(),
        ..Default::default()
    };
    let mut mechanical_evidence = Vec::new();
    for event in &batch.events {
        ensure!(
            (scope.from..scope.to).contains(&event.at),
            "a backfill event is outside the mining range"
        );
        let key = match &event.source {
            Source::Finding(write) => write.key.clone(),
            Source::SendBack(id) => lessons::send_back_key(*id),
            Source::QuickFix(id) => lessons::quick_fix_key(*id),
            Source::Incident { id, resolved } => {
                lessons::incident_key(*id, incident_stage(*resolved))
            }
        };
        report.derived += 1;
        let prior = by_event(conn, &key)?;
        let (source, observed) = attribution(conn, &event.source)?;
        let target = match &event.source {
            Source::Finding(write) => crate::patterns::structured_key(
                conn,
                &write.lesson.target,
                &write.lesson.attribution,
            )?,
            _ => None,
        };
        mechanical_evidence.push(serde_json::to_string(&(
            &key,
            source,
            event.at,
            &event.era,
            &observed.origin,
            &observed.cause,
            target,
        ))?);
        improvement_audit::record(
            conn,
            batch.run,
            batch.node,
            &key,
            source,
            Pass::Mechanical,
            event.at,
            prior.as_ref(),
            observed,
        )?;
        if prior.is_some() {
            report.known += 1;
            continue;
        }
        write_event(conn, batch.node, event, scope.to)?;
        let saved = by_event(conn, &key)?
            .with_context(|| format!("the source writer did not record {key}"))?;
        ensure!(
            saved.node_id == batch.node,
            "a backfill event was recorded on a different task"
        );
        stamp_new(conn, saved.id, event.at, &event.era, batch.run)?;
        report.new += 1;
    }
    for profile in &batch.profiles {
        let mut observation = profile.observation.clone();
        observation.profiled_at = 0;
        observation.problems.clear();
        mechanical_evidence.push(serde_json::to_string(&(observation, &profile.usage))?);
        write_profile(conn, batch.node, scope, profile, &mut report)?;
    }
    mechanical_evidence.sort_unstable();
    report.mechanical_signature = Some(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&mechanical_evidence)?)
    ));
    Ok(report)
}

fn attribution<'a>(conn: &Connection, source: &'a Source) -> Result<(&'a str, Attribution)> {
    Ok(match source {
        Source::Finding(write) => (
            &write.lesson.source,
            improvement_audit::derive(conn, &write.lesson)?,
        ),
        Source::SendBack(id) => {
            let row = crate::send_back::SendBackRepo::new(conn)
                .get(*id)?
                .context("the send-back is gone")?;
            (
                lessons::SOURCE_SEND_BACK,
                Attribution {
                    origin: Some(row.to_state),
                    ..Default::default()
                },
            )
        }
        Source::QuickFix(_) => (
            lessons::SOURCE_LADDER,
            Attribution {
                origin: Some("quick_fix".into()),
                ..Default::default()
            },
        ),
        Source::Incident { .. } => (
            lessons::SOURCE_INCIDENT,
            Attribution {
                cause: Some("tool_friction".into()),
                ..Default::default()
            },
        ),
    })
}

pub(crate) fn stamp_new(
    conn: &Connection,
    lesson: Uuid,
    at: i64,
    era: &str,
    run: Uuid,
) -> Result<()> {
    let changed = conn.execute(
        "UPDATE improvement_lessons SET backfill = 1, era = ?2, context_version = NULL,
            run_id = ?3, created_at = ?4, updated_at = ?5 WHERE id = ?1 AND backfill = 0",
        params![uuid_to_blob(lesson), era, uuid_to_blob(run), at, now_ms()],
    )?;
    ensure!(
        changed == 1,
        "could not stamp the new backfill lesson {lesson}"
    );
    Ok(())
}

fn incident_stage(resolved: bool) -> &'static str {
    if resolved { "resolved" } else { "opened" }
}

fn write_event(conn: &Connection, node: Uuid, event: &Event, before: i64) -> Result<()> {
    match &event.source {
        Source::Finding(write) => {
            ensure!(
                write.lesson.node_id == node,
                "review evidence belongs to another task"
            );
            if let Some(lesson) = lessons::record_once(conn, &write.lesson, &write.key)? {
                for miss in &write.misses {
                    lessons::misses::record(conn, lesson.id, miss)?;
                }
            }
        }
        Source::SendBack(id) => {
            let mut row = crate::send_back::SendBackRepo::new(conn)
                .get(*id)?
                .context("the send-back is gone")?;
            ensure!(row.node_id == node, "the send-back belongs to another task");
            if row.resolved_at.is_some_and(|at| at >= before) {
                row.resolution_kind.clear();
                row.resolution.clear();
            }
            lessons::record_dispute_lesson(conn, &row)?;
        }
        Source::QuickFix(id) => {
            let fix = crate::quick_fixes::get(conn, *id)?.context("the quick fix is gone")?;
            ensure!(fix.node_id == node, "the quick fix belongs to another task");
            lessons::record_quick_fix_escalation(conn, &fix)?;
        }
        Source::Incident { id, resolved } => {
            let incident = crate::incidents::get(conn, *id)?.context("the incident is gone")?;
            let members = crate::incidents::members(conn, *id)?;
            ensure!(
                members.iter().any(|member| member.node_id == node),
                "the incident did not hold this task"
            );
            lessons::record_tool_incident(
                conn,
                *id,
                node,
                &incident.summary,
                &incident.signature,
                incident_stage(*resolved),
                members.len(),
            )?;
        }
    }
    Ok(())
}

fn write_profile(
    conn: &Connection,
    node: Uuid,
    scope: &improvement_runs::Scope,
    profile: &Profile,
    report: &mut Report,
) -> Result<()> {
    let observation = &profile.observation;
    let conversation = crate::conversation::ConversationRepo::new(conn)
        .get(observation.conversation)?
        .context("the transcript conversation is gone")?;
    ensure!(
        conversation.focus.node_id() == Some(node),
        "the transcript belongs to another task"
    );
    ensure!(
        (scope.from..scope.to).contains(&observation.ended_at),
        "the transcript is outside the mining range"
    );

    report.derived += 1;
    let existing = session_profiles::get(conn, observation.conversation)?;
    let already_profiled = existing.as_ref().is_some_and(|saved| {
        saved.profile.is_some()
            || (observation.profile.is_none() && saved.problems == observation.problems)
    });
    if already_profiled {
        report.known += 1;
    } else {
        session_profiles::record(conn, observation)?;
        report.new += 1;
    }
    if profile.usage.is_empty() {
        return Ok(());
    }
    report.derived += 1;
    if conversation_usage::conversation_totals(conn, observation.conversation)?.turns != 0 {
        report.known += 1;
        return Ok(());
    }
    for turn in &profile.usage {
        ensure!(
            turn.conversation_id == observation.conversation
                && (scope.from..scope.to).contains(&turn.at_ms),
            "the usage belongs to another conversation or range"
        );
        conversation_usage::record(conn, turn)?;
    }
    report.new += 1;
    Ok(())
}
