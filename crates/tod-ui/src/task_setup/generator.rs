//! A generator's settings in Setup: where its items come from, which ones, and
//! where an accepted one goes (`tod_core::task_setup::generator`).

use super::Panel;
use crate::{form::{Choice, action, hint, input, named, named_node, node_input, picker, says}, live::refuse_write, shell::settings::toggle, theme};
use std::{collections::BTreeMap, rc::Rc};
use tod_core::task_setup::generator::{self as core, ConfigField, ConfigFieldType, Generator};
use tod_store::outline::Capability;
use zgx::{
    compose::{View, column, component, prelude::*, row, switch_or_none, text},
    reactive::{Runtime, Signal},
    theme::tok,
};

/// The form as typed, kept apart from what is stored until Save.
/// A source's fields and what is typed in each; the same set, not equal text.
#[derive(Clone, Default)]
struct Fields(Rc<BTreeMap<String, Signal<String>>>);

impl PartialEq for Fields {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A save waiting for the user's word: what it does, and exactly what is saved.
#[derive(Clone, PartialEq)]
struct Impact {
    words: String,
    source: String,
    values: BTreeMap<String, String>,
}

#[derive(Clone)]
struct Form {
    panel: Panel,
    runtime: Runtime,
    /// None until it was first read.
    stored: Signal<Option<Generator>>,
    source: Signal<String>,
    /// One signal per field of the chosen source, by field name.
    values: Signal<Fields>,
    accept_to: Signal<String>,
    accept: Signal<Vec<Capability>>,
    busy: Signal<bool>,
    /// What saving would do to the list's items, until it is confirmed.
    ask: Signal<Option<Impact>>,
    said: Signal<(bool, String)>,
}

pub fn view(panel: &Panel) -> View {
    let panel = panel.clone();
    component(move |cx| {
        let form = Form {
            runtime: cx.runtime(),
            stored: cx.state(None),
            source: cx.state(String::new()),
            values: cx.state(Fields::default()),
            accept_to: cx.state(String::new()),
            accept: cx.state(Vec::new()),
            busy: cx.state(false),
            ask: cx.state(None),
            said: cx.state((false, String::new())),
            panel,
        };
        form.panel.load_nodes();
        let (changed, reader) = (form.panel.changed.clone(), form.clone());
        let follow = cx.runtime().effect(move || {
            changed.get();
            reader.load();
        });
        cx.retain(follow);
        form.view()
    })
}

impl Form {
    fn id(&self, name: &str) -> String {
        self.panel.id(&format!("generator-{name}"))
    }

    fn load(&self) {
        let (node, me) = (self.panel.node, self.clone());
        self.panel.run(
            move |fleet, _| core::load(fleet, node),
            move |read| match read {
                Ok(now) => me.adopt(now),
                Err(error) => {
                    me.said.set((true, error));
                }
            },
        );
    }

    /// Take over what is stored, except where something is typed over it.
    fn adopt(&self, now: Generator) {
        let before = self.stored.with_untracked(Option::clone);
        if before.as_ref() == Some(&now) {
            return;
        }
        let was = before.unwrap_or_default();
        if !self.settings_changed(&was) {
            self.choose(now.source.clone().unwrap_or_default(), &now.values);
        }
        if self.accept_to_untracked() == was.accept_to && self.accept.with_untracked(|a| *a == was.accept) {
            self.accept_to.set(now.accept_to.clone());
            self.accept.set(now.accept.clone());
        }
        self.stored.set(Some(now));
    }

    fn accept_to_untracked(&self) -> String {
        self.accept_to.with_untracked(|text| text.trim().to_string())
    }

    /// Show `source`'s fields, holding `values`.
    fn choose(&self, source: String, values: &BTreeMap<String, String>) {
        let fields = core::fields(&source);
        let signals = fields
            .iter()
            .map(|f| (f.name.clone(), self.runtime.signal(values.get(&f.name).cloned().unwrap_or_default())))
            .collect();
        self.values.set(Fields(Rc::new(signals)));
        self.source.set(source);
    }

    fn typed(&self) -> BTreeMap<String, String> {
        self.values.with_untracked(|v| v.0.iter().map(|(name, value)| (name.clone(), value.with_untracked(String::clone))).collect())
    }

    fn settings_changed(&self, stored: &Generator) -> bool {
        let same_source = self.source.with_untracked(|s| *s == stored.source.clone().unwrap_or_default());
        !same_source || self.typed().iter().any(|(name, value)| *value != stored.values.get(name).cloned().unwrap_or_default())
    }

