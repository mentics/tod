use std::{fs, io, path::Path, sync::Arc};

pub use tod_core::collection::model::*;

/// The palette's kind for an item of collection kind `kind`: its real type,
/// never one label for everything that is not a task.
pub fn palette_kind(kind: &str) -> tod_palette::Kind {
    use tod_core::self_improvement::items::KIND_LESSON;
    use tod_palette::Kind;
    match kind {
        "Task" => Kind::Task,
        "Node" => Kind::Node,
        "Product definition" => Kind::ProductDefinition,
        "Requirement" => Kind::Requirement,
        "Component" => Kind::Component,
        "Outline" => Kind::Outline,
        kind if kind == KIND_LESSON => Kind::Lesson,
        kind if tod_core::self_improvement::items::is_improvement_kind(kind) => Kind::ProcessImprovement,
        // A type the palette has no kind for yet is still a node of the outline.
        _ => Kind::Node,
    }
}

const COLLECTION_SPEC: &str = include_str!("../../../../doc/redesign/collection-panel.md");
const PRODUCT_SPEC: &str = include_str!("../../../../doc/redesign/product-definitions.md");
const COMPONENT: &str = "collection-panel";

pub fn items() -> Vec<Item> {
    let design: Arc<[String]> = Arc::from(["Design".into()]);
    let task = Item {
        id: "verify-keyboard".into(),
        name: "Verify native keyboard navigation".into(),
        kind: "Task",
        status: "Active",
        phase: "Build".into(),
        tags: design.clone(),
        cost: Some(19),
        unpriced: 0,
        parent: Some(COMPONENT.into()),
        detail: None,
    };
    let mut items = vec![
        Item {
            id: COMPONENT.into(),
            name: "Collection panel".into(),
            kind: "Product component",
            status: "Draft",
            phase: "".into(),
            tags: Arc::from(["Design".into(), "Keyboard-first".into()]),
            cost: None,
            unpriced: 0,
            parent: None,
            detail: None,
        },
        task.clone(),
        Item {
            id: "check-focus".into(),
            name: "Check focus after cancelling a chip edit".into(),
            status: "Blocked",
            phase: "Review".into(),
            cost: Some(28),
            unpriced: 0,
            parent: Some("verify-keyboard".into()),
            ..task.clone()
        },
        Item {
            id: "test-pages".into(),
            name: "Test paging through a collection".into(),
            cost: Some(11),
            unpriced: 0,
            ..task.clone()
        },
        Item {
            id: "compare-arrangements".into(),
            name: "Compare grouped and nested collections".into(),
            cost: Some(8),
            unpriced: 0,
            ..task
        },
    ];
    items.extend(requirements(COLLECTION_SPEC, Some(COMPONENT)));
    items.extend(requirements(PRODUCT_SPEC, None).filter(|item| item.id.as_ref() == "REQ-SPEC-01"));
    items
}

fn requirements(source: &'static str, parent: Option<&'static str>) -> impl Iterator<Item = Item> {
    source.split("\n## ").filter_map(move |section| {
        let (heading, body) = section.split_once('\n')?;
        let (id, name) = heading.split_once(" · ")?;
        if !id.starts_with("REQ-") {
            return None;
        }
        Some(Item {
            id: id.into(),
            name: name.into(),
            kind: "Requirement",
            status: "Draft",
            phase: "".into(),
            tags: Arc::from(["Design".into(), "Specification".into()]),
            cost: None,
            unpriced: 0,
            parent: parent.map(Into::into),
            detail: Some(body.trim().into()),
        })
    })
}

/// The Zeron icon each status draws in a row's icon area, and its colour
/// (`StatusIcon`). Every status has its own shape.
pub fn status_glyph(status: &str) -> Option<(&'static str, fn(&crate::theme::Tokens) -> u32)> {
    let found: (&'static str, fn(&crate::theme::Tokens) -> u32) = match status {
        "Working" => ("status-working", |t| t.status_working),
        "Needs a decision" => ("status-input", |t| t.status_input),
        "Ready for you" => ("status-approval", |t| t.status_approval),
        "Planning" => ("checklist", |t| t.status_plan),
        "Waiting" => ("clock-circle", |t| t.status_waiting),
        "Done" => ("status-done", |t| t.status_done),
        "Failed" => ("status-failed", |t| t.status_failed),
        "Stopped" => ("stop", |t| t.status_failed),
        "Stalled" => ("danger-triangle", |t| t.status_limited),
        "Not started" => ("minus", |t| t.text_tertiary),
        "Paused" => ("bell", |t| t.status_waiting),
        "Deferred" => ("calendar", |t| t.status_waiting),
        // Self-improvement items.
        "New" | "Open" => ("star", |t| t.status_plan),
        "Grouped" => ("folder-with-files", |t| t.status_waiting),
        "Applied" | "Addressed" => ("git-commit", |t| t.status_done),
        "Declined" | "Closed" => ("close-circle", |t| t.text_tertiary),
        "Resolved" | "Confirmed" => ("check-circle", |t| t.status_done),
        "No effect" => ("minus", |t| t.text_tertiary),
        "Regressed" => ("danger-triangle", |t| t.status_failed),
        "Watching" => ("eye", |t| t.status_waiting),
        "Alert" => ("bell", |t| t.status_failed),
        _ => return None,
    };
    Some(found)
}

/// The Zeron icon for an item's type.
pub fn kind_glyph(kind: &str) -> &'static str {
    match kind {
        "Outline" => "list",
        "Requirement" => "flag",
        "Constraint" => "shield-check",
        "Component" => "widget",
        "Lesson" => "lightbulb-minimalistic",
        "Pattern" => "folder-with-files",
        "Change" => "git-commit",
        "Analysis" => "magnifer",
        "Metric" => "tuning",
        "Alert" => "bell",
        _ => "document",
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn spec_items_use_document_ids_and_nest_under_component() {
        let items = items();
        assert!(
            items
                .iter()
                .any(|item| item.id.as_ref() == "REQ-SPEC-01" && item.detail.is_some())
        );
        let config = Config {
            id: String::new(),
            name: "Nested".into(),
            chips: vec![Chip::Nest],
        };
        let expanded = rows(&items, &config, &BTreeSet::new());
        assert!(
            expanded
                .iter()
                .any(|row| row.key == RowKey::item("REQ-COLLECTION-01") && row.depth == 1)
        );
        let collapsed = rows(&items, &config, &BTreeSet::from([RowKey::item(COMPONENT)]));
        assert!(
            !collapsed
                .iter()
                .any(|row| row.key == RowKey::item("REQ-COLLECTION-01"))
        );
    }
}

pub(crate) fn ensure_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

pub(crate) fn save_json(path: &Path, value: &impl serde::Serialize) -> io::Result<()> {
    ensure_parent(path)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = std::path::PathBuf::from(temporary);
    fs::write(&temporary, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&temporary, path)
}
