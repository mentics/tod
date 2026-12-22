//! The window's slot tree (`doc/ui/shell-redesign.md`): a split arrangement of
//! slots, each holding one panel or empty. Pure data with no UI, so every rule
//! (split, remove, directional focus, edge push, undo) is tested here.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tod_core::collection::model::Column;

pub type SlotId = u32;

/// The smallest share of a split either side may have.
pub const MIN_RATIO: f32 = 0.12;
/// One arrow press of an edge push.
pub const PUSH_STEP: f32 = 0.04;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Axis {
    /// Side by side: the split line is vertical.
    Horizontal,
    /// Stacked: the split line is horizontal.
    Vertical,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    fn axis(self) -> Axis {
        match self {
            Dir::Left | Dir::Right => Axis::Horizontal,
            Dir::Up | Dir::Down => Axis::Vertical,
        }
    }

    /// Whether the neighbour lies after (right of, below) the slot.
    fn forward(self) -> bool {
        matches!(self, Dir::Right | Dir::Down)
    }
}

/// What a slot can hold. `Collection` carries the id of a saved collection config.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Panel {
    Collection(String),
    Inspector,
    Conversation,
    Lifecycle,
    Workflows,
    Activity,
    /// Gets stalled tasks moving again (`doc/redesign/supervision.md`).
    Shepherd,
    /// What waits on the user, one brief at a time.
    Blockers,
    /// What tod and its daemon logged (`doc/redesign/status-bar.md`, REQ-LOG-01).
    Log,
    /// The open incidents (`doc/redesign/status-bar.md`, REQ-INCIDENT-01).
    Incidents,
    /// The F1 keys dialog kept as a slot: it lists the keys of the panel that
    /// had focus last (`Shift+F1`).
    Keys,
}

impl Panel {
    /// The keys that work in this panel (F1), as (keys, what they do).
    pub fn keys(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Panel::Collection(_) => &[
                ("↑ ↓", "Browse"),
                ("← →", "Parent or collapse, expand"),
                ("⇧↑ ⇧↓", "Mark a range"),
                ("Page Up/Down", "Page"),
                ("Enter", "Select"),
                ("/", "Edit the config"),
                ("N  ⇧N", "New item after it, in it"),
                ("F2", "Rename"),
                ("M", "Move to…"),
                ("R", "Runner actions and more"),
                ("⌥↑ ⌥↓", "Move up, down"),
                ("⌥← ⌥→", "Move out, into the item above"),
                ("⌘⌫", "Delete"),
            ],
            Panel::Inspector => &[
                ("1–9", "Answer the decision"),
                ("D", "Edit the description"),
                ("F2  M", "Rename, move to…"),
                ("⌘⌫", "Delete"),
            ],
            Panel::Conversation => &[("Enter", "Send"), ("⇧Enter", "New line")],
            Panel::Shepherd => &[
                ("↑ ↓", "Move"),
                ("← →", "Close or open a group"),
                ("Enter", "Open in the inspector"),
                ("P", "Turn on, pause, resume"),
                ("F", "Do it next"),
                ("L", "Leave it to me, or give it back"),
            ],
            Panel::Blockers => &[
                ("↑ ↓", "Move"),
                ("1–9", "Answer a decision"),
                ("Enter", "Write an answer"),
                ("N", "Skip for now"),
                ("D", "Discuss"),
                ("1  2", "A draft: mark ready, send back"),
                ("R  P", "A draft: reviewer, priority"),
            ],
            Panel::Log => &[
                ("↑ ↓", "Move"),
                ("⇧↑ ⇧↓", "Mark a range"),
                ("Page Up/Down", "Page"),
                ("⌘C", "Copy what is marked"),
                ("/", "Search"),
                ("L  S", "Next level, next source"),
            ],
            Panel::Lifecycle | Panel::Workflows | Panel::Activity => &[("↑ ↓", "Move")],
            Panel::Incidents | Panel::Keys => &[],
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Panel::Collection(_) => "Collection",
            Panel::Inspector => "Inspector",
            Panel::Conversation => "Conversation",
            Panel::Lifecycle => "Lifecycle",
            Panel::Workflows => "Workflows",
            Panel::Activity => "Activity",
            Panel::Shepherd => "Shepherd",
            Panel::Blockers => "Resolve blockers",
            Panel::Log => "Log",
            Panel::Incidents => "Incidents",
            Panel::Keys => "Keys",
        }
    }

    /// The icon on the slot's kind tab (a Zeron icon name).
    pub fn icon_name(&self) -> &'static str {
        match self {
            Panel::Collection(_) => "list",
            Panel::Inspector => "info-square",
            Panel::Conversation => "chat-round-line",
            Panel::Lifecycle => "git-branch",
            Panel::Workflows => "widget",
            Panel::Activity => "clock-circle",
            Panel::Shepherd => "users-group-rounded",
            Panel::Blockers => "inbox",
            Panel::Log => "document",
            Panel::Incidents => "danger-triangle",
            Panel::Keys => "keyboard",
        }
    }

    /// A panel whose selection another panel can follow (REQ-FOLLOW-01).
    pub fn followable(&self) -> bool {
        matches!(self, Panel::Collection(_) | Panel::Inspector | Panel::Shepherd | Panel::Blockers)
    }

    /// A panel that shows one item from elsewhere, so it has a pin.
    pub fn has_pin(&self) -> bool {
        matches!(self, Panel::Inspector | Panel::Conversation)
    }
}

/// What a pinned panel shows (REQ-FOLLOW-01). A slot with no entry follows any panel.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Follow {
    /// The last item selected in any panel.
    Any,
    /// The last item selected in that slot.
    Slot(SlotId),
    /// This item, until changed.
    Item(String),
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Node {
    Slot(SlotId),
    Split { axis: Axis, ratio: f32, a: Box<Node>, b: Box<Node> },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Layout {
    root: Node,
    #[serde(deserialize_with = "lenient_panels")]
    panels: BTreeMap<SlotId, Option<Panel>>,
    focus: SlotId,
    next: SlotId,
    /// Each pinned slot's link; a slot not here follows any panel. Saved with the
    /// view (a copied view keeps the same slot ids, so its links point at its own
    /// copies), and every change is one undo step with the rest of the layout.
    #[serde(default)]
    links: BTreeMap<SlotId, Follow>,
    /// The saved collection each Resolve blockers or Shepherd slot takes its
    /// tasks from, by id. Saved and undone with the rest of the layout.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sources: BTreeMap<SlotId, String>,
    /// The widths the user dragged a collection panel's columns to, in points
    /// (`doc/ui/shell-redesign.md`: column widths belong to the slot, not the
    /// saved collection). A column at its default width is not stored. Saved
    /// and undone with the rest of the layout.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    widths: BTreeMap<SlotId, Vec<(Column, u32)>>,
    /// The peek over the slots, when one is open (a floating inspector, or a
    /// panel a status-bar count or F1 opened). It is not a slot of the tree and
    /// is never saved or undone: Escape closes it, and so does focusing a slot.
    #[serde(skip)]
    float: Option<Float>,
    /// The last focused slot that was not a Keys slot, whose keys it lists.
    #[serde(skip)]
    last_content: SlotId,
}

/// A saved slot's panel: one this build knows, or a name it no longer has (the
/// legacy `Tasks` panel), which loads as an empty slot rather than failing the view.
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedPanel {
    Known(Panel),
    Retired(String),
}

fn lenient_panels<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<SlotId, Option<Panel>>, D::Error> {
    let saved = BTreeMap::<SlotId, Option<SavedPanel>>::deserialize(d)?;
    Ok(saved
        .into_iter()
        .map(|(slot, panel)| {
            let panel = match panel {
                Some(SavedPanel::Known(panel)) => Some(panel),
                Some(SavedPanel::Retired(_)) | None => None,
            };
            (slot, panel)
        })
        .collect())
}

/// A peek: a panel over the slots, anchored to what opened it
/// (`doc/redesign/visual-language.md`, "Peek, then dock"). The floating
/// inspector (REQ-FOLLOW-01, "when no inspector shows the item") is one.
#[derive(Clone, PartialEq, Debug)]
pub struct Float {
    /// Its own id, never one of a slot in the tree. Docking gives the slot it
    /// moves into this id, so the panel's state goes with it.
    pub slot: SlotId,
    /// The panel it shows.
    pub panel: Panel,
    /// The one item a floating inspector shows.
    pub item: Option<String>,
    /// The slot that had focus when it opened, which gets it back.
    pub from: SlotId,
    /// Where it hangs.
    pub anchor: Anchor,
    /// What opened it (a status-bar count), which closes it again.
    pub trigger: Option<String>,
}

/// Where a peek hangs over the slot area.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Anchor {
    /// Centred: the floating inspector.
    Center,
    /// Rising from the status bar, at its left: a count's peek.
    Status,
    /// Under the title bar's Keys button, at the right: F1.
    Keys,
}

impl Anchor {
    /// Its rectangle in the slot area's unit square.
    pub fn rect(self) -> Rect {
        match self {
            Anchor::Center => Rect { x: 0.17, y: 0.07, w: 0.66, h: 0.84 },
            Anchor::Status => Rect { x: 0., y: 0.36, w: 0.5, h: 0.64 },
            Anchor::Keys => Rect { x: 0.6, y: 0., w: 0.4, h: 0.72 },
        }
    }
}

