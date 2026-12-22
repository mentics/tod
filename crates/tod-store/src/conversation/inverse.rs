//! Reversing recorded actions.
//!
//! An action's inverse is built from the mutation it actually applied and the
//! state it recorded, never from the Ctrl+Z history (D1). A `reverse` row is
//! inverted the same way, so reversing a reversal re-applies the original
//! change (a re-deleted node gets a fresh archive, so it can be restored again).

use super::project::{self, net_changes};
use super::record::{Recorded, apply_recorded, clear_flag};
use super::repo::ConversationRepo;
use super::types::*;
use crate::outline::OutlineMutation;
use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use uuid::Uuid;

/// The mutations that undo `action`.
pub fn inverse(action: &ActionRow) -> Result<Vec<OutlineMutation>> {
    if action.entity == Entity::Capabilities {
        return capabilities_inverse(action);
    }
    item_inverse(&action.mutation, action.entity_id, action.before.as_ref(), action.archive_id)
        .map(|inverse| vec![inverse])
        .with_context(|| format!("action {} cannot be reversed", action.id))
}

/// The mutation that undoes `mutation` on item `id`, whose state was `before`
/// it (and, for a node delete, the archive it kept). A conversation's reversal
/// and Ctrl+Z (`fleet::undo`) share it.
pub(crate) fn item_inverse(
    mutation: &OutlineMutation,
    id: Uuid,
    before: Option<&EntitySnapshot>,
    archive_id: Option<Uuid>,
) -> Result<OutlineMutation> {
    use OutlineMutation as M;
    let before = || before.cloned().context("no prior state was recorded");
    let wrong = || anyhow::anyhow!("the wrong kind of state was recorded");
    Ok(match mutation {
        M::CreateNode { .. } | M::CreateItem { .. } | M::RestoreNodeSubtree { .. } => M::DeleteNode { node_id: id },
        M::CreateObligation { .. } | M::RestoreObligationRow { .. } => {
            M::DeleteObligation { obligation_id: id }
        }
        M::CreatePlanStep { .. } | M::RestorePlanStep { .. } => M::DeletePlanStep { step_id: id },

        M::DeleteNode { .. } => M::RestoreNodeSubtree {
            archive_id: archive_id.context("no archive was kept")?,
            root_node_id: id,
        },
        M::DeleteObligation { .. } => M::RestoreObligationRow {
            obligation_id: id,
            snapshot: before()?,
        },
        M::DeletePlanStep { .. } => M::RestorePlanStep {
            step_id: id,
            snapshot: before()?,
        },

        M::UpdateNodeTitle { .. } => match before()? {
            EntitySnapshot::Node { title, .. } => M::UpdateNodeTitle { node_id: id, title },
            _ => return Err(wrong()),
        },
        M::UpdateObligationBody { .. }
        | M::UpdateObligationSection { .. }
        | M::UpdateObligationPhase { .. }
        | M::UpdateObligationActsIn { .. }
        | M::UpdateObligationCodeOnly { .. }
        | M::SetObligationAuthority { .. }
        | M::UpdateObligationVisualDesign { .. } => {
            let EntitySnapshot::Obligation {
                section,
                body,
                phase,
                acts_in,
                visual_design_path,
                code_only,
                authority,
                ..
            } = before()?
            else {
                return Err(wrong());
            };
            match mutation {
                M::UpdateObligationBody { .. } => M::UpdateObligationBody {
                    obligation_id: id,
                    body,
                },
                M::UpdateObligationSection { .. } => M::UpdateObligationSection {
                    obligation_id: id,
                    section,
                },
                M::UpdateObligationPhase { .. } => M::UpdateObligationPhase {
                    obligation_id: id,
                    phase,
                },
                M::UpdateObligationActsIn { .. } => M::UpdateObligationActsIn {
                    obligation_id: id,
                    acts_in,
                    reason: None,
                },
                M::UpdateObligationCodeOnly { .. } => M::UpdateObligationCodeOnly {
                    obligation_id: id,
                    code_only,
                },
                M::SetObligationAuthority { .. } => M::SetObligationAuthority {
                    obligation_id: id,
                    authority,
                },
                _ => M::UpdateObligationVisualDesign {
                    obligation_id: id,
                    path: visual_design_path,
                },
            }
        }
        M::UpdatePlanStepBody { .. }
        | M::UpdatePlanStepStatus { .. }
        | M::SetPlanStepPhase { .. }
        | M::AddPlanStepDependency { .. }
        | M::RemovePlanStepDependency { .. }
        | M::LinkPlanStepObligation { .. }
        | M::UnlinkPlanStepObligation { .. } => {
            let EntitySnapshot::PlanStep {
                body,
                status,
                note,
                reason,
                depends_on,
                satisfies,
                phase,
                ..
            } = before()?
            else {
                return Err(wrong());
            };
            match mutation {
                M::UpdatePlanStepBody { .. } => M::UpdatePlanStepBody { step_id: id, body },
                M::SetPlanStepPhase { .. } => M::SetPlanStepPhase { step_id: id, phase },
                M::UpdatePlanStepStatus { .. } => M::UpdatePlanStepStatus {
                    step_id: id,
                    status,
                    note,
                    reason,
                },
                // Put the edge back the way `before` had it.
                M::AddPlanStepDependency {
                    depends_on_step_id, ..
                }
                | M::RemovePlanStepDependency {
                    depends_on_step_id, ..
                } => {
                    let depends_on_step_id = *depends_on_step_id;
                    if depends_on.contains(&depends_on_step_id) {
                        M::AddPlanStepDependency {
                            step_id: id,
                            depends_on_step_id,
                        }
                    } else {
                        M::RemovePlanStepDependency {
                            step_id: id,
                            depends_on_step_id,
                        }
                    }
                }
                M::LinkPlanStepObligation { obligation_id, .. }
                | M::UnlinkPlanStepObligation { obligation_id, .. } => {
                    let obligation_id = *obligation_id;
                    if satisfies.contains(&obligation_id) {
                        M::LinkPlanStepObligation {
                            step_id: id,
                            obligation_id,
                        }
                    } else {
                        M::UnlinkPlanStepObligation {
                            step_id: id,
                            obligation_id,
                        }
                    }
                }
                _ => unreachable!("matched above"),
            }
        }

        M::ReparentNode { .. } | M::ReorderSibling { .. } | M::PlaceNode { .. } => {
            match before()? {
                EntitySnapshot::Node {
                    parent_id, ordinal, ..
                } => M::PlaceNode {
                    node_id: id,
                    parent_id,
                    index: ordinal,
                    agent: Default::default(),
                },
                _ => return Err(wrong()),
            }
        }
        // `PlaceObligation` moves the obligation back onto its node itself,
        // so it covers `MoveObligation` + place in one mutation.
        M::MoveObligation { .. } | M::ReorderObligation { .. } | M::PlaceObligation { .. } => {
            match before()? {
                EntitySnapshot::Obligation {
                    node_id, ordinal, ..
                } => M::PlaceObligation {
                    id,
                    node_id,
                    ordinal,
                },
                _ => return Err(wrong()),
            }
        }
        M::ReorderPlanStep { .. } | M::PlacePlanStep { .. } => match before()? {
            EntitySnapshot::PlanStep { ordinal, .. } => M::PlacePlanStep { id, ordinal },
            _ => return Err(wrong()),
        },

        other => bail!("it has no inverse ({other:?})"),
    })
}

