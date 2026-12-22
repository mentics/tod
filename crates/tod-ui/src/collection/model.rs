use std::{fs, io, path::Path};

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
        "Agent session" => Kind::AgentRun,
        kind if tod_core::collection::model::ACTIVITY_KINDS.contains(&kind) => Kind::Activity,
        kind if kind == KIND_LESSON => Kind::Lesson,
        kind if tod_core::self_improvement::items::is_improvement_kind(kind) => Kind::ProcessImprovement,
        // A type the palette has no kind for yet is still a node of the outline.
        _ => Kind::Node,
    }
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
        "Declined" | "Closed" | "Reversed" => ("close-circle", |t| t.text_tertiary),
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
        "Change" | "Edit" => "git-commit",
        // Activity (`tod_core::collection::activity`).
        "Event" => "clock-circle",
        "Session" => "folder-with-files",
        "Analysis" => "magnifer",
        "Metric" => "tuning",
        "Alert" => "bell",
        _ => "document",
    }
}



/// A small set of items for unit tests: a parent with tasks (one nested a
/// level down) and requirements under it.
#[cfg(test)]
pub(crate) fn sample_items() -> Vec<Item> {
    use std::sync::Arc;
    let task = Item {
        id: "task-a".into(),
        name: "Task A".into(),
        kind: "Task",
        status: "Active",
        phase: "Build".into(),
        tags: Arc::from(["Design".to_string()]),
        cost: Some(19),
        unpriced: 0,
        session: None,
        at: 0,
        parent: Some("parent".into()),
        detail: None,
    };
    let requirement = |id: &str, name: &str| Item {
        id: id.into(),
        name: name.into(),
        kind: "Requirement",
        status: "Draft",
        phase: "".into(),
        tags: Arc::from(["Design".to_string(), "Specification".to_string()]),
        cost: None,
        unpriced: 0,
        session: None,
        at: 0,
        parent: Some("parent".into()),
        detail: Some("Its text.".into()),
    };
    vec![
        Item {
            id: "parent".into(),
            name: "Parent".into(),
            kind: "Product component",
            status: "Draft",
            phase: "".into(),
            tags: Arc::from(["Design".to_string(), "Keyboard-first".to_string()]),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: None,
            detail: None,
        },
        task.clone(),
        Item { id: "task-b".into(), name: "Task B".into(), status: "Blocked", phase: "Review".into(), cost: Some(28), parent: Some("task-a".into()), ..task.clone() },
        Item { id: "task-c".into(), name: "Task C".into(), cost: Some(11), ..task.clone() },
        Item { id: "task-d".into(), name: "Task D".into(), cost: Some(8), ..task },
        requirement("req-a", "Requirement A"),
        requirement("req-b", "Requirement B"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn requirements_nest_under_their_parent() {
        let items = sample_items();
        let config = Config {
            id: String::new(),
            name: "Nested".into(),
            chips: vec![Chip::Nest],
        };
        let expanded = rows(&items, &config, &BTreeSet::new());
        assert!(
            expanded
                .iter()
                .any(|row| row.key == RowKey::item("req-a") && row.depth == 1)
        );
        let collapsed = rows(&items, &config, &BTreeSet::from([RowKey::item("parent")]));
        assert!(!collapsed.iter().any(|row| row.key == RowKey::item("req-a")));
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