/// A divider between the two halves of a split, for drawing and dragging it.
#[derive(Clone, PartialEq, Debug)]
pub struct Divider {
    /// The split from the root (false: `a`, true: `b`).
    pub path: Vec<bool>,
    pub axis: Axis,
    /// The whole split's rectangle in the unit square.
    pub split: Rect,
    pub ratio: f32,
}

impl Divider {
    /// A key that names this divider in the interface.
    pub fn key(&self) -> String {
        self.path.iter().map(|b| if *b { 'b' } else { 'a' }).collect()
    }

    /// The ratio a pointer at `(x, y)` in the unit square asks for.
    pub fn ratio_at(&self, x: f32, y: f32) -> f32 {
        match self.axis {
            Axis::Horizontal => (x - self.split.x) / self.split.w,
            Axis::Vertical => (y - self.split.y) / self.split.h,
        }
    }
}

/// A slot's place in the unit square.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn overlap(self, other: Rect, axis: Axis) -> f32 {
        let (a0, a1, b0, b1) = match axis {
            Axis::Horizontal => (self.y, self.y + self.h, other.y, other.y + other.h),
            Axis::Vertical => (self.x, self.x + self.w, other.x, other.x + other.w),
        };
        (a1.min(b1) - a0.max(b0)).max(0.)
    }
}

const EPS: f32 = 1e-4;

impl Layout {
    /// One empty slot, focused.
    pub fn empty() -> Self {
        Layout {
            root: Node::Slot(0),
            panels: BTreeMap::from([(0, None)]),
            sources: BTreeMap::new(),
            widths: BTreeMap::new(),
            focus: 0,
            next: 1,
            links: BTreeMap::new(),
            float: None,
            last_content: 0,
        }
    }

    /// A layout from a tree written as `Node`s, with each slot's panel.
    pub fn from_parts(root: Node, panels: Vec<(SlotId, Option<Panel>)>, focus: SlotId) -> Self {
        let next = panels.iter().map(|(id, _)| id + 1).max().unwrap_or(0);
        Layout { root, panels: panels.into_iter().collect(), focus, next, links: BTreeMap::new(), sources: BTreeMap::new(), widths: BTreeMap::new(), float: None, last_content: 0 }
    }

    /// A two-slot layout: collection and conversation.
    pub fn pair(collection: impl Into<String>) -> Self {
        let split = |axis, ratio, a, b| Node::Split { axis, ratio, a: Box::new(a), b: Box::new(b) };
        Layout::from_parts(
            split(Axis::Horizontal, 0.7, Node::Slot(0), Node::Slot(1)),
            vec![(0, Some(Panel::Collection(collection.into()))), (1, Some(Panel::Conversation))],
            0,
        )
    }

    /// A specialized panel with an inspector following it.
    pub fn followed(panel: Panel) -> Self {
        let mut layout = Layout::from_parts(
            Node::Split { axis: Axis::Horizontal, ratio: 0.55, a: Box::new(Node::Slot(0)), b: Box::new(Node::Slot(1)) },
            vec![(0, Some(panel)), (1, Some(Panel::Inspector))],
            0,
        );
        layout.set_follow(1, Follow::Slot(0));
        layout
    }

    /// The starter view: collection, inspector and conversation.
    pub fn starter(collection: impl Into<String>) -> Self {
        let split = |axis, ratio, a, b| Node::Split { axis, ratio, a: Box::new(a), b: Box::new(b) };
        Layout::from_parts(
            split(
                Axis::Horizontal,
                0.46,
                Node::Slot(0),
                split(Axis::Horizontal, 0.52, Node::Slot(1), Node::Slot(2)),
            ),
            vec![
                (0, Some(Panel::Collection(collection.into()))),
                (1, Some(Panel::Inspector)),
                (2, Some(Panel::Conversation)),
            ],
            0,
        )
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    pub fn focus(&self) -> SlotId {
        self.focus
    }

    pub fn panel(&self, slot: SlotId) -> Option<&Panel> {
        if let Some(float) = self.float.as_ref().filter(|float| float.slot == slot) {
            return Some(&float.panel);
        }
        self.panels.get(&slot)?.as_ref()
    }

    pub fn slots(&self) -> impl Iterator<Item = SlotId> + '_ {
        self.panels.keys().copied()
    }

    pub fn len(&self) -> usize {
        self.panels.len()
    }

    pub fn set_focus(&mut self, slot: SlotId) -> bool {
        let open = self.panels.contains_key(&slot) || self.float.as_ref().is_some_and(|float| float.slot == slot);
        // Focus leaving a peek closes it.
        if open && self.float.as_ref().is_some_and(|float| float.slot != slot) {
            self.float = None;
        }
        if open && self.focus != slot {
            if self.panel(self.focus) != Some(&Panel::Keys) {
                self.last_content = self.focus;
            }
            self.focus = slot;
            true
        } else {
            false
        }
    }

    /// Put `panel` in `slot`. Other slots keep theirs. A link stays with its slot
    /// (swapping one collection for another keeps it); links that no longer lead
    /// anywhere go back to any panel (see [`Layout::broken_links`]).
    pub fn set_panel(&mut self, slot: SlotId, panel: Option<Panel>) -> bool {
        match self.panels.get_mut(&slot) {
            Some(held) if *held != panel => {
                // A source belongs to the panel that chose it.
                if held.as_ref().map(Panel::kind_name) != panel.as_ref().map(Panel::kind_name) {
                    self.sources.remove(&slot);
                    self.widths.remove(&slot);
                }
                *held = panel;
                self.repair_links();
                true
            }
            _ => false,
        }
    }

    /// `column`'s width in the collection panel in `slot`: what the user
    /// dragged it to, else its default.
    pub fn column_width(&self, slot: SlotId, column: Column) -> f32 {
        self.widths
            .get(&slot)
            .and_then(|widths| widths.iter().find(|(own, _)| *own == column))
            .map_or_else(|| column.default_width(), |(_, width)| *width as f32)
    }

    /// Set `column`'s width in `slot`'s collection panel (clamped; the default
    /// stores nothing). Says whether anything changed.
    pub fn set_column_width(&mut self, slot: SlotId, column: Column, width: f32) -> bool {
        if !matches!(self.panel(slot), Some(Panel::Collection(_))) {
            return false;
        }
        let (min, max) = Column::WIDTH_RANGE;
        let width = width.clamp(min, max).round();
        if self.column_width(slot, column) == width {
            return false;
        }
        let widths = self.widths.entry(slot).or_default();
        widths.retain(|(own, _)| *own != column);
        if width != column.default_width() {
            widths.push((column, width as u32));
        }
        if widths.is_empty() {
            self.widths.remove(&slot);
        }
        true
    }

    /// The collection `slot` takes its tasks from, by id.
    pub fn source(&self, slot: SlotId) -> Option<&str> {
        self.sources.get(&slot).map(String::as_str)
    }

    /// Take `slot`'s tasks from the collection `id`. Only Resolve blockers and
    /// the Shepherd have a source.
    pub fn set_source(&mut self, slot: SlotId, id: &str) -> bool {
        if !matches!(self.panel(slot), Some(Panel::Blockers)) || self.source(slot) == Some(id) {
            return false;
        }
        self.sources.insert(slot, id.to_string());
        true
    }

    /// A slot's collection by id, from before collections had ids of their own.
    pub fn rename_collection(&mut self, from: &str, to: &str) {
        for panel in self.panels.values_mut().flatten() {
            if let Panel::Collection(id) = panel
                && id == from
            {
                *id = to.to_string();
            }
        }
    }

    /// What `slot` follows.
    pub fn follow(&self, slot: SlotId) -> Follow {
        if let Some(item) = self.float.as_ref().filter(|float| float.slot == slot).and_then(|float| float.item.clone()) {
            return Follow::Item(item);
        }
        self.links.get(&slot).cloned().unwrap_or(Follow::Any)
    }

    /// Link `slot` to `follow`. Refused (false) when the slot has no pin, the
    /// followed slot cannot be followed, or the link would form a loop.
    pub fn set_follow(&mut self, slot: SlotId, follow: Follow) -> bool {
        if !self.panel(slot).is_some_and(Panel::has_pin) {
            return false;
        }
        if let Follow::Slot(target) = follow
            && !self.follow_choices(slot).contains(&target)
        {
            return false;
        }
        if self.follow(slot) == follow {
            return false;
        }
        match follow {
            Follow::Any => self.links.remove(&slot),
            follow => self.links.insert(slot, follow),
        };
        true
    }

    /// The slots `slot` can follow: those holding a followable panel, other than
    /// itself and any that (through their own links) already follow it.
    pub fn follow_choices(&self, slot: SlotId) -> Vec<SlotId> {
        self.slots()
            .filter(|other| *other != slot)
            .filter(|other| self.panel(*other).is_some_and(Panel::followable))
            .filter(|other| !self.leads_to(*other, slot))
            .collect()
    }

    /// Whether following links from `from` reaches `to`.
    fn leads_to(&self, from: SlotId, to: SlotId) -> bool {
        let mut at = from;
        for _ in 0..=self.panels.len() {
            match self.links.get(&at) {
                Some(Follow::Slot(next)) if *next == to => return true,
                Some(Follow::Slot(next)) => at = *next,
                _ => return false,
            }
        }
        false
    }

