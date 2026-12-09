use anyhow::{Context, Result};
use tod_agent::TokenCounts;
use tod_store::attribution::{self, Batch};
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
use tod_store::fleet::FleetStore;
use tod_store::improvement_runs::{Pass, Report, Run, Unit};
use tod_store::improvement_spend::{Reserve, Settled};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use uuid::Uuid;

use crate::conversation::{self, AgentAccess, ConversationConfig, ConversationDriver};
use crate::era::Eras;

use super::CompletedUnit;

pub fn model_pass(
    fleet: &FleetStore,
    config: ConversationConfig,
    agent: &mut impl AgentAccess,
    run: &Run,
    unit: &Unit,
) -> Result<CompletedUnit> {
    let node = unit.node.context("a model checkpoint needs one task")?;
    let settings = match &config.settings_path {
        Some(path) => tod_store::TodSettings::load_from_path(path)?,
        None => tod_store::TodSettings::default(),
    };
    let mut runner = Readers {
        fleet,
        config,
        agent,
        run,
        node,
        eras: Eras::load()?,
        report: Report::default(),
    };
    match unit.pass {
        Pass::Attribute => runner.attribute(settings.improvement_attribution().max_findings)?,
        Pass::Transcripts => runner.transcripts(&settings.process_review.efficiency)?,
        _ => anyhow::bail!("{} is not a model pass", unit.pass.label()),
    }
    // Model charges are reserved and settled on the individual reader.
    Ok(CompletedUnit {
        report: runner.report,
        spent_micros: 0,
    })
}

struct Readers<'a, A> {
    fleet: &'a FleetStore,
    config: ConversationConfig,
    agent: &'a mut A,
    run: &'a Run,
    node: Uuid,
    eras: Eras,
    report: Report,
}

struct Candidate {
    reader: Uuid,
    protocol: ProtocolKind,
    at: i64,
    key: String,
    input: u64,
    register: Option<InterviewCommand>,
}

