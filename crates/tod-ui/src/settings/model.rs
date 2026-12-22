//! One settings document and the page items that read and change it.
//!
//! An [`Item`] is one setting: its name, what it does, its control, and how it
//! reads and writes the document. Pages are drawn from lists of items, so adding
//! one adds it to search and to "Changed from default" (`settings.md`,
//! REQ-SETTINGS-01). A [`Model`] holds the loaded document and saves each change
//! at once, off the UI thread, refusing a bad value beside its field and keeping
//! the saved one.

use super::jobs;
use crate::live::FleetAccess;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use zgx::reactive::Signal;
use zgx_desktop::{TaskSpawner, WindowContext};

/// The window's store, for a document kept in `tod.db` rather than a file.
/// `None` when the window has no store; such a document then says so.
pub type Store = Option<FleetAccess>;

/// A document of settings kept in the data root (a file in it, or `tod.db`).
/// Both run off the UI thread.
pub trait Doc: Clone + PartialEq + Default + Send + 'static {
    fn load(root: &Path, store: &Store) -> Result<Self, String>;
    fn save(&self, root: &Path, store: &Store) -> Result<(), String>;
    /// The files `save` writes, for undo: their text before and after is the
    /// step on the data stack. Empty for a document kept in `tod.db`, whose
    /// writes the daemon captures itself.
    fn files(_root: &Path) -> Vec<PathBuf> {
        Vec::new()
    }
    /// The settings page this document is shown on, which undo goes back to.
    fn page() -> &'static str {
        "General"
    }
    /// The page the item `id` is shown on, when the document is shown on several.
    fn page_of(_id: &str) -> &'static str {
        Self::page()
    }
    /// Whether the whole document is acceptable once a change is applied.
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}

