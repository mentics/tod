//! The variables and secrets a task's agents get, in Setup. A secret's value
//! is only ever typed in: nothing shows a stored one.

use super::Panel;
use crate::{form::{Choice, action, hint, input, keys, link, named, named_node, node_input, picker, says}, live::refuse_write, shell::settings::toggle, theme};
use std::rc::Rc;
use tod_core::task_setup::environment::{self as core, Row};
use tod_store::{
    credentials::CredentialStore,
    environment::{Entry, EntryKind},
    environment_presets::{self, Preset},
    environment_transfer::{self, Mode, OnConflict},
};
use uuid::Uuid;
use zgx::{
    compose::{View, column, component, prelude::*, row, switch_or_none, text},
    reactive::{Runtime, Signal},
    theme::tok,
};

const STYLES: [(&str, &str); 4] =
    [("bearer", "Bearer token"), ("header", "API key in a header"), ("basic", "Basic auth"), ("custom", "Custom")];

/// The entry being added or edited, as typed.
#[derive(Clone)]
struct Form {
    /// The name of the entry it edits.
    original: Option<String>,
    kind: Signal<String>,
    preset: Signal<String>,
    name: Signal<String>,
    value: Signal<String>,
    secret: Signal<String>,
    hosts: Signal<String>,
    style: Signal<String>,
    extra: Signal<String>,
    template: Signal<String>,
    env_var: Signal<String>,
    description: Signal<String>,
    test_url: Signal<String>,
}

fn get(signal: &Signal<String>) -> String {
    signal.with_untracked(|text| text.trim().to_string())
}

impl Form {
    fn new(runtime: &Runtime) -> Self {
        let text = |text: &str| runtime.signal(text.to_string());
        Self {
            original: None,
            kind: text("secret"),
            preset: text(""),
            name: text(""),
            value: text(""),
            secret: text(""),
            hosts: text(""),
            style: text("bearer"),
            extra: text(""),
            template: text(""),
            env_var: text(""),
            description: text(""),
            test_url: text(""),
        }
    }

    fn editing(runtime: &Runtime, entry: &Entry) -> Self {
        let form = Self { original: Some(entry.name.clone()), ..Self::new(runtime) };
        form.fill(entry);
        form
    }

    fn fill(&self, entry: &Entry) {
        let (style, extra, template) = core::auth_fields(&entry.auth);
        self.kind.set(if entry.kind == EntryKind::Secret { "secret" } else { "variable" }.into());
        self.preset.set(entry.preset.clone().unwrap_or_default());
        self.name.set(entry.name.clone());
        self.value.set(entry.value.clone().unwrap_or_default());
        self.hosts.set(entry.hosts.join(", "));
        self.style.set(style.into());
        self.extra.set(extra);
        self.template.set(template);
        self.env_var.set(entry.env_var.clone());
        self.description.set(entry.description.clone().unwrap_or_default());
        self.test_url.set(entry.test_url.clone().unwrap_or_default());
    }

    /// Start from a preset; an entry being edited keeps its name.
    fn apply(&self, preset: &Preset) {
        let name = get(&self.name);
        self.fill(&preset.to_entry());
        if self.original.is_some() && !name.is_empty() {
            self.name.set(name);
        }
    }

    fn entry(&self) -> Result<Entry, String> {
        let name = get(&self.name);
        let filled = |signal: &Signal<String>| Some(get(signal)).filter(|text| !text.is_empty());
        let mut entry = if get(&self.kind) == "secret" {
            let mut entry = Entry::secret(&name);
            entry.hosts = core::hosts(&get(&self.hosts));
            entry.test_url = filled(&self.test_url);
            entry.auth = core::auth(&get(&self.style), &get(&self.extra), &self.template.with_untracked(String::clone));
            entry
        } else {
            Entry::variable(&name, &self.value.with_untracked(String::clone))
        };
        entry.env_var = get(&self.env_var);
        entry.description = filled(&self.description);
        entry.preset = filled(&self.preset);
        entry.validate().map_err(|e| e.to_string())?;
        Ok(entry)
    }
}

/// Copying or moving this task's own entries to another.
#[derive(Clone)]
struct Transfer {
    to: Signal<String>,
    /// The names left out.
    skipped: Signal<Vec<String>>,
    moving: Signal<bool>,
    overwrite: Signal<bool>,
}

#[derive(Clone)]
enum Open {
    Nothing,
    Form(Form),
    Transfer(Transfer),
    /// Asked about removing this entry.
    Remove(String),
}

