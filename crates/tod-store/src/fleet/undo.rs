//! Capture inverse mutations and labels for the command log.

use crate::outline::DisplayTitle as _;
use crate::fleet::command_log::{CommandEntry, Target};
use crate::fleet::repos::task::TaskRepo;
use crate::fleet::row_undo;
use crate::fleet::writer::FleetMutation;
use crate::outline::archive::{self, NodeSubtreeArchive};
use crate::outline::mutations::{
    OutlineMutation, PlaceAgent, ReorderDirection, ReorderOutcome, agent_to_keep, collapsed_from, plan_reorder,
};
use crate::outline::repos::{NodeRepo, OutlineRepo};
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use anyhow::Result;
use rusqlite::params;
use rusqlite::{Connection, OptionalExtension};
use uuid::Uuid;

/// Capture undo info before executing `mutation`. Returns `None` when the mutation
/// should not be logged (imports, idempotent no-ops, suppressed types).
pub fn capture_inverse_before(
    conn: &Connection,
    mutation: &FleetMutation,
) -> Result<Option<CommandEntry>> {
    match mutation {
        FleetMutation::Outline(m) => capture_outline_inverse(conn, m),
        FleetMutation::UpdateTaskTitle { id, title } => {
            let old = task_field(conn, id, |t| t.title.clone())?;
            if old.as_deref() == Some(title.as_str()) {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: format!("Renamed task to \"{title}\""),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskTitle {
                    id: id.clone(),
                    title: old.unwrap_or_default(),
                }],
            }))
        }
        FleetMutation::UpdateTaskNotes { id, notes } => {
            let old = TaskRepo::new(conn)
                .get_node(id)?
                .map(|t| t.notes)
                .unwrap_or_default();
            if old == *notes {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated notes".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskNotes {
                    id: id.clone(),
                    notes: old,
                }],
            }))
        }
        FleetMutation::UpdateTaskRepo { id, repo } => {
            let old = TaskRepo::new(conn).get_node(id)?.and_then(|t| t.repo);
            if old == *repo {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated repository".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskRepo {
                    id: id.clone(),
                    repo: old,
                }],
            }))
        }
        FleetMutation::UpdateTaskBranch { id, branch } => {
            let old = TaskRepo::new(conn).get_node(id)?.and_then(|t| t.branch);
            if old == *branch {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated branch".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskBranch {
                    id: id.clone(),
                    branch: old,
                }],
            }))
        }
        FleetMutation::UpdateTaskTags { id, tags } => {
            let old = task_field(conn, id, |t| t.tags.clone())?;
            if old.as_deref() == Some(tags) {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated tags".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskTags {
                    id: id.clone(),
                    tags: old.unwrap_or_default(),
                }],
            }))
        }
        FleetMutation::UpdateTaskTicket { id, ticket } => {
            let old = task_field(conn, id, |t| t.ticket.clone())?.flatten();
            if old == crate::fleet::repos::task::normalize_ticket(ticket.as_deref()) {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated ticket".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskTicket {
                    id: id.clone(),
                    ticket: old,
                }],
            }))
        }
        FleetMutation::UpdateTaskLinkedPrs { id, linked_prs } => {
            let old = task_field(conn, id, |t| t.linked_prs.clone())?;
            if old.as_deref() == Some(linked_prs) {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated linked PRs".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::UpdateTaskLinkedPrs {
                    id: id.clone(),
                    linked_prs: old.unwrap_or_default(),
                }],
            }))
        }
        // Putting rows or a file back is undone by putting back what is there.
        FleetMutation::RestoreRows { table, put, remove } => {
            let FleetMutation::RestoreRows { table: _, put: back_put, remove: back_remove } =
                crate::fleet::row_undo::restore_inverse(conn, table, put, remove)?
            else {
                return Ok(None);
            };
            Ok(Some(CommandEntry::new(
                "Put rows back",
                vec![FleetMutation::RestoreRows { table: table.clone(), put: back_put, remove: back_remove }],
                None,
            )))
        }
        FleetMutation::RestoreFile { path, content: _ } => {
            let now = match std::fs::read_to_string(path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            Ok(Some(CommandEntry::new(
                "Put a file back",
                vec![FleetMutation::RestoreFile { path: path.clone(), content: now }],
                None,
            )))
        }
        _ => Ok(None),
    }
}