/// How an item is drawn and edited.
pub enum Kind {
    /// On or off, always with the word. Values `on` and `off`.
    Switch,
    /// Two to four short choices: (value, label).
    Segmented(&'static [(&'static str, &'static str)]),
    /// More choices, shown as a wrapped set of buttons: (value, label).
    Menu(&'static [(&'static str, &'static str)]),
    /// A whole number with its unit.
    Integer { unit: &'static str },
    /// Text, checked as it is saved.
    Text { placeholder: &'static str },
    /// Entries of several fields, edited in place and saved together
    /// (`settings.md`, "List editor"). The value is the entries as JSON
    /// ([`encode_rows`]), so the model saves, refuses and resets it as any other.
    List(&'static ListSpec),
    /// Any number from a fixed set, each its own toggle: (value, label). The
    /// value is the chosen ones, comma-separated, in the set's order.
    Tags(&'static [(&'static str, &'static str)]),
    /// A priority order over a fixed set: (value, label). The value is the
    /// ones in use, comma-separated, first used first; the others are left
    /// out. [`DEFAULT_ORDER`] is the value of "no order set".
    Order(&'static [(&'static str, &'static str)]),
}

/// An [`Kind::Order`] item's value while no order is set.
pub const DEFAULT_ORDER: &str = "default";

/// The keys of a comma-separated value, in the value's order.
pub fn split_keys(value: &str) -> Vec<&str> {
    value.split(',').map(str::trim).filter(|key| !key.is_empty()).collect()
}

/// One field of a list entry. With `choices` it is picked, otherwise typed.
pub struct Field {
    pub id: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub choices: &'static [(&'static str, &'static str)],
}

/// How a list's entries look and what a new one starts as.
pub struct ListSpec {
    /// What one entry is called: "review bot".
    pub noun: &'static str,
    pub fields: &'static [Field],
    /// Whether order matters, so entries can be moved.
    pub ordered: bool,
    /// One line for a folded entry, from its field values.
    pub summary: fn(&[String]) -> String,
    /// The field values of a new entry.
    pub blank: fn() -> Vec<String>,
}

/// Entries (each its fields' text, in field order) as the item's value.
pub fn encode_rows(rows: &[Vec<String>]) -> String {
    serde_json::to_string(rows).expect("text rows always serialize")
}

/// The entries of an item's value, or why it is not one.
pub fn decode_rows(value: &str) -> Result<Vec<Vec<String>>, String> {
    serde_json::from_str(value).map_err(|error| format!("The list could not be read. {error}"))
}

impl<S: 'static> Item<S> {
    /// The value as a person reads it where a list would be unreadable: a count.
    pub fn describe(&self, value: &str) -> String {
        match (&self.kind, decode_rows(value)) {
            (Kind::List(spec), Ok(rows)) => match rows.len() {
                0 => "empty".to_string(),
                1 => format!("1 {}", spec.noun),
                n => format!("{n} {}s", spec.noun),
            },
            _ => value.to_string(),
        }
    }
}

/// One setting over the document `S`.
pub struct Item<S: 'static> {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub kind: Kind,
    /// The value as text (`on`/`off` for a switch, digits for a number).
    pub read: fn(&S) -> String,
    /// Apply typed or chosen text, or say why it is refused.
    pub write: fn(&mut S, &str) -> Result<(), String>,
    /// Stays visible but greyed out, saying what to turn on first, while this is false.
    pub needs: Option<(fn(&S) -> bool, &'static str)>,
}

/// A titled group of items; an advanced one is folded.
pub struct Section<S: 'static> {
    pub title: &'static str,
    pub note: &'static str,
    pub advanced: bool,
    pub items: &'static [Item<S>],
}

pub struct Model<S: Doc> {
    root: PathBuf,
    store: Store,
    tasks: TaskSpawner,
    /// The loaded document; `None` until it is read.
    pub doc: Signal<Option<S>>,
    /// Why the document could not be read.
    pub load_error: Signal<String>,
    /// Why each item's last edit was refused (or could not be saved), by item id.
    pub errors: Signal<BTreeMap<&'static str, String>>,
    loading: Signal<bool>,
    /// The advanced sections that are unfolded, by their first item's id.
    pub unfolded: Signal<BTreeSet<&'static str>>,
    /// Where each keyboard-driven control's cursor was (a control is drawn
    /// again when its value changes), by item id.
    cursors: Arc<Mutex<BTreeMap<&'static str, usize>>>,
    /// Saves take turns: each reads the file again, applies its one change and writes.
    saving: Arc<Mutex<()>>,
}

impl<S: Doc> Clone for Model<S> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            store: self.store.clone(),
            tasks: self.tasks.clone(),
            doc: self.doc.clone(),
            load_error: self.load_error.clone(),
            errors: self.errors.clone(),
            loading: self.loading.clone(),
            unfolded: self.unfolded.clone(),
            cursors: self.cursors.clone(),
            saving: self.saving.clone(),
        }
    }
}

impl<S: Doc> Model<S> {
    pub fn new(cx: &WindowContext, root: PathBuf, store: Store) -> Self {
        Self {
            root,
            store,
            tasks: cx.tasks.clone(),
            doc: cx.ui.signal(None),
            load_error: cx.ui.signal(String::new()),
            errors: cx.ui.signal(BTreeMap::new()),
            loading: cx.ui.signal(false),
            unfolded: cx.ui.signal(BTreeSet::new()),
            cursors: Arc::default(),
            saving: Arc::new(Mutex::new(())),
        }
    }

    /// Where `item`'s control's cursor was left.
    pub fn cursor(&self, item: &'static str) -> usize {
        self.cursors.lock().ok().and_then(|c| c.get(item).copied()).unwrap_or(0)
    }

    /// Whether `item`'s control has been used, so it had the keyboard.
    pub fn has_cursor(&self, item: &'static str) -> bool {
        self.cursors.lock().is_ok_and(|c| c.contains_key(item))
    }

    /// Remember where `item`'s control's cursor is.
    pub fn remember(&self, item: &'static str, at: usize) {
        if let Ok(mut cursors) = self.cursors.lock() {
            cursors.insert(item, at);
        }
    }

    /// Read the document, off the UI thread, unless it is read or being read.
    pub fn ensure_loaded(&self) {
        if self.doc.with_untracked(Option::is_some) || self.loading.get() {
            return;
        }
        self.reload();
    }

    pub fn reload(&self) {
        self.loading.set(true);
        let (root, store) = (self.root.clone(), self.store.clone());
        let model = self.clone();
        jobs::run(&self.tasks, move || S::load(&root, &store), move |result| {
            model.loading.set(false);
            match result {
                Ok(doc) => {
                    model.load_error.set(String::new());
                    model.doc.set(Some(doc));
                }
                Err(error) => {
                    model.load_error.set(error);
                }
            }
        });
    }

    /// Change `item` to `value`: refused at once with a message when it is not
    /// acceptable, else saved off the UI thread.
    pub fn change(&self, item: &'static Item<S>, value: String) {
        let Some(current) = self.doc.with_untracked(Clone::clone) else { return };
        let mut trial = current;
        if let Err(refused) = (item.write)(&mut trial, &value).and_then(|()| trial.check()) {
            self.errors.update(|errors| {
                errors.insert(item.id, refused);
            });
            return;
        }
        if let Err(refused) = crate::live::refuse_write(&format!("Changing {}", item.name)) {
            self.errors.update(|errors| {
                errors.insert(item.id, refused);
            });
            return;
        }
        self.errors.update(|errors| {
            errors.remove(item.id);
        });
        let (root, store, saving) = (self.root.clone(), self.store.clone(), self.saving.clone());
        let model = self.clone();
        jobs::run(
            &self.tasks,
            move || {
                let _turn = saving.lock().map_err(|_| "Another save stopped halfway.".to_string())?;
                let mut fresh = S::load(&root, &store)?;
                (item.write)(&mut fresh, &value)?;
                fresh.check()?;
                let files = S::files(&root);
                let before: Vec<Option<String>> = files.iter().map(|file| std::fs::read_to_string(file).ok()).collect();
                fresh.save(&root, &store)?;
                record_file_change(&store, S::page_of(item.id), item.name, &files, before)?;
                Ok(fresh)
            },
            move |result| match result {
                Ok(saved) => {
                    model.doc.set(Some(saved));
                }
                Err(error) => {
                    model.errors.update(|errors| {
                        errors.insert(item.id, format!("Not saved. {error}"));
                    });
                }
            },
        );
    }

    /// Items whose value differs from the document's default, among `sections`.
    pub fn changed<'a>(&self, sections: &'a [&'static Section<S>]) -> Vec<&'static Item<S>> {
        let Some(doc) = self.doc.with(Clone::clone) else { return Vec::new() };
        let default = S::default();
        sections
            .iter()
            .flat_map(|section| section.items.iter())
            .filter(|item| (item.read)(&doc) != (item.read)(&default))
            .collect()
    }

    /// Put `item`'s default back.
    pub fn reset(&self, item: &'static Item<S>) {
        self.change(item, (item.read)(&S::default()));
    }
}

/// Put a settings file change on the data stack, so ⌘Z anywhere undoes it and
/// goes to its page (REQ-UNDO-01): each file's text before is what undo writes
/// back. Nothing when no file changed or the window has no store.
pub fn record_file_change(
    store: &Store,
    page: &str,
    item: &str,
    files: &[PathBuf],
    before: Vec<Option<String>>,
) -> Result<(), String> {
    let Some(access) = store else { return Ok(()) };
    let mut inverses = Vec::new();
    for (file, before) in files.iter().zip(before) {
        let after = std::fs::read_to_string(file).ok();
        if before != after {
            inverses.push(tod_store::fleet::writer::FleetMutation::RestoreFile {
                path: file.to_string_lossy().to_string(),
                content: before,
            });
        }
    }
    if inverses.is_empty() {
        return Ok(());
    }
    let entry = tod_store::fleet::command_log::CommandEntry::new(
        &format!("Changed {item} · {page}"),
        inverses,
        Some(tod_store::fleet::command_log::Target::new("setting", &page.to_string())),
    );
    access.run(|fleet, _| fleet.record_undo(entry.clone()).map_err(|error| format!("The change was saved but could not be put on the undo stack. {error:#}")))
}

/// `on` or `off`, as a switch reads.
pub fn on_off(value: bool) -> String {
    if value { "on" } else { "off" }.to_string()
}

/// Whole-number text within `min..=max`, or the message to show beside the field.
pub fn parse_int(text: &str, min: u64, max: u64, unit: &str) -> Result<u64, String> {
    let digits = text.trim().trim_end_matches(unit).trim().replace(',', "");
    let range = || {
        if unit.is_empty() {
            format!("Enter {min} to {max}.")
        } else {
            format!("Enter {min} to {max} {unit}.")
        }
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Enter a whole number.".into());
    }
    let value: u64 = digits.parse().map_err(|_| range())?;
    if value < min || value > max { Err(range()) } else { Ok(value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_split_in_the_values_order() {
        assert_eq!(split_keys("claude, open_ai"), ["claude", "open_ai"]);
        assert!(split_keys("").is_empty());
        assert!(split_keys(DEFAULT_ORDER) == [DEFAULT_ORDER]);
    }

    #[test]
    fn whole_numbers_are_checked_against_their_range() {
        assert_eq!(parse_int("4", 1, 16, ""), Ok(4));
        assert_eq!(parse_int(" 1,000 tokens", 1, 5000, "tokens"), Ok(1000));
        assert!(parse_int("0", 1, 16, "").unwrap_err().contains("1 to 16"));
        assert!(parse_int("x", 1, 16, "").unwrap_err().contains("whole number"));
        assert!(parse_int("-1", 0, 5, "s").is_err());
    }
}
