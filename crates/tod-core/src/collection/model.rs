//! Collections (`doc/redesign/collection-panel.md`): an item list chosen and
//! arranged by chips, and the saved collections views and panels name by id.
//! Pure data and rules, so the app, `tod-cli` and `tod-agentd` (the
//! Shepherd's source) read a collection the same way. Where items come from is
//! `items_of`; where collections are kept is `tod_store::saved_views`.

use serde::{Deserialize, Serialize};

use super::links::Links;
use std::{
    collections::{BTreeMap, BTreeSet},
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
    Nest,
    /// The widths the user dragged columns to, in points (saved with the
    /// config). Not a criterion: the chip strip never shows it, and it always
    /// sits last.
    Widths(Vec<(Column, u32)>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SortField {
    Name,
    Cost,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum GroupField {
    Kind,
    Status,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Column {
    Kind,
    Status,
    Phase,
    Cost,
    Tags,
}

impl Column {
    pub const ALL: [Self; 5] = [
        Self::Kind,
        Self::Status,
        Self::Phase,
        Self::Cost,
        Self::Tags,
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
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Kind => Field::Kind.label(),
            Self::Status => Field::Status.label(),
            Self::Phase => Field::Phase.label(),
            Self::Cost => Field::Cost.label(),
            Self::Tags => "Tags",
        }
    }

    pub fn value(self, item: &Item) -> String {
        match self {
            Self::Kind => item.kind.into(),
            Self::Status => match status_icon(item.status) {
                Some(icon) => format!("{icon} {}", item.status),
                None => item.status.into(),
            },
            Self::Phase => item.phase.to_string(),
            Self::Cost => cost_text(item.cost, item.unpriced),
            Self::Tags => item.tags.join(", "),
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
                if *field == SortField::Name {
                    "Name"
                } else {
                    "Agent cost"
                },
                if *descending {
                    "descending"
                } else {
                    "ascending"
                },
            ),
            Self::Group(GroupField::Kind) => "Group by Item type".to_owned(),
            Self::Group(GroupField::Status) => "Group by Status".to_owned(),
            Self::Nest => "Nest by Part of".to_owned(),
            Self::Widths(_) => "Column widths".to_owned(),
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
            Self::Nest => "Nest by ".len(),
            Self::Widths(_) => 0,
        }
    }

    /// Whether the chip strip shows it (a criterion or an arrangement).
    pub fn is_shown(&self) -> bool {
        !matches!(self, Self::Widths(_))
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Show(_) => 1,
            Self::Sort { .. } => 2,
            Self::Group(_) => 3,
            Self::Nest => 4,
            Self::Widths(_) => 5,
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
            (Field::Sort, _) => ["name", "agent cost"]
                .into_iter()
                .zip([SortField::Name, SortField::Cost])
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
                _ => None,
            },
            (Field::Nest, _) => (normalized == "part of").then_some(Self::Nest),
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
        Field::Phase => any(&item.phase),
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
    pub chips: Vec<Chip>,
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
    /// The chips the strip shows, in order (the stored widths are not one).
    pub fn shown(&self) -> impl Iterator<Item = &Chip> {
        self.chips.iter().filter(|chip| chip.is_shown())
    }

    /// How many chips the strip shows.
    pub fn shown_len(&self) -> usize {
        self.shown().count()
    }

    /// `column`'s width: what the user dragged it to, else its default.
    pub fn width(&self, column: Column) -> f32 {
        self.chips
            .iter()
            .find_map(|chip| match chip {
                Chip::Widths(widths) => widths.iter().find(|(own, _)| *own == column).map(|(_, w)| *w as f32),
                _ => None,
            })
            .unwrap_or_else(|| column.default_width())
    }

    /// Set `column`'s width (clamped); back to the default removes it.
    pub fn set_width(&mut self, column: Column, width: f32) {
        let (min, max) = Column::WIDTH_RANGE;
        let width = width.clamp(min, max).round() as u32;
        let mut widths: Vec<(Column, u32)> = self
            .chips
            .iter()
            .find_map(|chip| match chip {
                Chip::Widths(widths) => Some(widths.clone()),
                _ => None,
            })
            .unwrap_or_default();
        widths.retain(|(own, _)| *own != column);
        if width as f32 != column.default_width() {
            widths.push((column, width));
        }
        self.chips.retain(|chip| chip.is_shown());
        if !widths.is_empty() {
            self.chips.push(Chip::Widths(widths));
        }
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

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RowKey {
    Group(String),
    Item(Arc<str>),
}

impl RowKey {
    pub fn item(id: impl Into<Arc<str>>) -> Self {
        Self::Item(id.into())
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
    let matches = |item: &&Item| {
        config.chips.iter().all(|chip| match chip {
            Chip::Tag(tag) => item.tags.iter().any(|name| name.eq_ignore_ascii_case(tag)),
            Chip::Kind(kind) => item.kind.eq_ignore_ascii_case(kind),
            Chip::Text(query) => matches_text(item, query),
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
    let (sort_field, descending) = config
        .chips
        .iter()
        .find_map(|chip| match chip {
            Chip::Sort { field, descending } => Some((*field, *descending)),
            _ => None,
        })
        .unwrap_or((SortField::Name, false));
    let nest = config.chips.contains(&Chip::Nest);
    let mut buckets = BTreeMap::<&str, Vec<&Item>>::new();
    for item in items.iter().filter(matches) {
        let group = match group_field {
            Some(GroupField::Kind) => item.kind,
            Some(GroupField::Status) => item.status,
            None => "",
        };
        buckets.entry(group).or_default().push(item);
    }

    let mut output = Vec::new();
    for (group, mut members) in buckets {
        members.sort_by(|a, b| {
            let by_name = a.name.cmp(&b.name);
            let order = match sort_field {
                SortField::Name => by_name,
                SortField::Cost => match (a.cost, b.cost) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    (None, Some(_)) => return std::cmp::Ordering::Greater,
                    (Some(_), None) => return std::cmp::Ordering::Less,
                    _ => by_name,
                },
            };
            (if descending { order.reverse() } else { order }).then(by_name)
        });
        if group_field.is_some() {
            let key = RowKey::Group(group.to_owned());
            let open = !collapsed.contains(&key);
            output.push(Row {
                key,
                name: group.to_owned(),
                count: Some(members.len()),
                item: None,
                depth: 0,
                expandable: true,
            });
            if !open {
                continue;
            }
        }
        let mut visited = BTreeSet::new();
        for item in members
            .iter()
            .filter(|item| {
                !nest
                    || !members
                        .iter()
                        .any(|parent| item.parent.as_ref() == Some(&parent.id))
            })
            .chain(&members)
        {
            append_row(
                *item,
                if nest { &members } else { &[] },
                0,
                true,
                collapsed,
                &mut visited,
                &mut output,
            );
        }
    }
    output
}

fn append_row(
    item: &Item,
    members: &[&Item],
    depth: usize,
    visible: bool,
    collapsed: &BTreeSet<RowKey>,
    visited: &mut BTreeSet<Arc<str>>,
    output: &mut Vec<Row>,
) {
    if !visited.insert(item.id.clone()) {
        return;
    }
    let key = RowKey::item(item.id.clone());
    let descendants: Vec<_> = members
        .iter()
        .filter(|child| child.parent.as_ref() == Some(&item.id))
        .collect();
    let expanded = visible && !collapsed.contains(&key);
    if visible {
        output.push(Row {
            key,
            name: item.name.to_string(),
            count: None,
            item: Some(item.clone()),
            depth,
            expandable: !descendants.is_empty(),
        });
    }
    for child in descendants {
        append_row(
            *child,
            members,
            depth + 1,
            expanded,
            collapsed,
            visited,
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

    #[test]
    fn widths_are_saved_with_the_config_and_are_not_criteria() {
        let mut config = Config::default();
        let shown = config.shown_len();
        assert_eq!(config.width(Column::Cost), 65.);
        config.set_width(Column::Cost, 120.);
        config.set_width(Column::Phase, 9000.);
        assert_eq!(config.width(Column::Cost), 120.);
        assert_eq!(config.width(Column::Phase), Column::WIDTH_RANGE.1);
        assert_eq!(config.shown_len(), shown, "the strip does not show them");
        let again: Config = serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert_eq!(again, config);
        // An edit keeps them last.
        config.apply(None, Chip::Nest);
        assert!(matches!(config.chips.last(), Some(Chip::Widths(_))));
        config.set_width(Column::Cost, 65.);
        config.set_width(Column::Phase, 100.);
        assert!(config.chips.iter().all(Chip::is_shown), "defaults store nothing");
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
}

/// An item's cost cell: whole dollars, `$4 + 37 unpriced` when some turns have
/// no known price, `37 unpriced turns` when all do, blank when nothing was recorded.
pub fn cost_text(cost: Option<u32>, unpriced: u32) -> String {
    match (cost, unpriced) {
        (None, 0) => String::new(),
        (None, n) => format!("{n} unpriced turn{}", if n == 1 { "" } else { "s" }),
        (Some(c), 0) => format!("${c}"),
        (Some(c), n) => format!("${c} + {n} unpriced"),
    }
}
