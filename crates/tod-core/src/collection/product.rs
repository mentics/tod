//! What the inspector shows of REQ-PRODUCT-02: a product definition's
//! obligations with where each stands, and, for a task, the picker of what it
//! implements. The rules are `tod_store::implements`; this reads them for one
//! node, with the names a view shows, in one pass.

use tod_store::outline::DisplayTitle as _;
use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::Connection;
use tod_store::implements;
pub use tod_store::implements::{Change, Op, diff, Picker, PickerRow, ProductObligation, Segment, State};
use tod_store::outline::repos::NodeRepo;
use tod_store::outline::types::Capability;
use uuid::Uuid;

/// A product definition as the inspector shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProductScope {
    pub obligations: Vec<ProductObligation>,
    /// Not implemented or changed, and chosen by no open task.
    pub unclaimed: Vec<Uuid>,
}

/// One product a task can choose from, with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedPicker {
    pub name: String,
    pub picker: Picker,
}

/// Everything the inspector shows of REQ-PRODUCT-02 for one node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// Set when the node is a product definition.
    pub product: Option<ProductScope>,
    /// Set when the node is a work item: one picker per product it is linked
    /// to or has chosen from.
    pub pickers: Vec<NamedPicker>,
    /// The title of every task that has chosen an obligation shown, by id.
    pub tasks: BTreeMap<String, String>,
}

pub fn scope(conn: &Connection, node: Uuid) -> Result<Scope> {
    let nodes = NodeRepo::new(conn);
    let capabilities = nodes.list_capabilities(node)?;
    let title = |id: Uuid| -> Result<String> { Ok(nodes.get(id)?.map(|n| n.display_title()).unwrap_or_else(|| id.to_string())) };
    let mut out = Scope::default();
    if implements::is_product(conn, node)? {
        let obligations = implements::product_obligations(conn, node)?;
        let unclaimed = obligations.iter().filter(|o| o.state.needs_work() && o.chosen_by.is_empty()).map(|o| o.id).collect();
        for task in obligations.iter().flat_map(|o| o.chosen_by.iter()) {
            out.tasks.entry(task.to_string()).or_insert(title(*task)?);
        }
        out.product = Some(ProductScope { obligations, unclaimed });
    }
    if capabilities.contains(&Capability::Lifecycle) {
        for product in implements::products_of(conn, node)? {
            let picker = implements::picker(conn, node, product)?;
            for row in &picker.rows {
                for task in &row.obligation.chosen_by {
                    out.tasks.entry(task.to_string()).or_insert(title(*task)?);
                }
            }
            out.pickers.push(NamedPicker { name: title(product)?, picker });
        }
    }
    Ok(out)
}
