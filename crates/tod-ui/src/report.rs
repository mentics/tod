//! Report a problem (`doc/redesign/status-bar.md`, REQ-REPORT-01): the palette's
//! command and the Log panel's button open one dialog. The user says what went
//! wrong, reads and can change what tod adds (`tod_core::problem_report`),
//! chooses whether a picture of the window goes with it, and saves a file to
//! share. Nothing is sent.

mod capture;

use crate::{log::feed::Feed, settings::jobs, theme};
use capture::Picture;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tod_core::{
    logging::reader::{Filter, Level},
    problem_report::{self, Program},
};
use zgx::{
    compose::{View, button, checkbox, column, component, div, image, prelude::*, row, switch_or_none, text, text_signal},
    image::ImageData,
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
    widgets::WeakUi,
};
use zgx_desktop::{FileDialogOptions, FileDialogs, TaskSpawner, WindowContext};

/// How long the palette (or a menu) has to leave the window before its picture is taken.
const SETTLE: Duration = Duration::from_millis(150);
const PREVIEW_WIDTH: f32 = 300.;

/// Where the dialog is.
#[derive(Clone, Debug, Default, PartialEq)]
enum Stage {
    #[default]
    Collecting,
    Review,
    Saving,
    /// The files written: the report first.
    Saved(Vec<PathBuf>),
}

/// The window's dialog. Cheap to clone; every clone is the same dialog.
#[derive(Clone)]
pub struct Report {
    feed: Feed,
    tasks: TaskSpawner,
    dialogs: FileDialogs,
    ui: WeakUi,
    open: Signal<bool>,
    stage: Signal<Stage>,
    description: Signal<String>,
    /// What tod adds, as it will be saved: the user may change it.
    added: Signal<String>,
    picture: Signal<Option<Result<Picture, String>>>,
    with_picture: Signal<bool>,
    path: Signal<String>,
    error: Signal<String>,
    /// Counts the openings, so what one started never changes the next.
    turn: Rc<Cell<u64>>,
}

/// What is read off the UI thread when the dialog opens.
fn program() -> Program {
    Program {
        version: env!("CARGO_PKG_VERSION").into(),
        build: tod_core::build_info::get().cli_stamp.clone().into(),
        system: problem_report::system(),
    }
}

impl Report {
    pub fn new(cx: &WindowContext, feed: Feed) -> Self {
        Self {
            feed,
            tasks: cx.tasks.clone(),
            dialogs: cx.dialogs.clone(),
            ui: cx.ui.downgrade(),
            open: cx.ui.signal(false),
            stage: cx.ui.signal(Stage::default()),
            description: cx.ui.signal(String::new()),
            added: cx.ui.signal(String::new()),
            picture: cx.ui.signal(None),
            with_picture: cx.ui.signal(false),
            path: cx.ui.signal(String::new()),
            error: cx.ui.signal(String::new()),
            turn: Rc::default(),
        }
    }

    /// Take the window's picture as the user sees it, then open the dialog and
    /// collect the rest. A description not saved yet is still there.
    pub fn open(&self) {
        if self.open.with_untracked(|open| *open) {
            return;
        }
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        self.stage.set(Stage::Collecting);
        self.added.set(String::new());
        self.picture.set(None);
        self.with_picture.set(false);
        self.error.set(String::new());
        match problem_report::directory() {
            Ok(directory) => {
                let path = problem_report::suggested_path(&directory, chrono::Local::now());
                self.path.set(path.display().to_string());
            }
            Err(error) => {
                self.path.set(String::new());
                self.error.set(format!("{error:#}"));
            }
        }
        let me = self.clone();
        self.tasks.spawn(async move {
            zgx::timer::sleep(SETTLE).await;
            if me.turn.get() != turn {
                return;
            }
            // Before the dialog opens: over the window it would be all the picture shows.
            me.picture.set(Some(capture::take(&me.ui)));
            me.open.set(true);
            let entries = me.feed.entries(Filter { level: Level::Warn, ..Default::default() });
            let entries = entries.await;
            let log_error = match &entries {
                Ok(_) => me.feed.news().borrow().error.clone(),
                Err(error) => Some(format!("Could not read the log. {error}")),
            };
            let entries = entries.unwrap_or_default();
            let collected = me.clone();
            jobs::run(
                &me.tasks,
                move || Ok(problem_report::collected(&program(), &entries, log_error.as_deref(), problem_report::home().as_deref())),
                move |added| {
                    if collected.turn.get() == turn {
                        match added {
                            Ok(added) => {
                                collected.added.set(added);
                            }
                            Err(why) => {
                                collected.error.set(why);
                            }
                        }
                        collected.stage.set(Stage::Review);
                    }
                },
            );
        });
    }

