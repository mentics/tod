//! The daemon's daily budget, independent of node lifecycle work.
use anyhow::{Context, Result};
use tod_agent::{TokenCounts, price};
use tod_store::conversation::{Focus, ProtocolKind};
use tod_store::efficiency_reads::{self, Pass};
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::settings::EfficiencySettings;

use super::{DAY_MS, record_common, record_session, to_read};
use crate::conversation::efficiency as reader;
use crate::conversation::{AgentAccess, ConversationConfig, ConversationDriver};

pub fn due(fleet: &FleetStore, now: i64) -> Result<Option<i64>> {
    fleet.read(|conn| efficiency_reads::due_day(conn, now.div_euclid(DAY_MS) * DAY_MS))
}

pub fn run<A: AgentAccess + ?Sized>(
    fleet: &FleetStore,
    config: ConversationConfig,
    agent: &mut A,
    day: i64,
    settings: &EfficiencySettings,
) -> Result<Pass> {
    let saved = fleet.read(|conn| efficiency_reads::pass(conn, day))?;
    let mut report = saved.unwrap_or_else(|| Pass {
        day,
        ..Default::default()
    });
    if report.completed {
        return Ok(report);
    }
    report.budget_micros = (settings.daily_budget * 1_000_000.0).round() as u64;
    for entry in fleet
        .read(|conn| tod_store::session_profiles::within(conn, day, day.saturating_add(DAY_MS)))?
    {
        if entry.profile.is_none()
            && let Some(profile) =
                fleet.read(|conn| tod_store::session_profiles::get(conn, entry.conversation))?
        {
            record_session(fleet, entry.conversation, profile.ended_at)?;
        }
    }
    record_common(fleet, settings, day.saturating_add(DAY_MS - 1))?;
    let selection = to_read(fleet, day, settings)?;
    for (conversation, reason) in selection.unavailable {
        if !report.considered(conversation) {
            report.unread.push((conversation, reason));
        }
    }
    for selected in selection.candidates {
        if report.considered(selected.conversation) {
            continue;
        }
        if report.charged_micros >= report.budget_micros {
            report
                .unread
                .push((selected.conversation, "daily budget exhausted".into()));
            continue;
        }
        let attempt = (|| -> Result<_> {
            let profile = fleet
                .read(|conn| tod_store::session_profiles::get(conn, selected.conversation))?
                .context("the selected session profile disappeared")?;
            let (assignment, input) = reader::prepare(
                fleet,
                selected.conversation,
                selected.node,
                profile.ended_at,
            )?;
            let route = ConversationDriver::new(
                config.clone(),
                Focus::Node(selected.node),
                ProtocolKind::Efficiency,
            )
            .launch_options(fleet);
            let fixed = crate::media::load_static_context(
                &config.media,
                crate::context_recipes::EFFICIENCY.layers,
            )?;
            let input = input
                .saturating_add(tod_agent::estimate_tokens(&fixed) as u64)
                .saturating_add(4_000);
            // Reserve a request at uncached rates. Price measured usage
            // after the turn and retain the reserve if usage is unknown.
            let reserve = price(
                &TokenCounts {
                    cache_write: input,
                    output: 32_768,
                    ..Default::default()
                },
                Some(&route.model),
            )
            .with_context(|| format!("no list price for the reader model {}", route.model))?
            .micros;
            Ok((assignment, reserve))
        })();
        let (assignment, reserve) = match attempt {
            Ok(prepared) => prepared,
            Err(err) => {
                report
                    .unread
                    .push((selected.conversation, format!("{err:#}")));
                continue;
            }
        };
        if !report.reserve(selected.conversation, reserve) {
            continue;
        }
        save(fleet, &report)?;
        let result = fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateEfficiencyRead {
                    assignment: assignment.clone(),
                },
            )
            .map_err(anyhow::Error::from)
            .and_then(|_| {
                crate::conversation::drive_assigned(
                    fleet,
                    config.clone(),
                    agent,
                    assignment.reader,
                    reader::STARTER,
                )
            });
        let charged = fleet.read(|conn| {
            tod_store::conversation_usage::conversation_cost(conn, assignment.reader)
        })?;
        let charge = if charged.turns > 0 && charged.unpriced_turns == 0 {
            charged.micros
        } else {
            reserve.max(charged.micros)
        };
        report.charged_micros = report
            .charged_micros
            .saturating_sub(reserve)
            .saturating_add(charge);
        report.unpriced_turns += charged.unpriced_turns;
        for (model, un) in &charged.unpriced {
            let entry = report.unpriced.entry(model.clone()).or_default();
            entry.turns += un.turns;
            entry.tokens += un.tokens;
        }
        report.unread.retain(|(id, _)| *id != selected.conversation);
        match result {
            Ok(()) => report.read.push(selected.conversation),
            Err(err) => report
                .unread
                .push((selected.conversation, format!("{err:#}"))),
        }
        save(fleet, &report)?;
    }
    report.completed = true;
    save(fleet, &report)?;
    Ok(report)
}

fn save(fleet: &FleetStore, report: &Pass) -> Result<()> {
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::SaveEfficiencyPass {
            report: report.clone(),
        },
    )?;
    Ok(())
}
