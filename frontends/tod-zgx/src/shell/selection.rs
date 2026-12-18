//! What each panel has selected, and so what each inspector or conversation
//! shows (REQ-FOLLOW-01). Plain data: the rules are tested here.
//!
//! A selection is an item id from a slot. An inspector shows the newer of what
//! its link brings it and what was opened inside it (a link inside an inspector
//! opens there, until the followed panel's next selection).

use super::layout::{Follow, Layout, Panel, SlotId};
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Selections {
    seq: u64,
    /// Each slot's latest selection, and when.
    by_slot: BTreeMap<SlotId, (u64, String)>,
    /// The latest selection in any slot.
    last: Option<(u64, SlotId, String)>,
}

impl Selections {
    /// `slot` selected `id` (a click, or Enter on a row; a link inside an inspector).
    pub fn select(&mut self, slot: SlotId, id: impl Into<String>) {
        self.seq += 1;
        let id = id.into();
        self.by_slot.insert(slot, (self.seq, id.clone()));
        self.last = Some((self.seq, slot, id));
    }

    /// The item `slot` shows, given its link in `layout`.
    pub fn shown(&self, layout: &Layout, slot: SlotId) -> Option<String> {
        self.shown_at(layout, slot, layout.len() + 1).map(|(_, id)| id)
    }

    fn shown_at(&self, layout: &Layout, slot: SlotId, depth: usize) -> Option<(u64, String)> {
        if depth == 0 {
            return None;
        }
        let source = match layout.follow(slot) {
            Follow::Item(id) => return Some((u64::MAX, id)),
            Follow::Any => self.last.as_ref().map(|(seq, _, id)| (*seq, id.clone())),
            Follow::Slot(target) => self.selection_of(layout, target, depth - 1),
        };
        let own = self.by_slot.get(&slot).cloned();
        newer(source, own)
    }

    /// What a followed slot has selected. An inspector's selection is what it shows.
    fn selection_of(&self, layout: &Layout, slot: SlotId, depth: usize) -> Option<(u64, String)> {
        if layout.panel(slot) == Some(&Panel::Inspector) {
            self.shown_at(layout, slot, depth)
        } else {
            self.by_slot.get(&slot).cloned()
        }
    }

    /// The latest selection of `slot` itself (a collection's selected row).
    pub fn selected(&self, slot: SlotId) -> Option<&str> {
        self.by_slot.get(&slot).map(|(_, id)| id.as_str())
    }
}

fn newer(a: Option<(u64, String)>, b: Option<(u64, String)>) -> Option<(u64, String)> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.0 > a.0 { b } else { a }),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::layout::{Axis, Node};

    /// Collection 0, inspector 1, collection 2, inspector 3.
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
    fn any_panel_shows_the_last_selection_anywhere() {
        let layout = four();
        let mut s = Selections::default();
        assert_eq!(s.shown(&layout, 1), None);
        s.select(0, "x");
        s.select(2, "y");
        assert_eq!(s.shown(&layout, 1).as_deref(), Some("y"));
        assert_eq!(s.shown(&layout, 3).as_deref(), Some("y"));
    }

    #[test]
    fn a_paired_inspector_changes_only_with_its_collection() {
        let mut layout = four();
        layout.set_follow(1, Follow::Slot(0));
        layout.set_follow(3, Follow::Slot(2));
        let mut s = Selections::default();
        s.select(0, "x");
        s.select(2, "y");
        assert_eq!(s.shown(&layout, 1).as_deref(), Some("x"));
        assert_eq!(s.shown(&layout, 3).as_deref(), Some("y"));
        s.select(0, "z");
        assert_eq!(s.shown(&layout, 3).as_deref(), Some("y"), "the other pair is untouched");
    }

    #[test]
    fn a_link_opens_inside_the_inspector_until_the_next_selection() {
        let mut layout = four();
        layout.set_follow(1, Follow::Slot(0));
        let mut s = Selections::default();
        s.select(0, "x");
        s.select(1, "linked");
        assert_eq!(s.shown(&layout, 1).as_deref(), Some("linked"));
        s.select(0, "next");
        assert_eq!(s.shown(&layout, 1).as_deref(), Some("next"));
    }

    #[test]
    fn a_pinned_item_stays_and_an_inspector_can_be_followed() {
        let mut layout = four();
        layout.set_follow(1, Follow::Item("kept".into()));
        layout.set_follow(3, Follow::Slot(1));
        let mut s = Selections::default();
        s.select(0, "x");
        assert_eq!(s.shown(&layout, 1).as_deref(), Some("kept"));
        assert_eq!(s.shown(&layout, 3).as_deref(), Some("kept"), "following an inspector shows what it shows");
    }
}