impl<A: AgentAccess> Readers<'_, A> {
    fn attribute(&mut self, maximum: usize) -> Result<()> {
        let node = self.node;
        let scope = &self.run.request.scope;
        let rounds = self.fleet.read(|conn| {
            let slug = tod_store::outline::repos::NodeRepo::new(conn)
                .get(node)?
                .context("the task is gone")?
                .slug;
            tod_store::measures::review_rounds(
                conn,
                tod_store::measures::Filter {
                    node_slug: Some(&slug),
                    since_ms: Some(scope.from),
                    before_ms: Some(scope.to),
                },
            )
        })?;
        for round in rounds {
            let (mut waiting, prior) = self.fleet.read(|conn| {
                Ok((
                    tod_store::lessons::needs_attribution(conn, node, round.lead)?,
                    attribution::round_batches(conn, node, round.lead)?,
                ))
            })?;
            waiting.retain(|lesson| {
                (scope.from..scope.to).contains(&lesson.created_at)
                    && scope.platform.as_ref().is_none_or(|platform| {
                        lesson.attribution.platform.as_ref() == Some(platform)
                    })
            });
            for (batch, _) in prior {
                let ids: Vec<_> = waiting
                    .iter()
                    .filter(|case| batch.lessons.contains(&case.id))
                    .map(|case| case.id)
                    .collect();
                if ids.is_empty() {
                    continue;
                }
                waiting.retain(|case| !ids.contains(&case.id));
                // Reuse only when the prior reader's remaining assignment is
                // entirely in scope. A mining run never widens a live batch.
                let remaining = self
                    .fleet
                    .read(|conn| attribution::remaining(conn, batch.conversation))?;
                if remaining.iter().any(|lesson| !ids.contains(&lesson.id)) {
                    self.report.skipped.push(format!(
                        "review {} has an existing assignment outside this scope",
                        round.lead
                    ));
                    continue;
                }
                let Some(first) = remaining.first() else {
                    continue;
                };
                let at = first.created_at;
                self.try_reader(Candidate {
                    reader: batch.conversation,
                    protocol: ProtocolKind::Attribution,
                    at,
                    key: format!("attribution:{}", batch.conversation),
                    input: attribution_input(&remaining),
                    register: None,
                })?;
            }
            for cases in waiting.chunks(maximum) {
                let ids: Vec<_> = cases.iter().map(|case| case.id).collect();
                let reader = Uuid::new_v4();
                let batch = Batch {
                    conversation: reader,
                    node,
                    round: round.lead,
                    lessons: ids,
                };
                self.try_reader(Candidate {
                    reader,
                    protocol: ProtocolKind::Attribution,
                    at: cases[0].created_at,
                    key: format!("attribution:{}:{}", round.lead, cases[0].id),
                    input: attribution_input(cases),
                    register: Some(InterviewCommand::CreateAttributionBatch { batch }),
                })?;
            }
        }
        let outside = self.fleet.read(|conn| {
            Ok(tod_store::lessons::outside_needing_attribution(conn, node)?
                .into_iter()
                .filter(|case| (scope.from..scope.to).contains(&case.created_at))
                .count())
        })?;
        if outside > 0 {
            self.report.skipped.push(format!(
                "{outside} outside finding(s) need a completed Learn assignment"
            ));
        }
        Ok(())
    }

    fn transcripts(&mut self, settings: &tod_store::settings::EfficiencySettings) -> Result<()> {
        let scope = &self.run.request.scope;
        let profiles = self.fleet.read(|conn| {
            let profiles = tod_store::session_profiles::within(conn, scope.from, scope.to)?;
            let mut selected = Vec::new();
            for entry in profiles
                .into_iter()
                .filter(|entry| entry.node == Some(self.node))
            {
                let Some(source) = ConversationRepo::new(conn).get(entry.conversation)? else {
                    continue;
                };
                if scope
                    .platform
                    .as_ref()
                    .is_none_or(|platform| source.platform.as_ref() == Some(platform))
                    && (scope.from..scope.to).contains(&source.created_at)
                    && source.updated_at < scope.to
                {
                    selected.push(entry);
                }
            }
            Ok(selected)
        })?;
        let selected = crate::efficiency::select(profiles, settings);
        for (id, reason) in selected.unavailable {
            self.report.skipped.push(format!("session {id}: {reason}"));
        }
        for source in selected.candidates {
            let previous = self.fleet.read(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM efficiency_reads WHERE source_id = ?1)",
                    [source.conversation.as_bytes().to_vec()],
                    |row| row.get::<_, bool>(0),
                )?)
            })?;
            if previous {
                self.report.derived += 1;
                self.report.known += 1;
                continue;
            }
            let at = self.fleet.read(|conn| {
                Ok(tod_store::session_profiles::get(conn, source.conversation)?
                    .context("the profile disappeared")?
                    .ended_at)
            })?;
            let (assign, input) = match conversation::efficiency::prepare_window(
                self.fleet,
                source.conversation,
                source.node,
                at,
                Some(scope.from..scope.to),
            ) {
                Ok(prepared) => prepared,
                Err(error) => {
                    self.report
                        .skipped
                        .push(format!("session {}: {error:#}", source.conversation));
                    continue;
                }
            };
            self.try_reader(Candidate {
                reader: assign.reader,
                protocol: ProtocolKind::Efficiency,
                at,
                key: format!(
                    "efficiency:{}:{}",
                    source.conversation, assign.source_session
                ),
                input,
                register: Some(InterviewCommand::CreateEfficiencyRead { assignment: assign }),
            })?;
        }
        Ok(())
    }

    fn try_reader(&mut self, candidate: Candidate) -> Result<()> {
        self.report.derived += 1;
        let model = ConversationDriver::new(
            self.config.clone(),
            Focus::Node(self.node),
            candidate.protocol,
        )
        .launch_options(self.fleet)
        .model;
        let Some(quote) = tod_agent::price(
            &TokenCounts {
                cache_write: candidate.input.saturating_add(8_000),
                output: 32_768,
                ..Default::default()
            },
            Some(&model),
        ) else {
            self.report
                .skipped
                .push(format!("{}: no list price for {model}", candidate.key));
            return Ok(());
        };
        let Some(era) = self.eras.at(candidate.at) else {
            self.report.skipped.push(format!(
                "{}: no tod era covers this observation",
                candidate.key
            ));
            return Ok(());
        };
        let amount = i64::try_from(quote.micros.max(1))?;
        let reserved = self.fleet.interview(
            ACTOR_USER,
            InterviewCommand::ReserveImprovementRead(Reserve {
                run: self.run.id,
                node: self.node,
                reader: candidate.reader,
                source_key: candidate.key.clone(),
                observed_at: candidate.at,
                era: era.into(),
                micros: amount,
            }),
        )?;
        if reserved["reserved"] != true {
            self.report.skipped.push(format!("{}: remaining budget is too small, the job stopped, or the reader was already reserved", candidate.key));
            return Ok(());
        }
        let preparation = || -> Result<()> {
            if let Some(command) = candidate.register {
                self.fleet.interview(ACTOR_USER, command)?;
            }
            if candidate.protocol == ProtocolKind::Attribution {
                let claimed = self.fleet.interview(
                    ACTOR_USER,
                    InterviewCommand::ClaimAttributionBatch {
                        conversation: candidate.reader,
                        at: tod_store::outline::now_ms(),
                    },
                )?;
                anyhow::ensure!(
                    claimed["claimed"] == true,
                    "the attribution reader is busy or cooling down"
                );
            }
            Ok(())
        };
        let mut possible_charge = false;
        let result = preparation().and_then(|()| {
            possible_charge = true;
            let starter = if candidate.protocol == ProtocolKind::Attribution {
                conversation::attribution::STARTER
            } else {
                conversation::efficiency::STARTER
            };
            conversation::drive_assigned_capped(
                self.fleet,
                self.config.clone(),
                self.agent,
                candidate.reader,
                starter,
                quote.micros.max(1),
            )?;
            if candidate.protocol == ProtocolKind::Attribution {
                let remaining = self
                    .fleet
                    .read(|conn| attribution::remaining(conn, candidate.reader))?;
                anyhow::ensure!(
                    remaining.is_empty(),
                    "attribution left {} undecided case(s)",
                    remaining.len()
                );
            }
            Ok(())
        });
        let charge = if possible_charge {
            let usage = self.fleet.read(|conn| {
                tod_store::conversation_usage::conversation_cost(conn, candidate.reader)
            })?;
            (usage.turns > 0 && usage.unpriced_turns == 0).then_some(i64::try_from(usage.micros)?)
        } else {
            Some(0)
        };
        let error = result.err().map(|error| format!("{error:#}"));
        self.fleet.interview(
            ACTOR_USER,
            InterviewCommand::SettleImprovementRead(Settled {
                reader: candidate.reader,
                actual_micros: charge,
                error: error.clone(),
            }),
        )?;
        if possible_charge && candidate.protocol == ProtocolKind::Attribution {
            self.fleet.interview(
                ACTOR_USER,
                InterviewCommand::RecordAttributionResult {
                    conversation: candidate.reader,
                    error: error.clone(),
                },
            )?;
        }
        match error {
            Some(error) => self
                .report
                .skipped
                .push(format!("{}: {error}", candidate.key)),
            None => self.report.new += 1,
        }
        Ok(())
    }
}

fn attribution_input(cases: &[tod_store::lessons::Lesson]) -> u64 {
    cases
        .iter()
        .map(|case| (case.summary.len() + case.target.len()) as u64)
        .sum()
}
