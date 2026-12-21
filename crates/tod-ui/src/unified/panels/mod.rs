//! The column panels for the unified view. Each module owns one
//! `PanelKind`'s implementation.

pub mod details;
pub mod findings;
pub mod guidance;
pub mod journey;
pub mod obligations;
pub mod on_others;
pub mod plan;
pub mod pr_controls;
pub use tod_core::runner_menu;
pub mod settings;
pub mod suggestions;
pub mod task;
pub mod activity_timeline;
pub mod transcript;
pub mod changes;

pub use details::DetailsPanel;

use gpui::{AnyElement, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _};
use tod_store::outline::DisplayTitle as _;
use tod_store::fleet::FleetStore;
use uuid::Uuid;

use crate::ui::{panel_export::RecordText as _, style};

/// The outline node's title, for a panel's header. `FleetStore::get_node`,
/// not `get_task`: the latter reads the old fleet task table, which knows
/// nothing of outline nodes, and so fell back to showing the UUID.
fn node_title(fleet: &FleetStore, node_id: Uuid) -> String {
    fleet
        .get_node(&node_id.to_string())
        .ok()
        .flatten()
        .map(|node| node.display_title())
        .unwrap_or_else(|| node_id.to_string())
}

/// The ticket ahead of a title (`TitleParts::ticket_prefix`): a link when its
/// address is known, struck through when the ticket is done or canceled.
fn ticket_label(id: &'static str, prefix: String, url: Option<String>, terminal: bool) -> AnyElement {
    let label = div().id(id).flex_none().whitespace_nowrap().when(terminal, |el| el.line_through());
    match url {
        Some(url) => style::text_link_external(label)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| cx.open_url(&url)),
        None => style::text_muted(label),
    }
    .child(prefix.clone())
    .record_text(prefix)
    .into_any_element()
}
