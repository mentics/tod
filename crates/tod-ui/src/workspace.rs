//! A local fixture that exercises the workspace effects without running an agent.

use std::collections::BTreeMap;
use tod_palette::{Command, Context, Effect, Item, Kind, Palette, Target};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub item: Item,
    pub outline: Option<String>,
    pub description: String,
    pub status: String,
    /// Its ticket id, already in the item's title: a link may name the item by it.
    pub ticket: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    records: std::sync::Arc<[Record]>,
    commands: Vec<Command>,
    live: bool,
    pub message: String,
    pub frequency: BTreeMap<String, u32>,
}

const COMMANDS: &[Command] = &[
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
        id: "new-item",
        label: "New item…",
        plural: None,
        aliases: "create add task ticket linear sibling",
        detail: "",
        shortcut: "N",
        target: Target::Global,
    },
    Command {
        id: "new-child-item",
        label: "New item in this one…",
        plural: None,
        aliases: "create add child task ticket linear below",
        detail: "",
        shortcut: "⇧N",
        target: Target::Global,
    },
    Command {
        id: "rename-item",
        label: "Rename this item…",
        plural: None,
        aliases: "title edit",
        detail: "",
        shortcut: "F2",
        target: Target::Global,
    },
    Command {
        id: "describe-item",
        label: "Edit this item's description…",
        plural: None,
        aliases: "details text notes",
        detail: "",
        shortcut: "D",
        target: Target::Global,
    },
    Command {
        id: "move-item",
        label: "Move this item to…",
        plural: None,
        aliases: "reparent parent place",
        detail: "",
        shortcut: "M",
        target: Target::Global,
    },
    Command {
        id: "delete-item",
        label: "Delete this item…",
        plural: None,
        aliases: "remove",
        detail: "",
        shortcut: "⌘⌫",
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
            message: String::new(),
            frequency,
        }
    }

    #[cfg(feature = "live")]
    pub fn live(records: Vec<Record>, frequency: BTreeMap<String, u32>) -> Self {
        Self {
            records: records.into(),
            commands: COMMANDS
                .iter()
                .filter(|command| matches!(
                    command.id,
                    "pause" | "resume" | "conversation" | "new-collection" | "open-collection" | "create-collection-from-selection"
                        | "new-item" | "new-child-item" | "rename-item" | "describe-item" | "move-item" | "delete-item"
                ))
                .cloned()
                .collect(),
            live: true,
            message: String::new(),
            frequency,
        }
    }

    pub fn label(&self) -> &'static str {
        "Command palette"
    }

    /// The data changed: take its records. Nothing else is kept here: the
    /// selection lives in the collection panels.
    #[cfg(feature = "live")]
    pub fn replace_records(&mut self, records: Vec<Record>) {
        self.records = records.into();
    }

    pub fn record(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|record| record.item.id == id)
    }

    pub fn collections(&self) -> impl Iterator<Item = &Record> {
        self.records
            .iter()
            .filter(|record| record.item.kind == Kind::Collection)
    }

    /// The id of the item a link's key names: its id, its ticket id
    /// or its slug (the last word of a live item's description).
    pub fn resolve_link(&self, key: &str) -> Option<String> {
        let by = |matches: &dyn Fn(&Record) -> bool| {
            self.records.iter().find(|record| matches(record)).map(|record| record.item.id.clone())
        };
        by(&|record| record.item.id == key)
            .or_else(|| by(&|record| record.ticket.as_deref().is_some_and(|ticket| ticket.eq_ignore_ascii_case(key))))
            .or_else(|| by(&|record| record.description.rsplit(" · ").next() == Some(key)))
    }

    /// The tasks, by scope then title.
    pub fn tasks(&self) -> Vec<Record> {
        let mut records: Vec<_> = self.records.iter().filter(|record| record.item.kind == Kind::Task).cloned().collect();
        records.sort_by(|left, right| left.item.scope.cmp(&right.item.scope).then_with(|| left.item.title.cmp(&right.item.title)));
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
        // What commands act on is the collection panel's selection, which the
        // caller gives; with none, no item is selected.
        let context = context.unwrap_or_default();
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

    pub fn record_use(&mut self, command: &str) {
        let uses = self.frequency.entry(command.into()).or_default();
        *uses = uses.saturating_add(1);
    }

    pub fn apply(&mut self, effect: Effect) -> Result<(), String> {
        match effect {
            Effect::Open(id) => {
                self.record(&id).ok_or("This item is no longer in the workspace.")?;
            }
            Effect::Run { command, targets } => {
                for id in &targets {
                    self.record(id).ok_or("A target is no longer in the workspace.")?;
                }
                self.message = match command {
                    "edit-collection" => return Err("This window has no collection panels.".into()),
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
            ticket: None,
        }
    }

    #[test]
    fn new_records_replace_the_old_ones() {
        let mut workspace = Workspace::live(vec![task("a"), task("b")], BTreeMap::new());
        workspace.replace_records(vec![task("a"), task("d")]);
        assert!(workspace.record("b").is_none(), "a deleted item is gone");
        assert!(workspace.record("d").is_some(), "a new item appears");
    }
}

#[cfg(all(test, feature = "live"))]
mod link_tests {
    use super::*;

    #[test]
    fn a_link_key_finds_the_item_by_id_identifier_or_slug() {
        let record = |id: &str, ticket: Option<&str>, description: &str| Record {
            item: Item { id: id.into(), title: id.into(), kind: Kind::Task, scope: None },
            outline: None,
            description: description.into(),
            status: String::new(),
            ticket: ticket.map(Into::into),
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