/// Undo a change to a node's capabilities: disable what it enabled, restore
/// what it disabled from the archive it kept, and put settings back as
/// `before` had them.
fn capabilities_inverse(action: &ActionRow) -> Result<Vec<OutlineMutation>> {
    use OutlineMutation as M;
    let node_id = action.entity_id;
    let Some(EntitySnapshot::Capabilities {
        enabled, settings, ..
    }) = action.before.clone()
    else {
        bail!("action {} recorded no prior capabilities", action.id);
    };
    let s = settings;
    Ok(match &action.mutation {
        M::EnableCapabilities { capabilities, .. } => capabilities
            .iter()
            .filter(|c| !enabled.contains(c))
            .map(|c| M::DisableCapability {
                node_id,
                capability: *c,
            })
            .collect(),
        M::DisableCapability { capability, .. } => vec![M::RestoreCapability {
            node_id,
            capability: *capability,
            archive_id: action
                .archive_id
                .with_context(|| format!("action {} kept no archive", action.id))?,
        }],
        M::RestoreCapability { capability, .. } => vec![M::DisableCapability {
            node_id,
            capability: *capability,
        }],
        M::SetNodeAgent { .. } => vec![M::SetNodeAgent {
            node_id,
            platform: s.agent_platform,
            model: s.agent_model,
            effort: s.agent_effort,
        }],
        M::SetNodeFiles { .. } => vec![M::SetNodeFiles {
            node_id,
            place_id: s.files_place,
            branch: s.branch,
            agent_docs: Some(s.files_agent_docs),
        }],
        M::SetNodeTicket { .. } => vec![M::SetNodeTicket {
            node_id,
            ticket: s.ticket,
            linked_prs: s.linked_prs,
        }],
        M::SetNodeTags { .. } => vec![M::SetNodeTags {
            node_id,
            tags: s.tags,
        }],
        M::SetGeneratorConfig { .. } | M::DeleteGeneratorConfig { .. } => vec![match s.generator {
            Some((data_source_type, config_json)) => M::SetGeneratorConfig {
                node_id,
                data_source_type,
                config_json,
            },
            None => M::DeleteGeneratorConfig { node_id },
        }],
        other => bail!("action {} has no inverse ({other:?})", action.id),
    })
}

