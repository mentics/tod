//! Secrets that belong to a list entry (a GitHub token for a repository or
//! owner, a service's credential): one row for each entry of a list another
//! editor keeps, so the entries come and go with the list. The same rules as
//! the fixed secret fields (`secrets.rs`): masked, never read back, Remove asks
//! first, off the UI thread, and every change recorded in Activity without
//! its value. Where a secret lives is the [`Vault`]'s: the existing app's own
//! store for it, never a new one.

use super::{jobs, secrets};
use crate::{
    live::{FleetAccess, refuse_write},
    shell::settings::{keyed_card, setting_row},
    theme,
};
use std::{path::{Path, PathBuf}, sync::Arc};
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// What a row offers under its Set or Not set.
#[derive(Clone, PartialEq)]
enum Controls {
    Editing,
    Confirming,
    Busy,
    Offered,
}

/// One entry that can hold a secret.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub key: String,
    pub label: String,
    pub hint: String,
    pub set: bool,
}

/// Where such secrets are kept. Every method may touch the credential store, so
/// none runs on the UI thread.
pub trait Vault: Send + Sync + 'static {
    /// What the Activity record calls the secret of `label`: "GitHub token for acme/*".
    fn field(&self, label: &str) -> String;
    /// The entries and whether each has its secret.
    fn entries(&self, root: &Path) -> Result<Vec<Entry>, String>;
    fn set(&self, root: &Path, key: &str, value: &str) -> Result<(), String>;
    fn delete(&self, root: &Path, key: &str) -> Result<(), String>;
}

#[derive(Clone)]
pub struct DynSecrets {
    id: &'static str,
    root: PathBuf,
    access: Option<FleetAccess>,
    vault: Arc<dyn Vault>,
    tasks: TaskSpawner,
    rows: Signal<Option<Vec<Entry>>>,
    error: Signal<String>,
    notes: Signal<std::collections::BTreeMap<String, String>>,
    busy: Signal<bool>,
    editing: Signal<Option<String>>,
    confirming: Signal<Option<String>>,
    typed: Signal<String>,
}

impl DynSecrets {
    pub fn new(cx: &WindowContext, id: &'static str, root: PathBuf, access: Option<FleetAccess>, vault: Arc<dyn Vault>) -> Self {
        Self {
            id,
            root,
            access,
            vault,
            tasks: cx.tasks.clone(),
            rows: cx.ui.signal(None),
            error: cx.ui.signal(String::new()),
            notes: cx.ui.signal(Default::default()),
            busy: cx.ui.signal(false),
            editing: cx.ui.signal(None),
            confirming: cx.ui.signal(None),
            typed: cx.ui.signal(String::new()),
        }
    }

    /// Read the entries again, off the UI thread.
    pub fn refresh(&self) {
        let (root, vault, me) = (self.root.clone(), self.vault.clone(), self.clone());
        jobs::run(&self.tasks, move || vault.entries(&root), move |result| match result {
            Ok(rows) => {
                me.error.set(String::new());
                me.rows.set(Some(rows));
            }
            Err(error) => { me.error.set(error); }
        });
    }

    fn run(&self, key: String, label: String, change: &'static str, value: Option<String>) {
        if self.busy.get() {
            self.error.set("Another change is still being made.".into());
            return;
        }
        let what = if change == "set" { format!("Saving the {}", self.vault.field(&label)) } else { format!("Removing the {}", self.vault.field(&label)) };
        if let Err(refused) = refuse_write(&what) {
            self.error.set(refused);
            return;
        }
        self.busy.set(true);
        self.error.set(String::new());
        let (root, vault, access, me) = (self.root.clone(), self.vault.clone(), self.access.clone(), self.clone());
        let field = vault.field(&label);
        let note_key = key.clone();
        jobs::run(
            &self.tasks,
            move || {
                match (change, value) {
                    ("set", Some(value)) => {
                        let value = secrets::check_value(&value)?;
                        vault.set(&root, &key, &value).map_err(|e| format!("Not changed. {e}"))?;
                    }
                    _ => vault.delete(&root, &key).map_err(|e| format!("Not changed. {e}"))?,
                }
                // The new state, read back (never the value): a write that did not take is an error.
                let rows = vault.entries(&root)?;
                let now_set = rows.iter().find(|r| r.key == key).is_some_and(|r| r.set);
                if change == "set" && !now_set {
                    return Err("It was saved but cannot be read back.".to_string());
                }
                if change == "removed" && now_set {
                    return Err("The credential store still holds it.".to_string());
                }
                Ok((rows, secrets::noted(&access, &field, change, None)))
            },
            move |result| {
                me.busy.set(false);
                match result {
                    Ok((rows, note)) => {
                        me.rows.set(Some(rows));
                        me.notes.update(|notes| {
                            notes.insert(note_key, note);
                        });
                    }
                    Err(error) => { me.error.set(error); }
                }
            },
        );
    }