    /// Links that point at a slot that is gone or no longer holds a panel that
    /// can be followed, and links on slots that no longer have a pin.
    pub fn broken_links(&self) -> Vec<SlotId> {
        self.links
            .iter()
            .filter(|(slot, follow)| {
                !self.panel(**slot).is_some_and(Panel::has_pin)
                    || matches!(follow, Follow::Slot(target) if !self.panel(*target).is_some_and(Panel::followable))
            })
            .map(|(slot, _)| *slot)
            .collect()
    }

    /// Send every broken link back to any panel; the slots that had one, so the
    /// user can be told (a toast), never silently.
    pub fn repair_links(&mut self) -> Vec<SlotId> {
        let broken = self.broken_links();
        for slot in &broken {
            self.links.remove(slot);
        }
        broken
    }

    /// The name a panel is listed by: its kind, numbered when several slots hold
    /// the same kind ("Inspector 2"), in slot order.
    pub fn panel_name(&self, slot: SlotId) -> Option<String> {
        let kind = self.panel(slot)?.kind_name();
        let same: Vec<SlotId> = self
            .slots()
            .filter(|other| self.panel(*other).is_some_and(|panel| panel.kind_name() == kind))
            .collect();
        // The floating inspector is in no slot of the tree: it has no number.
        Some(match same.iter().position(|other| *other == slot) {
            Some(index) if same.len() > 1 => format!("{kind} {}", index + 1),
            _ => kind.to_string(),
        })
    }

    /// Split the focused slot. The source keeps its panel and the new empty slot
    /// beside it takes focus. `Axis::Horizontal` puts it on the right.
    pub fn split(&mut self, axis: Axis) -> SlotId {
        let new = self.next;
        self.next += 1;
        let focus = self.focus;
        replace_slot(&mut self.root, focus, &mut |node| Node::Split {
            axis,
            ratio: 0.5,
            a: Box::new(node),
            b: Box::new(Node::Slot(new)),
        });
        self.panels.insert(new, None);
        self.focus = new;
        new
    }

    /// Remove the focused slot; its sibling expands and takes focus. The last
    /// slot cannot be removed.
    pub fn remove_focused(&mut self) -> bool {
        if self.panels.len() < 2 {
            return false;
        }
        let gone = self.focus;
        let sibling = sibling_of(&self.root, gone);
        remove_slot(&mut self.root, gone);
        self.panels.remove(&gone);
        self.links.remove(&gone);
        self.sources.remove(&gone);
        self.widths.remove(&gone);
        self.repair_links();
        self.focus = sibling.and_then(|node| first_slot(&node)).unwrap_or_else(|| first_slot(&self.root).unwrap());
        true
    }

    /// Each slot's rectangle in the unit square.
    pub fn rects(&self) -> BTreeMap<SlotId, Rect> {
        let mut out = BTreeMap::new();
        collect_rects(&self.root, Rect { x: 0., y: 0., w: 1., h: 1. }, &mut out);
        out
    }

    /// The slot nearest the focused one in `dir`; at an uneven split the one that
    /// lines up best (largest shared edge).
    pub fn neighbour(&self, dir: Dir) -> Option<SlotId> {
        let rects = self.rects();
        let from = *rects.get(&self.focus)?;
        let axis = dir.axis();
        let edge = match dir {
            Dir::Left => from.x,
            Dir::Right => from.x + from.w,
            Dir::Up => from.y,
            Dir::Down => from.y + from.h,
        };
        rects
            .iter()
            .filter(|(id, _)| **id != self.focus)
            .filter(|(_, r)| {
                let near = match dir {
                    Dir::Left => r.x + r.w,
                    Dir::Right => r.x,
                    Dir::Up => r.y + r.h,
                    Dir::Down => r.y,
                };
                (near - edge).abs() < EPS
            })
            .map(|(id, r)| (*id, r.overlap(from, axis)))
            .filter(|(_, overlap)| *overlap > EPS)
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(id, _)| id)
    }

    pub fn focus_dir(&mut self, dir: Dir) -> bool {
        match self.neighbour(dir) {
            Some(slot) => self.set_focus(slot),
            None => false,
        }
    }

    /// Push the focused slot's edge in `dir` by `step` of its parent split. The
    /// whole shared divider moves; window edges are fixed. False when nothing moved
    /// (a window edge, or both sides at their minimum).
    pub fn push_edge(&mut self, dir: Dir, step: f32) -> bool {
        let focus = self.focus;
        push(&mut self.root, focus, dir, step).unwrap_or(false)
    }

    /// Whether the focused slot has a divider on its `dir` side (a window
    /// edge has none).
    pub fn has_edge(&self, dir: Dir) -> bool {
        has_edge(&self.root, self.focus, dir)
    }

    /// The slot whose keys a Keys slot lists: the focused one, or while a Keys
    /// slot has focus the one that had it before.
    pub fn content_focus(&self) -> SlotId {
        if self.panel(self.focus) != Some(&Panel::Keys) {
            return self.focus;
        }
        let usable = |slot: &SlotId| self.panels.contains_key(slot) && self.panel(*slot) != Some(&Panel::Keys);
        if usable(&self.last_content) {
            self.last_content
        } else {
            self.slots().find(usable).unwrap_or(self.focus)
        }
    }

    /// The first slot that holds the Keys panel.
    pub fn keys_slot(&self) -> Option<SlotId> {
        self.slots().find(|slot| self.panel(*slot) == Some(&Panel::Keys))
    }

    /// Keep the keys dialog in a slot (Shift+F1), or close that slot. The new
    /// slot goes at the right edge of the window and focus stays where it was.
    /// A Keys slot that is the window's only one is emptied instead of removed.
    pub fn toggle_keys(&mut self) -> bool {
        if let Some(slot) = self.keys_slot() {
            if self.panels.len() < 2 {
                self.panels.insert(slot, None);
                return true;
            }
            let focus = self.focus;
            let was_focused = focus == slot;
            self.focus = slot;
            self.remove_focused();
            if !was_focused && self.panels.contains_key(&focus) {
                self.focus = focus;
            }
            return true;
        }
        let new = self.next;
        self.next += 1;
        let old = std::mem::replace(&mut self.root, Node::Slot(new));
        self.root = Node::Split { axis: Axis::Horizontal, ratio: 0.82, a: Box::new(old), b: Box::new(Node::Slot(new)) };
        self.panels.insert(new, Some(Panel::Keys));
        true
    }

    /// The slot's rectangle, the floating inspector's included.
    pub fn rect(&self, slot: SlotId) -> Option<Rect> {
        if self.float.as_ref().is_some_and(|float| float.slot == slot) {
            return Some(self.float.as_ref().map_or(Anchor::Center, |float| float.anchor).rect());
        }
        self.rects().get(&slot).copied()
    }

    pub fn float(&self) -> Option<&Float> {
        self.float.as_ref()
    }

    /// Open the floating inspector on `item` and give it focus. An open one
    /// is reused, so its state stays. Returns its slot id.
    pub fn open_float(&mut self, item: impl Into<String>) -> SlotId {
        let item = item.into();
        if let Some(float) = self.float.as_mut().filter(|float| float.panel == Panel::Inspector) {
            float.item = Some(item);
            let slot = float.slot;
            self.set_focus(slot);
            return slot;
        }
        // A peek of another panel gives way; focus goes back where it came from.
        let from = self.float.take().map_or(self.focus, |float| if self.focus == float.slot { float.from } else { self.focus });
        let slot = self.next;
        self.next += 1;
        self.float = Some(Float { slot, panel: Panel::Inspector, item: Some(item), from, anchor: Anchor::Center, trigger: None });
        self.set_focus(slot);
        slot
    }

    /// Peek at `panel` (a status-bar count, F1): it floats at `anchor` and
    /// replaces any other peek. With `focus` it takes focus, else focus stays
    /// where it is (the Keys peek lists the focused slot's keys). Returns its id.
    pub fn open_peek(&mut self, panel: Panel, anchor: Anchor, focus: bool, trigger: Option<String>) -> SlotId {
        let from = match self.float.take() {
            Some(float) if self.focus == float.slot => {
                self.focus = if self.panels.contains_key(&float.from) { float.from } else { first_slot(&self.root).expect("a layout has a slot") };
                self.focus
            }
            _ => self.focus,
        };
        let slot = self.next;
        self.next += 1;
        self.float = Some(Float { slot, panel, item: None, from, anchor, trigger });
        if focus {
            self.set_focus(slot);
        }
        slot
    }

    /// Change what the peek in `slot` shows (a collection panel binding itself
    /// to another collection). False when `slot` is not the peek.
    pub fn set_float_panel(&mut self, slot: SlotId, panel: Panel) -> bool {
        match self.float.as_mut().filter(|float| float.slot == slot) {
            Some(float) => {
                float.panel = panel;
                true
            }
            None => false,
        }
    }

    /// Dock the peek: the same panel, under the same id so its state goes with
    /// it, in the next empty slot after the one it came from, else a new slot
    /// to that one's right. A floating inspector is docked pinned to its item;
    /// Keys goes to the right edge, as ⇧F1 puts it. Focus goes to the docked
    /// slot, except for Keys, which never takes it. Returns the slot.
    pub fn dock_float(&mut self) -> Option<SlotId> {
        let float = self.float.take()?;
        let from = if self.panels.contains_key(&float.from) { float.from } else { first_slot(&self.root)? };
        if self.focus == float.slot {
            self.focus = from;
        }
        if float.panel == Panel::Keys {
            if self.keys_slot().is_none() {
                self.toggle_keys();
            }
            return self.keys_slot();
        }
        let order: Vec<SlotId> = self.slots().collect();
        let start = order.iter().position(|slot| *slot == from).unwrap_or(0);
        let empty = (1..=order.len())
            .map(|step| order[(start + step) % order.len()])
            .find(|slot| *slot != from && matches!(self.panels.get(slot), Some(None)));
        let target = match empty {
            Some(empty) => empty,
            None => {
                self.focus = from;
                self.split(Axis::Horizontal)
            }
        };
        let slot = float.slot;
        replace_slot(&mut self.root, target, &mut |_| Node::Slot(slot));
        self.panels.remove(&target);
        self.links.remove(&target);
        self.sources.remove(&target);
        self.widths.remove(&target);
        self.panels.insert(slot, Some(float.panel));
        if let Some(item) = float.item {
            self.links.insert(slot, Follow::Item(item));
        }
        self.focus = slot;
        Some(slot)
    }

    /// Keep the peek open in `self`, the stored version of `kept`: a peek is the
    /// window's own and never stored. It keeps its focus.
    pub fn keep_float(&mut self, kept: &Layout) {
        let Some(mut float) = kept.float.clone() else { return };
        let focused = kept.float_focused();
        let was = float.slot;
        if self.panels.contains_key(&float.slot) {
            // The other window gave this id to a slot of its own.
            float.slot = self.next;
        }
        self.next = self.next.max(float.slot + 1);
        if focused {
            self.focus = float.slot;
        }
        // What a panel in it set for its slot goes with it.
        if let Some(link) = kept.links.get(&was) {
            self.links.insert(float.slot, link.clone());
        }
        if let Some(source) = kept.sources.get(&was) {
            self.sources.insert(float.slot, source.clone());
        }
        if let Some(widths) = kept.widths.get(&was) {
            self.widths.insert(float.slot, widths.clone());
        }
        self.float = Some(float);
    }

    /// Close the floating inspector; focus goes back to the slot it came from.
    pub fn close_float(&mut self) -> bool {
        let Some(float) = self.float.take() else { return false };
        if self.focus == float.slot {
            self.focus = if self.panels.contains_key(&float.from) {
                float.from
            } else {
                first_slot(&self.root).expect("a layout has a slot")
            };
        }
        true
    }

    /// Whether the floating inspector has focus.
    pub fn float_focused(&self) -> bool {
        self.float.as_ref().is_some_and(|float| float.slot == self.focus)
    }

    /// This layout as it is saved and undone: with no peek, nor anything a
    /// panel in it set for its slot.
    pub fn without_float(&self) -> Layout {
        let mut layout = self.clone();
        if let Some(float) = layout.float.clone() {
            layout.close_float();
            layout.links.remove(&float.slot);
            layout.sources.remove(&float.slot);
            layout.widths.remove(&float.slot);
        }
        layout
    }

    /// The inspector an "open" from `from` lands in: one that follows `from`,
    /// else one that follows any panel (a detail target). `None`: no inspector
    /// is bound to it, so the item opens in a floating one.
    pub fn detail_target(&self, from: SlotId) -> Option<SlotId> {
        let inspectors: Vec<SlotId> = self.slots().filter(|s| self.panel(*s) == Some(&Panel::Inspector)).collect();
        inspectors
            .iter()
            .find(|s| self.follow(**s) == Follow::Slot(from))
            .or_else(|| inspectors.iter().find(|s| self.follow(**s) == Follow::Any))
            .copied()
    }

    /// A one-slot layout holding `slot`'s panel with its configuration (its
    /// source, an item it is held on), for Pop Out Panel. A link to another
    /// slot cannot cross windows, so it becomes any panel.
    pub fn popped_out(&self, slot: SlotId) -> Option<Layout> {
        let panel = self.panel(slot)?.clone();
        let mut out = Layout::empty();
        out.set_panel(0, Some(panel));
        if let Some(source) = self.source(slot) {
            out.set_source(0, source);
        }
        if let Some(widths) = self.widths.get(&slot) {
            out.widths.insert(0, widths.clone());
        }
        if let Follow::Item(item) = self.follow(slot) {
            out.set_follow(0, Follow::Item(item));
        }
        Some(out)
    }

    /// Every divider, outermost first, in the unit square.
    pub fn dividers(&self) -> Vec<Divider> {
        let mut out = Vec::new();
        collect_dividers(&self.root, Rect { x: 0., y: 0., w: 1., h: 1. }, &mut Vec::new(), &mut out);
        out
    }

    /// Extend the focused slot across its neighbour on `dir`'s side; the
    /// neighbour moves beside the rest of the slot's old column (or row).
    /// False when there is nothing to span.
    pub fn span(&mut self, dir: Dir) -> bool {
        match spanned(&self.root, self.focus, dir) {
            Some(root) => {
                self.root = root;
                true
            }
            None => false,
        }
    }

    /// Whether [`Layout::span`] would do anything.
    pub fn can_span(&self, dir: Dir) -> bool {
        spanned(&self.root, self.focus, dir).is_some()
    }

    /// Set a split's ratio by dragging its divider. `path` names the split from
    /// the root (false: `a`, true: `b`).
    pub fn set_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        let mut node = &mut self.root;
        for &to_b in path {
            match node {
                Node::Split { a, b, .. } => node = if to_b { b } else { a },
                Node::Slot(_) => return false,
            }
        }
        match node {
            Node::Split { ratio: held, .. } => {
                let ratio = ratio.clamp(MIN_RATIO, 1. - MIN_RATIO);
                let changed = (*held - ratio).abs() > EPS;
                *held = ratio;
                changed
            }
            Node::Slot(_) => false,
        }
    }
}

