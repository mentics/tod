//! A surface that keeps its own undo steps (the workflow graph) claims its
//! node here, so ⌘Z with the keyboard in it undoes its own last edit and the
//! window's history keeps to what it covers ("each separate scope keeps its
//! own steps", `doc/redesign/undo.md`). NodeIds are generational, so a claim
//! on a node that is gone never matches another.

use std::{cell::{Cell, RefCell}, rc::Rc};
use zgx::scene::NodeId;

thread_local! {
    static OWNER: Cell<Option<NodeId>> = const { Cell::new(None) };
    static ESCAPE: RefCell<Option<(NodeId, Rc<dyn Fn() -> bool>)>> = const { RefCell::new(None) };
}

/// The surface also keeps Escape while `holds` says it has something to
/// leave (a name being typed, an arrow being drawn): the window's Escape
/// (close settings) waits until it has nothing.
pub fn claim_escape(node: NodeId, holds: Rc<dyn Fn() -> bool>) {
    ESCAPE.with(|escape| *escape.borrow_mut() = Some((node, holds)));
}

/// Whether Escape typed at `target` is the surface's to use first.
pub fn owns_escape(target: NodeId) -> bool {
    ESCAPE.with(|escape| {
        escape
            .borrow()
            .as_ref()
            .is_some_and(|(node, holds)| *node == target && holds())
    })
}

pub fn claim(node: NodeId) {
    OWNER.with(|owner| owner.set(Some(node)));
}

/// Whether the key's target is a surface with its own undo.
pub fn owns(target: NodeId) -> bool {
    OWNER.with(|owner| owner.get() == Some(target))
}
