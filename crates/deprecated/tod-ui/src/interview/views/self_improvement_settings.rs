//! Workspace settings for the self-improving lifecycle.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Styled,
    Window, div,
};
use gpui_component::{
    ActiveTheme, Disableable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use tod_core::self_improvement::settings::{self, SECTIONS, Values};

pub(super) struct Editor {
    root: PathBuf,
    inputs: Vec<Entity<InputState>>,
    original: Option<Values>,
    busy: bool,
    notice: Option<Result<String, String>>,
}

impl Editor {
    pub(super) fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inputs = SECTIONS
            .iter()
            .flat_map(|section| section.fields)
            .map(|field| cx.new(|cx| InputState::new(window, cx).placeholder(field.label)))
            .collect();
        let mut editor = Self {
            root,
            inputs,
            original: None,
            busy: false,
            notice: None,
        };
        editor.load(window, cx);
        editor
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(first) = self.inputs.first() {
            first.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        self.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let task = cx
                .background_executor()
                .spawn(async move { settings::load(&root) });
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.complete(result, false, window, cx)
            });
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(original) = self.original.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        let values: Values = self
            .inputs
            .iter()
            .map(|input| input.read(cx).text().to_string())
            .collect();
        let root = self.root.clone();
        self.busy = true;
        self.notice = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let task = cx
                .background_executor()
                .spawn(async move { settings::save(&root, &original, &values) });
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.complete(result, true, window, cx)
            });
        })
        .detach();
    }

    fn complete(
        &mut self,
        result: anyhow::Result<Values>,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok(values) => {
                for (input, value) in self.inputs.iter().zip(&values) {
                    input.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
                }
                self.original = Some(values);
                self.notice = saved.then(|| Ok("Self-improvement settings saved.".into()));
                if saved {
                    crate::ui::journey::record_settings_changed(cx, "process_review", "");
                }
            }
            Err(error) => self.notice = Some(Err(format!("{error:#}"))),
        }
        cx.notify();
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut body = v_flex().gap_4().child(
            h_flex()
                .gap_3()
                .child(
                    Button::new("save-self-improvement-settings")
                        .primary()
                        .label(if self.busy {
                            "Working…"
                        } else {
                            "Save settings"
                        })
                        .disabled(self.busy || self.original.is_none())
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                )
                .when_some(self.notice.as_ref(), |bar, notice| match notice {
                    Ok(text) => bar.child(div().child(text.clone())),
                    Err(text) => bar.child(div().text_color(theme.danger).child(text.clone())),
                }),
        );
        let mut inputs = self.inputs.iter();
        for section in SECTIONS {
            let mut fields = v_flex()
                .gap_3()
                .child(div().font_semibold().child(section.title))
                .when_some(section.description, |group, description| {
                    group.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(description),
                    )
                });
            for field in section.fields {
                let input = inputs.next().expect("one input per settings field");
                fields = fields.child(
                    v_flex()
                        .id(field.id)
                        .gap_1()
                        .child(div().text_sm().child(field.label))
                        .when_some(field.hint, |row, hint| {
                            row.child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(hint),
                            )
                        })
                        .child(Input::new(input).disabled(self.busy || self.original.is_none())),
                );
            }
            body = body.child(fields);
        }
        body
    }
}
