//! Settings: a page that covers the slots until closed (`doc/ui/shell-redesign.md`).
//! Appearance holds the theme and the hover delay.

use super::view::Shell;
use crate::{
    appearance::HOVER,
    theme::{self, ThemeId},
};
use zgx::{
    compose::{View, button, component, column, prelude::*, row, switch, switch_or_none, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
};

impl Shell {
    pub(super) fn settings_page(&self, workspace: std::rc::Rc<dyn Fn()>) -> View {
        let shell = self.clone();
        let style = self.clone();
        let close = self.clone();
        let content = self.clone();
        column()
            .id("settings-page")
            .absolute()
            .w_full()
            .h_full()
            .p(24.)
            .gap(16.)
            .reactive_style(move || {
                let open = style.state.with(|s| s.settings);
                let t = style.tk();
                if open { Styles::new().bg(rgba(t.window)) } else { Styles::new().hidden() }
            })
            .child(
                row()
                    .items_center()
                    .gap(12.)
                    .child(text("Settings").text_size(20.).font_bold())
                    .child(div().grow())
                    .child(
                        button()
                            .id("settings-close")
                            .h(theme::CONTROL_HEIGHT_SM + 4.)
                            .px(10.)
                            .rounded(theme::RADIUS_MD)
                            .items_center()
                            .reactive_style({
                                let shell = shell.clone();
                                move || Styles::new().bg(rgba(shell.tk().secondary))
                            })
                            .child(text("Close  Esc").text_size(theme::TEXT_SM))
                            .on_click(move || close.set_settings(false)),
                    ),
            )
            .child(switch_or_none(
                move || content.state.with(|s| s.settings.then_some(s.appearance.theme)),
                move |open, _| open.map(|_| appearance(&shell, workspace.clone())),
            ))
    }
}

fn appearance(shell: &Shell, workspace: std::rc::Rc<dyn Fn()>) -> View {
    let shell_close = shell.clone();
    let t = shell.tk();
    let current = shell.state.with(|s| s.appearance);
    let label = |name: &str, hint: &str| {
        column()
            .w(280.)
            .shrink_0()
            .gap(2.)
            .child(text(name.to_string()).text_size(theme::TEXT_MD))
            .child(text(hint.to_string()).w_full().text_wrap(true).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary)))
    };
    let mut themes = row().gap(6.);
    for id in ThemeId::ALL {
        let shell = shell.clone();
        let selected = id == current.theme;
        themes = themes.child(
            button()
                .id(format!("theme-{}", id.key()))
                .accessible_label(format!("{} theme{}", id.label(), if selected { ", selected" } else { "" }))
                .h(theme::CONTROL_HEIGHT)
                .px(12.)
                .rounded(theme::RADIUS_MD)
                .items_center()
                .border(1.)
                .border_color(rgba(if selected { t.accent_edge } else { t.border }))
                .bg(rgba(if selected { t.accent_wash } else { t.secondary }))
                // Selection has a word-level mark as well as a fill (CON-VISUAL-01).
                .child(text(if selected { format!("✓ {}", id.label()) } else { id.label().to_string() }))
                .on_click(move || shell.set_appearance(|a| a.theme = id)),
        );
    }
    let mut sections = column().w_full().gap(20.);
    for section in shell.sections.borrow().iter() {
        sections = sections.child(section());
    }
    column()
        .w_full()
        .gap(20.)
        .child(row().gap(16.).items_center().child(label("Theme", "Dark, light, or no hue at all")).child(themes))
        .child(
            row()
                .gap(16.)
                .items_start()
                .child(label("Hover delay", "How long before hover information shows"))
                .child(hover_field(shell)),
        )
        .child(
            row()
                .gap(16.)
                .items_start()
                .child(label("What a panel follows", "Keyboard shortcut for an inspector's or conversation's pin"))
                .child(follow_key_field(shell)),
        )
        .child(sections)
        .child(
            button()
                .id("workspace-settings")
                .h(theme::CONTROL_HEIGHT)
                .px(12.)
                .rounded(theme::RADIUS_MD)
                .items_center()
                .bg(rgba(t.secondary))
                .child(text("Workspace settings…"))
                .on_click(move || {
                    shell_close.set_settings(false);
                    workspace();
                }),
        )
}