    fn close(&self) {
        if self.stage.with_untracked(|stage| *stage != Stage::Saving) {
            self.turn.set(self.turn.get() + 1);
            self.open.set(false);
        }
    }

    fn choose(&self) {
        let now = PathBuf::from(self.path.with_untracked(|path| path.trim().to_string()));
        let mut options = FileDialogOptions::new("Save the report");
        if let Some(directory) = now.parent().filter(|directory| directory.is_absolute()) {
            options = options.directory(directory);
        }
        if let Some(name) = now.file_name() {
            options = options.file_name(name.to_string_lossy().into_owned());
        }
        let (me, turn) = (self.clone(), self.turn.get());
        self.tasks.spawn(async move {
            let chosen = me.dialogs.save_file(options).await;
            if me.turn.get() != turn {
                return;
            }
            match chosen {
                Ok(Some(path)) => {
                    me.path.set(path.display().to_string());
                }
                Ok(None) => {}
                Err(error) => {
                    me.error.set(format!("Could not ask where to save. {error}"));
                }
            }
        });
    }

    fn save(&self) {
        if self.stage.with_untracked(|stage| *stage != Stage::Review) {
            return;
        }
        let path = PathBuf::from(self.path.with_untracked(|path| path.trim().to_string()));
        let (description, added) = (self.description.with_untracked(Clone::clone), self.added.with_untracked(Clone::clone));
        let picture = if self.with_picture.with_untracked(|with| *with) { self.picture.with_untracked(Clone::clone) } else { None };
        self.error.set(String::new());
        self.stage.set(Stage::Saving);
        let me = self.clone();
        jobs::run(
            &self.tasks,
            move || {
                let picture = picture.map(|picture| capture::png(&picture?)).transpose()?;
                problem_report::save(&path, &description, &added, picture.as_deref())
                    .map_err(|error| format!("Could not save the report. {error:#}"))
            },
            move |saved| match saved {
                Ok(files) => {
                    me.description.set(String::new());
                    me.stage.set(Stage::Saved(files));
                }
                Err(why) => {
                    me.error.set(why);
                    me.stage.set(Stage::Review);
                }
            },
        );
    }

    /// The dialog, mounted once in the window's root.
    pub fn view(&self) -> View {
        let (keys, backdrop, me) = (self.clone(), self.open.clone(), self.clone());
        let (open, stage) = (self.open.clone(), self.stage.clone());
        div()
            .absolute()
            .top(0.)
            .left(0.)
            .right(0.)
            .bottom(0.)
            .pointer_events(false)
            .child(
                div().id("report-backdrop").absolute().top(0.).left(0.).right(0.).bottom(0.).bg(tok::BACKDROP).pointer_events(false)
                    .reactive_style(move || if backdrop.get() { Styles::new() } else { Styles::new().hidden() }),
            )
            .child(
                crate::dialog("Report a problem", self.open.clone())
                    .id("report")
                    .w(620.)
                    .max_h_percent(92.)
                    .flex_col()
                    .p(16.)
                    .rounded(theme::RADIUS_LG)
                    .text_color(tok::TEXT_PRIMARY)
                    .font_family("Geist")
                    .autofocus(false)
                    .dismiss_on_backdrop(false)
                    .on_event(move |event| {
                        if event.phase == EventPhase::Bubble {
                            return;
                        }
                        match &event.event {
                            InputEvent::KeyDown { key: Key::Escape, .. } => keys.close(),
                            InputEvent::KeyDown { key: Key::Enter, modifiers, .. } if modifiers.primary_shortcut() => keys.save(),
                            _ => return,
                        }
                        event.prevent_default();
                        event.stop_propagation();
                    })
                    // The form stays as it is while the report is collected and saved.
                    .child(switch_or_none(
                        move || {
                            open.get().then(|| match stage.get() {
                                Stage::Saved(files) => Some(files),
                                _ => None,
                            })
                        },
                        move |shown, _| shown.map(|saved| saved.map_or_else(|| me.form(), |files| me.saved(files))),
                    )
                    .w_full()
                    .min_h(0.)
                    .flex_shrink(1.)
                    .flex_col()),
            )
    }