/// Build undo entry after a forward mutation that creates archive state.
pub fn capture_inverse_after_delete(
    conn: &Connection,
    archive_id: Uuid,
    root_id: Uuid,
) -> Result<Option<CommandEntry>> {
    let payload: String = conn.query_row(
        "SELECT payload FROM node_subtree_archives WHERE id = ?1",
        params![uuid_to_blob(archive_id)],
        |row| row.get(0),
    )?;
    let archive: NodeSubtreeArchive = serde_json::from_str(&payload)?;
    let label = archive::delete_label(&archive);
    Ok(Some(CommandEntry {
        id: Uuid::new_v4(),
        label,
        created_at: crate::outline::uuid_blob::now_ms(),
        action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
        inverses: vec![FleetMutation::Outline(
            OutlineMutation::RestoreNodeSubtree {
                archive_id,
                root_node_id: root_id,
            },
        )],
    }))
}

fn capture_outline_inverse(conn: &Connection, m: &OutlineMutation) -> Result<Option<CommandEntry>> {
    match m {
        OutlineMutation::UpdateNodeTitle { node_id, title } => {
            let old = NodeRepo::new(conn)
                .get(*node_id)?
                .map(|n| n.title)
                .unwrap_or_default();
            if old == *title {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: format!("Renamed \"{old}\" to \"{title}\""),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(OutlineMutation::UpdateNodeTitle {
                    node_id: *node_id,
                    title: old,
                })],
            }))
        }
        OutlineMutation::CreateNode { node_id, title, .. } => {
            let id = node_id.unwrap_or_else(Uuid::new_v4);
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: format!("Created \"{title}\""),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(OutlineMutation::DeleteNode {
                    node_id: id,
                })],
            }))
        }
        OutlineMutation::ReorderSibling { node_id, direction } => {
            let inverses = match plan_reorder(conn, *node_id, *direction)? {
                ReorderOutcome::Unchanged => return Ok(None),
                ReorderOutcome::Swap => vec![OutlineMutation::ReorderSibling {
                    node_id: *node_id,
                    direction: match direction {
                        ReorderDirection::Up => ReorderDirection::Down,
                        ReorderDirection::Down => ReorderDirection::Up,
                    },
                }],
                // Across parents the opposite reorder can land somewhere
                // else, so put the node back exactly where it was, and close
                // what the move opened to show it.
                ReorderOutcome::Reparent { parent_id, .. } => {
                    let Some(place) = place_as_it_is(conn, *node_id)? else {
                        return Ok(None);
                    };
                    std::iter::once(place)
                        .chain(
                            match parent_id {
                                Some(p) => collapsed_from(conn, p)?,
                                None => Vec::new(),
                            }
                            .into_iter()
                            .map(|id| OutlineMutation::SetNodeCollapsed {
                                node_id: id,
                                collapsed: true,
                            }),
                        )
                        .collect()
                }
            };
            let title = node_title(conn, *node_id)?;
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: format!("Moved \"{title}\""),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: inverses.into_iter().map(FleetMutation::Outline).collect(),
            }))
        }
        OutlineMutation::CreateItem { node_id, title, ticket, .. } => {
            let shown = crate::outline::TitleParts::new(ticket.as_deref(), title);
            Ok(Some(CommandEntry::new(
                &format!("Created \"{shown}\""),
                vec![FleetMutation::Outline(OutlineMutation::DeleteNode { node_id: *node_id })],
                None,
            )))
        }
        OutlineMutation::AcceptGeneratedTicket { source_node_id, new_node_id } => {
            copy_inverse(conn, "Accepted", *source_node_id, *new_node_id)
        }
        OutlineMutation::PasteManagedNodeCopy { source_node_id, new_node_id: Some(new), .. }
        | OutlineMutation::CopyNodeSubtree { source_node_id, new_node_id: Some(new), .. } => {
            copy_inverse(conn, "Copied", *source_node_id, *new)
        }
        OutlineMutation::PlaceNode { node_id, parent_id, index, agent } => {
            let Some(mut back) = place_as_it_is(conn, *node_id)? else {
                return Ok(None);
            };
            if let OutlineMutation::PlaceNode { parent_id: at, index: now, .. } = &back
                && (at, now) == (parent_id, index)
            {
                return Ok(None);
            }
            let undo = match agent {
                PlaceAgent::Keep if agent_to_keep(conn, *node_id, *parent_id)?.is_some() => PlaceAgent::Drop,
                PlaceAgent::Drop => PlaceAgent::Keep,
                PlaceAgent::Keep | PlaceAgent::Leave => PlaceAgent::Leave,
            };
            if let OutlineMutation::PlaceNode { agent, .. } = &mut back {
                *agent = undo;
            }
            Ok(Some(CommandEntry::new(
                &format!("Moved \"{}\"", node_title(conn, *node_id)?),
                vec![FleetMutation::Outline(back)],
                None,
            )))
        }
        // The description only: the other content types are written for an
        // agent or the app, not edited in place.
        OutlineMutation::SetExtraContent { node_id, content_type, body }
            if content_type == crate::outline::EXTRA_CONTENT_DETAILS =>
        {
            let old = NodeRepo::new(conn).get_extra_content(*node_id, content_type)?.unwrap_or_default();
            if old == *body {
                return Ok(None);
            }
            Ok(Some(CommandEntry::new(
                &format!("Edited the description of \"{}\"", node_title(conn, *node_id)?),
                vec![FleetMutation::Outline(OutlineMutation::SetExtraContent {
                    node_id: *node_id,
                    content_type: content_type.clone(),
                    body: old,
                })],
                None,
            )))
        }
        OutlineMutation::ReparentNode {
            node_id,
            parent_id,
            ordinal,
        } => {
            let outline = OutlineRepo::new(conn);
            let entry = outline.get_entry(*node_id)?;
            let (old_parent, old_ordinal) = match entry {
                Some(e) => (e.parent_id, e.ordinal),
                None => (None, 0),
            };
            if old_parent == *parent_id && old_ordinal == *ordinal {
                return Ok(None);
            }
            let title = node_title(conn, *node_id)?;
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: format!("Reparented \"{title}\""),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(OutlineMutation::ReparentNode {
                    node_id: *node_id,
                    parent_id: old_parent,
                    ordinal: old_ordinal,
                })],
            }))
        }
        OutlineMutation::SetNodeCollapsed { node_id, collapsed } => {
            let outline = OutlineRepo::new(conn);
            let old = outline
                .get_entry(*node_id)?
                .map(|e| e.collapsed)
                .unwrap_or(false);
            if old == *collapsed {
                return Ok(None);
            }
            let title = node_title(conn, *node_id)?;
            let label = if *collapsed {
                format!("Collapsed \"{title}\"")
            } else {
                format!("Expanded \"{title}\"")
            };
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label,
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(OutlineMutation::SetNodeCollapsed {
                    node_id: *node_id,
                    collapsed: old,
                })],
            }))
        }
        OutlineMutation::UpdateObligationVisualDesign { obligation_id, path } => {
            let old: Option<String> = conn
                .query_row(
                    "SELECT visual_design_path FROM node_obligations WHERE id = ?1",
                    params![uuid_to_blob(*obligation_id)],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            if old == *path {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Updated visual design".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(
                    OutlineMutation::UpdateObligationVisualDesign {
                        obligation_id: *obligation_id,
                        path: old,
                    },
                )],
            }))
        }
        OutlineMutation::MoveObligation {
            obligation_id,
            target_node_id,
        } => {
            let old_node_id: Option<Uuid> = conn
                .query_row(
                    "SELECT node_id FROM node_obligations WHERE id = ?1",
                    params![uuid_to_blob(*obligation_id)],
                    |row| {
                        let node_blob: Vec<u8> = row.get(0)?;
                        blob_to_uuid_sql(&node_blob)
                    },
                )
                .optional()?;
            let Some(old_node_id) = old_node_id else {
                return Ok(None);
            };
            if old_node_id == *target_node_id {
                return Ok(None);
            }
            Ok(Some(CommandEntry {
                id: Uuid::new_v4(),
                label: "Moved obligation".into(),
                created_at: crate::outline::uuid_blob::now_ms(),
                action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
                inverses: vec![FleetMutation::Outline(OutlineMutation::MoveObligation {
                    obligation_id: *obligation_id,
                    target_node_id: old_node_id,
                })],
            }))
        }
        OutlineMutation::UpdateObligationBody { .. }
        | OutlineMutation::DeleteObligation { .. }
        | OutlineMutation::CreateObligation { .. }
        | OutlineMutation::UpdateObligationSection { .. }
        | OutlineMutation::UpdateObligationPhase { .. }
        | OutlineMutation::UpdateObligationActsIn { .. }
        | OutlineMutation::UpdateObligationCodeOnly { .. }
        | OutlineMutation::SetObligationAuthority { .. }
        | OutlineMutation::ReorderObligation { .. }
        | OutlineMutation::RestoreObligationRow { .. }
        | OutlineMutation::PlaceObligation { .. }
        | OutlineMutation::RestorePlanStep { .. }
        | OutlineMutation::PlacePlanStep { .. }
        | OutlineMutation::CreatePlanStep { .. }
        | OutlineMutation::UpdatePlanStepBody { .. }
        | OutlineMutation::UpdatePlanStepStatus { .. }
        | OutlineMutation::SetPlanStepPhase { .. }
        | OutlineMutation::DeletePlanStep { .. }
        | OutlineMutation::ReorderPlanStep { .. }
        | OutlineMutation::AddPlanStepDependency { .. }
        | OutlineMutation::RemovePlanStepDependency { .. }
        | OutlineMutation::LinkPlanStepObligation { .. }
        | OutlineMutation::UnlinkPlanStepObligation { .. } => capture_item_inverse(conn, m),
        OutlineMutation::RestoreNodeSubtree { .. } => Ok(None),
        OutlineMutation::DeleteNode { .. } => Ok(None),
        OutlineMutation::CreateList { .. }
        | OutlineMutation::DisableCapability { .. }
        | OutlineMutation::RestoreCapability { .. }
        | OutlineMutation::SetNodeAgent { .. }
        | OutlineMutation::SetNodeFiles { .. }
        | OutlineMutation::SetNodeTicket { .. }
        | OutlineMutation::SetNodeTags { .. }
        | OutlineMutation::SetNodeEnvironment { .. }
        | OutlineMutation::SetNodeLifecycleConfig { .. }
        | OutlineMutation::SetNodeLifecycleAgents { .. }
        | OutlineMutation::SetNodeLifecycleChecks { .. }
        | OutlineMutation::SetNodeLifecycleDeleteSandbox { .. }
        | OutlineMutation::SetNodeLifecyclePrDraftReview { .. }
        | OutlineMutation::SetNodeGroups { .. }
        | OutlineMutation::EnableCapabilities { .. }
        | OutlineMutation::RestoreObligation { .. }
        | OutlineMutation::RenameObligationSection { .. }
        | OutlineMutation::SetExtraContent { .. }
        | OutlineMutation::SetLifecycle { .. }
        | OutlineMutation::SetLifecycleByUser { .. }
        | OutlineMutation::RestartLifecycleStay { .. }
        | OutlineMutation::ApplyGateResults { .. }
        | OutlineMutation::SetGeneratorConfig { .. }
        | OutlineMutation::DeleteGeneratorConfig { .. }
        | OutlineMutation::CreateManagedNode { .. }
        | OutlineMutation::UpdateManagedNode { .. }
        | OutlineMutation::DeleteManagedNodes { .. }
        | OutlineMutation::DeleteManagedNode { .. }
        | OutlineMutation::RefreshLinkedCopy { .. }
        | OutlineMutation::PasteManagedNodeCopy { .. }
        | OutlineMutation::CopyNodeSubtree { .. }
        | OutlineMutation::SetGeneratorAcceptConfig { .. }
        | OutlineMutation::SetRefreshStatus { .. } => Ok(None),
    }
}

