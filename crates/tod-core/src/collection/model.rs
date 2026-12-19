//! Collections (`doc/redesign/collection-panel.md`): an item list chosen and
//! arranged by chips, and the saved collections views and panels name by id.
//! Pure data and rules, so the app, `tod-cli` and `tod-agentd` (the
//! Shepherd's source) read a collection the same way. Where items come from is
//! `items_of`; where collections are kept is `tod_store::saved_views`.

use serde::{Deserialize, Serialize};

use super::links::Links;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub kind: &'static str,
    pub status: &'static str,
    pub phase: Arc<str>,
    pub tags: Arc<[String]>,
    pub cost: Option<u32>,
    /// Agent turns with no known price: never in `cost`, shown beside it
    /// (`$4 + 37 unpriced`) and alone when every turn is unpriced.
    pub unpriced: u32,
    pub parent: Option<Arc<str>>,
    pub detail: Option<Arc<str>>,
    /// When it happened, in milliseconds since the epoch: an Activity entry's
    /// time (`activity`). `0` for an item that has no time of its own.
    pub at: i64,
    /// What an agent session item (`sessions`) knows beyond the common fields.
    pub session: Option<Arc<Session>>,
}

/// The fields only a running agent session has (`collection::sessions`): its
/// model and the task it works on. Its start is the item's `at`, its cost the
/// item's `cost`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub model: String,
    /// The task's id and name; the id opens it.
    pub task: Arc<str>,
    pub task_name: String,
    /// The session runs in a cloud sandbox (its lease is there; it is listed
    /// from what the supervisor syncs).
    pub cloud: bool,
}

