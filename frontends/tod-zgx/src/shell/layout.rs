//! The window's slot tree (`doc/ui/shell-redesign.md`): a split arrangement of
//! slots, each holding one panel or empty. Pure data with no UI, so every rule
//! (split, remove, directional focus, edge push, undo) is tested here.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    Tasks,
    Lifecycle,
    Workflows,
    Activity,
    /// Gets stalled tasks moving again (`doc/redesign/supervision.md`).
    Shepherd,
    /// What waits on the user, one brief at a time.
    Blockers,
}

impl Panel {
    /// The keys that work in this panel (F1), as (keys, what they do).
    pub fn keys(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Panel::Collection(_) | Panel::Tasks => &[
                ("↑ ↓", "Browse"),
                ("← →", "Parent or collapse, expand"),
                ("⇧↑ ⇧↓", "Mark a range"),
                ("Page Up/Down", "Page"),
                ("Enter", "Select"),
                ("/", "Edit the config"),
            ],
            Panel::Inspector => &[("1–9", "Answer the decision")],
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
            Panel::Lifecycle | Panel::Workflows | Panel::Activity => &[("↑ ↓", "Move")],
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Panel::Collection(_) => "Collection",
            Panel::Inspector => "Inspector",
            Panel::Conversation => "Conversation",
            Panel::Tasks => "Tasks",
            Panel::Lifecycle => "Lifecycle",
            Panel::Workflows => "Workflows",
            Panel::Activity => "Activity",
            Panel::Shepherd => "Shepherd",
            Panel::Blockers => "Resolve blockers",
        }
    }

    /// The icon on the slot's kind tab (a Zeron icon name).
    pub fn icon_name(&self) -> &'static str {
        match self {
            Panel::Collection(_) => "list",
            Panel::Inspector => "info-square",
            Panel::Conversation => "chat-round-line",
            Panel::Tasks => "checklist",
            Panel::Lifecycle => "git-branch",
            Panel::Workflows => "widget",
            Panel::Activity => "clock-circle",
            Panel::Shepherd => "users-group-rounded",
            Panel::Blockers => "inbox",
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
            focus: 0,
            next: 1,
            links: BTreeMap::new(),
        }
    }

    /// A layout from a tree written as `Node`s, with each slot's panel.
    pub fn from_parts(root: Node, panels: Vec<(SlotId, Option<Panel>)>, focus: SlotId) -> Self {
        let next = panels.iter().map(|(id, _)| id + 1).max().unwrap_or(0);
        Layout { root, panels: panels.into_iter().collect(), focus, next, links: BTreeMap::new(), sources: BTreeMap::new() }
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
        self.panels.get(&slot)?.as_ref()
    }

    pub fn slots(&self) -> impl Iterator<Item = SlotId> + '_ {
        self.panels.keys().copied()
    }

    pub fn len(&self) -> usize {
        self.panels.len()
    }

    pub fn set_focus(&mut self, slot: SlotId) -> bool {
        if self.panels.contains_key(&slot) && self.focus != slot {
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
                }
                *held = panel;
                self.repair_links();
                true
            }
            _ => false,
        }
    }

    /// The collection `slot` takes its tasks from, by id.
    pub fn source(&self, slot: SlotId) -> Option<&str> {
        self.sources.get(&slot).map(String::as_str)
    }

    /// Take `slot`'s tasks from the collection `id`. Only Resolve blockers and
    /// the Shepherd have a source.
    pub fn set_source(&mut self, slot: SlotId, id: &str) -> bool {
        if !matches!(self.panel(slot), Some(Panel::Blockers | Panel::Shepherd)) || self.source(slot) == Some(id) {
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
        Some(if same.len() > 1 {
            format!("{kind} {}", same.iter().position(|other| *other == slot).unwrap() + 1)
        } else {
            kind.to_string()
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

/// Undo and redo: each change is one entry, a whole layout or an action (REQ-UNDO-01).
#[derive(Clone, Debug, PartialEq)]
pub struct History {
    past: Vec<Step>,
    future: Vec<Step>,
}

impl History {
    const LIMIT: usize = 200;

    pub fn new() -> Self {
        History { past: Vec::new(), future: Vec::new() }
    }

    fn push(&mut self, step: Step) {
        self.past.push(step);
        if self.past.len() > Self::LIMIT {
            self.past.remove(0);
        }
        self.future.clear();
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
        Some(match self.past.pop()? {
            Step::Layout(previous) => {
                self.future.push(Step::Layout(current.clone()));
                Undone::Layout(previous)
            }
            Step::Action(action) => {
                self.future.push(Step::Action(action.clone()));
                Undone::Action(action)
            }
        })
    }

    pub fn redo(&mut self, current: &Layout) -> Option<Undone> {
        Some(match self.future.pop()? {
            Step::Layout(next) => {
                self.past.push(Step::Layout(current.clone()));
                Undone::Layout(next)
            }
            Step::Action(action) => {
                self.past.push(Step::Action(action.clone()));
                Undone::Action(action)
            }
        })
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
    fn panels_of_one_kind_are_numbered() {
        let layout = four();
        assert_eq!(layout.panel_name(1).as_deref(), Some("Inspector 1"));
        assert_eq!(layout.panel_name(3).as_deref(), Some("Inspector 2"));
        let starter = Layout::starter("c");
        assert_eq!(starter.panel_name(1).as_deref(), Some("Inspector"));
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
}