/// Opening anything is a change, even the same form again: it starts fresh.
impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        matches!((self, other), (Open::Nothing, Open::Nothing))
    }
}

/// What the last action said: how it went, and the text.
#[derive(Clone, PartialEq, Default)]
struct Said {
    failed: bool,
    text: String,
}

#[derive(Clone)]
struct Environment {
    panel: Panel,
    runtime: Runtime,
    rows: Signal<Option<Vec<Row>>>,
    presets: Signal<Rc<Vec<Preset>>>,
    open: Signal<Open>,
    /// Moves when what is open is another thing.
    opened: Signal<u64>,
    busy: Signal<bool>,
    said: Signal<Said>,
}

pub fn view(panel: &Panel) -> View {
    let panel = panel.clone();
    component(move |cx| {
        let env = Environment {
            runtime: cx.runtime(),
            rows: cx.state(None),
            presets: cx.state(Rc::default()),
            open: cx.state(Open::Nothing),
            opened: cx.state(0),
            busy: cx.state(false),
            said: cx.state(Said::default()),
            panel,
        };
        let (changed, reader) = (env.panel.changed.clone(), env.clone());
        let follow = cx.runtime().effect(move || {
            changed.get();
            reader.load();
        });
        cx.retain(follow);
        env.view()
    })
}

impl Environment {
    fn id(&self, name: &str) -> String {
        self.panel.id(&format!("env-{name}"))
    }

    fn say(&self, failed: bool, text: impl Into<String>) {
        self.said.set(Said { failed, text: text.into() });
    }

    fn show(&self, open: Open) {
        self.say(false, "");
        self.open.set(open);
        self.opened.update(|n| *n += 1);
    }

    fn load(&self) {
        let (node, me) = (self.panel.node, self.clone());
        self.panel.run(
            move |fleet, root| {
                let presets = environment_presets::load(root).map_err(|e| format!("Could not read the service presets: {e:#}"));
                core::rows(fleet, root, node).map(|rows| (rows, presets))
            },
            move |read| match read {
                Ok((rows, presets)) => {
                    if me.rows.with_untracked(|now| now.as_ref() != Some(&rows)) {
                        me.rows.set(Some(rows));
                    }
                    match presets {
                        Ok(presets) => {
                            me.presets.set(Rc::new(presets));
                        }
                        Err(error) => me.say(true, error),
                    }
                }
                Err(error) => me.say(true, error),
            },
        );
    }

    /// Run a write, then say what it says and read the entries again.
    fn write(
        &self,
        what: &str,
        work: impl Fn(&tod_store::fleet::FleetStore, &std::path::Path, Uuid) -> Result<String, String> + Send + 'static,
        done: impl FnOnce(&Self) + 'static,
    ) {
        if self.busy.with_untracked(|busy| *busy) {
            return;
        }
        if let Err(error) = refuse_write(what) {
            return self.say(true, error);
        }
        self.busy.set(true);
        self.say(false, "Working…");
        let (node, me) = (self.panel.node, self.clone());
        self.panel.run(
            move |fleet, root| work(fleet, root, node),
            move |result| {
                me.busy.set(false);
                match result {
                    Ok(text) => {
                        done(&me);
                        me.say(false, text);
                    }
                    Err(error) => me.say(true, error),
                }
                me.load();
            },
        );
    }

    fn save(&self, form: &Form) {
        let entry = match form.entry() {
            Ok(entry) => entry,
            Err(error) => return self.say(true, error),
        };
        let (original, typed) = (form.original.clone(), form.secret.with_untracked(String::clone));
        self.write(
            "Saving the entry",
            move |fleet, root, node| core::save(fleet, root, node, original.as_deref(), entry.clone(), &typed).map(|()| String::new()),
            |me| me.show(Open::Nothing),
        );
    }

    fn test(&self, form: &Form) {
        let entry = match form.entry() {
            Ok(entry) => entry,
            Err(error) => return self.say(true, error),
        };
        let (node, original, typed, me) =
            (self.panel.node, form.original.clone(), form.secret.with_untracked(String::clone), self.clone());
        self.say(false, "Testing…");
        self.panel.run(
            move |_, root| Ok(core::test(root, node, original.as_deref(), &entry, &typed)),
            move |outcome| match outcome {
                Ok(outcome) => me.say(!outcome.ok, outcome.message),
                Err(error) => me.say(true, error),
            },
        );
    }