    /// Run `work` off the UI thread, one at a time; `then` has its result.
    fn work<T: Send + 'static>(
        &self,
        busy: &str,
        work: impl Fn(&tod_store::fleet::FleetStore, &std::path::Path) -> Result<T, String> + Send + 'static,
        then: impl FnOnce(&Self, T) + 'static,
    ) {
        if self.busy.with_untracked(|busy| *busy) {
            return;
        }
        if let Err(error) = refuse_write("Saving the generator") {
            self.said.set((true, error));
            return;
        }
        self.busy.set(true);
        self.said.set((false, busy.into()));
        let me = self.clone();
        self.panel.run(work, move |result| {
            me.busy.set(false);
            match result {
                Ok(value) => {
                    me.said.set((false, String::new()));
                    then(&me, value);
                }
                Err(error) => {
                    me.said.set((true, error));
                }
            }
            me.load();
        });
    }

    /// Save the source, asking first when the list has items it changes.
    fn save(&self) {
        let (source, values) = (self.source.with_untracked(String::clone), self.typed());
        if source.is_empty() {
            self.said.set((true, "Choose where the items come from first.".into()));
            return;
        }
        self.ask.set(None);
        let node = self.panel.node;
        self.work(
            "Checking…",
            {
                let (source, values) = (source.clone(), values.clone());
                move |fleet, _| core::impact(fleet, node, &source, &values)
            },
            move |me, impact| match impact {
                Some(words) => {
                    me.ask.set(Some(Impact { words, source, values }));
                }
                None => me.store(source, values),
            },
        );
    }

    fn store(&self, source: String, values: BTreeMap<String, String>) {
        let node = self.panel.node;
        self.work("Saving…", move |fleet, _| core::save(fleet, node, &source, &values), move |me, fetch| {
            if fetch {
                me.work(
                    "Starting the refresh…",
                    move |fleet, root| {
                        tod_core::generator_refresh::request(fleet, root, node).map_err(|error| format!("The source was saved. {error}"))
                    },
                    |_, _| {},
                );
            }
        });
    }

    fn ask_view(&self, impact: Impact) -> View {
        let (yes, no) = (self.clone(), self.ask.clone());
        let Impact { words, source, values } = impact;
        column()
            .id(self.id("ask"))
            .w_full()
            .gap(6.)
            .p(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER_STRONG)
            .child(text("Save this source?").w_full().text_size(theme::TEXT_SM).font_weight(500))
            .child(says(self.id("ask-impact"), words))
            .child(
                row()
                    .gap(8.)
                    .child(action(self.id("ask-confirm"), "Save and fetch", move || {
                        yes.ask.set(None);
                        yes.store(source.clone(), values.clone());
                    }))
                    .child(action(self.id("ask-cancel"), "Cancel", move || {
                        no.set(None);
                    })),
            )
    }

    fn save_accept(&self) {
        let (node, typed, accept) = (self.panel.node, self.accept_to_untracked(), self.accept.with_untracked(Vec::clone));
        // A picked match by its id; anything else is looked up as an id or slug.
        let to = self.panel.nodes.with_untracked(|nodes| named_node(nodes, &typed)).unwrap_or(typed);
        let picked = self.accept_to.clone();
        picked.set(to.clone());
        self.work("Saving…", move |fleet, _| core::save_accept(fleet, node, &to, accept.clone()), |_, _| {});
    }

    fn view(&self) -> View {
        let (source, chooser, fields_of, me) = (self.source.clone(), self.clone(), self.values.clone(), self.clone());
        let (said, said_id, ask, asker) = (self.said.clone(), self.id("said"), self.ask.clone(), self.clone());
        let save = self.clone();
        column()
            .w_full()
            .gap(6.)
            .child(named(
                "Source",
                picker(
                    self.id("source"),
                    "Source",
                    move || source.get(),
                    || {
                        let mut out = vec![Choice::new("", "None chosen")];
                        out.extend(tod_core::generator::available_data_sources().into_iter().map(|(key, label, about)| Choice {
                            key: key.to_string(),
                            label: label.to_string(),
                            detail: about.to_string(),
                        }));
                        out
                    },
                    move |key| {
                        let stored = chooser.stored.with_untracked(|s| s.clone().unwrap_or_default());
                        let values = if stored.source.as_ref() == Some(&key) { stored.values } else { BTreeMap::new() };
                        chooser.choose(key, &values);
                    },
                ),
            ))
            .child(switch_or_none(
                {
                    let source = self.source.clone();
                    move || (source.get(), fields_of.with(Clone::clone))
                },
                move |(source, Fields(values)), _| {
                    let mut out = column().w_full().gap(6.);
                    for field in core::fields(&source) {
                        if let Some(value) = values.get(&field.name) {
                            out = out.child(me.field(field, value));
                        }
                    }
                    (!source.is_empty()).then_some(out)
                },
            ))
            .child(action(self.id("save"), "Save source", move || save.save()))
            .child(switch_or_none(move || ask.get(), move |ask, _| ask.map(|impact| asker.ask_view(impact))))
            .child(self.accept_view())
            .child(switch_or_none(
                move || said.with(|said| (!said.1.is_empty()).then(|| said.clone())),
                move |said, _| said.map(|(failed, text)| says(said_id.clone(), text).text_color(if failed { tok::DANGER } else { tok::TEXT_SECONDARY })),
            ))
    }