fn has_edge(node: &Node, slot: SlotId, dir: Dir) -> bool {
    let Node::Split { axis, a, b, .. } = node else { return false };
    let in_a = contains(a, slot);
    if !in_a && !contains(b, slot) {
        return false;
    }
    (*axis == dir.axis() && in_a == dir.forward()) || has_edge(if in_a { a } else { b }, slot, dir)
}

fn replace_slot(node: &mut Node, slot: SlotId, with: &mut dyn FnMut(Node) -> Node) -> bool {
    match node {
        Node::Slot(id) if *id == slot => {
            let old = std::mem::replace(node, Node::Slot(slot));
            *node = with(old);
            true
        }
        Node::Slot(_) => false,
        Node::Split { a, b, .. } => replace_slot(a, slot, with) || replace_slot(b, slot, with),
    }
}

fn first_slot(node: &Node) -> Option<SlotId> {
    match node {
        Node::Slot(id) => Some(*id),
        Node::Split { a, .. } => first_slot(a),
    }
}

fn contains(node: &Node, slot: SlotId) -> bool {
    match node {
        Node::Slot(id) => *id == slot,
        Node::Split { a, b, .. } => contains(a, slot) || contains(b, slot),
    }
}

fn sibling_of(node: &Node, slot: SlotId) -> Option<Node> {
    match node {
        Node::Slot(_) => None,
        Node::Split { a, b, .. } => {
            if matches!(**a, Node::Slot(id) if id == slot) {
                Some((**b).clone())
            } else if matches!(**b, Node::Slot(id) if id == slot) {
                Some((**a).clone())
            } else {
                sibling_of(a, slot).or_else(|| sibling_of(b, slot))
            }
        }
    }
}

fn remove_slot(node: &mut Node, slot: SlotId) {
    if let Node::Split { a, b, .. } = node {
        if matches!(**a, Node::Slot(id) if id == slot) {
            *node = (**b).clone();
        } else if matches!(**b, Node::Slot(id) if id == slot) {
            *node = (**a).clone();
        } else {
            remove_slot(a, slot);
            remove_slot(b, slot);
        }
    }
}

fn collect_rects(node: &Node, rect: Rect, out: &mut BTreeMap<SlotId, Rect>) {
    match node {
        Node::Slot(id) => {
            out.insert(*id, rect);
        }
        Node::Split { axis, ratio, a, b } => {
            let (ra, rb) = match axis {
                Axis::Horizontal => (
                    Rect { w: rect.w * ratio, ..rect },
                    Rect { x: rect.x + rect.w * ratio, w: rect.w * (1. - ratio), ..rect },
                ),
                Axis::Vertical => (
                    Rect { h: rect.h * ratio, ..rect },
                    Rect { y: rect.y + rect.h * ratio, h: rect.h * (1. - ratio), ..rect },
                ),
            };
            collect_rects(a, ra, out);
            collect_rects(b, rb, out);
        }
    }
}

/// Moves the nearest enclosing divider of `slot` that lies on `dir`'s side.
/// `None`: `slot` is not under `node`; `Some(false)`: found but nothing to move.
fn push(node: &mut Node, slot: SlotId, dir: Dir, step: f32) -> Option<bool> {
    let Node::Split { axis, ratio, a, b } = node else { return None };
    let in_a = contains(a, slot);
    let in_b = !in_a && contains(b, slot);
    if !in_a && !in_b {
        return None;
    }
    // Deeper dividers are nearer the slot, so try them first.
    let child = if in_a { a } else { b };
    if let Some(moved) = push(child, slot, dir, step) {
        if moved {
            return Some(true);
        }
    }
    if *axis != dir.axis() || in_a != dir.forward() {
        return Some(false);
    }
    // Pushing toward the far side grows the slot's side of this divider.
    let target = if in_a { *ratio + step } else { *ratio - step };
    let target = target.clamp(MIN_RATIO, 1. - MIN_RATIO);
    if (target - *ratio).abs() < EPS {
        return Some(false);
    }
    *ratio = target;
    Some(true)
}