/// Undoing a copy deletes it. `None` when there is nothing to copy.
fn copy_inverse(conn: &Connection, verb: &str, source: Uuid, copy: Uuid) -> Result<Option<CommandEntry>> {
    use crate::outline::DisplayTitle as _;
    Ok(crate::outline::repos::NodeRepo::new(conn).get(source)?.map(|source| {
        CommandEntry::new(
            &format!("{verb} \"{}\"", source.display_title()),
            vec![FleetMutation::Outline(OutlineMutation::DeleteNode { node_id: copy })],
            None,
        )
    }))
}

/// The undo entry for a change to an obligation or a plan step, built as a
/// conversation's reversal is (`conversation::item_inverse`) from the item as
/// it is now. A delete also puts back the rows that go with the item (its
/// verdicts, revisions, plan links, notes), and a rewording of an obligation
/// the authority it had: the user's edit makes it theirs. `None` when there is
/// nothing to change (the item is gone, or is as the edit would leave it).
fn capture_item_inverse(conn: &Connection, mutation: &OutlineMutation) -> Result<Option<CommandEntry>> {
    use crate::conversation::{Entity, EntitySnapshot, classify, item_inverse, snapshot};
    use OutlineMutation as M;
    let (entity, id) = match mutation {
        M::RestoreObligationRow { obligation_id, .. } => (Entity::Obligation, *obligation_id),
        M::RestorePlanStep { step_id, .. } => (Entity::PlanStep, *step_id),
        other => match classify(other) {
            Some((_, entity, id)) => (entity, id),
            None => return Ok(None),
        },
    };
    let before = snapshot(conn, entity, id)?;
    let node = match (mutation, &before) {
        (M::CreateObligation { node_id, .. } | M::CreatePlanStep { node_id, .. }, None) => *node_id,
        (
            M::RestoreObligationRow { snapshot, .. } | M::RestorePlanStep { snapshot, .. },
            None,
        ) => snapshot.node_id(id),
        // Making what is already there, which the write itself refuses.
        (
            M::CreateObligation { .. }
            | M::CreatePlanStep { .. }
            | M::RestoreObligationRow { .. }
            | M::RestorePlanStep { .. },
            Some(_),
        ) => return Ok(None),
        (_, Some(state)) => state.node_id(id),
        (_, None) => return Ok(None),
    };
    let inverse = item_inverse(mutation, id, before.as_ref(), None)?;
    if serde_json::to_value(&inverse)? == serde_json::to_value(mutation)? {
        return Ok(None);
    }
    let mut inverses = vec![FleetMutation::Outline(inverse)];
    match (mutation, &before) {
        (M::DeleteObligation { .. }, _) => {
            inverses.extend(row_undo::rows_of(conn, row_undo::OBLIGATION_ROWS, id)?)
        }
        (M::DeletePlanStep { .. }, _) => {
            inverses.extend(row_undo::rows_of(conn, row_undo::PLAN_STEP_ROWS, id)?)
        }
        (
            M::UpdateObligationBody { .. }
            | M::UpdateObligationSection { .. }
            | M::UpdateObligationPhase { .. }
            | M::UpdateObligationActsIn { .. }
            | M::UpdateObligationCodeOnly { .. },
            Some(EntitySnapshot::Obligation { authority, .. }),
        ) if authority != crate::outline::repos::obligations::AUTHORITY_USER => {
            inverses.push(FleetMutation::Outline(M::SetObligationAuthority {
                obligation_id: id,
                authority: authority.clone(),
            }))
        }
        _ => {}
    }
    Ok(Some(CommandEntry::new(item_label(mutation), inverses, Some(Target::new("node", &node.to_string())))))
}

