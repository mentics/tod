//! The small controls a task's settings are made of (Setup, the Lifecycle page): a value you click to choose another,
//! a text setting saved with Enter, and a named text input.

#![cfg_attr(not(feature = "live"), allow(dead_code))]

use crate::theme;
use std::rc::Rc;
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch_or_none, text, text_input, text_signal},
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
};

/// One thing to choose. The key is what is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub key: String,
    pub label: String,
    pub detail: String,
}

impl Choice {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self { key: key.into(), label: label.into(), detail: String::new() }
    }
}

/// `Default`, then each of `values`, then `current` when it is none of them (a
/// value typed elsewhere stays visible).
pub fn choices_of(values: &[&str], current: &str, unset: &str) -> Vec<Choice> {
    let mut out = vec![Choice::new("", unset)];
    out.extend(values.iter().filter(|v| !v.is_empty()).map(|v| Choice::new(*v, *v)));
    if !out.iter().any(|choice| choice.key == current) {
        out.push(Choice::new(current, current));
    }
    out
}

/// The platforms an agent can run on, by the key a task keeps.
pub fn platforms() -> Vec<(&'static str, &'static str)> {
    use tod_agent::AgentPlatform::{Claude, Cursor, Google, OpenAi};
    [Claude, Cursor, OpenAi, Google].map(|p| (tod_agent::agent_launch::platform_storage(p), p.label())).to_vec()
}

pub fn platform_choices(current: &str, unset: &str) -> Vec<Choice> {
    let mut out = vec![Choice::new("", unset)];
    out.extend(platforms().into_iter().map(|(key, label)| Choice::new(key, label)));
    if !out.iter().any(|c| c.key == current) {
        out.push(Choice::new(current, current));
    }
    out
}

/// `platform`'s models; without one, only what is set.
pub fn model_choices(platform: &str, current: &str, unset: &str) -> Vec<Choice> {
    let models = tod_agent::agent_launch::parse_platform(platform).map(tod_agent::agent_launch::models_for).unwrap_or_default();
    choices_of(models, current, unset)
}

pub fn effort_choices(platform: &str, current: &str, unset: &str) -> Vec<Choice> {
    let efforts = tod_agent::agent_launch::parse_platform(platform).map(tod_agent::agent_launch::efforts_for).unwrap_or_default();
    choices_of(efforts, current, unset)
}

pub fn link(id: String, label: &str, accessible: String, click: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .accessible_label(accessible)
        .p(0.)
        .min_h(0.)
        .h(18.)
        .justify_start()
        .bg(rgba(0))
        .hover(|style| style.bg(rgba(0)))
        .child(text(label.to_string()).text_size(theme::TEXT_SM).text_color(tok::ACCENT))
        .on_click(click)
}

pub fn action(id: String, label: &str, click: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
}

/// Text that is data: it can be selected and copied.
pub fn says(id: String, what: impl Into<String>) -> View {
    crate::links::text(what).id(id).selectable(true).w_full().text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into()
}

pub fn hint(what: impl Into<String>) -> View {
    text(what.into()).w_full().text_wrap(true).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)
}

