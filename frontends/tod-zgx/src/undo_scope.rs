//! A surface that keeps its own undo steps (the workflow graph) claims its
//! node here, so ⌘Z with the keyboard in it undoes its own last edit and the
//! window's history keeps to what it covers ("each separate scope keeps its
//! own steps", `doc/redesign/undo.md`). NodeIds are generational, so a claim
//! on a node that is gone never matches another.

use std::cell::Cell;
use zgx::scene::NodeId;

thread_local! {
    static OWNER: Cell<Option<NodeId>> = const { Cell::new(None) };
}

pub fn claim(node: NodeId) {
    OWNER.with(|owner| owner.set(Some(node)));
}

/// Whether the key's target is a surface with its own undo.
pub fn owns(target: NodeId) -> bool {
    OWNER.with(|owner| owner.get() == Some(target))
}
