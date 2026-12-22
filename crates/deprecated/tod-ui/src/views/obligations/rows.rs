//! What the obligations panel puts in the item list: its group identities, its
//! item payload, and how one obligation renders.
//!
//! The list itself — cursor, selection, collapsed groups, headings, keys,
//! scrolling — is [`crate::ui::item_list`]. Only what an obligation *is* lives
//! here.

use crate::ui::item_list::{ItemDropped, ItemListEvent, ItemListRow, ItemRowState};
use crate::ui::style;
use crate::views::rows::{
    ObligationRowEvent, ObligationRowProps, RowAction, RowHost, RowOptions, obligation_row, op_icon,
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, Styled, Window, div};
use gpui_component::input::TextareaState;
use tod_store::conversation::NetOp;
use tod_store::outline::{KIND_CONSTRAINT, KIND_REQUIREMENT, NodeObligation};
use tod_store::verification::{VERDICT_FAILED, VERDICT_VERIFIED, method_proves_live};
use uuid::Uuid;

pub const NO_SECTION: &str = "<no section>";

/// This list's name in an [`crate::ui::item_list::ItemDrag`] payload, so a
/// drop target elsewhere in the app — a node on the task tree — can tell an
/// obligation being dragged from any other list's row.
pub const DRAG_LIST: &str = "obligations";
/// Tags the section-name text field so plain Enter commits it (unlike the
/// multi-line obligation-body field, which reserves Enter for newlines).
pub const SECTION_EDIT_TAG: &str = "ObligationsSectionEdit";

pub fn obligation_section(ob: &NodeObligation) -> &str {
    ob.section.as_deref().unwrap_or(NO_SECTION)
}

pub fn phase_row_key(phase: &str) -> String {
    format!("phase:{phase}")
}

pub fn group_row_key(phase: &str, kind: &str) -> String {
    format!("group:{phase}:{kind}")
}

pub fn section_row_key(phase: &str, kind: &str, section: &str) -> String {
    format!("section:{phase}:{kind}:{section}")
}

pub fn new_section_row_key(phase: &str, kind: &str) -> String {
    format!("new-section:{phase}:{kind}")
}

/// Human label for a phase, `Unknown` for the pre-phase-tagging sentinel.
/// `planning` is no longer a valid obligation phase (planning work is tracked
/// as plan steps instead) but a legacy row tagged that way before the split
/// still renders sensibly here.
pub fn phase_label(phase: &str) -> &str {
    use tod_store::interview::{
        PHASE_DESIGN, PHASE_PLANNING, PHASE_REQUIREMENTS, PHASE_UNKNOWN,
    };
    match phase {
        PHASE_REQUIREMENTS => "Requirements phase",
        PHASE_DESIGN => "Design phase",
        PHASE_PLANNING => "Planning phase (legacy)",
        PHASE_UNKNOWN => "Unknown phase",
        other => other,
    }
}

pub fn kind_label(kind: &str) -> &str {
    match kind {
        KIND_REQUIREMENT => "Requirements",
        KIND_CONSTRAINT => "Constraints",
        other => other,
    }
}

/// The kind a row belongs to, as one of the two static names.
pub fn static_kind(kind: &str) -> &'static str {
    if kind == KIND_CONSTRAINT {
        KIND_CONSTRAINT
    } else {
        KIND_REQUIREMENT
    }
}

/// What a group heading in this list stands for — the three levels
/// obligations group by, carried on the row so the view never parses a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObGroup {
    Phase {
        phase: String,
    },
    Kind {
        phase: String,
        kind: &'static str,
    },
    Section {
        phase: String,
        kind: &'static str,
        section: String,
        /// A section whose name is being typed and that does not exist yet.
        is_new: bool,
    },
}

/// One obligation, with what the panel shows about it beyond its own fields.
#[derive(Debug, Clone)]
pub struct ObligationItem {
    pub obligation: NodeObligation,
    /// Removed, and shown struck through at its old place.
    pub struck: bool,
    /// A change-set operation, shown as a leading op icon.
    pub marker: Option<NetOp>,
    /// Where the obligation stands — its verdict, else whether a plan step
    /// satisfies it — shown as a trailing badge. `None` before the node has a
    /// plan to stand against.
    pub standing: Option<String>,
    /// How the current verdict was reached (`live`, `unit`, ...), if any.
    pub method: Option<String>,
}

pub type ObRow = ItemListRow<ObligationItem, ObGroup>;