/// See [`crate::interview::InterviewCommand::ReverseConversationActions`].
/// Runs inside the caller's transaction; an error part-way leaves the caller
/// to roll everything back.
pub fn reverse_actions(
    conn: &Connection,
    conversation_id: Uuid,
    action_ids: &[i64],
    include_dependents: bool,
    force: bool,
    media_root: &Path,
) -> Result<ReverseOutcome> {
    let repo = ConversationRepo::new(conn);
    if repo.get(conversation_id)?.is_none() {
        bail!("conversation {conversation_id} not found");
    }
    let actions = repo.actions(conversation_id)?;
    let by_id: HashMap<i64, &ActionRow> = actions.iter().map(|a| (a.id, a)).collect();
    let mut selected = BTreeSet::new();
    for id in action_ids {
        let action = by_id
            .get(id)
            .with_context(|| format!("action {id} is not part of this conversation"))?;
        if action.reversed_by.is_none() {
            selected.insert(*id);
        }
    }

    let folded = project::folded_into_created(
        conn,
        conversation_id,
        &selected.iter().copied().collect::<Vec<_>>(),
    )?;
    selected.extend(folded);
    let dependents = project::dependents(
        conn,
        conversation_id,
        &selected.iter().copied().collect::<Vec<_>>(),
    )?;
    if include_dependents {
        selected.extend(dependents.iter().copied());
    }
    let mut entity_ids: Vec<Uuid> = Vec::new();
    for id in &selected {
        let entity_id = by_id[id].entity_id;
        if !entity_ids.contains(&entity_id) {
            entity_ids.push(entity_id);
        }
    }
    let stale = project::stale(conn, conversation_id, &entity_ids)?;
    let blocked_by_dependents = !include_dependents && !dependents.is_empty();
    if blocked_by_dependents || (!force && !stale.is_empty()) {
        let changes = net_changes(conn, conversation_id)?;
        let conflicts = if force {
            Vec::new()
        } else {
            changes
                .iter()
                .filter(|c| stale.contains(&c.id))
                .cloned()
                .collect()
        };
        let dependents = if blocked_by_dependents {
            changes
                .iter()
                .filter(|c| c.action_ids.iter().any(|a| dependents.contains(a)))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        return Ok(ReverseOutcome::NeedsConfirmation {
            conflicts,
            dependents,
        });
    }

    let turn_seq = repo.max_user_seq(conversation_id)?;
    let mut new_action_ids = Vec::new();
    for id in selected.iter().rev() {
        let action = by_id[id];
        for mutation in inverse(action)? {
            let rec = Recorded {
                conversation_id: Some(conversation_id),
                source: super::SOURCE_CONVERSATION.to_string(),
                actor: ActionActor::User,
                turn_seq,
                kind: ActionKind::Reverse,
                entity: action.entity,
                entity_id: action.entity_id,
                reverses: Some(action.id),
            };
            if let Some(new_id) = apply_recorded(conn, &rec, &mutation, media_root)?.action_id {
                new_action_ids.push(new_id);
            }
        }
        clear_flag(conn, conversation_id, action.entity, action.entity_id)?;
    }
    Ok(ReverseOutcome::Applied { new_action_ids })
}