/// The text input `view`, with what Enter and Escape in it do.
pub fn keys(view: View, enter: impl Fn() + 'static, escape: impl Fn() + 'static) -> View {
    view.on_event(move |event| {
        if event.phase != EventPhase::Target {
            return;
        }
        let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
        if modifiers.meta || modifiers.control || modifiers.alt || modifiers.shift {
            return;
        }
        match key {
            Key::Enter => enter(),
            Key::Escape => escape(),
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    })
}

pub fn input(id: String, label: &str, placeholder: &str, value: &Signal<String>) -> View {
    text_input(label.to_string(), value.clone())
        .id(id)
        .placeholder(placeholder.to_string())
        .w_full()
        .h(28.)
        .px(8.)
        .border(1.)
        .border_color(tok::BORDER)
        .rounded(theme::RADIUS_MD)
        .bg(tok::SURFACE_SUNKEN)
        .text_size(theme::TEXT_SM)
}

/// A named control: the name above it, as a setting in a narrow panel is.
pub fn named(name: &str, control: View) -> View {
    column()
        .w_full()
        .gap(3.)
        .child(text(name.to_string()).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
        .child(control)
}

/// A value, as the button that opens the list beneath it.
pub fn opener(id: String, says: impl Fn() -> String + 'static, value: impl Fn() -> String + 'static, click: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .accessible_label_when(says)
        .w_full()
        .h(28.)
        .px(8.)
        .gap(6.)
        .items_center()
        .justify_start()
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text_signal(value).grow().min_w(0.).text_size(theme::TEXT_SM))
        .child(crate::icons::icon("alt-arrow-down", 11.))
        .on_click(click)
}

/// The value `current`, which opens the list of `choices` beneath it. `pick`
/// is given the chosen key, never the current one.
pub fn picker(
    id: String,
    name: &str,
    current: impl Fn() -> String + 'static,
    choices: impl Fn() -> Vec<Choice> + 'static,
    pick: impl Fn(String) + 'static,
) -> View {
    let name = name.to_string();
    let (current, choices, pick): (Rc<dyn Fn() -> String>, Rc<dyn Fn() -> Vec<Choice>>, Rc<dyn Fn(String)>) =
        (Rc::new(current), Rc::new(choices), Rc::new(pick));
    component(move |cx| {
        let open = cx.state(false);
        let runtime = cx.runtime();
        let shown = {
            let (current, choices) = (current.clone(), choices.clone());
            move || {
                let key = current();
                choices().into_iter().find(|c| c.key == key).map_or(key, |c| c.label)
            }
        };
        let shown = Rc::new(shown);
        let (label, said, toggled, closing) = (shown.clone(), shown, open.clone(), open.clone());
        let list_id = id.clone();
        column()
            .w_full()
            .gap(2.)
            .on_event(move |event| {
                if event.phase == EventPhase::Capture
                    && matches!(&event.event, InputEvent::KeyDown { key: Key::Escape, .. })
                    && closing.with_untracked(|open| *open)
                {
                    closing.set(false);
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .child(opener(id, move || format!("{name}: {}. Choose another", said()), move || label(), move || {
                toggled.update(|open| *open = !*open);
            }))
            .child({
                let watched = open.clone();
                switch_or_none(
                    move || watched.get(),
                    move |shown, _| {
                        shown.then(|| {
                            let (items, current, pick, open, id) = (choices.clone(), current.clone(), pick.clone(), open.clone(), list_id.clone());
                            crate::list::rows(
                                &runtime,
                                move || {
                                    let now = current();
                                    items().into_iter().map(|c| (c.key.clone(), (c.key == now, c))).collect()
                                },
                                move |key: String, (selected, choice): (bool, Choice)| {
                                    let (pick, open) = (pick.clone(), open.clone());
                                    option(format!("{id}-{}", if key.is_empty() { "none" } else { &key }), selected, choice, move || {
                                        open.set(false);
                                        if !selected {
                                            pick(key.clone());
                                        }
                                    })
                                },
                            )
                            .flex_col()
                            .w_full()
                            .p(2.)
                            .rounded(theme::RADIUS_MD)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .bg(tok::SURFACE_SUNKEN)
                        })
                    },
                )
            })
    })
}

/// One row of a list to choose from.
pub fn option(id: String, selected: bool, choice: Choice, click: impl Fn() + 'static) -> View {
    let mut words = column()
        .grow()
        .min_w(0.)
        .items_start()
        .child(text(choice.label.clone()).w_full().text_wrap(true).text_size(theme::TEXT_SM));
    if !choice.detail.is_empty() {
        words = words.child(hint(choice.detail));
    }
    button()
        .id(id)
        .accessible_label(if selected { format!("{}, selected", choice.label) } else { choice.label })
        .w_full()
        .min_h(26.)
        .px(6.)
        .py(3.)
        .gap(6.)
        .items_center()
        .justify_start()
        .rounded(theme::RADIUS_SM)
        .bg(rgba(0))
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(if selected { "✓" } else { "" }).w(12.).shrink_0().text_size(theme::TEXT_SM))
        .child(words)
        .on_click(click)
}

/// One line of text kept somewhere: typing changes nothing until Enter or
/// Save, and Escape or Cancel puts back what is stored. `stored` is followed
/// while nothing is typed over it.
pub fn text_setting(
    id: String,
    label: &str,
    placeholder: &str,
    stored: impl Fn() -> String + 'static,
    save: impl Fn(String) + 'static,
) -> View {
    let (label, placeholder) = (label.to_string(), placeholder.to_string());
    let (stored, save): (Rc<dyn Fn() -> String>, Rc<dyn Fn(String)>) = (Rc::new(stored), Rc::new(save));
    component(move |cx| {
        let runtime = cx.runtime();
        let first = runtime.untracked(|| stored());
        let (value, kept) = (cx.state(first.clone()), cx.state(first));
        let follow = {
            let (stored, value, kept) = (stored.clone(), value.clone(), kept.clone());
            runtime.effect(move || {
                let now = stored();
                let before = kept.with_untracked(String::clone);
                if now != before {
                    if value.with_untracked(|v| *v == before) {
                        value.set(now.clone());
                    }
                    kept.set(now);
                }
            })
        };
        cx.retain(follow);
        let commit = {
            let (value, kept) = (value.clone(), kept.clone());
            Rc::new(move || {
                let typed = value.with_untracked(|v| v.trim().to_string());
                if kept.with_untracked(|k| *k != typed) {
                    save(typed);
                }
            })
        };
        let restore = {
            let (value, kept) = (value.clone(), kept.clone());
            Rc::new(move || {
                value.set(kept.with_untracked(String::clone));
            })
        };
        let changed = {
            let (value, kept) = (value.clone(), kept.clone());
            move || kept.with(|k| value.with(|v| v.trim() != k))
        };
        let (enter, escape, name) = (commit.clone(), restore.clone(), label.clone());
        let line = keys(input(id.clone(), &label, &placeholder, &value), move || enter(), move || escape());
        column().w_full().gap(3.).child(line).child(switch_or_none(changed, move |changed, _| {
            let (commit, restore) = (commit.clone(), restore.clone());
            changed.then(|| {
                row()
                    .gap(10.)
                    .child(link(format!("{id}-save"), "Save", format!("Save {name}"), move || commit()))
                    .child(link(format!("{id}-cancel"), "Cancel", format!("Keep the stored {name}"), move || restore()))
            })
        }))
    })
}

/// The task or list `typed` names among `nodes` (key: its id, detail: its
/// slug): one picked from the matches, or an id or slug typed whole.
pub fn named_node(nodes: &[Choice], typed: &str) -> Option<String> {
    let typed = typed.trim();
    nodes.iter().find(|n| n.key == typed || n.detail == typed || n.label == typed).map(|n| n.key.clone())
}

/// An input for a task or list: typing part of a title lists matches to pick.
pub fn node_input(id: String, name: &str, nodes: &Signal<Vec<Choice>>, value: &Signal<String>) -> View {
    let (nodes, value, name) = (nodes.clone(), value.clone(), name.to_string());
    component(move |cx| {
        let runtime = cx.runtime();
        let (typed, picked, row_id) = (value.clone(), value.clone(), id.clone());
        column().w_full().gap(4.).child(input(id, &name, "Part of its title, or its id", &value)).child(
            crate::list::rows(
                &runtime,
                move || {
                    let text = typed.get();
                    let word = text.trim().to_lowercase();
                    nodes.with(|nodes| {
                        if word.is_empty() || named_node(nodes, &text).is_some() {
                            return Vec::new();
                        }
                        nodes.iter().filter(|n| n.label.to_lowercase().contains(&word)).take(6).map(|n| (n.key.clone(), n.clone())).collect()
                    })
                },
                move |key: String, node: Choice| {
                    let (picked, label) = (picked.clone(), node.label.clone());
                    option(format!("{row_id}-pick-{key}"), false, Choice { key, label: node.label, detail: String::new() }, move || {
                        picked.set(label.clone());
                    })
                },
            )
            .flex_col()
            .w_full(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_none_of_the_choices_has_is_still_shown() {
        let keys = |choices: Vec<Choice>| choices.into_iter().map(|c| c.key).collect::<Vec<_>>();
        assert_eq!(keys(choices_of(&["", "opus"], "opus", "Default")), ["", "opus"]);
        assert_eq!(keys(choices_of(&["opus"], "my-model", "Default")), ["", "opus", "my-model"]);
        // Without a provider there is no catalog, only what is set.
        assert_eq!(keys(model_choices("", "opus", "Default")), ["", "opus"]);
        assert!(model_choices("claude", "", "Default").len() > 1);
    }

    #[test]
    fn a_task_is_named_by_id_slug_or_the_picked_label_only() {
        let nodes = [Choice { key: "id-1".into(), label: "Ship it (ship)".into(), detail: "ship".into() }];
        for typed in ["id-1", " ship ", "Ship it (ship)"] {
            assert_eq!(named_node(&nodes, typed).as_deref(), Some("id-1"));
        }
        assert_eq!(named_node(&nodes, "Ship"), None);
    }
}