/// `12m`, `1h 05m`, `3d 2h`: how long something has run, from `since` to `now` (ms).
pub fn running_text(since: i64, now: i64) -> String {
    if since <= 0 || now < since {
        return String::new();
    }
    let minutes = (now - since) / 60_000;
    match minutes {
        0 => "under 1m".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h {:02}m", minutes / 60, minutes % 60),
        _ => format!("{}d {}h", minutes / 1440, (minutes % 1440) / 60),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Chip {
    Tag(String),
    Kind(String),
    Text(String),
    Filter {
        field: Field,
        operator: Operator,
        value: String,
    },
    Show(Vec<Column>),
    Sort {
        field: SortField,
        descending: bool,
    },
    Group(GroupField),
    /// Nest by a relationship other than outline position: an item sits under
    /// the item it is that relationship to (`Blocked by`, `Exercises`, any
    /// type's name or reverse label). `Nest` is the same for `Part of`.
    NestBy(String),
    /// The order of the groups the `Group` chip makes, by name: those listed
    /// come first, in this order, then the rest alphabetically. Without it
    /// every group is alphabetical. Data only: the strip shows and removes it.
    GroupOrder(Vec<String>),
    Nest,
    /// A manual list (REQ-COLLECTION-01): the members are these items, by
    /// identity, in the user's order. Not a query: a new item that would match
    /// a query is not in it, and one that is gone stays listed (as unavailable)
    /// until the user removes it.
    Members(Vec<String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SortField {
    Name,
    Cost,
    /// When it happened (`Item::at`); undated items come last.
    When,
}

/// `2026-12-18 14:03` (UTC) for a time in milliseconds; empty for none.
pub fn when_text(at: i64) -> String {
    if at <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp_millis(at).map_or_else(String::new, |at| at.format("%Y-%m-%d %H:%M").to_string())
}

/// The kinds of the Activity entries (`activity`). They are opt-in: a
/// collection lists them only when one of its Item type criteria names one,
/// so the thousands of entries never crowd "All items" or a task query.
pub const ACTIVITY_KINDS: [&str; 5] = ["Edit", "Event", "Session", "Setting", "Agent session"];

/// What a lifecycle phase is called wherever it is shown: a row's Phase
/// column, the inspector, the lifecycle panel. The raw id (`pr_draft`) is
/// never shown.
pub fn phase_label(id: &str) -> String {
    match id {
        "active" => "Implement".into(),
        "verifying" => "Verify".into(),
        "pr" => "Open PR".into(),
        "pr_draft" => "PR draft".into(),
        "pr_review" => "PR review".into(),
        _ => {
            let words = id.replace('_', " ");
            let mut chars = words.chars();
            chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum GroupField {
    Kind,
    Status,
    Phase,
}

/// The heading of the items that have no value for the grouped field.
pub const NO_VALUE: &str = "No value";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Column {
    Kind,
    Status,
    Phase,
    Cost,
    Tags,
    When,
    /// An agent session's model.
    Model,
    /// How long an agent session has been running.
    Running,
    /// The task an agent session works on.
    Task,
}

impl Column {
    pub const ALL: [Self; 9] = [
        Self::Kind,
        Self::Status,
        Self::Phase,
        Self::Cost,
        Self::Tags,
        Self::When,
        Self::Model,
        Self::Running,
        Self::Task,
    ];
    /// Type and status are icons in the row's icon area, never also columns
    /// (CON-VISUAL-02), so they are not shown unless a config asks.
    pub const DEFAULT: [Self; 1] = [Self::Phase];

    /// The width a column has until the user drags it.
    pub fn default_width(self) -> f32 {
        match self {
            Self::Kind => 116.,
            Self::Status => 110.,
            Self::Phase => 100.,
            Self::Cost => 65.,
            Self::Tags => 95.,
            Self::When => 120.,
            Self::Model => 130.,
            Self::Running => 90.,
            Self::Task => 220.,
        }
    }

    /// The narrowest and widest a column is dragged to.
    pub const WIDTH_RANGE: (f32, f32) = (40., 400.);

    pub fn id(self) -> &'static str {
        match self {
            Self::Kind => "item-type",
            Self::Status => "status",
            Self::Phase => "lifecycle-phase",
            Self::Cost => "agent-cost",
            Self::Tags => "tags",
            Self::When => "when",
            Self::Model => "model",
            Self::Running => "running-time",
            Self::Task => "task",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Kind => Field::Kind.label(),
            Self::Status => Field::Status.label(),
            Self::Phase => Field::Phase.label(),
            Self::Cost => Field::Cost.label(),
            Self::Tags => "Tags",
            Self::When => "When",
            Self::Model => "Model",
            Self::Running => "Running",
            Self::Task => "Task",
        }
    }

    pub fn value(self, item: &Item) -> String {
        match self {
            Self::Kind => item.kind.into(),
            Self::Status => match status_icon(item.status) {
                Some(icon) => format!("{icon} {}", item.status),
                None => item.status.into(),
            },
            Self::Phase => phase_label(&item.phase),
            Self::Cost => cost_text(item.cost, item.unpriced),
            Self::Tags => item.tags.join(", "),
            Self::When => when_text(item.at),
            Self::Model => item.session.as_ref().map_or_else(String::new, |s| match (s.cloud, s.model.is_empty()) {
                (false, _) => s.model.clone(),
                (true, true) => "cloud".to_string(),
                (true, false) => format!("{} · cloud", s.model),
            }),
            Self::Running => match &item.session {
                Some(_) => running_text(item.at, now_ms()),
                None => String::new(),
            },
            Self::Task => item.session.as_ref().map(|s| s.task_name.clone()).unwrap_or_default(),
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        Self::ALL
            .into_iter()
            .find(|column| column.label().eq_ignore_ascii_case(&label))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Field {
    Tag,
    Kind,
    Status,
    Phase,
    Cost,
    /// A typed link to another item, from either end (`links::Links`).
    Relationship,
    Text,
    Show,
    Sort,
    Group,
    Nest,
}

impl Field {
    pub const ALL: [Self; 11] = [
        Self::Tag,
        Self::Kind,
        Self::Status,
        Self::Phase,
        Self::Cost,
        Self::Relationship,
        Self::Text,
        Self::Show,
        Self::Sort,
        Self::Group,
        Self::Nest,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tag => "Tag",
            Self::Kind => "Item type",
            Self::Status => "Status",
            Self::Phase => "Lifecycle phase",
            Self::Cost => "Agent cost",
            Self::Relationship => "Relationship",
            Self::Text => "Text",
            Self::Show => "Show",
            Self::Sort => "Sort",
            Self::Group => "Group",
            Self::Nest => "Nest",
        }
    }

    pub fn alias(self) -> Option<&'static str> {
        match self {
            Self::Sort => Some("Order"),
            Self::Show => Some("Columns"),
            _ => None,
        }
    }

    pub fn operators(self) -> &'static [Operator] {
        use Operator::*;
        match self {
            Self::Sort | Self::Group | Self::Nest => &[By],
            Self::Text => &[Contains, DoesNotContain],
            Self::Cost => &[Greater, Less, AtLeast, AtMost, Is],
            Self::Show => &[],
            _ => &[Is, IsNot],
        }
    }

    pub fn is_arrangement(self) -> bool {
        self.operators() == [Operator::By]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Operator {
    Is,
    IsNot,
    Contains,
    DoesNotContain,
    By,
    Greater,
    Less,
    AtLeast,
    AtMost,
}

impl Operator {
    pub const ALL: [Self; 9] = [
        Self::DoesNotContain,
        Self::IsNot,
        Self::Contains,
        Self::Is,
        Self::By,
        Self::Greater,
        Self::Less,
        Self::AtLeast,
        Self::AtMost,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Is => "is",
            Self::IsNot => "is not",
            Self::Contains => "contains",
            Self::DoesNotContain => "does not contain",
            Self::By => "by",
            Self::Greater => ">",
            Self::Less => "<",
            Self::AtLeast => "≥",
            Self::AtMost => "≤",
        }
    }
}

impl Chip {
    pub fn label(&self) -> String {
        match self {
            Self::Tag(tag) => format!("Tag is {tag}"),
            Self::Kind(kind) => format!("Item type is {kind}"),
            Self::Text(query) => format!("Text contains {query}"),
            Self::Filter {
                field,
                operator,
                value,
            } => format!("{} {} {value}", field.label(), operator.label()),
            Self::Show(columns) if columns.is_empty() => "Show Title".into(),
            Self::Show(columns) => format!(
                "Show {}",
                columns
                    .iter()
                    .map(|column| column.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Sort { field, descending } => format!(
                "Sort by {} {}",
                match field {
                    SortField::Name => "Name",
                    SortField::Cost => "Agent cost",
                    SortField::When => "When",
                },
                if *descending {
                    "descending"
                } else {
                    "ascending"
                },
            ),
            Self::Group(GroupField::Kind) => "Group by Item type".to_owned(),
            Self::Group(GroupField::Status) => "Group by Status".to_owned(),
            Self::Group(GroupField::Phase) => "Group by Lifecycle phase".to_owned(),
            Self::NestBy(label) => format!("Nest by {label}"),
            Self::GroupOrder(names) => format!("Group order {}", names.join(", ")),
            Self::Nest => "Nest by Part of".to_owned(),
            Self::Members(ids) => format!("Manual list of {} item{}", ids.len(), if ids.len() == 1 { "" } else { "s" }),
        }
    }

    pub fn value_start(&self) -> usize {
        match self {
            Self::Tag(_) => "Tag is ".len(),
            Self::Kind(_) => "Item type is ".len(),
            Self::Text(_) => "Text contains ".len(),
            Self::Filter {
                field, operator, ..
            } => field.label().len() + operator.label().len() + 2,
            Self::Show(_) => "Show ".len(),
            Self::Sort { .. } => "Sort by ".len(),
            Self::Group(_) => "Group by ".len(),
            Self::GroupOrder(_) => "Group order ".len(),
            Self::Nest | Self::NestBy(_) => "Nest by ".len(),
            Self::Members(_) => "Manual list of ".len(),
        }
    }

    /// Whether the chip chooses which items are shown (a criterion or a manual
    /// list), as opposed to arranging or displaying them.
    pub fn is_criterion(&self) -> bool {
        self.rank() == 0
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Show(_) => 1,
            Self::Sort { .. } => 2,
            Self::Group(_) => 3,
            Self::GroupOrder(_) => 3,
            Self::Nest | Self::NestBy(_) => 4,
            _ => 0,
        }
    }

    pub fn from_parts(field: Field, operator: Operator, value: &str) -> Option<Self> {
        let value = value.trim();
        if value.is_empty() || !field.operators().contains(&operator) {
            return None;
        }
        let normalized = value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        match (field, operator) {
            (Field::Tag, Operator::Is) => Some(Self::Tag(value.into())),
            (Field::Kind, Operator::Is) => Some(Self::Kind(value.into())),
            (Field::Text, Operator::Contains) => Some(Self::Text(value.into())),
            (Field::Sort, _) => ["name", "agent cost", "when"]
                .into_iter()
                .zip([SortField::Name, SortField::Cost, SortField::When])
                .find_map(|(name, field)| {
                    let direction = normalized.strip_prefix(name)?.trim();
                    let descending = match direction {
                        "" | "asc" | "ascending" => false,
                        "desc" | "descending" => true,
                        _ => return None,
                    };
                    Some(Self::Sort { field, descending })
                }),
            (Field::Group, _) => match normalized.as_str() {
                "item type" | "type" => Some(Self::Group(GroupField::Kind)),
                "status" => Some(Self::Group(GroupField::Status)),
                "lifecycle phase" | "phase" => Some(Self::Group(GroupField::Phase)),
                _ => None,
            },
            (Field::Nest, _) if normalized == "part of" => Some(Self::Nest),
            (Field::Nest, _) => Some(Self::NestBy(value.split_whitespace().collect::<Vec<_>>().join(" "))),
            (Field::Cost, _) if value.parse::<u32>().is_err() => None,
            _ => Some(Self::Filter {
                field,
                operator,
                value: value.into(),
            }),
        }
    }
}

fn matches_text(item: &Item, query: &str) -> bool {
    let query = query.to_lowercase();
    item.name.to_lowercase().contains(&query) || item.id.to_lowercase().contains(&query)
}

fn matches_filter(
    item: &Item,
    links: &Links,
    names: &std::collections::HashMap<&str, &str>,
    field: Field,
    operator: Operator,
    value: &str,
) -> bool {
    if field == Field::Relationship {
        let linked = links.matches(&item.id, value, |other| names.get(other).copied());
        return linked ^ matches!(operator, Operator::IsNot);
    }
    if field == Field::Cost {
        return item.cost.zip(value.parse::<u32>().ok()).is_some_and(
            |(cost, value)| match operator {
                Operator::Greater => cost > value,
                Operator::Less => cost < value,
                Operator::AtLeast => cost >= value,
                Operator::AtMost => cost <= value,
                _ => cost == value,
            },
        );
    }
    // "Status is A, B": any of the values.
    let any = |own: &str| value.split(", ").any(|one| own.eq_ignore_ascii_case(one.trim()));
    let matches = match field {
        Field::Tag => item.tags.iter().any(|tag| any(tag)),
        Field::Kind => any(item.kind),
        Field::Status => any(item.status),
        // The id or the label a row shows for it.
        Field::Phase => any(&item.phase) || any(&phase_label(&item.phase)),
        Field::Text => matches_text(item, value),
        _ => return true,
    };
    matches ^ matches!(operator, Operator::IsNot | Operator::DoesNotContain)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// What views and panels name it by; never changes once made.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "deserialize_chips")]
    pub chips: Vec<Chip>,
}

/// Read a collection's chips, dropping the `Widths` chip older rows carry:
/// column widths belong to a slot of a view, not to the collection, so they
/// are not migrated and never written back.
pub fn chips_from_value(value: serde_json::Value) -> Result<Vec<Chip>, serde_json::Error> {
    let serde_json::Value::Array(items) = value else {
        return serde_json::from_value(value);
    };
    items
        .into_iter()
        .filter(|chip| !chip.as_object().is_some_and(|object| object.len() == 1 && object.contains_key("Widths")))
        .map(serde_json::from_value)
        .collect()
}

fn deserialize_chips<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Chip>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    chips_from_value(value).map_err(serde::de::Error::custom)
}

/// The saved collections of a data root, as the user's file has them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Configs {
    pub collections: Vec<Config>,
}


impl Configs {
    pub fn get(&self, id: &str) -> Option<&Config> {
        self.collections.iter().find(|config| config.id == id)
    }

    /// Put `config` in place of the one with its id.
    pub fn put(&mut self, config: Config) {
        match self.collections.iter_mut().find(|own| own.id == config.id) {
            Some(own) => *own = config,
            None => self.collections.push(config),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "Design work".into(),
            chips: vec![
                Chip::Tag("Design".into()),
                Chip::Sort {
                    field: SortField::Name,
                    descending: false,
                },
                Chip::Group(GroupField::Kind),
            ],
        }
    }
}

impl Config {
    /// The chips the strip shows, in order.
    pub fn shown(&self) -> impl Iterator<Item = &Chip> {
        self.chips.iter()
    }

    /// How many chips the strip shows.
    pub fn shown_len(&self) -> usize {
        self.chips.len()
    }

    /// The members of a manual list, in order; `None` for a query.
    pub fn members(&self) -> Option<&[String]> {
        self.chips.iter().find_map(|chip| match chip {
            Chip::Members(ids) => Some(ids.as_slice()),
            _ => None,
        })
    }

    /// A manual list holding `ids`, in that order, with no other criteria.
    pub fn manual(id: impl Into<String>, name: impl Into<String>, ids: Vec<String>) -> Self {
        Self { id: id.into(), name: name.into(), chips: vec![Chip::Members(dedup(ids))] }
    }

    /// The same list with its members changed by `change`, the arrangement
    /// chips kept. Starts a list when this is a query: the query's criteria are
    /// dropped, since a list's membership is chosen, not found.
    pub fn with_members(&self, change: impl FnOnce(&mut Vec<String>)) -> Self {
        let mut config = self.clone();
        if config.members().is_none() {
            config.chips.retain(|chip| chip.rank() > 0);
            config.chips.insert(0, Chip::Members(Vec::new()));
        }
        if let Some(Chip::Members(ids)) = config.chips.iter_mut().find(|chip| matches!(chip, Chip::Members(_))) {
            change(ids);
            *ids = dedup(std::mem::take(ids));
        }
        config
    }

    /// Members no item has any more: shown in the editor to be removed.
    pub fn unavailable<'a>(&'a self, items: &[Item]) -> Vec<&'a str> {
        self.members()
            .unwrap_or_default()
            .iter()
            .filter(|id| !items.iter().any(|item| item.id.as_ref() == id.as_str()))
            .map(String::as_str)
            .collect()
    }

    pub fn columns(&self) -> &[Column] {
        self.chips
            .iter()
            .find_map(|chip| match chip {
                Chip::Show(columns) => Some(columns.as_slice()),
                _ => None,
            })
            .unwrap_or(&Column::DEFAULT)
    }

    pub fn apply(&mut self, original: Option<usize>, chip: Chip) -> usize {
        let mut index = original.unwrap_or(self.chips.len());
        if let Some(original) = original {
            self.chips.remove(original);
        }
        if chip.rank() > 0
            && let Some(existing) = self
                .chips
                .iter()
                .position(|other| other.rank() == chip.rank())
        {
            self.chips.remove(existing);
            if existing < index {
                index -= 1;
            }
        }
        self.chips.insert(index.min(self.chips.len()), chip.clone());
        self.chips.sort_by_key(Chip::rank);
        if chip.rank() > 0 {
            self.chips.iter().position(|other| *other == chip).unwrap()
        } else {
            index.min(
                self.chips
                    .iter()
                    .take_while(|other| other.rank() == 0)
                    .count()
                    - 1,
            )
        }
    }
}

fn dedup(ids: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RowKey {
    Group(String),
    /// An item's first placement (and the only one of most items).
    Item(Arc<str>),
    /// A further placement of an item that has several parents (Nest by a
    /// relationship): `path` is the ancestry it is shown under, so the row
    /// has a key and an element id of its own. Every row below such a
    /// placement is `Placed` too.
    Placed { path: Arc<str>, id: Arc<str> },
}

impl RowKey {
    pub fn item(id: impl Into<Arc<str>>) -> Self {
        Self::Item(id.into())
    }

    /// The item this row shows, whichever placement it is.
    pub fn item_id(&self) -> Option<&Arc<str>> {
        match self {
            Self::Item(id) | Self::Placed { id, .. } => Some(id),
            Self::Group(_) => None,
        }
    }

    /// What marking the row marks: the item itself (so a mark shows on every
    /// placement), or the group heading.
    pub fn mark_key(&self) -> Self {
        match self.item_id() {
            Some(id) => Self::Item(id.clone()),
            None => self.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub key: RowKey,
    pub name: String,
    /// A group heading's member count.
    pub count: Option<usize>,
    pub item: Option<Item>,
    pub depth: usize,
    pub expandable: bool,
    /// What tells this row from another with the same name (the parent's
    /// name, its tags, then the end of its id): only when the rows shown
    /// share a name, since items may share a title (several lessons give the
    /// same summary) and must not read as one item loaded twice.
    pub qualifier: Option<String>,
}

/// The rows `config` makes of `items`, with no links known: a **Relationship**
/// criterion then selects nothing. Collections that can have one use `rows_in`.
pub fn rows(items: &[Item], config: &Config, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
    rows_in(items, &Links::default(), config, collapsed)
}

/// The rows `config` makes of `items`, `links` being the typed links between
/// them (`links::Links`).
pub fn rows_in(items: &[Item], links: &Links, config: &Config, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
    let names: std::collections::HashMap<&str, &str> =
        items.iter().map(|item| (item.id.as_ref(), item.name.as_ref())).collect();
    // Activity entries are listed only by a collection that names their type.
    let names_activity = config.chips.iter().any(|chip| match chip {
        Chip::Kind(kind) => ACTIVITY_KINDS.iter().any(|own| kind.split(", ").any(|one| own.eq_ignore_ascii_case(one.trim()))),
        Chip::Filter { field: Field::Kind, operator: Operator::Is, value } => {
            ACTIVITY_KINDS.iter().any(|own| value.split(", ").any(|one| own.eq_ignore_ascii_case(one.trim())))
        }
        _ => false,
    });
    let matches = |item: &&Item| {
        (names_activity || !ACTIVITY_KINDS.contains(&item.kind))
            && config.chips.iter().all(|chip| match chip {
            Chip::Tag(tag) => item.tags.iter().any(|name| name.eq_ignore_ascii_case(tag)),
            Chip::Kind(kind) => item.kind.eq_ignore_ascii_case(kind),
            Chip::Text(query) => matches_text(item, query),
            Chip::Members(ids) => ids.iter().any(|id| id.as_str() == item.id.as_ref()),
            Chip::Filter {
                field,
                operator,
                value,
            } => matches_filter(item, links, &names, *field, *operator, value),
            _ => true,
        })
    };
    let group_field = config.chips.iter().find_map(|chip| match chip {
        Chip::Group(field) => Some(*field),
        _ => None,
    });
    let sorted = config.chips.iter().find_map(|chip| match chip {
        Chip::Sort { field, descending } => Some((*field, *descending)),
        _ => None,
    });
    // A manual list is in the user's order unless a Sort chip says otherwise.
    let manual = if sorted.is_none() { config.members() } else { None };
    let (sort_field, descending) = sorted.unwrap_or((SortField::Name, false));
    let nesting = config.chips.iter().find_map(|chip| match chip {
        Chip::Nest => Some(None),
        Chip::NestBy(label) => Some(Some(label.as_str())),
        _ => None,
    });
    let nest = nesting.is_some();
    let mut buckets = BTreeMap::<String, Vec<&Item>>::new();
    for item in items.iter().filter(matches) {
        let group = match group_field {
            Some(GroupField::Kind) => item.kind.to_string(),
            Some(GroupField::Status) => item.status.to_string(),
            Some(GroupField::Phase) => if item.phase.is_empty() { String::new() } else { phase_label(&item.phase) },
            None => String::new(),
        };
        let group = if group_field.is_some() && group.is_empty() { NO_VALUE.to_string() } else { group };
        buckets.entry(group).or_default().push(item);
    }

    // Alphabetical, unless a `GroupOrder` chip names some groups first.
    let mut buckets: Vec<(String, Vec<&Item>)> = buckets.into_iter().collect();
    if let Some(order) = config.chips.iter().find_map(|chip| match chip {
        Chip::GroupOrder(names) => Some(names),
        _ => None,
    }) {
        buckets.sort_by_key(|(group, _)| {
            order.iter().position(|name| name.trim().eq_ignore_ascii_case(group)).unwrap_or(usize::MAX)
        });
    }
    let mut output = Vec::new();
    for (group, mut members) in buckets {
        members.sort_by(|a, b| {
            if let Some(order) = manual {
                let at = |item: &Item| order.iter().position(|id| id.as_str() == item.id.as_ref());
                return at(a).cmp(&at(b));
            }
            let by_name = a.name.cmp(&b.name);
            let order = match sort_field {
                SortField::Name => by_name,
                SortField::Cost => match (a.cost, b.cost) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (None, Some(_)) => return std::cmp::Ordering::Greater,
                    (Some(_), None) => return std::cmp::Ordering::Less,
                    _ => by_name,
                },
                // Newest first is "descending"; an undated item is last either way.
                SortField::When => match (a.at, b.at) {
                    (0, 0) => by_name,
                    (0, _) => return std::cmp::Ordering::Greater,
                    (_, 0) => return std::cmp::Ordering::Less,
                    (a, b) => a.cmp(&b),
                },
            };
            (if descending { order.reverse() } else { order }).then(by_name)
        });
        if group_field.is_some() {
            let key = RowKey::Group(group.clone());
            let open = !collapsed.contains(&key);
            output.push(Row {
                key,
                name: group.clone(),
                count: Some(members.len()),
                item: None,
                depth: 0,
                expandable: true,
                qualifier: None,
            });
            if !open {
                continue;
            }
        }
        // The items each one sits under: the outline parent, or every item
        // (in the group's order) it is the chosen relationship to; it shows
        // once under each, the first being its primary placement. A parent
        // outside the group is no parent here, so the child is at the group's
        // top level; a cycle is entered at its first member and stopped
        // before a row repeats in its own ancestry.
        let parents = if nest { parents_in(&members, links, nesting.flatten()) } else { HashMap::new() };
        let mut reached = BTreeSet::new();
        for item in members
            .iter()
            .filter(|item| !parents.contains_key(&item.id))
            .chain(&members)
        {
            if reached.contains(&item.id) {
                continue;
            }
            append_row(
                *item,
                &members,
                &parents,
                &Placement { depth: 0, visible: true, primary: true, ancestry: Vec::new() },
                collapsed,
                &mut reached,
                &mut output,
            );
        }
    }
    qualify_same_names(&mut output, &names);
    output
}

/// Give the rows that share a name something that tells them apart.
fn qualify_same_names(rows: &mut [Row], names: &std::collections::HashMap<&str, &str>) {
    let mut shared = std::collections::HashMap::<String, usize>::new();
    for row in rows.iter().filter(|row| row.item.is_some()) {
        *shared.entry(row.name.clone()).or_default() += 1;
    }
    shared.retain(|_, count| *count > 1);
    if shared.is_empty() {
        return;
    }
    for row in rows.iter_mut().filter(|row| shared.contains_key(&row.name)) {
        let Some(item) = &row.item else { continue };
        let own = item
            .parent
            .as_deref()
            .and_then(|parent| names.get(parent).copied())
            .map(str::to_owned)
            .or_else(|| (!item.tags.is_empty()).then(|| item.tags.join(" · ")));
        row.qualifier = own;
    }
    // Still alike: the end of the id is the one thing that is not.
    let mut alike = std::collections::HashMap::<(String, Option<String>), usize>::new();
    for row in rows.iter().filter(|row| row.qualifier.is_some() || shared.contains_key(&row.name)) {
        *alike.entry((row.name.clone(), row.qualifier.clone())).or_default() += 1;
    }
    for row in rows.iter_mut().filter(|row| shared.contains_key(&row.name)) {
        if alike.get(&(row.name.clone(), row.qualifier.clone())).copied().unwrap_or(0) > 1
            && let Some(item) = &row.item
        {
            let id = item.id.rsplit(':').next().unwrap_or(&item.id);
            let tail: String = id.chars().take(6).collect();
            row.qualifier = Some(match row.qualifier.take() {
                Some(own) => format!("{own} · {tail}"),
                None => tail,
            });
        }
    }
}

/// Who sits under whom among `members`: `child id -> parent ids` in the
/// group's order, only parents that are themselves members. `by` is a
/// relationship label (read from the child's end), `None` the outline's
/// `Part of` (one parent).
fn parents_in(members: &[&Item], links: &Links, by: Option<&str>) -> HashMap<Arc<str>, Vec<Arc<str>>> {
    let ids: BTreeSet<&str> = members.iter().map(|item| item.id.as_ref()).collect();
    let mut out = HashMap::new();
    for item in members {
        let mut found: Vec<Arc<str>> = match by {
            None => item.parent.iter().cloned().collect(),
            Some(label) => links
                .edges(&item.id)
                .iter()
                .filter(|edge| edge.label.eq_ignore_ascii_case(label))
                .map(|edge| edge.other.clone())
                .collect(),
        };
        found.retain(|parent| ids.contains(parent.as_ref()) && parent.as_ref() != item.id.as_ref());
        // The group's order, so the first is the same one every time.
        found.sort_by_key(|parent| members.iter().position(|m| m.id == *parent));
        found.dedup();
        if !found.is_empty() {
            out.insert(item.id.clone(), found);
        }
    }
    out
}

/// Where a row is being placed in the tree.
struct Placement {
    depth: usize,
    visible: bool,
    /// Every step from the top is its item's first parent: the row keeps the
    /// plain item key.
    primary: bool,
    /// The ids above this row.
    ancestry: Vec<Arc<str>>,
}

fn append_row(
    item: &Item,
    members: &[&Item],
    parents: &HashMap<Arc<str>, Vec<Arc<str>>>,
    at: &Placement,
    collapsed: &BTreeSet<RowKey>,
    reached: &mut BTreeSet<Arc<str>>,
    output: &mut Vec<Row>,
) {
    if at.ancestry.contains(&item.id) {
        return;
    }
    reached.insert(item.id.clone());
    let key = if at.primary {
        RowKey::item(item.id.clone())
    } else {
        RowKey::Placed { path: at.ancestry.join("/").into(), id: item.id.clone() }
    };
    let descendants: Vec<_> = members
        .iter()
        .filter(|child| parents.get(&child.id).is_some_and(|all| all.contains(&item.id)))
        .collect();
    let expanded = at.visible && !collapsed.contains(&key);
    if at.visible {
        output.push(Row {
            key,
            name: item.name.to_string(),
            count: None,
            item: Some(item.clone()),
            depth: at.depth,
            expandable: !descendants.is_empty(),
            qualifier: None,
        });
    }
    let mut ancestry = at.ancestry.clone();
    ancestry.push(item.id.clone());
    for child in descendants {
        let first = parents.get(&child.id).and_then(|all| all.first()) == Some(&item.id);
        append_row(
            child,
            members,
            parents,
            &Placement { depth: at.depth + 1, visible: expanded, primary: at.primary && first, ancestry: ancestry.clone() },
            collapsed,
            reached,
            output,
        );
    }
}

pub fn visible_outline(rows: &[Row], collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
    let mut hidden_below = None;
    rows.iter()
        .filter(|row| {
            if hidden_below.is_some_and(|depth| row.depth > depth) {
                return false;
            }
            hidden_below = collapsed.contains(&row.key).then_some(row.depth);
            true
        })
        .cloned()
        .collect()
}


/// Each status's icon (`doc/redesign/visual-language.md`, CON-VISUAL-02): a
/// shape of its own, so colour is never the only signal. The name goes with it.
pub const STATUS_ICONS: [(&str, &str); 25] = [
    ("Working", "◐"),
    ("Needs a decision", "?⃝"),
    ("Ready for you", "✓⃞"),
    ("Planning", "☰"),
    ("Waiting", "◷"),
    ("Done", "✔"),
    ("Failed", "⊗"),
    ("Stopped", "⊘"),
    ("Stalled", "◌!"),
    ("Not started", "○"),
    ("Paused", "Ⅱ"),
    ("Deferred", "⏲"),
    // Self-improvement items (`tod_core::self_improvement::items`).
    ("New", "✦"),
    ("Grouped", "▤"),
    ("Applied", "⎇"),
    ("Declined", "✕"),
    ("Open", "✧"),
    ("Addressed", "⌥"),
    ("Resolved", "☑"),
    ("Confirmed", "⊕"),
    ("No effect", "⊖"),
    ("Regressed", "▼"),
    ("Watching", "◉"),
    ("Alert", "▲"),
    ("Closed", "▣"),
];

/// The icon for `status`, if it has one.
pub fn status_icon(status: &str) -> Option<&'static str> {
    STATUS_ICONS.iter().find(|(name, _)| name.eq_ignore_ascii_case(status)).map(|(_, icon)| *icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_and_arrangement_order() {
        let mut config = Config::default();
        config.apply(None, Chip::Nest);
        let index = config.apply(
            None,
            Chip::from_parts(Field::Sort, Operator::By, "Agent cost desc").unwrap(),
        );
        assert_eq!(index, 1);
        assert_eq!(
            config.chips.iter().map(Chip::label).collect::<Vec<_>>(),
            [
                "Tag is Design",
                "Sort by Agent cost descending",
                "Group by Item type",
                "Nest by Part of"
            ]
        );
    }

    fn item(id: &str, name: &str) -> Item {
        Item {
            id: id.into(),
            name: name.into(),
            kind: "Task",
            status: "",
            phase: "".into(),
            tags: Arc::from(["Design".to_string()]),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: None,
            detail: None,
        }
    }

    fn ids(items: &[Item], config: &Config) -> Vec<String> {
        rows(items, config, &BTreeSet::new()).into_iter().filter_map(|row| row.item.map(|i| i.id.to_string())).collect()
    }

    #[test]
    fn a_manual_list_is_its_members_in_the_users_order() {
        let items = [item("a", "Alpha"), item("b", "Beta"), item("c", "Gamma")];
        let list = Config::manual("l", "Packet", vec!["c".into(), "a".into(), "c".into()]);
        assert_eq!(list.members().unwrap(), ["c", "a"], "a member is listed once");
        assert_eq!(ids(&items, &list), ["c", "a"], "b matches no criterion and is no member");
        // A sort chip overrides the order; membership is untouched.
        let mut sorted = list.clone();
        sorted.apply(None, Chip::Sort { field: SortField::Name, descending: false });
        assert_eq!(ids(&items, &sorted), ["a", "c"]);
    }

    #[test]
    fn changing_members_starts_a_list_from_a_query_and_keeps_arrangement() {
        let list = Config::default().with_members(|ids| ids.push("a".into()));
        assert_eq!(list.members().unwrap(), ["a"]);
        assert!(!list.chips.iter().any(|chip| matches!(chip, Chip::Tag(_))), "the query's criteria are not kept");
        assert!(list.chips.iter().any(|chip| matches!(chip, Chip::Group(_))), "the arrangement is");
        let items = [item("a", "Alpha")];
        let gone = list.with_members(|ids| ids.push("zzz".into()));
        assert_eq!(gone.unavailable(&items), ["zzz"]);
        // It survives storage as the saved collection's chips.
        let stored = serde_json::to_value(&gone).unwrap();
        assert_eq!(serde_json::from_value::<Config>(stored).unwrap(), gone);
    }

    fn dated(id: &str, kind: &'static str, at: i64) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            kind,
            status: "Applied",
            phase: "".into(),
            tags: Arc::from(["User".to_string()]),
            cost: None,
            unpriced: 0,
            session: None,
            at,
            parent: None,
            detail: None,
        }
    }

    #[test]
    fn activity_is_listed_only_by_a_collection_that_names_its_type_and_sorts_newest_first() {
        let items = [dated("old", "Edit", 1_000), dated("new", "Event", 3_000), dated("mid", "Edit", 2_000), dated("undated", "Edit", 0), dated("task", "Task", 0)];
        let names = |config: &Config| rows(&items, config, &BTreeSet::new()).into_iter().map(|row| row.name).collect::<Vec<_>>();
        let everything = Config { id: String::new(), name: String::new(), chips: Vec::new() };
        assert_eq!(names(&everything), ["task"], "activity never crowds an ordinary collection");
        let activity = Config {
            id: String::new(),
            name: String::new(),
            chips: vec![
                Chip::Filter { field: Field::Kind, operator: Operator::Is, value: "Edit, Event".into() },
                Chip::Sort { field: SortField::When, descending: true },
            ],
        };
        assert_eq!(names(&activity), ["new", "mid", "old", "undated"], "newest first, undated last");
        let oldest = Config { chips: vec![Chip::Kind("Edit".into()), Chip::Sort { field: SortField::When, descending: false }], ..activity.clone() };
        assert_eq!(names(&oldest), ["old", "mid", "undated"]);
        let by_who = Config { chips: vec![Chip::Kind("Edit".into()), Chip::Tag("Agent".into())], ..activity };
        assert!(names(&by_who).is_empty(), "who is a tag a chip filters on");
        assert_eq!(Chip::from_parts(Field::Sort, Operator::By, "When descending"), Some(Chip::Sort { field: SortField::When, descending: true }));
        assert_eq!(Column::When.value(&items[0]), "1970-01-01 00:00");
    }

    #[test]
    fn a_group_order_chip_puts_the_named_groups_first_and_the_rest_alphabetical() {
        let mut items = [item("a", "A"), item("b", "B"), item("c", "C"), item("d", "D")];
        items[0].status = "Done";
        items[1].status = "Needs a decision";
        items[2].status = "Working";
        items[3].status = "Zzz";
        let groups = |config: &Config| {
            rows(&items, config, &BTreeSet::new()).into_iter().filter(|r| r.item.is_none()).map(|r| r.name).collect::<Vec<_>>()
        };
        let mut config = Config { id: "t".into(), name: "T".into(), chips: vec![Chip::Group(GroupField::Status)] };
        assert_eq!(groups(&config), ["Done", "Needs a decision", "Working", "Zzz"]);
        config.chips.push(Chip::GroupOrder(vec!["needs a decision".into(), "Working".into(), "Done".into()]));
        assert_eq!(groups(&config), ["Needs a decision", "Working", "Done", "Zzz"]);
        let stored = serde_json::to_value(&config).unwrap();
        assert_eq!(serde_json::from_value::<Config>(stored).unwrap(), config);
    }

    #[test]
    fn a_stored_widths_chip_is_dropped_on_read_and_never_written() {
        let stored = serde_json::json!({
            "id": "a", "name": "A",
            "chips": [{"Tag": "Design"}, {"Widths": [["Cost", 120]]}, "Nest"]
        });
        let config: Config = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(config.chips, vec![Chip::Tag("Design".into()), Chip::Nest]);
        assert_eq!(chips_from_value(stored["chips"].clone()).unwrap(), config.chips);
        assert!(!serde_json::to_string(&config).unwrap().contains("Widths"));
    }

    #[test]
    fn a_filter_matches_any_of_its_values() {
        let item = Item {
            id: "a".into(),
            name: "A".into(),
            kind: "Task",
            status: "Ready for you",
            phase: "".into(),
            tags: Arc::from([]),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: None,
            detail: None,
        };
        let config = |value: &str| Config {
            id: String::new(),
            name: String::new(),
            chips: vec![Chip::Filter { field: Field::Status, operator: Operator::Is, value: value.into() }],
        };
        let hit = |c: &Config| rows(std::slice::from_ref(&item), c, &BTreeSet::new()).iter().any(|r| r.item.is_some());
        assert!(hit(&config("Needs a decision, Ready for you")));
        assert!(!hit(&config("Stalled")));
    }

    #[test]
    fn no_two_statuses_share_an_icon() {
        let mut icons: Vec<&str> = STATUS_ICONS.iter().map(|(_, icon)| *icon).collect();
        icons.sort();
        icons.dedup();
        assert_eq!(icons.len(), STATUS_ICONS.len());
    }

    #[test]
    fn a_phase_is_named_by_its_label_not_its_id() {
        assert_eq!(phase_label("pr_draft"), "PR draft");
        assert_eq!(phase_label("active"), "Implement");
        assert_eq!(phase_label("planning"), "Planning");
        assert_eq!(phase_label("some_new_phase"), "Some new phase");
        assert_eq!(phase_label(""), "");
    }

    fn lesson(id: &str, name: &str, tags: &[&str]) -> Item {
        Item {
            id: id.into(),
            name: name.into(),
            kind: "Lesson",
            status: "New",
            phase: "".into(),
            tags: tags.iter().map(|tag| tag.to_string()).collect::<Vec<_>>().into(),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: None,
            detail: None,
        }
    }

    #[test]
    fn rows_that_share_a_name_say_what_tells_them_apart() {
        let items = vec![
            lesson("lesson:aaaaaa-1", "Same title", &["send_back"]),
            lesson("lesson:bbbbbb-2", "Same title", &["triage"]),
            lesson("lesson:cccccc-3", "Same title", &["triage"]),
            lesson("lesson:dddddd-4", "Alone", &["triage"]),
        ];
        let config = Config { id: "x".into(), name: "x".into(), chips: vec![] };
        let rows = rows(&items, &config, &BTreeSet::new());
        let qualifier = |name: &str| rows.iter().filter(|row| row.name == name).map(|row| row.qualifier.clone()).collect::<Vec<_>>();
        assert_eq!(qualifier("Alone"), [None], "a name nobody shares needs none");
        let same = qualifier("Same title");
        assert!(same.iter().all(Option::is_some));
        assert_eq!(same.iter().collect::<BTreeSet<_>>().len(), 3, "each is told apart: {same:?}");
    }
}

/// An item's cost cell: whole dollars, `$4 + 37 unpriced` when some turns have
/// no known price, `37 unpriced turns` when all do, blank when nothing was recorded.
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub fn cost_text(cost: Option<u32>, unpriced: u32) -> String {
    match (cost, unpriced) {
        (None, 0) => String::new(),
        (None, n) => format!("{n} unpriced turn{}", if n == 1 { "" } else { "s" }),
        (Some(c), 0) => format!("${c}"),
        (Some(c), n) => format!("${c} + {n} unpriced"),
    }
}