/// What the user did in the list, queued for `ObligationsView` to apply.
#[derive(Debug, Clone)]
pub enum ListAction {
    Select {
        row_ix: usize,
    },
    ToggleGroup {
        key: String,
    },
    ToggleMark {
        row_ix: usize,
    },
    StartEdit {
        obligation_id: Uuid,
    },
    StartSectionEdit {
        phase: String,
        kind: &'static str,
        section: String,
    },
    AddSection {
        phase: String,
        kind: &'static str,
    },
    /// Dragged an obligation to a new place in the list.
    Drop(ItemDropped),
    /// The user approves an agent's obligation as it stands: it becomes
    /// theirs (`authority` `approved`), so no agent changes it.
    Approve {
        obligation_id: Uuid,
    },
    /// Add an obligation below the selected one (what `n` does).
    CreateBelow,
    /// Delete the selection (what Del does).
    DeleteSelected,
}

impl From<ObligationRowEvent> for ListAction {
    fn from(event: ObligationRowEvent) -> Self {
        match event {
            ObligationRowEvent::Select { row_ix } => Self::Select { row_ix },
            ObligationRowEvent::StartEdit { obligation_id } => Self::StartEdit { obligation_id },
        }
    }
}

impl From<ItemListEvent> for ListAction {
    fn from(event: ItemListEvent) -> Self {
        match event {
            ItemListEvent::Select { row_ix } => Self::Select { row_ix },
            ItemListEvent::ToggleGroup { key } => Self::ToggleGroup { key },
            ItemListEvent::ToggleMark { row_ix } => Self::ToggleMark { row_ix },
            ItemListEvent::Drop(dropped) => Self::Drop(dropped),
        }
    }
}

/// What an obligation affords, wherever it is shown: what its keys do, as
/// entries in its right-click menu. The panel shows no buttons for them --- the
/// rows stay as they were --- so each is
/// [menu-only](crate::views::rows::RowAction::menu_only).
///
/// Edit names the obligation the user clicked; the rest act on the list's
/// selection, which the right-click has just moved the cursor onto.
pub fn obligation_actions(item: &ObligationItem, host: &RowHost<ListAction>) -> Vec<RowAction> {
    if item.struck {
        // A removed obligation shown at its old place is not a thing to edit.
        return Vec::new();
    }
    let obligation_id = item.obligation.id;
    let action = |id: &'static str, label: &'static str, list_action: ListAction| {
        let host = host.clone();
        RowAction::new(id, label, move |_, cx| {
            host.push(list_action.clone(), cx);
        })
        .menu_only()
    };
    let mut actions = vec![action("edit", "Edit", ListAction::StartEdit { obligation_id })];
    if can_approve(&item.obligation) {
        actions.push(action("approve", "Approve", ListAction::Approve { obligation_id }));
    }
    actions.push(action("add-below", "Add below", ListAction::CreateBelow));
    actions.push(action("delete", "Delete", ListAction::DeleteSelected));
    actions
}

/// Whether the row menu offers **Approve**: an obligation an agent wrote
/// and the user has not yet stood behind. Editing it makes it theirs too.
pub fn can_approve(obligation: &NodeObligation) -> bool {
    !obligation.user_owned()
}

/// The menu as presented for `obligation`, for the journey's `UserAction`
/// record (what was on offer when the user chose).
pub fn presented_menu(obligation: &NodeObligation) -> tod_journey::Presented {
    let entry = |id: &str, label: &str| tod_journey::PresentedAction {
        id: id.to_string(),
        label: label.to_string(),
        primary: false,
        disabled: false,
    };
    let mut actions = vec![entry("edit", "Edit")];
    if can_approve(obligation) {
        actions.push(entry("approve", "Approve"));
    }
    actions.push(entry("add-below", "Add below"));
    actions.push(entry("delete", "Delete"));
    tod_journey::Presented {
        actions,
        focused: Some(obligation.id.to_string()),
        notices: vec![format!("authority: {}", obligation.authority)],
    }
}

/// Render one obligation for the item list.
pub fn render_obligation(
    item: &ObligationItem,
    state: ItemRowState<'_>,
    editor: &Entity<TextareaState>,
    host: &RowHost<ListAction>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let opts = RowOptions {
        leading: item
            .marker
            .map(|op| op_icon(("obligation-op", state.row_ix), op)),
        trailing_context: trailing_badges(item),
        struck: item.struck,
        ..state.row_options()
    };
    let props = ObligationRowProps {
        obligation: &item.obligation,
        row_ix: state.row_ix,
        highlighted: state.highlighted,
        editor: Some(editor).filter(|_| state.editing),
        columns: state.columns,
    };
    obligation_row(props, host, opts, window, cx)
}