/// What a change to an obligation or plan step is called on the undo stack.
fn item_label(mutation: &OutlineMutation) -> &'static str {
    use OutlineMutation as M;
    match mutation {
        M::CreateObligation { .. } => "Added obligation",
        M::RestoreObligationRow { .. } => "Restored obligation",
        M::DeleteObligation { .. } => "Deleted obligation",
        M::PlaceObligation { .. } | M::ReorderObligation { .. } => "Moved obligation",
        M::SetObligationAuthority { authority, .. }
            if authority == crate::outline::repos::obligations::AUTHORITY_APPROVED =>
        {
            "Approved obligation"
        }
        M::UpdateObligationBody { .. }
        | M::UpdateObligationSection { .. }
        | M::UpdateObligationPhase { .. }
        | M::UpdateObligationActsIn { .. }
        | M::UpdateObligationCodeOnly { .. }
        | M::SetObligationAuthority { .. } => "Updated obligation",
        M::CreatePlanStep { .. } => "Added plan step",
        M::RestorePlanStep { .. } => "Restored plan step",
        M::DeletePlanStep { .. } => "Deleted plan step",
        M::PlacePlanStep { .. } | M::ReorderPlanStep { .. } => "Moved plan step",
        _ => "Updated plan step",
    }
}

/// The `PlaceNode` that puts a node where it is now; `None` when it is not in
/// the outline.
fn place_as_it_is(conn: &Connection, node_id: Uuid) -> Result<Option<OutlineMutation>> {
    let outline = OutlineRepo::new(conn);
    let Some(entry) = outline.get_entry(node_id)? else {
        return Ok(None);
    };
    let mut siblings: Vec<_> =
        outline.list_for_list(entry.list_id)?.into_iter().filter(|e| e.parent_id == entry.parent_id).collect();
    siblings.sort_by_key(|e| e.ordinal);
    let index = siblings.iter().position(|e| e.node_id == node_id).unwrap_or(0) as i32;
    Ok(Some(OutlineMutation::PlaceNode { node_id, parent_id: entry.parent_id, index, agent: PlaceAgent::Leave }))
}

