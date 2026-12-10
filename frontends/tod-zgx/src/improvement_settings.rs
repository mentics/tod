use tod_core::self_improvement::settings::{SECTIONS, Values};
use zgx::{compose::prelude::*, reactive::Signal};
use zgx_desktop::WindowContext;

use crate::{App, LINE, MUTED, PANEL, control};

#[derive(Clone)]
pub struct Panel {
    fields: Vec<Signal<String>>,
    original: Signal<Option<Values>>,
    busy: Signal<bool>,
    notice: Signal<String>,
    offset: Signal<f32>,
}

impl Panel {
    pub fn new(cx: &WindowContext) -> Self {
        Self {
            fields: SECTIONS
                .iter()
                .flat_map(|section| section.fields)
                .map(|_| cx.ui.signal(String::new()))
                .collect(),
            original: cx.ui.signal(None),
            busy: cx.ui.signal(false),
            notice: cx.ui.signal(String::new()),
            offset: cx.ui.signal(0.),
        }
    }

    pub fn load(&self, app: &App) {
        let Some(backend) = &app.backend else { return };
        if self.busy.get() || self.original.get().is_some() {
            return;
        }
        self.busy.set(true);
        self.notice.set("Loading settings…".into());
        let work = backend.load_improvement_settings();
        let panel = self.clone();
        app.tasks.spawn(async move {
            panel.busy.set(false);
            match work.await {
                Ok(Ok(values)) => {
                    for (field, value) in panel.fields.iter().zip(&values) {
                        field.set(value.clone());
                    }
                    panel.original.set(Some(values));
                    panel.notice.set(String::new());
                }
                Ok(Err(error)) => {
                    panel.notice.set(error);
                }
                Err(error) => {
                    panel
                        .notice
                        .set(format!("Could not load settings. {error}"));
                }
            }
        });
    }

    fn save(&self, app: &App) {
        let (Some(backend), Some(original)) = (&app.backend, self.original.get()) else {
            return;
        };
        if self.busy.get() {
            return;
        }
        let values: Values = self.fields.iter().map(Signal::get).collect();
        let work = backend.save_improvement_settings(original, values.clone());
        self.busy.set(true);
        self.notice.set("Saving settings…".into());
        let panel = self.clone();
        app.tasks.spawn(async move {
            panel.busy.set(false);
            match work.await {
                Ok(Ok(saved)) => {
                    for ((field, pending), value) in panel.fields.iter().zip(&values).zip(&saved) {
                        if field.get() == *pending {
                            field.set(value.clone());
                        }
                    }
                    panel.original.set(Some(saved));
                    panel.notice.set("Self-improvement settings saved.".into());
                }
                Ok(Err(error)) => {
                    panel.notice.set(error);
                }
                Err(error) => {
                    panel
                        .notice
                        .set(format!("Could not save settings. {error}"));
                }
            }
        });
    }

    pub fn view(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        let status = self.notice.clone();
        let original = self.original.clone();
        let busy = self.busy.clone();
        let mut body = column().w_full().p(12.).gap(18.);
        let mut inputs = self.fields.iter();
        for section in SECTIONS {
            let mut group = column()
                .w_full()
                .p(14.)
                .gap(12.)
                .bg(rgb(PANEL))
                .rounded(6.)
                .child(text(section.title).text_size(17.));
            if let Some(description) = section.description {
                group = group.child(text(description).text_color(rgb(MUTED)).text_wrap(true));
            }
            for field in section.fields {
                let input = inputs.next().expect("one input per settings field");
                let mut row = column().w_full().gap(4.).child(text(field.label));
                if let Some(hint) = field.hint {
                    row = row.child(text(hint).text_color(rgb(MUTED)).text_wrap(true));
                }
                group = group.child(
                    row.child(
                        text_input(field.label, input.clone())
                            .id(field.id)
                            .w_full()
                            .h(34.)
                            .px(6.)
                            .rounded(4.)
                            .border(1.)
                            .border_color(rgb(LINE)),
                    ),
                );
            }
            body = body.child(group);
        }
        column()
            .id("self-improvement-settings")
            .w_full()
            .h_full()
            .gap(10.)
            .child(text("Self-improvement").text_size(22.))
            .child(
                row()
                    .gap(10.)
                    .child(
                        control("Save settings")
                            .id("save-self-improvement-settings")
                            .on_click(move || panel.save(&app)),
                    )
                    .child(text_signal(move || status.get()).text_color(rgb(MUTED))),
            )
            .child(
                scroll(self.offset.clone())
                    .grow()
                    .w_full()
                    .min_h(0.)
                    .child(body)
                    .reactive_style(move || {
                        if original.get().is_none() && busy.get() {
                            Styles::new().hidden()
                        } else {
                            Styles::new()
                        }
                    }),
            )
    }
}