/// The standing badge (with the verdict's method), and a `code-only` badge
/// for an obligation marked so; its reason is in the CLI and agent blocks.
fn trailing_badges(item: &ObligationItem) -> Option<AnyElement> {
    let unaccepted = unaccepted_verdict(item);
    let standing = item.standing.as_deref().map(|standing| match item.method.as_deref() {
        Some(method) if unaccepted => {
            standing_badge(&format!("{standing} · {method} (not accepted: needs a live check)"))
        }
        Some(method) => standing_badge(&format!("{standing} · {method}")),
        None => standing_badge(standing),
    });
    let code_only = item
        .obligation
        .code_only
        .as_ref()
        .map(|_| style::badge(div()).child("code-only").into_any_element());
    // Unobtrusive: only an obligation someone stands behind carries one.
    let authority = match item.obligation.authority.as_str() {
        "user" => Some("yours"),
        "approved" => Some("approved"),
        _ => None,
    }
    .map(|label| style::badge(div()).child(label).into_any_element());
    let badges: Vec<AnyElement> = [authority, code_only, standing].into_iter().flatten().collect();
    match badges.len() {
        0 => None,
        1 => badges.into_iter().next(),
        _ => Some(
            gpui_component::h_flex()
                .gap_1()
                .children(badges)
                .into_any_element(),
        ),
    }
}

/// A `verified` verdict by a method that did not exercise the running work,
/// on an obligation that is not code-only: the gate does not accept it
/// (`ObligationStanding::is_unproven_live`), so it must not read as plain
/// "verified".
pub(super) fn unaccepted_verdict(item: &ObligationItem) -> bool {
    item.obligation.code_only.is_none()
        && item.standing.as_deref() == Some(VERDICT_VERIFIED)
        && !item.method.as_deref().is_some_and(method_proves_live)
}

/// Where the obligation stands, as a badge; a failed verdict, or a verified
/// one the gate does not accept, reads as an error.
fn standing_badge(standing: &str) -> AnyElement {
    let badge = style::badge(div()).child(standing.to_string());
    if standing.starts_with(VERDICT_FAILED) || standing.contains("(not accepted") {
        style::text_error(badge).into_any_element()
    } else {
        badge.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obligation(authority: &str) -> NodeObligation {
        NodeObligation {
            id: Uuid::from_u128(7),
            node_id: Uuid::nil(),
            kind: KIND_REQUIREMENT.to_string(),
            ordinal: 1,
            section: None,
            body: "Export as CSV".to_string(),
            phase: "requirements".to_string(),
            acts_in: "active".to_string(),
            visual_design_path: None,
            code_only: None,
            authority: authority.to_string(),
        }
    }

    #[test]
    fn a_static_verdict_on_a_live_obligation_is_not_accepted() {
        let item = |method: Option<&str>, code_only: bool| {
            let mut ob = obligation("agent");
            if code_only {
                ob.code_only = Some("docs".to_string());
            }
            ObligationItem {
                obligation: ob,
                struck: false,
                marker: None,
                standing: Some(VERDICT_VERIFIED.to_string()),
                method: method.map(str::to_string),
            }
        };
        assert!(unaccepted_verdict(&item(Some("static"), false)));
        assert!(unaccepted_verdict(&item(Some("unit"), false)));
        assert!(!unaccepted_verdict(&item(Some("live"), false)));
        assert!(!unaccepted_verdict(&item(Some("static"), true)));
    }

    /// Approve is on offer for an obligation the user has not yet stood
    /// behind, and the journey sees the menu as it was presented.
    #[test]
    fn approve_is_offered_only_for_an_agents_obligation() {
        assert!(can_approve(&obligation("agent")));
        assert!(!can_approve(&obligation("user")));
        assert!(!can_approve(&obligation("approved")));
        let ids = |ob: &NodeObligation| {
            presented_menu(ob).actions.into_iter().map(|a| a.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(&obligation("agent")), ["edit", "approve", "add-below", "delete"]);
        assert_eq!(ids(&obligation("approved")), ["edit", "add-below", "delete"]);
        assert_eq!(presented_menu(&obligation("agent")).notices, ["authority: agent"]);
    }
}
