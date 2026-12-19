//! A local fixture that exercises the workspace effects without running an agent.

use std::collections::{BTreeMap, BTreeSet};
use tod_palette::{Command, Context, Effect, Item, Kind, Palette, Target};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub item: Item,
    pub outline: Option<String>,
    pub description: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    records: std::sync::Arc<[Record]>,
    commands: Vec<Command>,
    live: bool,
    pub cursor: String,
    pub detail: String,
    pub collection: String,
    pub selected: BTreeSet<String>,
    pub pinned: BTreeSet<String>,
    pub message: String,
    pub frequency: BTreeMap<String, u32>,
}

const COMMANDS: &[Command] = &[
    Command {
        id: "pin",
        label: "Pin task",
        plural: Some("Pin tasks"),
        aliases: "bookmark",
        detail: "",
        shortcut: "",
        target: Target::Many(Kind::Task),
    },
    Command {
        id: "pause",
        label: "Pause runner",
        plural: None,
        aliases: "suspend",
        detail: "",
        shortcut: "",
        target: Target::One(Kind::Task),
    },
    Command {
        id: "resume",
        label: "Resume runner",
        plural: None,
        aliases: "continue",
        detail: "",
        shortcut: "",
        target: Target::One(Kind::Task),
    },
    Command {
        id: "conversation",
        label: "Chat with an agent about this",
        plural: None,
        aliases: "chat discuss open agent conversation",
        detail: "",
        shortcut: "",
        target: Target::One(Kind::Task),
    },
    Command {
        id: "edit-collection",
        label: "Edit collection",
        plural: None,
        aliases: "configure sort group nest",
        detail: "",
        shortcut: "",
        target: Target::One(Kind::Collection),
    },
    Command {
        id: "new-collection",
        label: "New collection",
        plural: None,
        aliases: "create collection query list panel",
        detail: "",
        shortcut: "",
        target: Target::Global,
    },
    Command {
        id: "open-collection",
        label: "Open collection",
        plural: None,
        aliases: "choose switch saved collection panel",
        detail: "",
        shortcut: "",
        target: Target::Global,
    },
    Command {
        id: "create-collection-from-selection",
        label: "Create collection from selection",
        plural: None,
        aliases: "manual list marked items packet",
        detail: "",
        shortcut: "",
        target: Target::Global,
    },
    Command {
        id: "shortcuts",
        label: "Keyboard shortcuts",
        plural: None,
        aliases: "hotkeys help key bindings",
        detail: "",
        shortcut: "",
        target: Target::Global,
    },
];

/// The ids of the commands the workspace defines.
pub fn command_ids() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().map(|command| command.id)
}

impl Workspace {
    /// A workspace with no data root: the palette's commands, and no records.
    /// Collections come from the collection panels, not from here.
    pub fn local(frequency: BTreeMap<String, u32>) -> Self {
        Self {
            records: Vec::new().into(),
            commands: COMMANDS.to_vec(),
            live: false,
            cursor: String::new(),
            detail: String::new(),
            collection: String::new(),
            selected: BTreeSet::new(),
            pinned: BTreeSet::new(),
            message: String::new(),
            frequency,
        }
    }

    #[cfg(feature = "live")]
    pub fn live(records: Vec<Record>, frequency: BTreeMap<String, u32>) -> Self {
        let mut workspace = Self {
            records: records.into(),
            commands: COMMANDS
                .iter()
                .filter(|command| matches!(
                    command.id,
                    "shortcuts" | "pause" | "resume" | "conversation" | "new-collection" | "open-collection" | "create-collection-from-selection"
                ))
                .cloned()
                .collect(),
            live: true,
            collection: String::new(),
            cursor: String::new(),
            detail: String::new(),
            selected: BTreeSet::new(),
            pinned: BTreeSet::new(),
            message: String::new(),
            frequency,
        };
        if let Some(task) = workspace.visible_tasks().first() {
            workspace.cursor = task.item.id.clone();
            workspace.detail = task.item.id.clone();
        }
        workspace
    }