    fn transfer(&self, form: &Transfer) {
        let names = self.own_names();
        let picked: Vec<String> = form.skipped.with_untracked(|skipped| names.into_iter().filter(|n| !skipped.contains(n)).collect());
        if picked.is_empty() {
            return self.say(true, "Pick at least one entry.");
        }
        let target = self.panel.nodes.with_untracked(|nodes| named_node(nodes, &get(&form.to)));
        let Some(target) = target.and_then(|id| Uuid::parse_str(&id).ok()) else {
            return self.say(true, "Choose the task to copy to first.");
        };
        let mode = if form.moving.with_untracked(|m| *m) { Mode::Move } else { Mode::Copy };
        let conflict = if form.overwrite.with_untracked(|o| *o) { OnConflict::Overwrite } else { OnConflict::Skip };
        self.write(
            "Copying the entries",
            move |fleet, root, node| {
                let creds = CredentialStore::from_data_root(root);
                environment_transfer::transfer(fleet, &creds, node, target, Some(&picked), mode, conflict)
                    .map(|outcome| outcome.summary(mode))
                    .map_err(|e| format!("{e:#}"))
            },
            |me| me.show(Open::Nothing),
        );
    }

    fn own_names(&self) -> Vec<String> {
        self.rows.with_untracked(|rows| {
            rows.iter().flatten().filter(|row| row.from.is_none()).map(|row| row.entry.name.clone()).collect()
        })
    }

    fn view(&self) -> View {
        let (rows, empty, said) = (self.rows.clone(), self.rows.clone(), self.said.clone());
        let (me, opened, open, shown, said_id) = (self.clone(), self.opened.clone(), self.open.clone(), self.clone(), self.id("said"));
        let on = self.panel.part(|s| Some(s.on.contains(&tod_store::outline::Capability::Environment)));
        column()
            .w_full()
            .gap(6.)
            .child(switch_or_none(
                move || empty.with(|rows| rows.as_ref().is_some_and(Vec::is_empty)),
                |empty, _| empty.then(|| hint("No variables or secrets yet.")),
            ))
            .child(
                crate::list::rows(
                    &self.runtime,
                    move || rows.with(|rows| rows.iter().flatten().map(|row| (row.entry.name.clone(), row.clone())).collect()),
                    move |_: String, entry: Row| me.row(entry),
                )
                .flex_col()
                .w_full()
                .gap(6.),
            )
            .child(switch_or_none(
                move || (opened.get(), on() == Some(true)),
                move |(_, on), _| {
                    if !on {
                        return None;
                    }
                    Some(match open.with_untracked(Open::clone) {
                        Open::Nothing => shown.buttons(),
                        Open::Form(form) => shown.form(form),
                        Open::Transfer(transfer) => shown.transfer_form(transfer),
                        Open::Remove(name) => shown.remove(name),
                    })
                },
            ))
            .child(switch_or_none(
                move || said.with(|said| (!said.text.is_empty()).then(|| said.clone())),
                move |said, _| said.map(|said| says(said_id.clone(), said.text).text_color(if said.failed { tok::DANGER } else { tok::TEXT_SECONDARY })),
            ))
    }

    fn row(&self, shown: Row) -> View {
        let name = shown.entry.name.clone();
        let mut out = column()
            .w_full()
            .gap(2.)
            .child(says(self.id(&format!("{name}-name")), name.clone()).text_color(tok::TEXT_PRIMARY))
            .child(says(self.id(&format!("{name}-detail")), shown.detail()).text_size(theme::TEXT_XS));
        if let Some(about) = &shown.entry.description {
            out = out.child(says(self.id(&format!("{name}-about")), about.clone()).text_size(theme::TEXT_XS));
        }
        if let Err(error) = shown.entry.validate() {
            out = out.child(
                says(self.id(&format!("{name}-invalid")), format!("Not usable: {error}")).text_size(theme::TEXT_XS).text_color(tok::WARNING),
            );
        }
        if shown.from.is_none() {
            let (edit, remove, entry, gone) = (self.clone(), self.clone(), shown.entry, name.clone());
            out = out.child(
                row()
                    .gap(10.)
                    .child(link(self.id(&format!("{name}-edit")), "Edit", format!("Edit {name}"), move || {
                        edit.show(Open::Form(Form::editing(&edit.runtime, &entry)));
                    }))
                    .child(link(self.id(&format!("{name}-remove")), "Remove", format!("Remove {name}"), move || {
                        remove.show(Open::Remove(gone.clone()));
                    })),
            );
        }
        out
    }