fn collect_dividers(node: &Node, rect: Rect, path: &mut Vec<bool>, out: &mut Vec<Divider>) {
    let Node::Split { axis, ratio, a, b } = node else { return };
    out.push(Divider { path: path.clone(), axis: *axis, split: rect, ratio: *ratio });
    let (ra, rb) = match axis {
        Axis::Horizontal => (
            Rect { w: rect.w * ratio, ..rect },
            Rect { x: rect.x + rect.w * ratio, w: rect.w * (1. - ratio), ..rect },
        ),
        Axis::Vertical => (
            Rect { h: rect.h * ratio, ..rect },
            Rect { y: rect.y + rect.h * ratio, h: rect.h * (1. - ratio), ..rect },
        ),
    };
    path.push(false);
    collect_dividers(a, ra, path, out);
    path.pop();
    path.push(true);
    collect_dividers(b, rb, path, out);
    path.pop();
}

/// A run of same-axis splits flattened: each part with its share of the whole.
fn run(node: &Node, axis: Axis) -> Vec<(Node, f32)> {
    match node {
        Node::Split { axis: own, ratio, a, b } if *own == axis => {
            let mut parts: Vec<(Node, f32)> = run(a, axis).into_iter().map(|(n, w)| (n, w * ratio)).collect();
            parts.extend(run(b, axis).into_iter().map(|(n, w)| (n, w * (1. - ratio))));
            parts
        }
        other => vec![(other.clone(), 1.)],
    }
}

fn weight(parts: &[(Node, f32)]) -> f32 {
    parts.iter().map(|(_, w)| w).sum()
}

fn unrun(parts: &[(Node, f32)], axis: Axis) -> Node {
    match parts {
        [(node, _)] => node.clone(),
        [(first, w), rest @ ..] => Node::Split {
            axis,
            ratio: w / (w + weight(rest)),
            a: Box::new(first.clone()),
            b: Box::new(unrun(rest, axis)),
        },
        [] => unreachable!("a run has a part"),
    }
}

/// The tree after `slot` spans across its neighbour on `dir`'s side, working
/// on runs of same-direction splits so it crosses one neighbour at a time.
fn spanned(root: &Node, slot: SlotId, dir: Dir) -> Option<Node> {
    let ax = dir.axis();
    let cross = match ax {
        Axis::Horizontal => Axis::Vertical,
        Axis::Vertical => Axis::Horizontal,
    };
    let mut stop = false;
    let out = span_in(root, slot, ax, cross, dir.forward(), &mut stop);
    if stop { None } else { out }
}

fn span_in(node: &Node, slot: SlotId, ax: Axis, cross: Axis, forward: bool, stop: &mut bool) -> Option<Node> {
    let Node::Split { axis, .. } = node else { return None };
    let mut parts = run(node, *axis);
    let i = parts.iter().position(|(n, _)| contains(n, slot))?;
    let inner = span_in(&parts[i].0, slot, ax, cross, forward, stop);
    if *stop {
        return None;
    }
    if let Some(inner) = inner {
        parts[i].0 = inner;
        return Some(unrun(&parts, *axis));
    }
    let j = if forward { i + 1 } else { i.checked_sub(1)? };
    if *axis != ax || j >= parts.len() {
        return None;
    }
    if !matches!(&parts[i].0, Node::Split { axis, .. } if *axis == cross) {
        *stop = true;
        return None;
    }
    let mut rows = run(&parts[i].0, cross);
    let k = rows.iter().position(|(n, _)| contains(n, slot))?;
    let up = k > 0 && (k + 1 == rows.len() || weight(&rows[..k]) >= weight(&rows[k + 1..]));
    let group: Vec<(Node, f32)> = if up { rows[..k].to_vec() } else { rows[k + 1..].to_vec() };
    let mine = (unrun(&group, cross), parts[i].1);
    let neighbour = parts[j].clone();
    let pair = (unrun(&if forward { [mine, neighbour] } else { [neighbour, mine] }, ax), weight(&group));
    rows = if up {
        std::iter::once(pair).chain(rows[k..].iter().cloned()).collect()
    } else {
        rows[..=k].iter().cloned().chain(std::iter::once(pair)).collect()
    };
    let merged = (unrun(&rows, cross), parts[i].1 + parts[j].1);
    parts.splice(i.min(j)..=i.max(j), [merged]);
    Some(unrun(&parts, ax))
}

/// An action of the user's outside the layout (a skip, a Shepherd change),
/// with how to undo and redo it (REQ-UNDO-01).
#[derive(Clone)]
pub struct Action {
    pub label: String,
    pub undo: std::rc::Rc<dyn Fn()>,
    pub redo: std::rc::Rc<dyn Fn()>,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Action({})", self.label)
    }
}

impl PartialEq for Action {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label && std::rc::Rc::ptr_eq(&self.undo, &other.undo)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Layout(Layout),
    Action(Action),
}

/// What an undo or redo hands back: the layout to show, or an action to run.
#[derive(Debug)]
pub enum Undone {
    Layout(Layout),
    Action(Action),
}

/// One of the user's data changes on the store's undo stack (the daemon's
/// command log, `tod_store::fleet::command_log`): undone or redone by its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataStep {
    pub id: String,
    pub label: String,
    /// When it was made (ms since the epoch).
    pub at: i64,
    /// When it was undone, for one on the redo stack.
    pub undone_at: Option<i64>,
    /// Where it happened (kind, id), so undoing it goes there.
    pub target: Option<(String, String)>,
}

/// What the next ⌘Z or ⌘⇧Z takes: a step of the window's, or a data change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    Window,
    Data(DataStep),
}

/// Which comes next for an undo (`back`) or redo, given the window's history
/// and the store's stacks (`steps`: the undo stack oldest first, then the redo
/// stack): the newer of the window's last step and the store's last data
/// change, or for a redo the one undone last. Also whether the window's redo
/// steps are stale: undone before a newer data change, which ends the chain
/// (the store ends its own when a change is made, and its undone steps from
/// before the window's latest new step are passed over).
pub fn next_step(back: bool, history: &History, steps: &[DataStep]) -> (Option<Next>, bool) {
    let made = steps.iter().filter(|step| step.undone_at.is_none()).map(|step| step.at).max();
    let stale = history.redo_at().is_some_and(|undone| made.is_some_and(|made| made > undone));
    let next = if back {
        let data = steps.iter().rev().find(|step| step.undone_at.is_none()).cloned();
        match (history.undo_at(), data) {
            (Some(window), Some(data)) if data.at > window => Some(Next::Data(data)),
            (Some(_), _) => Some(Next::Window),
            (None, Some(data)) => Some(Next::Data(data)),
            (None, None) => None,
        }
    } else {
        let window = history.redo_at().filter(|_| !stale);
        let data = steps
            .iter()
            .rev()
            .find(|step| step.undone_at.is_some())
            .filter(|step| step.undone_at.is_some_and(|undone| undone > history.chain_at()))
            .cloned();
        match (window, data) {
            (Some(window), Some(data)) if data.undone_at.is_some_and(|undone| undone > window) => Some(Next::Data(data)),
            (Some(_), _) => Some(Next::Window),
            (None, Some(data)) => Some(Next::Data(data)),
            (None, None) => None,
        }
    };
    (next, stale)
}

/// A step done, and when (ms since the epoch). The times order the window's
/// own steps among the data changes on the store's undo stack, so one ⌘Z
/// history spans both (REQ-UNDO-01).
#[derive(Clone, Debug, PartialEq)]
struct Done {
    step: Step,
    at: i64,
}

/// A step undone: its time, kept for when it is redone, and when it was undone.
#[derive(Clone, Debug, PartialEq)]
struct Redoable {
    done: Done,
    undone_at: i64,
}

/// Now, in ms since the epoch: the clock the store's undo stack uses too.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Undo and redo: each change is one entry, a whole layout or an action (REQ-UNDO-01).
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    past: Vec<Done>,
    future: Vec<Redoable>,
    /// When the latest new step was made here: anything undone before it
    /// (here or on the store's stack) can no longer be redone.
    chain_at: i64,
}

impl History {
    const LIMIT: usize = 512;

    pub fn new() -> Self {
        History { past: Vec::new(), future: Vec::new(), chain_at: 0 }
    }

    fn push(&mut self, step: Step) {
        let at = now_ms();
        self.past.push(Done { step, at });
        if self.past.len() > Self::LIMIT {
            self.past.remove(0);
        }
        self.future.clear();
        self.chain_at = at;
    }

    /// Record `before` as the state a change replaced.
    pub fn record(&mut self, before: Layout) {
        self.push(Step::Layout(before));
    }

    /// Record an action done outside the layout.
    pub fn record_action(&mut self, action: Action) {
        self.push(Step::Action(action));
    }