    fn form(&self) -> View {
        let (close, choose, save) = (self.clone(), self.clone(), self.clone());
        let (stage, words, failed) = (self.stage.clone(), self.stage.clone(), self.error.clone());
        let body = column()
            .w_full()
            .gap(10.)
            // Clear of the scrollbar.
            .pr(14.)
            .child(crate::form::named(
                "What went wrong",
                boxed("report-description", "What went wrong", self.description.clone(), 84., true),
            ))
            .child(crate::form::named(
                "What tod adds: change or remove anything you would rather not share",
                boxed("report-added", "What tod adds", self.added.clone(), 190., false),
            ))
            .child(self.picture_choice())
            .child(crate::form::named(
                "Save as",
                row()
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(crate::form::input("report-path".into(), "Save as", "A full path", &self.path).grow().min_w(0.))
                    .child(press("report-choose", "Choose…", move || choose.choose())),
            ));
        column()
            .w_full()
            .min_h(0.)
            .flex_shrink(1.)
            .gap(10.)
            .child(title("Report a problem"))
            .child(small("This saves a file for you to share. tod sends nothing.").text_color(tok::TEXT_SECONDARY))
            // In a short window the form scrolls and the buttons stay.
            .child(component(move |cx| crate::shell::view::fitted(cx.state(0.), cx.state(0.), body).w_full()))
            .child(switch_or_none(move || failed.get(), |why, _| {
                (!why.is_empty()).then(|| {
                    text(why).id("report-error").w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER)
                })
            }))
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(
                        text_signal(move || {
                            words.with(|stage| match stage {
                                Stage::Collecting => "Reading the log…",
                                Stage::Saving => "Saving…",
                                _ => "",
                            }
                            .to_string())
                        })
                        .grow()
                        .min_w(0.)
                        .text_size(theme::TEXT_SM)
                        .text_color(tok::TEXT_SECONDARY),
                    )
                    .child(press("report-cancel", "Cancel", move || close.close()))
                    .child(
                        press("report-save", "Save report  ⌘↵", move || save.save())
                            .accessible_label("Save report")
                            .disabled_when(move || stage.with(|stage| *stage != Stage::Review)),
                    ),
            )
            .into()
    }

    /// Whether the window's picture goes too: off until the user turns it on, and shown first.
    fn picture_choice(&self) -> View {
        let (picture, with) = (self.picture.clone(), self.with_picture.clone());
        component(move |_| {
            let (picture, with) = (picture.clone(), with.clone());
            switch_or_none(
                move || picture.get(),
                move |picture, _| {
                    let picture = match picture? {
                        Ok(picture) => picture,
                        Err(why) => {
                            return Some(small(&format!("No picture of the window. {why}")).id("report-no-picture").text_color(tok::TEXT_SECONDARY));
                        }
                    };
                    let shown = with.clone();
                    Some(
                        column()
                            .w_full()
                            .gap(6.)
                            .child(
                                checkbox("Include a picture of this window, taken when you opened this", with.clone())
                                    .id("report-with-picture")
                                    .text_size(theme::TEXT_SM),
                            )
                            .child(switch_or_none(move || shown.get(), move |on, _| on.then(|| preview(&picture)))),
                    )
                },
            )
        })
    }

    fn saved(&self, files: Vec<PathBuf>) -> View {
        let done = self.clone();
        let mut out = column()
            .w_full()
            .gap(10.)
            .child(title("Report saved"))
            .child(small("Share it with whoever is helping. tod sent nothing.").text_color(tok::TEXT_SECONDARY));
        for (index, file) in files.iter().enumerate() {
            out = out.child(small(&file.display().to_string()).id(format!("report-file-{index}")).font_family("Geist Mono"));
        }
        out.child(row().w_full().justify_end().child(
            press("report-done", "Done", move || done.close()).on_mount(|node| {
                node.focus();
            }),
        ))
        .into()
    }
}