    fn buttons(&self) -> View {
        let (add, copy, rows, copy_id) = (self.clone(), self.clone(), self.rows.clone(), self.id("transfer"));
        row()
            .w_full()
            .gap(10.)
            .flex_wrap()
            .child(link(self.id("add"), "Add variable or secret", "Add a variable or secret".into(), move || {
                add.show(Open::Form(Form::new(&add.runtime)));
            }))
            .child(switch_or_none(
                move || rows.with(|rows| rows.iter().flatten().any(|row| row.from.is_none())),
                move |own, _| {
                    let copy = copy.clone();
                    own.then(|| {
                        link(copy_id.clone(), "Copy or move to another task…", "Copy or move entries to another task".into(), move || {
                            copy.panel.load_nodes();
                            copy.show(Open::Transfer(Transfer {
                                to: copy.runtime.signal(String::new()),
                                skipped: copy.runtime.signal(Vec::new()),
                                moving: copy.runtime.signal(false),
                                overwrite: copy.runtime.signal(false),
                            }));
                        })
                    })
                },
            ))
    }

    fn cancel(&self) -> View {
        let me = self.clone();
        action(self.id("cancel"), "Cancel", move || me.show(Open::Nothing))
    }

    fn remove(&self, name: String) -> View {
        let (me, gone) = (self.clone(), name.clone());
        column()
            .w_full()
            .gap(6.)
            .child(says(self.id("remove-asks"), format!("Remove {name} from this task? A secret’s stored value is deleted.")))
            .child(
                row()
                    .gap(8.)
                    .child(action(self.id("remove-confirm"), "Remove", move || {
                        let gone = gone.clone();
                        me.write(
                            "Removing the entry",
                            move |fleet, root, node| core::remove(fleet, root, node, &gone).map(|()| String::new()),
                            |me| me.show(Open::Nothing),
                        );
                    }))
                    .child(self.cancel()),
            )
    }

    fn form(&self, form: Form) -> View {
        let field = |id: &str, name: &str, placeholder: &str, signal: &Signal<String>| {
            let (enter, escape, typed) = (self.clone(), self.clone(), form.clone());
            named(
                name,
                keys(input(self.id(id), name, placeholder, signal), move || enter.save(&typed), move || escape.show(Open::Nothing)),
            )
        };
        let chosen = |signal: &Signal<String>| {
            let signal = signal.clone();
            move || signal.get()
        };
        let pick = |signal: &Signal<String>| {
            let signal = signal.clone();
            move |key: String| {
                signal.set(key);
            }
        };
        let (presets, listed, filled) = (self.presets.clone(), self.presets.clone(), form.clone());
        let (secret, style) = (form.kind.clone(), form.style.clone());
        let secret_fields = {
            let value = if form.original.is_some() { "Value (leave empty to keep the stored one)" } else { "Value" };
            let (secret, hosts) = (
                {
                    let (enter, typed, escape) = (self.clone(), form.clone(), self.clone());
                    let masked = input(self.id("secret"), value, "Paste it here", &form.secret).secure(true);
                    named(value, keys(masked, move || enter.save(&typed), move || escape.show(Open::Nothing)))
                },
                field("hosts", "Host or URL (required)", "api.example.com, comma-separated", &form.hosts),
            );
            let styles = named(
                "Sent as",
                picker(
                    self.id("style"),
                    "Sent as",
                    chosen(&form.style),
                    || STYLES.map(|(key, label)| Choice::new(key, label)).to_vec(),
                    pick(&form.style),
                ),
            );
            let (extra_form, extra_me) = (form.clone(), self.clone());
            let extra = switch_or_none(
                move || style.get(),
                move |style, _| {
                    let field = |id: &str, name: &str, placeholder: &str, signal: &Signal<String>| {
                        let (enter, escape, typed) = (extra_me.clone(), extra_me.clone(), extra_form.clone());
                        named(
                            name,
                            keys(input(extra_me.id(id), name, placeholder, signal), move || enter.save(&typed), move || escape.show(Open::Nothing)),
                        )
                    };
                    let extra = field("extra", if style == "basic" { "Username" } else { "Header name" }, "", &extra_form.extra);
                    match style.as_str() {
                        "bearer" => None,
                        "custom" => Some(column().w_full().gap(6.).child(extra).child(field(
                            "template",
                            "Template ({value} is the secret)",
                            "Token {value}",
                            &extra_form.template,
                        ))),
                        _ => Some(extra),
                    }
                },
            );
            let url = field("test-url", "Test URL", "https://{host}/v1/me", &form.test_url);
            // Shown by which kind is chosen, so both are built once and hidden.
            let hidden = secret_when(&form.kind, true);
            column().w_full().gap(6.).child(secret).child(hosts).child(styles).child(extra).child(url).reactive_style(hidden)
        };
        let variable = field("value", "Value", "", &form.value).reactive_style(secret_when(&form.kind, false));
        let (save, saved, test, tested) = (self.clone(), form.clone(), self.clone(), form.clone());
        let test_id = self.id("test");
        column()
            .id(self.id("form"))
            .w_full()
            .gap(6.)
            .p(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER_STRONG)
            .child(named(
                "Preset",
                picker(
                    self.id("preset"),
                    "Preset",
                    chosen(&form.preset),
                    move || {
                        let mut out = vec![Choice::new("", "None")];
                        out.extend(listed.with(|p| {
                            p.iter().map(|p| Choice { key: p.id.clone(), label: p.label.clone(), detail: p.description.clone() }).collect::<Vec<_>>()
                        }));
                        out
                    },
                    move |key| {
                        match presets.with_untracked(|all| all.iter().find(|p| p.id == key).cloned()) {
                            Some(preset) => filled.apply(&preset),
                            None => {
                                filled.preset.set(String::new());
                            }
                        }
                    },
                ),
            ))
            .child(named(
                "Kind",
                picker(
                    self.id("kind"),
                    "Kind",
                    chosen(&form.kind),
                    || vec![Choice::new("secret", "Secret"), Choice::new("variable", "Variable")],
                    pick(&form.kind),
                ),
            ))
            .child(field("name", "Name", "github", &form.name))
            .child(variable)
            .child(secret_fields)
            .child(field("var", "Environment variable", "Default: the name in capitals", &form.env_var))
            .child(field("description", "Description", "What it is for (optional)", &form.description))
            .child(
                row()
                    .gap(8.)
                    .child(action(self.id("save"), "Save", move || save.save(&saved)))
                    .child(self.cancel())
                    .child(switch_or_none(
                        move || secret.with(|kind| kind == "secret"),
                        move |secret, _| {
                            let (test, tested) = (test.clone(), tested.clone());
                            secret.then(|| action(test_id.clone(), "Test", move || test.test(&tested)))
                        },
                    )),
            )
    }