/// The one integer field: type digits, ↑/↓ step 1 (Shift 10), Enter commits, Escape
/// reverts, invalid input is refused with a message beside the field.
fn hover_field(shell: &Shell) -> View {
    let shell = shell.clone();
    component(move |cx| {
    let t = shell.tk();
    let saved = shell.state.with(|s| s.appearance.hover_ms);
    let draft = cx.state(saved.to_string());
    let message = cx.state(String::new());
    let shell = shell.clone();
    let (keys_draft, keys_message, keys_shell) = (draft.clone(), message.clone(), shell.clone());
    let show = message.clone();
    row()
        .gap(8.)
        .items_center()
        .child(
            text_input("Hover delay", draft.clone())
                .id("hover-delay")
                .w(90.)
                .h(theme::CONTROL_HEIGHT)
                .px(8.)
                .rounded(theme::RADIUS_MD)
                .border(1.)
                .border_color(rgba(t.field_edge))
                .bg(rgba(t.field))
                .on_event(move |event: &mut EventContext| {
                    if event.phase == EventPhase::Bubble {
                        return;
                    }
                    let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                    let current = keys_shell.state.with_untracked(|s| s.appearance.hover_ms);
                    let handled = match key {
                        Key::ArrowUp | Key::ArrowDown => {
                            let base = HOVER.parse(&keys_draft.get()).unwrap_or(current);
                            let next = HOVER.step(base, matches!(key, Key::ArrowUp), modifiers.shift);
                            keys_draft.set(next.to_string());
                            keys_message.set(String::new());
                            true
                        }
                        Key::Enter => {
                            match HOVER.parse(&keys_draft.get()) {
                                Ok(value) => {
                                    keys_message.set(String::new());
                                    keys_draft.set(value.to_string());
                                    keys_shell.set_appearance(|a| a.hover_ms = value);
                                }
                                Err(error) => {
                                    keys_message.set(error);
                                }
                            }
                            true
                        }
                        Key::Escape => {
                            keys_draft.set(current.to_string());
                            keys_message.set(String::new());
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        event.prevent_default();
                        event.stop_propagation();
                    }
                }),
        )
        .child(text(HOVER.unit).text_size(theme::TEXT_SM).text_color(rgba(t.text_secondary)))
        .child(switch(
            move || show.get(),
            move |message, _| text(message).text_size(theme::TEXT_SM).text_color(rgba(t.danger)),
        ))
    })
}

/// The ⌘⌥P shortcut: shows the combination, and Change waits for a new one.
fn follow_key_field(shell: &Shell) -> View {
    let state = shell.state.clone();
    let shell = shell.clone();
    switch(
        move || state.with(|s| (s.appearance.follow_key, s.recording.clone())),
        move |(current, recording), _| {
            let start = shell.clone();
            let t = shell.tk();
            let shown = match &recording {
                Some(_) => "Press the new keys…  Esc cancels".to_string(),
                None => current.label(),
            };
            let mut out = column().gap(4.).child(
                row()
                    .gap(8.)
                    .items_center()
                    .child(text(shown).id("follow-key").text_size(theme::TEXT_MD))
                    .child(
                        button()
                            .id("follow-key-change")
                            .h(theme::CONTROL_HEIGHT_SM + 4.)
                            .px(10.)
                            .rounded(theme::RADIUS_MD)
                            .items_center()
                            .bg(rgba(t.secondary))
                            .child(text("Change").text_size(theme::TEXT_SM))
                            .on_click(move || start.start_recording()),
                    ),
            );
            if let Some(refused) = recording.filter(|r| !r.is_empty()) {
                out = out.child(text(refused).id("follow-key-error").text_size(theme::TEXT_SM).text_color(rgba(t.danger)));
            }
            out
        },
    )
}