fn preview(picture: &Picture) -> View {
    let height = PREVIEW_WIDTH * picture.height as f32 / picture.width as f32;
    match ImageData::new(picture.width, picture.height, picture.pixels.clone()) {
        Ok(data) => image("The picture that would be saved", Arc::new(data))
            .id("report-picture")
            .w(PREVIEW_WIDTH)
            .h(height)
            .border(1.)
            .border_color(tok::BORDER),
        Err(why) => small(&format!("The picture cannot be shown: {why}.")).text_color(tok::DANGER),
    }
}

fn title(words: &str) -> View {
    text(words.to_string()).text_size(theme::TEXT_MD).font_weight(600)
}

fn small(words: &str) -> View {
    text(words.to_string()).w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM)
}

fn boxed(id: &'static str, label: &str, value: Signal<String>, height: f32, focus: bool) -> View {
    crate::text_box::text_box(label, value, height, move |area| {
        area.id(id)
            .p(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .bg(tok::SURFACE_SUNKEN)
            .text_size(theme::TEXT_SM)
            .on_mount(move |node| {
                if focus {
                    node.focus();
                }
            })
    })
}

fn press(id: &str, label: &str, click: impl Fn() + 'static) -> View {
    button()
        .id(id.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .shrink_0()
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .disabled_style(|style| style.opacity(0.45))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
}

/// From the Log panel's button to a saved file, in `directory` (part of the
/// window's smoke test).
pub async fn smoke_test(report: &Report, directory: &Path, ui: &WeakUi, view: &zgx::compose::ViewHandle, slot: u32) -> Result<(), String> {
    let click = |id: &str| crate::click_on(ui, view, id);
    let until = async |what: &str, done: &dyn Fn() -> bool| -> Result<(), String> {
        for _ in 0..100 {
            if let Some(ui) = ui.upgrade() {
                ui.prepare_frame();
            }
            if done() {
                return Ok(());
            }
            zgx::timer::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("{what} did not happen within 10 seconds"))
    };
    click(&format!("s{slot}-log-report"))?;
    until("the report's dialog", &|| view.find("report-save").is_some() && report.stage.with_untracked(|stage| *stage == Stage::Review)).await?;
    let added = report.added.with_untracked(Clone::clone);
    if !added.contains("The smoke test broke") || !added.contains(env!("CARGO_PKG_VERSION")) {
        return Err(format!("the report lacks the version or the logged error: {added}"));
    }
    // The window takes pictures only on macOS.
    if cfg!(target_os = "macos") {
        click("report-with-picture")?;
        until("the picture's preview", &|| view.find("report-picture").is_some()).await?;
    }
    report.description.set("The smoke test’s problem".into());
    report.path.set("relative.md".into());
    click("report-save")?;
    until("a refused place", &|| view.find("report-error").is_some()).await?;
    let path = directory.join("report.md");
    report.path.set(path.display().to_string());
    click("report-save")?;
    until("saving", &|| view.find("report-done").is_some()).await?;
    let saved = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
    if !saved.contains("The smoke test’s problem") || !saved.contains(added.trim_end()) {
        return Err(format!("the saved report is not what was reviewed: {saved}"));
    }
    if cfg!(target_os = "macos") && !path.with_extension("png").is_file() {
        return Err("the picture was not saved beside the report".into());
    }
    click("report-done")?;
    until("closing", &|| view.find("report-done").is_none()).await
}