    pub fn undo(&mut self, current: &Layout) -> Option<Undone> {
        let Done { step, at } = self.past.pop()?;
        let (kept, undone) = match step {
            Step::Layout(previous) => (Step::Layout(current.clone()), Undone::Layout(previous)),
            Step::Action(action) => (Step::Action(action.clone()), Undone::Action(action)),
        };
        self.future.push(Redoable { done: Done { step: kept, at }, undone_at: now_ms() });
        Some(undone)
    }

    pub fn redo(&mut self, current: &Layout) -> Option<Undone> {
        let Redoable { done: Done { step, at }, .. } = self.future.pop()?;
        let (kept, redone) = match step {
            Step::Layout(next) => (Step::Layout(current.clone()), Undone::Layout(next)),
            Step::Action(action) => (Step::Action(action.clone()), Undone::Action(action)),
        };
        self.past.push(Done { step: kept, at });
        Some(redone)
    }

    /// The layout an undo (`back`) or redo would show, when the next step is
    /// a layout (an action leaves the layout as it is).
    pub fn next_layout(&self, back: bool) -> Option<&Layout> {
        let step = if back { self.past.last().map(|d| &d.step) } else { self.future.last().map(|r| &r.done.step) };
        match step? {
            Step::Layout(layout) => Some(layout),
            Step::Action(_) => None,
        }
    }

    /// When the step an undo takes back was made.
    pub fn undo_at(&self) -> Option<i64> {
        self.past.last().map(|done| done.at)
    }

    /// When the step a redo puts back was undone.
    pub fn redo_at(&self) -> Option<i64> {
        self.future.last().map(|undone| undone.undone_at)
    }

    /// When the latest new step was made here.
    pub fn chain_at(&self) -> i64 {
        self.chain_at
    }

    /// What an undo (`back`) or redo here would name.
    pub fn next_label(&self, back: bool) -> Option<String> {
        let step = if back { self.past.last().map(|d| &d.step) } else { self.future.last().map(|r| &r.done.step) };
        Some(match step? {
            Step::Layout(_) => "Layout change".to_string(),
            Step::Action(action) => action.label.clone(),
        })
    }

    /// A newer change was made elsewhere (a data change on the store's
    /// stack): what was undone here can no longer be redone.
    pub fn end_redo_chain(&mut self) {
        self.future.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_and_layouts_share_one_history() {
        let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (u, r) = (ran.clone(), ran.clone());
        let action = Action {
            label: "Skipped".into(),
            undo: std::rc::Rc::new(move || u.borrow_mut().push("undo")),
            redo: std::rc::Rc::new(move || r.borrow_mut().push("redo")),
        };
        let mut history = History::new();
        let first = Layout::empty();
        history.record(first.clone());
        history.record_action(action);
        let current = Layout::empty();
        match history.undo(&current) {
            Some(Undone::Action(action)) => (action.undo)(),
            other => panic!("{other:?}"),
        }
        assert!(matches!(history.undo(&current), Some(Undone::Layout(_))));
        assert!(matches!(history.redo(&current), Some(Undone::Layout(_))));
        match history.redo(&current) {
            Some(Undone::Action(action)) => (action.redo)(),
            other => panic!("{other:?}"),
        }
        assert_eq!(*ran.borrow(), ["undo", "redo"]);
    }

    #[test]
    fn split_keeps_source_and_focuses_new_empty_neighbour() {
        let mut layout = Layout::empty();
        layout.set_panel(0, Some(Panel::Inspector));
        let new = layout.split(Axis::Horizontal);
        assert_eq!(layout.focus(), new);
        assert_eq!(layout.panel(0), Some(&Panel::Inspector));
        assert_eq!(layout.panel(new), None);
        let rects = layout.rects();
        assert_eq!(rects[&0].w, 0.5);
        assert_eq!(rects[&new].x, 0.5);
    }

    #[test]
    fn remove_expands_sibling_and_focuses_it() {
        let mut layout = Layout::starter("design");
        layout.set_focus(2);
        assert!(layout.remove_focused());
        assert_eq!(layout.focus(), 1);
        assert_eq!(layout.len(), 2);
        assert!((layout.rects()[&1].w - 0.54).abs() < 1e-4);
    }

    #[test]
    fn last_slot_stays() {
        let mut layout = Layout::empty();
        assert!(!layout.remove_focused());
    }

    #[test]
    fn focus_moves_to_neighbours() {
        let mut layout = Layout::starter("design");
        assert!(layout.focus_dir(Dir::Right));
        assert_eq!(layout.focus(), 1);
        assert!(layout.focus_dir(Dir::Right));
        assert_eq!(layout.focus(), 2);
        assert!(!layout.focus_dir(Dir::Right));
        assert!(layout.focus_dir(Dir::Left));
        assert_eq!(layout.focus(), 1);
    }

    #[test]
    fn uneven_split_picks_best_aligned_slot() {
        // Left column is one slot; right column is a tall slot over a short one.
        let mut layout = Layout::from_parts(
            Node::Split {
                axis: Axis::Horizontal,
                ratio: 0.5,
                a: Box::new(Node::Slot(0)),
                b: Box::new(Node::Split {
                    axis: Axis::Vertical,
                    ratio: 0.8,
                    a: Box::new(Node::Slot(1)),
                    b: Box::new(Node::Slot(2)),
                }),
            },
            vec![(0, None), (1, None), (2, None)],
            0,
        );
        assert_eq!(layout.neighbour(Dir::Right), Some(1));
        layout.set_focus(2);
        assert_eq!(layout.neighbour(Dir::Left), Some(0));
    }

    #[test]
    fn push_edge_moves_shared_divider_and_stops_at_minimum() {
        let mut layout = Layout::starter("design");
        let before = layout.rects()[&0].w;
        assert!(layout.has_edge(Dir::Right) && !layout.has_edge(Dir::Left));
        assert!(layout.push_edge(Dir::Right, PUSH_STEP));
        assert!(layout.rects()[&0].w > before);
        // Window edges are fixed.
        assert!(!layout.push_edge(Dir::Left, PUSH_STEP));
        while layout.push_edge(Dir::Right, PUSH_STEP) {}
        let rects = layout.rects();
        assert!(rects[&1].w / (rects[&1].w + rects[&2].w) > 0.0);
        assert!(rects[&0].w <= 1. - MIN_RATIO + 1e-3);
    }

    #[test]
    fn set_ratio_clamps() {
        let mut layout = Layout::pair("design");
        assert!(layout.set_ratio(&[], 0.0));
        assert!((layout.rects()[&0].w - MIN_RATIO).abs() < 1e-4);
    }

    #[test]
    fn set_panel_leaves_other_slots_alone() {
        let mut layout = Layout::starter("design");
        assert!(layout.set_panel(1, Some(Panel::Activity)));
        assert_eq!(layout.panel(0), Some(&Panel::Collection("design".into())));
        assert_eq!(layout.panel(2), Some(&Panel::Conversation));
        assert!(!layout.set_panel(1, Some(Panel::Activity)));
    }

    fn data(id: &str, at: i64, undone_at: Option<i64>) -> DataStep {
        DataStep { id: id.into(), label: format!("Change {id}"), at, undone_at, target: None }
    }

    #[test]
    fn undo_takes_the_newer_of_the_windows_step_and_the_stores_change() {
        let mut history = History::new();
        let (next, _) = next_step(true, &history, &[]);
        assert_eq!(next, None, "nothing to undo");
        history.record(four());
        let now = now_ms();
        let older = [data("a", now - 60_000, None)];
        let newer = [data("a", now - 60_000, None), data("b", now + 60_000, None)];
        assert_eq!(next_step(true, &history, &older).0, Some(Next::Window), "the layout change is newer");
        assert_eq!(next_step(true, &history, &newer).0, Some(Next::Data(newer[1].clone())), "the data change is newer");
        let only_data = History::new();
        assert_eq!(next_step(true, &only_data, &older).0, Some(Next::Data(older[0].clone())));
    }

    #[test]
    fn redo_takes_the_one_undone_last_and_a_newer_change_ends_the_chain() {
        let mut history = History::new();
        history.record(four());
        let current = four();
        history.undo(&current).expect("undone");
        let undone = history.redo_at().expect("undone at");
        // The store's change undone after the window's step: redone first.
        let after = [data("a", undone - 60_000, Some(undone + 1))];
        assert_eq!(next_step(false, &history, &after), (Some(Next::Data(after[0].clone())), false));
        // Undone before it: the window's step first.
        let before = [data("a", undone - 60_000, Some(undone - 1))];
        assert_eq!(next_step(false, &history, &before), (Some(Next::Window), false));
        // A data change made after the window's undo ends the window's chain.
        let newer = [data("b", undone + 60_000, None)];
        assert_eq!(next_step(false, &history, &newer), (None, true));
        // And a new step of the window's passes over the store's older undone ones.
        let mut fresh = History::new();
        let stale = [data("a", now_ms() - 120_000, Some(now_ms() - 60_000))];
        fresh.record(four());
        assert_eq!(next_step(false, &fresh, &stale), (None, false));
    }

    #[test]
    fn history_undoes_and_redoes() {
        let mut layout = Layout::starter("design");
        let mut history = History::new();
        let before = layout.clone();
        history.record(layout.clone());
        layout.split(Axis::Vertical);
        let Some(Undone::Layout(undone)) = history.undo(&layout) else { panic!("a layout") };
        assert_eq!(undone, before);
        let Some(Undone::Layout(redone)) = history.redo(&undone) else { panic!("a layout") };
        assert_eq!(redone.len(), 4);
        assert!(history.undo(&redone).is_some());
        assert!(!history.can_undo());
    }

    fn four() -> Layout {
        let split = |a, b| Node::Split { axis: Axis::Horizontal, ratio: 0.5, a: Box::new(a), b: Box::new(b) };
        Layout::from_parts(
            split(split(Node::Slot(0), Node::Slot(1)), split(Node::Slot(2), Node::Slot(3))),
            vec![
                (0, Some(Panel::Collection("a".into()))),
                (1, Some(Panel::Inspector)),
                (2, Some(Panel::Collection("b".into()))),
                (3, Some(Panel::Inspector)),
            ],
            0,
        )
    }

    #[test]
    fn pairs_follow_their_own_collection() {
        let mut layout = four();
        assert_eq!(layout.follow(1), Follow::Any, "a new slot follows any panel");
        assert!(layout.set_follow(1, Follow::Slot(0)));
        assert!(layout.set_follow(3, Follow::Slot(2)));
        assert_eq!(layout.follow(3), Follow::Slot(2));
        assert!(!layout.set_follow(0, Follow::Any), "a collection has no pin");
        assert!(!layout.set_follow(1, Follow::Slot(1)), "a panel cannot follow itself");
    }

    #[test]
    fn loops_are_left_out() {
        let mut layout = four();
        assert!(layout.set_follow(1, Follow::Slot(3)));
        assert!(!layout.follow_choices(3).contains(&1), "3 following 1 would loop");
        assert!(!layout.set_follow(3, Follow::Slot(1)));
        assert!(layout.follow_choices(3).contains(&0));
    }

    #[test]
    fn removing_the_followed_slot_goes_back_to_any_and_undo_restores_it() {
        let mut layout = four();
        layout.set_follow(3, Follow::Slot(2));
        let mut history = History::new();
        history.record(layout.clone());
        layout.set_focus(2);
        assert!(layout.remove_focused());
        assert_eq!(layout.follow(3), Follow::Any);
        let Some(Undone::Layout(restored)) = history.undo(&layout) else { panic!("a layout") };
        assert_eq!(restored.follow(3), Follow::Slot(2), "undo brings the pair back");
    }

    #[test]
    fn a_link_stays_when_the_followed_collection_is_swapped() {
        let mut layout = four();
        layout.set_follow(1, Follow::Slot(0));
        layout.set_panel(0, Some(Panel::Collection("other".into())));
        assert_eq!(layout.follow(1), Follow::Slot(0));
        layout.set_panel(0, Some(Panel::Conversation));
        assert_eq!(layout.follow(1), Follow::Any, "a conversation cannot be followed");
    }

    #[test]
    fn a_saved_tasks_panel_loads_as_an_empty_slot() {
        let layout = Layout::starter("c");
        let mut value = serde_json::to_value(&layout).unwrap();
        let panels = value["panels"].as_object_mut().unwrap();
        let slot = panels.keys().next().unwrap().clone();
        panels.insert(slot.clone(), serde_json::json!("Tasks"));
        let loaded: Layout = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.panel(slot.parse().unwrap()), None);
    }