    pub fn label(&self) -> &'static str {
        "Command palette"
    }

    /// The data changed: take its records, and keep what the user has set up.
    /// The cursor and detail stay where they are unless that item is gone, in
    /// which case they move to the first visible task; marks and pins on items
    /// that are gone are dropped.
    #[cfg(feature = "live")]
    pub fn replace_records(&mut self, records: Vec<Record>) {
        self.records = records.into();
        let exists = |id: &String| self.records.iter().any(|record| &record.item.id == id);
        self.selected.retain(|id| exists(id));
        self.pinned.retain(|id| exists(id));
        let gone = |id: &String| !id.is_empty() && !exists(id);
        if gone(&self.cursor) || gone(&self.detail) {
            let first = self.visible_tasks().first().map(|task| task.item.id.clone());
            if gone(&self.cursor) {
                self.cursor = first.clone().unwrap_or_default();
            }
            if gone(&self.detail) {
                self.detail = first.unwrap_or_default();
            }
        }
    }

    pub fn record(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|record| record.item.id == id)
    }

    pub fn collections(&self) -> impl Iterator<Item = &Record> {
        self.records
            .iter()
            .filter(|record| record.item.kind == Kind::Collection)
    }

    /// The id of the item a link's key names: its id, its Linear identifier
    /// or its slug (the last word of a live item's description).
    pub fn resolve_link(&self, key: &str) -> Option<String> {
        let by = |matches: &dyn Fn(&Record) -> bool| {
            self.records.iter().find(|record| matches(record)).map(|record| record.item.id.clone())
        };
        by(&|record| record.item.id == key)
            .or_else(|| by(&|record| record.item.scope.as_deref().is_some_and(|scope| scope.eq_ignore_ascii_case(key))))
            .or_else(|| by(&|record| record.description.rsplit(" · ").next() == Some(key)))
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    pub fn show_all_tasks(&mut self) {
        self.collection.clear();
        self.selected.clear();
        if let Some(task) = self.visible_tasks().into_iter().next() {
            self.cursor = task.item.id.clone();
            self.detail = task.item.id.clone();
        } else {
            self.cursor.clear();
            self.detail.clear();
        }
    }

    pub fn visible_tasks(&self) -> Vec<Record> {
        let mut records: Vec<_> = self
            .records
            .iter()
            .filter(|record| {
                record.item.kind == Kind::Task
                    || (self.live && record.item.kind != Kind::Collection)
            })
            .filter(|record| {
                if self.live {
                    if self.collection.is_empty() {
                        record.item.kind == Kind::Task
                    } else {
                        record.outline.as_deref() == Some(self.collection.as_str())
                    }
                } else {
                    false
                }
            })
            .cloned()
            .collect();
        records.sort_by(|left, right| {
            left.item
                .scope
                .cmp(&right.item.scope)
                .then_with(|| left.item.title.cmp(&right.item.title))
        });
        records
    }

    pub fn palette(
        &self,
        invoked: Option<&str>,
        actions_only: bool,
        extra: Vec<Item>,
        more_commands: Vec<Command>,
        context: Option<Context>,
        shortcuts: &BTreeMap<&'static str, &'static str>,
    ) -> Palette {
        let focused = self.record(&self.cursor).map(|record| &record.item);
        let context = context.unwrap_or_else(|| Context {
            focused: focused.map(|item| item.id.clone()),
            selected: self.selected.iter().cloned().collect(),
            scope: focused.and_then(|item| item.scope.clone()),
        });
        let actions = actions_only.then(|| context.targets(invoked));
        Palette::new(
            self.records
                .iter()
                .filter(|record| !self.live || record.item.kind == Kind::Task)
                .map(|record| record.item.clone())
                .chain(extra)
                .collect(),
            self.commands
                .iter()
                .cloned()
                .map(|mut command| {
                    if let Some(shortcut) = shortcuts.get(command.id) {
                        command.shortcut = shortcut;
                    }
                    command
                })
                .chain(more_commands)
                .collect(),
            context,
            self.frequency.clone(),
            actions,
        )
    }

    pub fn move_cursor(&mut self, forward: bool, by_group: bool) {
        let rows = self.visible_tasks();
        let Some(index) = rows.iter().position(|record| record.item.id == self.cursor) else {
            if let Some(first) = rows.first() {
                self.cursor = first.item.id.clone();
            }
            return;
        };
        let next = if !by_group {
            if forward {
                (index + 1 < rows.len()).then_some(index + 1)
            } else {
                index.checked_sub(1)
            }
        } else if forward {
            (index + 1..rows.len()).find(|next| rows[*next].item.scope != rows[index].item.scope)
        } else {
            (0..index)
                .rev()
                .find(|previous| rows[*previous].item.scope != rows[index].item.scope)
                .and_then(|previous| {
                    (0..=previous)
                        .find(|first| rows[*first].item.scope == rows[previous].item.scope)
                })
        };
        if let Some(next) = next {
            self.cursor = rows[next].item.id.clone();
        }
    }

    pub fn toggle_mark(&mut self, id: &str) {
        if !self.selected.remove(id) {
            self.selected.insert(id.into());
        }
    }

    pub fn record_use(&mut self, command: &str) {
        let uses = self.frequency.entry(command.into()).or_default();
        *uses = uses.saturating_add(1);
    }

    pub fn apply(&mut self, effect: Effect) -> Result<(), String> {
        match effect {
            Effect::Open(id) => {
                let item = &self
                    .record(&id)
                    .ok_or("This item is no longer in the workspace.")?
                    .item;
                if item.kind == Kind::Collection {
                    self.collection = id.clone();
                    self.selected.clear();
                }
                self.cursor = id.clone();
                self.detail = id;
            }
            Effect::Run { command, targets } => {
                let names = targets
                    .iter()
                    .map(|id| {
                        self.record(id)
                            .map(|record| record.item.title.clone())
                            .ok_or("A target is no longer in the workspace.")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                self.message = match command {
                    "shortcuts" => {
                        self.detail = "shortcuts".into();
                        String::new()
                    }
                    "pin" => {
                        self.pinned.extend(targets);
                        format!("Pinned {} to Pinned tasks.", names.join(", "))
                    }
                    "edit-collection" => {
                        self.detail = targets[0].clone();
                        "Opened the collection config preview.".into()
                    }
                    "pause" | "resume" => {
                        let task = std::sync::Arc::make_mut(&mut self.records)
                            .iter_mut()
                            .find(|record| record.item.id == targets[0])
                            .ok_or("This task is no longer in the workspace.")?;
                        let (required, next) = if command == "pause" {
                            ("Running", "Paused")
                        } else {
                            ("Paused", "Running")
                        };
                        if task.status != required {
                            return Err(format!(
                                "{} must have a {} runner.",
                                task.item.title,
                                required.to_lowercase()
                            ));
                        }
                        task.status = next.into();
                        format!("{next} the runner for {}.", task.item.title)
                    }
                    _ => return Err(format!("Unknown command {command}.")),
                };
                self.record_use(command);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "live"))]
mod follow_tests {
    use super::*;

    fn task(id: &str) -> Record {
        Record {
            item: Item { id: id.into(), title: id.into(), kind: Kind::Task, scope: None },
            outline: None,
            description: String::new(),
            status: String::new(),
        }
    }

    #[test]
    fn new_records_keep_the_users_place_and_drop_what_is_gone() {
        let mut workspace = Workspace::live(vec![task("a"), task("b"), task("c")], BTreeMap::new());
        workspace.cursor = "b".into();
        workspace.detail = "b".into();
        workspace.selected.insert("b".into());
        workspace.pinned.insert("c".into());

        workspace.replace_records(vec![task("a"), task("b"), task("d")]);
        assert_eq!(workspace.cursor, "b", "the cursor stays where it was");
        assert!(workspace.selected.contains("b"));
        assert!(workspace.pinned.is_empty(), "a pin on a deleted item is dropped");
        assert!(workspace.record("d").is_some(), "a new item appears");

        workspace.replace_records(vec![task("a")]);
        assert_eq!(workspace.cursor, "a", "a deleted cursor moves to the first task");
        assert_eq!(workspace.detail, "a");
        assert!(workspace.selected.is_empty());
    }
}

#[cfg(all(test, feature = "live"))]
mod link_tests {
    use super::*;

    #[test]
    fn a_link_key_finds_the_item_by_id_identifier_or_slug() {
        let record = |id: &str, scope: Option<&str>, description: &str| Record {
            item: Item { id: id.into(), title: id.into(), kind: Kind::Task, scope: scope.map(Into::into) },
            outline: None,
            description: description.into(),
            status: String::new(),
        };
        let workspace = Workspace::live(
            vec![record("a", Some("ENG-1"), "Task · fix-sync"), record("b", None, "Task · other")],
            Default::default(),
        );
        assert_eq!(workspace.resolve_link("a").as_deref(), Some("a"));
        assert_eq!(workspace.resolve_link("eng-1").as_deref(), Some("a"));
        assert_eq!(workspace.resolve_link("other").as_deref(), Some("b"));
        assert_eq!(workspace.resolve_link("no-such-thing"), None);
    }
}