    fn transfer_form(&self, form: Transfer) -> View {
        let named_toggle = |id: &str, name: &str, signal: &Signal<bool>| {
            let (shown, set) = (signal.clone(), signal.clone());
            row()
                .w_full()
                .gap(10.)
                .items_center()
                .child(text(name.to_string()).grow().min_w(0.).text_wrap(true).text_size(theme::TEXT_SM))
                .child(toggle(&self.id(id), move || shown.get(), move |on| {
                    set.set(on);
                }))
        };
        let mut names = column().w_full().gap(4.);
        for name in self.own_names() {
            let (shown, set, key, label) = (form.skipped.clone(), form.skipped.clone(), name.clone(), name.clone());
            names = names.child(
                row()
                    .w_full()
                    .gap(10.)
                    .items_center()
                    .child(text(label).grow().min_w(0.).text_size(theme::TEXT_SM))
                    .child(toggle(&self.id(&format!("send-{name}")), move || shown.with(|s| !s.contains(&key)), move |on| {
                        set.update(|skipped| {
                            skipped.retain(|n| *n != name);
                            if !on {
                                skipped.push(name.clone());
                            }
                        });
                    })),
            );
        }
        let (me, run) = (self.clone(), form.clone());
        column()
            .id(self.id("transfer-form"))
            .w_full()
            .gap(6.)
            .p(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER_STRONG)
            .child(named("To", node_input(self.id("transfer-to"), "The task to copy to", &self.panel.nodes, &form.to)))
            .child(names)
            .child(named_toggle("transfer-move", "Move: remove them from this task", &form.moving))
            .child(named_toggle("transfer-overwrite", "Replace entries it already has", &form.overwrite))
            .child(row().gap(8.).child(action(self.id("transfer-run"), "Copy or move", move || me.transfer(&run))).child(self.cancel()))
    }
}

/// Takes no room unless the form is for a secret (or, with `false`, a variable).
fn secret_when(kind: &Signal<String>, secret: bool) -> impl Fn() -> Styles + use<> {
    let kind = kind.clone();
    move || if kind.with(|kind| (kind == "secret") == secret) { Styles::new() } else { Styles::new().hidden() }
}