    fn field(&self, field: ConfigField, value: &Signal<String>) -> View {
        let id = self.id(field.name.trim_matches('_'));
        let label = if field.required { format!("{} (required)", field.label) } else { field.label.clone() };
        let (shown, set) = (value.clone(), value.clone());
        let control = match field.field_type {
            ConfigFieldType::Boolean => toggle(
                &id,
                move || shown.with(|v| v == "true"),
                move |on| {
                    set.set(on.to_string());
                },
            ),
            ConfigFieldType::Select { options } => picker(
                id,
                &label,
                move || shown.get(),
                move || options.iter().map(|o| Choice::new(o.clone(), o.clone())).collect(),
                move |key| {
                    set.set(key);
                },
            ),
            ConfigFieldType::TextArea | ConfigFieldType::Custom { .. } => crate::text_box::text_box(label.clone(), value.clone(), 64., move |area| {
                area.id(id)
                    .p(6.)
                    .rounded(theme::RADIUS_MD)
                    .border(1.)
                    .border_color(tok::BORDER)
                    .bg(tok::SURFACE_SUNKEN)
                    .text_size(theme::TEXT_SM)
            }),
            ConfigFieldType::Text => input(id, &label, "", value),
        };
        let out = named(&label, control);
        if field.help.is_empty() { out } else { out.child(hint(field.help)) }
    }

    fn accept_view(&self) -> View {
        let mut caps = row().w_full().gap(4.).flex_wrap();
        for cap in Capability::ALL {
            let (style, name, flip) = (self.accept.clone(), self.accept.clone(), self.accept.clone());
            caps = caps.child(
                zgx::compose::button()
                    .id(self.id(&format!("accept-{}", cap.as_str())))
                    .accessible_label_when(move || {
                        format!("Turn {} on for an accepted item: {}", cap.label(), if name.with(|a| a.contains(&cap)) { "yes" } else { "no" })
                    })
                    .h(theme::CONTROL_HEIGHT_SM)
                    .px(8.)
                    .rounded(theme::RADIUS_SM)
                    .border(1.)
                    .border_color(tok::BORDER)
                    .bg(tok::SURFACE_SUNKEN)
                    .reactive_style(move || {
                        if style.with(|a| a.contains(&cap)) {
                            Styles::new().bg(tok::BUTTON_HOVER).border_color(tok::ACCENT)
                        } else {
                            Styles::new()
                        }
                    })
                    .child(text(cap.label()).text_size(theme::TEXT_XS))
                    .on_click(move || {
                        flip.update(|all| {
                            if all.contains(&cap) {
                                all.retain(|c| *c != cap);
                            } else {
                                all.push(cap);
                            }
                        });
                    }),
            );
        }
        let (to, nodes, where_id, save) = (self.accept_to.clone(), self.panel.nodes.clone(), self.id("accept-where"), self.clone());
        column()
            .w_full()
            .gap(6.)
            .child(named(
                "An accepted item goes under",
                node_input(self.id("accept-to"), "Where an accepted item goes", &self.panel.nodes, &self.accept_to),
            ))
            // The stored value is an id: say which task it is.
            .child(switch_or_none(
                move || {
                    let typed = to.with(|to| to.trim().to_string());
                    nodes.with(|nodes| nodes.iter().find(|n| n.key == typed).map(|n| n.label.clone()))
                },
                move |title, _| title.map(|title| says(where_id.clone(), title)),
            ))
            .child(named("With these turned on", caps))
            .child(hint("For items accepted from now on; ones already accepted stay where they are."))
            .child(action(self.id("accept-save"), "Save where they go", move || save.save_accept()))
    }
}