    #[test]
    fn panels_of_one_kind_are_numbered() {
        let layout = four();
        assert_eq!(layout.panel_name(1).as_deref(), Some("Inspector 1"));
        assert_eq!(layout.panel_name(3).as_deref(), Some("Inspector 2"));
        let starter = Layout::starter("c");
        assert_eq!(starter.panel_name(1).as_deref(), Some("Inspector"));
    }

    #[test]
    fn the_floating_inspector_has_a_name_even_beside_other_inspectors() {
        let mut layout = four();
        let float = layout.open_float("an-item");
        assert_eq!(layout.panel_name(float).as_deref(), Some("Inspector"), "it is in no slot, so it has no number");
        assert_eq!(layout.panel_name(1).as_deref(), Some("Inspector 1"));
    }

    #[test]
    fn links_are_saved_with_the_layout() {
        let mut layout = four();
        layout.set_follow(1, Follow::Item("node".into()));
        let text = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<Layout>(&text).unwrap().follow(1), Follow::Item("node".into()));
        let old = text.replace(r#","links":{"1":{"Item":"node"}}"#, "");
        assert_eq!(serde_json::from_str::<Layout>(&old).unwrap().follow(1), Follow::Any, "an older file has no links");
    }

    #[test]
    fn layout_round_trips_through_json() {
        let layout = Layout::pair("design");
        let text = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<Layout>(&text).unwrap(), layout);
    }

    fn h(a: Node, b: Node) -> Node {
        Node::Split { axis: Axis::Horizontal, ratio: 0.5, a: Box::new(a), b: Box::new(b) }
    }
    fn v(a: Node, b: Node) -> Node {
        Node::Split { axis: Axis::Vertical, ratio: 0.5, a: Box::new(a), b: Box::new(b) }
    }
    fn plain(root: Node, n: u32, focus: SlotId) -> Layout {
        Layout::from_parts(root, (0..n).map(|i| (i, Some(Panel::Inspector))).collect(), focus)
    }

    #[test]
    fn a_slot_below_a_column_spans_right_to_run_below_both() {
        // A over C on the left, B on the right: C spans right.
        let mut layout = plain(h(v(Node::Slot(0), Node::Slot(2)), Node::Slot(1)), 3, 2);
        assert!(layout.can_span(Dir::Right));
        assert!(layout.span(Dir::Right));
        assert_eq!(layout.root(), &v(h(Node::Slot(0), Node::Slot(1)), Node::Slot(2)));
        let rects = layout.rects();
        assert_eq!(rects[&2], Rect { x: 0., y: 0.5, w: 1., h: 0.5 });
        assert_eq!(rects[&0], Rect { x: 0., y: 0., w: 0.5, h: 0.5 });
    }

    #[test]
    fn the_neighbour_moves_beside_the_rest_of_the_old_column() {
        // Slot 0 spans down over 2: 1 stays on top beside it, 2 moves under.
        let mut layout = plain(v(h(Node::Slot(0), Node::Slot(1)), Node::Slot(2)), 3, 0);
        assert!(layout.span(Dir::Down));
        assert_eq!(layout.root(), &h(Node::Slot(0), v(Node::Slot(1), Node::Slot(2))));
    }

    #[test]
    fn span_is_offered_only_where_it_is_possible() {
        let mut layout = plain(h(Node::Slot(0), Node::Slot(1)), 2, 0);
        // A plain pair: spanning right would swallow the neighbour's whole column.
        assert!(!layout.can_span(Dir::Left));
        assert!(!layout.can_span(Dir::Up));
        assert!(!layout.span(Dir::Right), "the neighbour is a single slot, with nothing beside it");
        assert_eq!(layout.root(), &h(Node::Slot(0), Node::Slot(1)));
    }

    #[test]
    fn span_keeps_every_slot_and_panel() {
        let mut layout = plain(h(v(Node::Slot(0), Node::Slot(2)), v(Node::Slot(1), Node::Slot(3))), 4, 2);
        let before: Vec<_> = layout.slots().collect();
        assert!(layout.span(Dir::Right));
        assert_eq!(layout.slots().collect::<Vec<_>>(), before);
        assert_eq!(layout.rects().len(), 4);
        assert_eq!(layout.focus(), 2);
        let rects = layout.rects();
        assert!((rects[&2].w - 1.).abs() < 1e-4, "slot 2 now runs across the window");
        let area: f32 = rects.values().map(|r| r.w * r.h).sum();
        assert!((area - 1.).abs() < 1e-4, "the slots still tile the window");
    }

    #[test]
    fn a_span_is_one_undo_step() {
        let mut layout = plain(h(v(Node::Slot(0), Node::Slot(2)), Node::Slot(1)), 3, 2);
        let mut history = History::new();
        let before = layout.clone();
        assert!(layout.span(Dir::Right));
        history.record(before.clone());
        match history.undo(&layout) {
            Some(Undone::Layout(back)) => assert_eq!(back, before),
            other => panic!("expected a layout, got {other:?}"),
        }
    }

    #[test]
    fn dividers_name_every_split_and_turn_a_pointer_into_a_ratio() {
        let layout = plain(h(Node::Slot(0), v(Node::Slot(1), Node::Slot(2))), 3, 0);
        let dividers = layout.dividers();
        assert_eq!(dividers.len(), 2);
        assert_eq!(dividers[0].key(), "");
        assert_eq!(dividers[1].key(), "b");
        assert_eq!(dividers[1].split, Rect { x: 0.5, y: 0., w: 0.5, h: 1. });
        // Three quarters of the way down the right column.
        assert!((dividers[1].ratio_at(0.7, 0.75) - 0.75).abs() < 1e-4);
        let mut layout = layout;
        assert!(layout.set_ratio(&[true], dividers[1].ratio_at(0.7, 0.25)));
        assert!((layout.rects()[&1].h - 0.25).abs() < 1e-4);
        assert!(!layout.set_ratio(&[true, true], 0.5), "a slot has no divider");
    }

    #[test]
    fn a_floating_inspector_is_not_a_slot_and_is_never_saved_or_undone() {
        let mut layout = four();
        let slot = layout.open_float("task-1");
        assert!(!layout.slots().any(|s| s == slot), "it is not in the tree");
        assert_eq!(layout.panel(slot), Some(&Panel::Inspector));
        assert_eq!(layout.follow(slot), Follow::Item("task-1".into()));
        assert!(layout.rect(slot).is_some());
        assert_eq!(layout.focus(), slot);
        assert!(layout.float_focused());
        assert_eq!(layout.open_float("task-2"), slot, "an open one is reused");
        assert_eq!(layout.follow(slot), Follow::Item("task-2".into()));
        let back = serde_json::from_str::<Layout>(&serde_json::to_string(&layout).unwrap()).unwrap();
        assert_eq!(back.float(), None);
        assert!(layout.close_float());
        assert_eq!(layout.focus(), 0, "focus returns to where it was");
        assert!(!layout.close_float());
        assert_eq!(layout.without_float(), layout);
    }

    #[test]
    fn a_peek_floats_any_panel_and_closes_when_focus_leaves_it() {
        let mut layout = four();
        let peek = layout.open_peek(Panel::Shepherd, Anchor::Status, true, Some("count".into()));
        assert!(!layout.slots().any(|s| s == peek), "it is not in the tree");
        assert_eq!(layout.panel(peek), Some(&Panel::Shepherd));
        assert_eq!(layout.follow(peek), Follow::Any, "it holds no item");
        assert_eq!(layout.rect(peek), Some(Anchor::Status.rect()));
        assert_eq!(layout.focus(), peek);
        assert!(layout.set_focus(2));
        assert_eq!(layout.float(), None, "focusing a slot outside it closes it");
        // One at a time: a peek replaces another, and the floating inspector replaces both.
        let first = layout.open_peek(Panel::Shepherd, Anchor::Status, true, None);
        let second = layout.open_peek(Panel::Blockers, Anchor::Status, true, None);
        assert_ne!(first, second);
        assert_eq!(layout.float().map(|f| f.from), Some(2), "it came from the slot the first came from");
        layout.open_float("task-1");
        assert_eq!(layout.float().map(|f| (f.panel.clone(), f.from)), Some((Panel::Inspector, 2)));
        assert!(layout.close_float());
        assert_eq!(layout.focus(), 2);
    }

    #[test]
    fn the_keys_peek_leaves_focus_where_it_is() {
        let mut layout = four();
        layout.set_focus(2);
        let peek = layout.open_peek(Panel::Keys, Anchor::Keys, false, None);
        assert_eq!(layout.focus(), 2);
        assert_eq!(layout.content_focus(), 2, "it lists the keys of the focused slot");
        assert_eq!(layout.dock_float(), layout.keys_slot(), "docked, Keys goes to its own slot");
        assert!(layout.float().is_none() && layout.panel(peek).is_none());
        assert_eq!(layout.focus(), 2, "which does not take focus");
    }

    #[test]
    fn docking_a_peek_keeps_its_id_in_the_next_empty_slot_else_a_new_one() {
        let mut layout = four();
        layout.set_panel(2, None);
        layout.set_focus(1);
        let peek = layout.open_peek(Panel::Shepherd, Anchor::Status, true, None);
        assert_eq!(layout.dock_float(), Some(peek), "the slot takes the peek's id, so its state goes with it");
        assert!(!layout.slots().any(|s| s == 2), "the empty slot after the one it came from is used");
        assert_eq!(layout.panel(peek), Some(&Panel::Shepherd));
        assert_eq!(layout.focus(), peek);
        assert_eq!(layout.len(), 4);
        // No empty slot: a new one beside the slot it came from.
        layout.set_focus(0);
        let peek = layout.open_peek(Panel::Blockers, Anchor::Status, true, None);
        assert_eq!(layout.dock_float(), Some(peek));
        assert_eq!(layout.len(), 5);
        assert_eq!(layout.panel(0), Some(&Panel::Collection("a".into())), "the slot it came from keeps its panel");
        assert_eq!(layout.rects()[&peek].x, layout.rects()[&0].x + layout.rects()[&0].w, "to its right");
        let back = serde_json::from_str::<Layout>(&serde_json::to_string(&layout).unwrap()).unwrap();
        assert_eq!(back.panel(peek), Some(&Panel::Blockers), "and it is saved with the view");
        // A floating inspector docks pinned to its item.
        let float = layout.open_float("task-1");
        assert_eq!(layout.dock_float(), Some(float));
        assert_eq!(layout.follow(float), Follow::Item("task-1".into()));
        assert_eq!(layout.dock_float(), None, "nothing to dock");
    }

    #[test]
    fn a_peek_changes_what_it_shows_and_leaves_nothing_saved() {
        let mut layout = four();
        let peek = layout.open_peek(Panel::Collection(String::new()), Anchor::Status, true, None);
        assert!(layout.set_float_panel(peek, Panel::Collection("unsaved-1".into())));
        assert_eq!(layout.panel(peek), Some(&Panel::Collection("unsaved-1".into())));
        assert!(!layout.set_float_panel(0, Panel::Shepherd), "a slot of the tree is not the peek");
        layout.widths.insert(peek, vec![]);
        let saved = layout.without_float();
        assert_eq!(saved.float(), None);
        assert!(!saved.widths.contains_key(&peek), "nothing set for its slot is saved");
    }

    #[test]
    fn a_detail_target_is_the_inspector_that_follows_the_source() {
        let mut layout = four();
        assert_eq!(layout.detail_target(0), Some(1), "the first inspector following any panel");
        layout.set_follow(1, Follow::Slot(2));
        layout.set_follow(3, Follow::Slot(0));
        assert_eq!(layout.detail_target(0), Some(3));
        assert_eq!(layout.detail_target(2), Some(1));
        layout.set_follow(3, Follow::Item("x".into()));
        assert_eq!(layout.detail_target(0), None, "none is bound to it: the item floats");
    }

    #[test]
    fn keys_are_kept_in_a_slot_and_list_the_slot_focused_before() {
        let mut layout = four();
        layout.set_focus(2);
        assert!(layout.toggle_keys());
        let keys = layout.keys_slot().expect("a Keys slot");
        assert_eq!(layout.focus(), 2, "focus stays");
        assert_eq!(layout.content_focus(), 2);
        layout.set_focus(keys);
        assert_eq!(layout.content_focus(), 2, "the Keys slot lists the keys of the slot focus left");
        layout.set_focus(0);
        assert_eq!(layout.content_focus(), 0);
        assert!(layout.toggle_keys());
        assert_eq!(layout.keys_slot(), None);
        assert_eq!(layout.len(), 4);
        assert_eq!(layout.focus(), 0);
    }

    #[test]
    fn column_widths_are_each_slots_own_and_saved_with_the_layout() {
        let mut layout = Layout::pair("a");
        let (first, second) = (0, 1);
        layout.set_panel(second, Some(Panel::Collection("a".into())));
        assert!(layout.set_column_width(first, Column::Cost, 120.));
        assert!(!layout.set_column_width(first, Column::Cost, 120.), "no change");
        assert_eq!(layout.column_width(first, Column::Cost), 120.);
        assert_eq!(layout.column_width(second, Column::Cost), Column::Cost.default_width(), "another slot keeps its own");
        assert!(layout.set_column_width(first, Column::Phase, 9000.));
        assert_eq!(layout.column_width(first, Column::Phase), Column::WIDTH_RANGE.1);
        let again: Layout = serde_json::from_value(serde_json::to_value(&layout).unwrap()).unwrap();
        assert_eq!(again.column_width(first, Column::Cost), 120.);
        assert_eq!(layout.popped_out(first).unwrap().column_width(0, Column::Cost), 120.);
        layout.set_column_width(first, Column::Cost, Column::Cost.default_width());
        layout.set_column_width(first, Column::Phase, Column::Phase.default_width());
        assert!(!serde_json::to_string(&layout).unwrap().contains("widths"), "defaults store nothing");
        assert!(!layout.set_column_width(2, Column::Cost, 100.), "only a collection panel has widths");
    }

    #[test]
    fn a_lone_keys_slot_is_emptied() {
        let mut layout = Layout::empty();
        layout.toggle_keys();
        assert_eq!(layout.len(), 2);
        let keys = layout.keys_slot().unwrap();
        layout.set_focus(keys);
        assert!(layout.toggle_keys());
        assert_eq!(layout.len(), 1);
    }

    #[test]
    fn a_conversation_can_follow_a_panel_and_an_item() {
        let mut layout = Layout::pair("a");
        assert!(layout.set_follow(1, Follow::Slot(0)));
        assert_eq!(layout.follow(1), Follow::Slot(0));
        assert!(layout.set_follow(1, Follow::Item("x".into())));
        assert!(!layout.set_follow(0, Follow::Any), "a collection has no pin");
    }

    #[test]
    fn pop_out_copies_the_panel_with_its_configuration() {
        let mut layout = four();
        layout.set_follow(1, Follow::Item("kept".into()));
        layout.set_follow(3, Follow::Slot(2));
        let out = layout.popped_out(1).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out.panel(0), Some(&Panel::Inspector));
        assert_eq!(out.follow(0), Follow::Item("kept".into()));
        assert_eq!(layout.popped_out(3).unwrap().follow(0), Follow::Any, "a link to a slot cannot cross windows");
        assert_eq!(layout.panel(1), Some(&Panel::Inspector), "the source keeps its panel");
    }
}
