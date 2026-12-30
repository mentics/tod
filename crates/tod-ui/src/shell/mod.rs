//! The redesigned window shell: slots, panels and saved views
//! (`doc/ui/shell-redesign.md`).

/// The Zeron icons the shell draws, checked against the set by a test.
#[cfg(test)]
pub const ICONS_USED: &[&str] = &[
    "settings", "magnifer", "split-columns", "keyboard", "alt-arrow-down", "list", "info-square",
    "chat-round-line", "checklist", "git-branch", "widget", "clock-circle", "users-group-rounded", "inbox", "document",
];

pub mod layout;
pub(crate) mod panel_export;
pub mod selection;
pub mod views;
pub mod view;
pub mod settings;