fn node_title(conn: &Connection, node_id: Uuid) -> Result<String> {
    Ok(NodeRepo::new(conn)
        .get(node_id)?
        .map(|n| n.display_title())
        .unwrap_or_else(|| "node".into()))
}

fn task_field<T, F>(conn: &Connection, id: &str, f: F) -> Result<Option<T>>
where
    F: FnOnce(&crate::fleet::repos::task::FleetTask) -> T,
{
    Ok(TaskRepo::new(conn).get_node(id)?.map(|t| f(&t)))
}

/// Label for restore undo (re-delete on undo of a delete).
pub fn restore_inverse_label(conn: &Connection, root_id: Uuid) -> Result<String> {
    let title = node_title(conn, root_id)?;
    Ok(format!("Restored \"{title}\""))
}

pub fn capture_inverse_after_restore(
    conn: &Connection,
    root_id: Uuid,
) -> Result<Option<CommandEntry>> {
    let label = restore_inverse_label(conn, root_id)?;
    Ok(Some(CommandEntry {
        id: Uuid::new_v4(),
        label,
        created_at: crate::outline::uuid_blob::now_ms(),
        action_id: None,
                actor: crate::fleet::command_log::ACTOR_USER.to_string(),
                target: None,
        inverses: vec![FleetMutation::Outline(OutlineMutation::DeleteNode {
            node_id: root_id,
        })],
    }))
}