    /// The rows, one for each entry, over a note when there are none. A row
    /// changes only its own part, so a token being typed stays.
    pub fn view(&self, none: &'static str) -> View {
        let id = self.id;
        let (rows, loaded, me) = (self.rows.clone(), self.rows.clone(), self.clone());
        let error = self.error.clone();
        let error = switch_or_none(
            move || error.get(),
            move |error, _| {
                (!error.is_empty())
                    .then(|| text(error).id(format!("{id}-error")).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER))
            },
        );
        let list = switch(
            move || loaded.with(|rows| rows.as_ref().map(Vec::is_empty)),
            move |empty, cx| match empty {
                None => text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
                Some(true) => text(none).id(format!("{id}-none")).w_full().text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
                Some(false) => {
                    let (rows, me) = (rows.clone(), me.clone());
                    keyed_card(
                        &cx.runtime(),
                        move || {
                            // Keyed by the entry and, should a file name one twice, which time.
                            let mut seen = std::collections::BTreeMap::new();
                            let entries = rows.get().unwrap_or_default();
                            entries
                                .into_iter()
                                .map(|entry| {
                                    let n = seen.entry(entry.key.clone()).or_insert(0);
                                    *n += 1;
                                    ((entry.key.clone(), *n), entry)
                                })
                                .collect()
                        },
                        move |_, entry| me.row(entry),
                    )
                }
            },
        );
        column().w_full().gap(6.).child(error).child(list).into()
    }

    /// [`Self::view`], reading the entries again each time `doc` (the list they
    /// follow) changes.
    pub fn view_following<T: Clone + PartialEq + 'static>(&self, none: &'static str, doc: Signal<T>) -> View {
        let (me, view) = (self.clone(), self.view(none));
        component(move |cx| {
            let runtime = cx.runtime();
            let again = runtime.clone();
            cx.retain(runtime.effect(move || {
                doc.with(|_| ());
                again.untracked(|| me.refresh());
            }));
            view
        })
    }

    fn row(&self, entry: Entry) -> View {
        let (id, key) = (self.id, entry.key.clone());
        let (editing, confirming, busy) = (self.editing.clone(), self.confirming.clone(), self.busy.clone());
        let (me, shown, mine) = (self.clone(), entry.clone(), key.clone());
        let controls = switch_keeping_focus(
            move || {
                if editing.with(|editing| editing.as_deref() == Some(mine.as_str())) {
                    Controls::Editing
                } else if confirming.with(|confirming| confirming.as_deref() == Some(mine.as_str())) {
                    Controls::Confirming
                } else if busy.get() {
                    Controls::Busy
                } else {
                    Controls::Offered
                }
            },
            move |controls, _| {
                let (entry, key) = (shown.clone(), shown.key.clone());
                match controls {
                    Controls::Editing => me.editor(&entry),
                    Controls::Confirming => {
                        let (yes, no) = (me.clone(), me.clone());
                        column()
                            .gap(6.)
                            .items_end()
                            .child(text(format!("Remove the token of {}? It can’t be undone.", entry.label)).id(format!("{id}-{key}-ask")).text_size(theme::TEXT_SM))
                            .child(
                                row()
                                    .gap(8.)
                                    .child(action(format!("{id}-{key}-remove-yes"), "Remove", move || {
                                        yes.confirming.set(None);
                                        yes.run(entry.key.clone(), entry.label.clone(), "removed", None);
                                    }))
                                    .child(action(format!("{id}-{key}-remove-no"), "Keep it", move || { no.confirming.set(None); })),
                            )
                    }
                    Controls::Busy => column(),
                    Controls::Offered => {
                        let (set, remove) = (me.clone(), me.clone());
                        let mut buttons = row().gap(8.).child(action(format!("{id}-{key}-set"), if entry.set { "Replace" } else { "Add" }, {
                            let key = key.clone();
                            move || {
                                set.typed.set(String::new());
                                set.confirming.set(None);
                                set.error.set(String::new());
                                set.editing.set(Some(key.clone()));
                            }
                        }));
                        if entry.set {
                            let again = key.clone();
                            buttons = buttons.child(action(format!("{id}-{key}-remove"), "Remove", move || {
                                remove.editing.set(None);
                                remove.confirming.set(Some(again.clone()));
                            }));
                        }
                        buttons
                    }
                }
            },
        );
        let (notes, noted, of) = (self.notes.clone(), key.clone(), key.clone());
        let note = switch_or_none(
            move || notes.with(|notes| notes.get(&noted).cloned()),
            move |note, _| {
                note.map(|note| text(note).id(format!("{id}-{of}-note")).max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
            },
        );
        let status = text(if entry.set { "Set" } else { "Not set" })
            .id(format!("{id}-{key}-status"))
            .text_size(theme::TEXT_SM)
            .text_color(if entry.set { tok::TEXT_SECONDARY } else { tok::TEXT_TERTIARY });
        setting_row(&entry.label, &entry.hint, column().gap(6.).items_end().child(status).child(controls).child(note).into())
    }

    fn editor(&self, entry: &Entry) -> View {
        let (id, key, label) = (self.id, entry.key.clone(), entry.label.clone());
        let (keys, save, cancel) = (self.clone(), self.clone(), self.clone());
        let (keys_key, keys_label, save_key, save_label) = (key.clone(), label.clone(), key.clone(), label.clone());
        column()
            .gap(6.)
            .items_end()
            .child(
                text_input(format!("New token for {label}"), self.typed.clone())
                    .id(format!("{id}-{key}-input"))
                    .secure(true)
                    .placeholder("Paste it here")
                    .w(260.)
                    .h(theme::CONTROL_HEIGHT_SM + 6.)
                    .px(8.)
                    .rounded(theme::RADIUS_MD)
                    .border(1.)
                    .border_color(tok::BORDER)
                    .bg(tok::SURFACE_SUNKEN)
                    .text_size(theme::TEXT_SM)
                    .on_event(move |event: &mut EventContext| {
                        if event.phase == EventPhase::Bubble {
                            return;
                        }
                        let InputEvent::KeyDown { key, .. } = &event.event else { return };
                        match key {
                            Key::Enter => keys.save(keys_key.clone(), keys_label.clone()),
                            Key::Escape => keys.cancel(),
                            _ => return,
                        }
                        event.prevent_default();
                        event.stop_propagation();
                    }),
            )
            .child(
                row()
                    .gap(8.)
                    .child(action(format!("{id}-{key}-save"), "Save", move || save.save(save_key.clone(), save_label.clone())))
                    .child(action(format!("{id}-{key}-cancel"), "Cancel", move || cancel.cancel())),
            )
            .into()
    }

    fn cancel(&self) {
        self.typed.set(String::new());
        self.editing.set(None);
    }

    fn save(&self, key: String, label: String) {
        let value = self.typed.with_untracked(Clone::clone);
        if let Err(refused) = secrets::check_value(&value) {
            self.error.set(refused);
            return;
        }
        self.typed.set(String::new());
        self.editing.set(None);
        self.run(key, label, "set", Some(value));
    }
}

pub fn action(id: String, label: &str, on_click: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .accessible_label(label.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(on_click)
        .into()
}
