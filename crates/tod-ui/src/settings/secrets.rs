//! Secret fields (`doc/redesign/settings.md`, "Secret field"): a key or token
//! shown as set or not set and where it is kept, never read back. Add or
//! Replace takes a new value through a masked field, Remove asks first.
//! Everything goes through `tod_store::credentials::CredentialStore` (the OS
//! keyring, else an encrypted file under the data root), the store the old app
//! and `tod-cli secrets` use, off the UI thread.

use super::jobs;
use crate::{
    live::{FleetAccess, refuse_write},
    shell::settings::setting_row,
    theme,
};
use std::{collections::BTreeMap, path::PathBuf, rc::Rc};
use tod_store::credentials::{CredentialBackend, CredentialKind, CredentialStore};
use zgx::{
    compose::{View, button, column, prelude::*, row, switch, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// One secret a page shows.
pub struct Spec {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub kind: CredentialKind,
}

pub const LINEAR: Spec = Spec { id: "linear", name: "Linear", hint: "API key for tickets and Linear collections. A task’s environment can use another.", kind: CredentialKind::LinearApiKey };
pub const GITHUB: Spec = Spec {
    id: "github",
    name: "GitHub",
    hint: "A token for pull requests, reviews and checks, used for every repository that has no token of its own (below). A classic token with repo scope, or a fine-grained one with Pull requests and Contents read and write.",
    kind: CredentialKind::GithubToken,
};
pub const CLAUDE: Spec = Spec { id: "claude", name: "Claude subscription", hint: "The token from claude setup-token.", kind: CredentialKind::ClaudeOauthToken };
pub const CODEX_SUBSCRIPTION: Spec = Spec {
    id: "codex-subscription",
    name: "Codex subscription",
    hint: "Access token from your ChatGPT workspace (starts with at-). Checked with OpenAI, and sent to the sandboxes that already exist. Used before the API key.",
    kind: CredentialKind::CodexCloudSubscription,
};
pub const CODEX_API: Spec = Spec { id: "codex-api", name: "Codex API key", hint: "Bills the OpenAI API project. Sent to the sandboxes that already exist.", kind: CredentialKind::CodexCloudApiKey };
pub const BLAXEL: Spec = Spec { id: "blaxel", name: "Blaxel API key", hint: "Used when signing in with a key.", kind: CredentialKind::BlaxelApiKey };

pub const ALL: [&Spec; 6] = [&LINEAR, &GITHUB, &CLAUDE, &CODEX_SUBSCRIPTION, &CODEX_API, &BLAXEL];

/// What the store holds for a secret, without the secret.
#[derive(Clone, PartialEq, Debug)]
pub struct Status {
    pub backend: Option<CredentialBackend>,
    /// Why the system keychain could not be read, when it could not.
    pub keyring_problem: Option<String>,
}

impl Status {
    pub fn read(store: &CredentialStore, kind: CredentialKind) -> Self {
        Self { backend: store.backend(kind), keyring_problem: store.keyring_problem(kind) }
    }

    /// The words under the name: set or not, and where it is kept.
    pub fn line(&self, kind: CredentialKind) -> String {
        match self.backend {
            Some(CredentialBackend::Keyring) => "Set, in the system keychain".into(),
            Some(CredentialBackend::EncryptedFile) => "Set, in an encrypted file in the data folder".into(),
            Some(CredentialBackend::Environment) => {
                let var = match kind {
                    CredentialKind::LinearApiKey => "LINEAR_API_KEY",
                    CredentialKind::GithubToken => "GITHUB_TOKEN",
                    CredentialKind::BlaxelApiKey => "BL_API_KEY",
                    CredentialKind::ClaudeOauthToken => "CLAUDE_CODE_OAUTH_TOKEN",
                    _ => "the environment",
                };
                format!("Set, by {var} in the environment tod started in. Add one here to use it instead")
            }
            Some(CredentialBackend::Proxy) => "Set by the sandbox’s proxy".into(),
            None => "Not set".into(),
        }
    }

    /// Whether Remove has something of this app’s to remove.
    pub fn removable(&self) -> bool {
        matches!(self.backend, Some(CredentialBackend::Keyring | CredentialBackend::EncryptedFile))
    }
}

/// A new value is one word: a pasted key with a space or a line break in it is a mistake.
pub fn check_value(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Paste the key or token first.".into());
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("A key or token has no spaces or line breaks in it.".into());
    }
    Ok(value.to_string())
}

/// Store `value` as `kind`, then say what it reads back as (never the value).
/// A failed write and a write that did not take are both errors.
pub fn apply_set(store: &CredentialStore, kind: CredentialKind, value: &str) -> Result<Status, String> {
    let value = check_value(value)?;
    if kind == CredentialKind::CodexCloudSubscription {
        store.set_codex_cloud_subscription(&value).map_err(|error| format!("{error:#}"))?;
    } else {
        store.set(kind, &value).map_err(|error| error.to_string())?;
    }
    let status = Status::read(store, kind);
    if status.backend.is_none() {
        return Err(match &status.keyring_problem {
            Some(problem) => format!("It was saved but cannot be read back: {problem}"),
            None => "It was saved but cannot be read back.".into(),
        });
    }
    Ok(status)
}

/// Delete what this app holds for `kind`. A secret that comes from the
/// environment stays, and the status says so.
pub fn apply_remove(store: &CredentialStore, kind: CredentialKind) -> Result<Status, String> {
    store.delete(kind).map_err(|error| error.to_string())?;
    let status = Status::read(store, kind);
    if status.removable() {
        return Err("The credential store still holds it.".into());
    }
    Ok(status)
}

#[derive(Clone)]
pub struct Secrets {
    root: PathBuf,
    access: Option<FleetAccess>,
    tasks: TaskSpawner,
    status: Signal<BTreeMap<&'static str, Status>>,
    errors: Signal<BTreeMap<&'static str, String>>,
    notes: Signal<BTreeMap<&'static str, String>>,
    busy: Signal<Option<&'static str>>,
    /// The secret being added or replaced, and the one asking to be removed.
    editing: Signal<Option<&'static str>>,
    confirming: Signal<Option<&'static str>>,
    /// The masked field's text. Cleared as soon as it is sent.
    typed: Signal<String>,
    loaded: Signal<bool>,
}

impl Secrets {
    pub fn new(cx: &WindowContext, root: PathBuf, access: Option<FleetAccess>) -> Self {
        Self {
            root,
            access,
            tasks: cx.tasks.clone(),
            status: cx.ui.signal(BTreeMap::new()),
            errors: cx.ui.signal(BTreeMap::new()),
            notes: cx.ui.signal(BTreeMap::new()),
            busy: cx.ui.signal(None),
            editing: cx.ui.signal(None),
            confirming: cx.ui.signal(None),
            typed: cx.ui.signal(String::new()),
            loaded: cx.ui.signal(false),
        }
    }

    /// What the Blaxel API key's status says now (empty until the statuses
    /// are read), to follow it changing.
    pub fn blaxel_state(&self) -> String {
        self.status.with(|all| all.get(BLAXEL.id).map(|status| status.line(BLAXEL.kind)).unwrap_or_default())
    }

    /// Read every status, off the UI thread, unless it is read.
    pub fn refresh(&self) {
        let (root, me) = (self.root.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                let store = CredentialStore::from_data_root(&root);
                Ok(ALL.iter().map(|spec| (spec.id, Status::read(&store, spec.kind))).collect::<BTreeMap<_, _>>())
            },
            move |result| match result {
                Ok(all) => {
                    me.status.set(all);
                    me.loaded.set(true);
                }
                Err(error) => {
                    me.errors.update(|errors| {
                        errors.insert("all", error);
                    });
                }
            },
        );
    }

    fn fail(&self, spec: &'static Spec, error: String) {
        self.errors.update(|errors| {
            errors.insert(spec.id, error);
        });
    }

    fn start(&self, spec: &'static Spec) {
        self.typed.set(String::new());
        self.confirming.set(None);
        self.errors.update(|errors| {
            errors.remove(spec.id);
        });
        self.editing.set(Some(spec.id));
    }

    fn cancel(&self) {
        self.typed.set(String::new());
        self.editing.set(None);
        self.confirming.set(None);
    }

    /// Send the typed value to the store, then forget it.
    fn save(&self, spec: &'static Spec) {
        let value = self.typed.with_untracked(Clone::clone);
        if let Err(refused) = refuse_write(&format!("Saving the {}", spec.name)) {
            return self.fail(spec, refused);
        }
        if let Err(refused) = check_value(&value) {
            return self.fail(spec, refused);
        }
        self.typed.set(String::new());
        self.editing.set(None);
        self.run(spec, move |store, access| {
            let status = apply_set(store, spec.kind, &value)?;
            let sent = rotate(spec, access.clone())?.map(|count| format!("Saved. Sent to {count} existing sandbox(es)."));
            Ok((status, Some(noted(&access, spec.name, "set", sent))))
        });
    }

    fn remove(&self, spec: &'static Spec) {
        self.confirming.set(None);
        if let Err(refused) = refuse_write(&format!("Removing the {}", spec.name)) {
            return self.fail(spec, refused);
        }
        self.run(spec, move |store, access| {
            let status = apply_remove(store, spec.kind)?;
            let sent = rotate(spec, access.clone())?.map(|count| format!("Removed. Sent to {count} existing sandbox(es)."));
            Ok((status, Some(noted(&access, spec.name, "removed", sent))))
        });
    }

    fn run(&self, spec: &'static Spec, work: impl FnOnce(&CredentialStore, Option<FleetAccess>) -> Result<(Status, Option<String>), String> + Send + 'static) {
        if self.busy.with_untracked(Option::is_some) {
            return self.fail(spec, "Another change is still being made.".into());
        }
        self.busy.set(Some(spec.id));
        self.errors.update(|errors| {
            errors.remove(spec.id);
        });
        self.notes.update(|notes| {
            notes.remove(spec.id);
        });
        let (root, access, me) = (self.root.clone(), self.access.clone(), self.clone());
        jobs::run(&self.tasks, move || work(&CredentialStore::from_data_root(&root), access), move |result| {
            me.busy.set(None);
            match result {
                Ok((status, note)) => {
                    me.status.update(|all| {
                        all.insert(spec.id, status);
                    });
                    me.notes.update(|notes| {
                        notes.insert(spec.id, note.unwrap_or_else(|| "Saved.".into()));
                    });
                }
                Err(error) => me.fail(spec, format!("Not changed. {error}")),
            }
        });
    }

    /// The row of one secret.
    pub fn row(&self, spec: &'static Spec) -> View {
        let me = self.clone();
        let (status, errors, notes, busy, editing, confirming) =
            (self.status.clone(), self.errors.clone(), self.notes.clone(), self.busy.clone(), self.editing.clone(), self.confirming.clone());
        switch(
            move || {
                (
                    status.with(|all| all.get(spec.id).cloned()),
                    errors.with(|e| e.get(spec.id).or_else(|| e.get("all")).cloned()),
                    notes.with(|n| n.get(spec.id).cloned()),
                    busy.get() == Some(spec.id),
                    editing.get() == Some(spec.id),
                    confirming.get() == Some(spec.id),
                )
            },
            move |(status, error, note, busy, editing, confirming), _| {
                let Some(status) = status else {
                    let shown = error.clone().unwrap_or_else(|| "Loading…".into());
                    return setting_row(spec.name, spec.hint, text(shown).id(format!("secret-{}-status", spec.id)).text_size(theme::TEXT_SM).text_color(if error.is_some() { tok::DANGER } else { tok::TEXT_TERTIARY }).into());
                };
                let mut stack = column().gap(6.).items_end().child(
                    text(if busy { "Working…".to_string() } else { status.line(spec.kind) })
                        .id(format!("secret-{}-status", spec.id))
                        .max_w(320.)
                        .text_wrap(true)
                        .text_size(theme::TEXT_SM)
                        .text_color(if status.backend.is_some() { tok::TEXT_SECONDARY } else { tok::TEXT_TERTIARY }),
                );
                if let Some(problem) = &status.keyring_problem {
                    stack = stack.child(
                        text(format!("The system keychain could not be read: {problem}"))
                            .id(format!("secret-{}-keychain", spec.id))
                            .max_w(320.)
                            .text_wrap(true)
                            .selectable(true)
                            .text_size(theme::TEXT_SM)
                            .text_color(tok::DANGER),
                    );
                }
                if editing {
                    stack = stack.child(me.editor(spec));
                } else if confirming {
                    let (yes, no) = (me.clone(), me.clone());
                    stack = stack
                        .child(text(format!("Remove the {}? It can’t be undone.", spec.name)).id(format!("secret-{}-ask", spec.id)).text_size(theme::TEXT_SM))
                        .child(
                            row()
                                .gap(8.)
                                .child(action(format!("secret-{}-remove-yes", spec.id), "Remove", move || yes.remove(spec)))
                                .child(action(format!("secret-{}-remove-no", spec.id), "Keep it", move || {
                                    no.confirming.set(None);
                                })),
                        );
                } else if !busy {
                    let (set, remove) = (me.clone(), me.clone());
                    let mut buttons = row().gap(8.).child(action(
                        format!("secret-{}-set", spec.id),
                        if status.backend.is_some() { "Replace" } else { "Add" },
                        move || set.start(spec),
                    ));
                    if status.removable() {
                        buttons = buttons.child(action(format!("secret-{}-remove", spec.id), "Remove", move || {
                            remove.editing.set(None);
                            remove.confirming.set(Some(spec.id));
                        }));
                    }
                    stack = stack.child(buttons);
                }
                if let Some(note) = note {
                    stack = stack.child(text(note).id(format!("secret-{}-note", spec.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
                }
                if let Some(error) = error {
                    stack = stack.child(text(error).id(format!("secret-{}-error", spec.id)).max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER));
                }
                setting_row(spec.name, spec.hint, stack.into())
            },
        )
    }

    /// The masked field with its Save and Cancel. Enter saves, Escape cancels.
    fn editor(&self, spec: &'static Spec) -> View {
        let (keys, save, cancel) = (self.clone(), self.clone(), self.clone());
        column()
            .gap(6.)
            .items_end()
            .child(
                text_input(format!("New {}", spec.name), self.typed.clone())
                    .id(format!("secret-{}-input", spec.id))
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
                            Key::Enter => keys.save(spec),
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
                    .child(action(format!("secret-{}-save", spec.id), "Save", move || save.save(spec)))
                    .child(action(format!("secret-{}-cancel", spec.id), "Cancel", move || cancel.cancel())),
            )
            .into()
    }
}

/// Record in Activity that the secret `field` was set or removed (never its
/// value). Runs on the store, so off the UI thread.
pub fn record_change(access: &Option<FleetAccess>, field: &str, change: &str) -> Result<(), String> {
    let access = access.as_ref().ok_or("This window has no store to record it in.")?;
    access.run(|fleet, _| {
        fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                tod_store::interview::InterviewCommand::MachineSettings(tod_store::machine_settings::Op::RecordSecretChange {
                    field: field.to_string(),
                    change: change.to_string(),
                    at: tod_store::outline::now_ms(),
                }),
            )
            .map(|_| ())
            .map_err(|error| format!("{error:#}"))
    })
}

/// `note` with what recording the change in Activity said when it failed:
/// the change is made either way, and the failure is shown.
pub fn noted(access: &Option<FleetAccess>, field: &str, change: &str, note: Option<String>) -> String {
    let base = note.unwrap_or_else(|| if change == "set" { "Saved.".into() } else { "Removed.".into() });
    match record_change(access, field, change) {
        Ok(()) => base,
        Err(error) => format!("{base} It could not be recorded in Activity: {error}"),
    }
}

/// A Codex credential reaches the sandboxes that already exist; the old app sent it at once.
fn rotate(spec: &Spec, access: Option<FleetAccess>) -> Result<Option<usize>, String> {
    if !matches!(spec.kind, CredentialKind::CodexCloudSubscription | CredentialKind::CodexCloudApiKey) {
        return Ok(None);
    }
    let access = access.ok_or("The credential was saved, but there is no store to find the existing sandboxes in.")?;
    access
        .run(|fleet, _| tod_store::fleet::provision::rotate_cloud_codex_credentials(fleet).map_err(|error| format!("The credential was saved, but sending it to the existing sandboxes failed. {error:#}")))
        .map(Some)
}

fn action(id: String, label: &str, on_click: impl Fn() + 'static) -> View {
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

/// A page's block of secrets: one row each, read on first draw.
pub fn rows(secrets: &Rc<Secrets>, specs: &[&'static Spec]) -> Vec<View> {
    secrets.refresh();
    specs.iter().map(|spec| secrets.row(spec)).collect()
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    // A debug build keeps credentials in the data root's encrypted files, never the
    // keychain (`CredentialStore::keyring_entry`), so these touch only a scratch dir.
    fn scratch() -> (PathBuf, CredentialStore) {
        let dir = std::env::temp_dir().join(format!("tod-zgx-secrets-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = CredentialStore::from_data_root(&dir);
        (dir, store)
    }

    #[test]
    fn a_secret_is_added_replaced_and_removed_without_being_shown() {
        // The environment could stand in for it, which is not what is tested.
        if std::env::var_os("BL_API_KEY").is_some() {
            return;
        }
        let (dir, store) = scratch();
        let kind = CredentialKind::BlaxelApiKey;
        assert_eq!(Status::read(&store, kind).backend, None);
        let status = apply_set(&store, kind, "  first-value  ").unwrap();
        assert_eq!(status.backend, Some(CredentialBackend::EncryptedFile));
        assert!(!status.line(kind).contains("first-value"));
        assert_eq!(store.get(kind).as_deref(), Some("first-value"));
        apply_set(&store, kind, "second-value").unwrap();
        assert_eq!(store.get(kind).as_deref(), Some("second-value"));
        let gone = apply_remove(&store, kind).unwrap();
        assert_eq!(gone.backend, None);
        assert_eq!(gone.line(kind), "Not set");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_value_with_spaces_or_nothing_is_refused_and_nothing_is_stored() {
        if std::env::var_os("BL_API_KEY").is_some() {
            return;
        }
        let (dir, store) = scratch();
        assert!(apply_set(&store, CredentialKind::BlaxelApiKey, "  ").unwrap_err().contains("Paste"));
        assert!(apply_set(&store, CredentialKind::BlaxelApiKey, "a b").unwrap_err().contains("no spaces"));
        assert_eq!(Status::read(&store, CredentialKind::BlaxelApiKey).backend, None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
