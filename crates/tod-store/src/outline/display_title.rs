//! How an item is named wherever it is shown to the user.
//!
//! A task's ticket id is stored beside its title (`node_fields.ticket`), never
//! inside it, and every display reads `TICKET: title`. [`DisplayTitle`] is the
//! one place that is decided: a view calls [`DisplayTitle::display_title`], or
//! [`DisplayTitle::title_parts`] when it draws the ticket as its own element (a
//! link). The stored `title` is only for editing, comparing and passing on.

use std::fmt;

use crate::fleet::FleetTask;
use crate::outline::archive::ArchivedNode;
use crate::outline::types::{FlatNodeRow, Node, OutlineList};

/// An item's title and the ticket shown ahead of it; `Display` joins them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleParts<'a> {
    /// The ticket id, never empty.
    pub ticket: Option<&'a str>,
    /// The title without the ticket.
    pub title: &'a str,
}

impl<'a> TitleParts<'a> {
    /// A title with no ticket.
    pub fn plain(title: &'a str) -> Self {
        Self { ticket: None, title }
    }

    /// `TICKET: `, what goes ahead of the title. For a view that draws it as
    /// an element of its own.
    pub fn ticket_prefix(&self) -> Option<String> {
        self.ticket.map(|ticket| format!("{ticket}: "))
    }

    /// A title and its ticket, if it has one. A title that was stored with
    /// this ticket already at its start is not given it twice.
    pub fn new(ticket: Option<&'a str>, title: &'a str) -> Self {
        match ticket.map(str::trim).filter(|t| !t.is_empty()) {
            Some(ticket) => Self { ticket: Some(ticket), title: strip_ticket_prefix(title, ticket) },
            None => Self::plain(title),
        }
    }
}

impl fmt::Display for TitleParts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.ticket, self.ticket_prefix()) {
            (Some(ticket), _) if self.title.trim().is_empty() => f.write_str(ticket),
            (_, Some(prefix)) => write!(f, "{prefix}{}", self.title),
            _ => f.write_str(self.title),
        }
    }
}

/// An item with a title to show.
pub trait DisplayTitle {
    fn title_parts(&self) -> TitleParts<'_>;

    /// The title as the user sees it: `TICKET: title` for a task with a ticket.
    fn display_title(&self) -> String {
        self.title_parts().to_string()
    }
}

impl DisplayTitle for Node {
    fn title_parts(&self) -> TitleParts<'_> {
        TitleParts::new(self.ticket.as_deref(), &self.title)
    }
}

impl DisplayTitle for FlatNodeRow {
    fn title_parts(&self) -> TitleParts<'_> {
        self.node.title_parts()
    }
}

impl DisplayTitle for FleetTask {
    fn title_parts(&self) -> TitleParts<'_> {
        TitleParts::new(self.ticket.as_deref(), &self.title)
    }
}

impl DisplayTitle for ArchivedNode {
    fn title_parts(&self) -> TitleParts<'_> {
        TitleParts::new(self.fields.as_ref().and_then(|f| f.ticket.as_deref()), &self.title)
    }
}

impl DisplayTitle for OutlineList {
    fn title_parts(&self) -> TitleParts<'_> {
        TitleParts::plain(&self.title)
    }
}

/// `title` without `ticket` (or `Linear issue <ticket>`) and its separator at
/// the start. `TOD-1` is not at the start of `TOD-12 ...`.
pub(crate) fn strip_ticket_prefix<'a>(title: &'a str, ticket: &str) -> &'a str {
    let title = title.trim();
    for prefix in [format!("linear issue {ticket}"), ticket.to_string()] {
        let Some(start) = title.get(..prefix.len()) else { continue };
        let rest = &title[prefix.len()..];
        let ends_there = rest.chars().next().is_none_or(|c| c.is_whitespace() || matches!(c, ':' | '-'));
        if start.eq_ignore_ascii_case(&prefix) && ends_there {
            return rest.trim().trim_start_matches('-').trim_start_matches(':').trim();
        }
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(ticket: Option<&str>, title: &str) -> String {
        TitleParts::new(ticket, title).to_string()
    }

    #[test]
    fn a_ticket_is_shown_ahead_of_the_title() {
        assert_eq!(shown(Some("TOD-1"), "Fix login"), "TOD-1: Fix login");
        assert_eq!(shown(None, "Fix login"), "Fix login");
    }

    #[test]
    fn an_empty_half_leaves_no_separator() {
        assert_eq!(shown(Some("  "), "Fix login"), "Fix login");
        assert_eq!(shown(Some("TOD-1"), ""), "TOD-1");
        assert_eq!(shown(None, ""), "");
    }

    #[test]
    fn a_title_already_holding_its_ticket_shows_it_once() {
        for title in ["TOD-1: Fix login", "tod-1 - Fix login", "TOD-1 Fix login", "Linear issue TOD-1: Fix login"] {
            assert_eq!(shown(Some("TOD-1"), title), "TOD-1: Fix login", "{title}");
        }
        assert_eq!(shown(Some("TOD-1"), "TOD-12 follow-up"), "TOD-1: TOD-12 follow-up");
        assert_eq!(shown(Some("TOD-1"), "TOD-1é"), "TOD-1: TOD-1é");
    }
}
