//! The first run: no data root is configured, so a small window asks where tod
//! keeps its data, and the app opens there in the same process
//! (`doc/redesign/first-run.md`). Which folders are allowed is
//! `tod_core::install::check_data_root`; this is the window.

use crate::{form, live, settings::jobs, theme};
use std::{
    cell::Cell,
    ffi::OsStr,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};
use tod_core::install;
use zgx::{
    compose::{View, ViewHandle, button, column, prelude::*, row, switch_or_none, text},
    input::{InputEvent, PointerButton},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{FileDialogOptions, WindowContext, WindowOptions};

/// Opens the app on the folder's data, once it is known to open: it saves the
/// choice and shows the main window, or says why not.
pub(crate) type Enter = Rc<dyn Fn(live::Backend) -> Result<(), Stopped>>;

/// Why the app did not go on.
pub(crate) enum Stopped {
    /// Nothing was saved: another folder can be tried.
    Refused(String),
    /// The choice is saved, but this run cannot go on.
    Saved(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Asking,
    Opening,
    /// Saved and not opened: only Quit is left.
    Ended,
}

pub(crate) fn window() -> WindowOptions {
    WindowOptions { title: "tod".into(), width: 600., height: 330., min_size: Some((480., 300.)), ..Default::default() }
}

/// Fill the window with the question; also returns why a folder was refused. `read_only` is the smoke test's: it opens a seeded folder with no daemon.
pub(crate) fn show(cx: &mut WindowContext, read_only: bool, enter: Enter) -> (ViewHandle, Signal<String>) {
    let themes = cx.ui.theme();
    theme::set_theme(theme::ThemeId::Dark);
    theme::register(&themes, theme::ThemeId::Dark);
    let folder = cx.ui.signal(String::new());
    let said = cx.ui.signal(String::new());
    let stage = cx.ui.signal(Stage::Asking);
    match install::default_data_root() {
        Ok(path) => folder.set(path.display().to_string()),
        Err(error) => said.set(format!("tod has no folder to suggest. {error:#}")),
    };
    let remembered = match install::install_config_path() {
        Ok(path) => format!("tod remembers the choice in {}", path.display()),
        Err(error) => format!("tod cannot remember a choice. {error:#}"),
    };

    let go: Rc<dyn Fn()> = Rc::new({
        let (folder, said, stage, tasks) = (folder.clone(), said.clone(), stage.clone(), cx.tasks.clone());
        move || {
            if stage.with_untracked(|stage| *stage != Stage::Asking) {
                return;
            }
            stage.set(Stage::Opening);
            said.set(String::new());
            let typed = folder.with_untracked(String::clone);
            let (said, stage, enter) = (said.clone(), stage.clone(), enter.clone());
            // Off the UI thread: the folder may be on a slow disk, and opening it starts the daemon.
            jobs::run(
                &tasks,
                move || {
                    let root = install::check_data_root(&typed).map_err(|error| format!("{error:#}"))?;
                    live::Backend::open(&root, read_only).map_err(|error| format!("tod could not open {}. {error}", root.display()))
                },
                move |opened| match opened.map_err(Stopped::Refused).and_then(|backend| enter(backend)) {
                    // The main window closes this one once it is there.
                    Ok(()) => {}
                    Err(Stopped::Refused(why)) => {
                        said.set(why);
                        stage.set(Stage::Asking);
                    }
                    Err(Stopped::Saved(why)) => {
                        said.set(why);
                        stage.set(Stage::Ended);
                    }
                },
            );
        }
    });

    let pick = {
        let (folder, said, tasks, dialogs, stage) = (folder.clone(), said.clone(), cx.tasks.clone(), cx.dialogs.clone(), stage.clone());
        move || {
            if stage.with_untracked(|stage| *stage != Stage::Asking) {
                return;
            }
            let (folder, said, dialogs) = (folder.clone(), said.clone(), dialogs.clone());
            tasks.spawn(async move {
                match dialogs.open_folder(FileDialogOptions::new("Choose tod's data folder")).await {
                    Ok(Some(path)) => {
                        folder.set(path.display().to_string());
                        said.set(String::new());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        said.set(format!("Could not show the folder dialog. {error}"));
                    }
                }
            });
        }
    };
    let quit = cx.window.clone();
    let refusal = said.clone();
    let enter_key = go.clone();
    let opening = stage.clone();
    let view = column()
        .id("first-run")
        .w_full()
        .h_full()
        .p(24.)
        .gap(12.)
        .bg(tok::BACKGROUND)
        .font_family("Geist")
        .child(text("Choose where tod keeps its data").text_size(18.).text_color(tok::TEXT_PRIMARY))
        .child(
            text("Your tasks, settings and history go in one folder on this computer. Choose a new or empty folder, or one tod already uses.")
                .w_full()
                .text_wrap(true)
                .text_size(theme::TEXT_MD)
                .text_color(tok::TEXT_SECONDARY),
        )
        .child(form::named(
            "Data folder",
            row()
                .w_full()
                .gap(8.)
                .items_center()
                .child(
                    form::keys(form::input("first-run-folder".into(), "Data folder", "Full path of a folder", &folder), move || enter_key(), || {})
                        .grow()
                        .min_w(0.)
                        .autofocus(true),
                )
                .child(form::action("first-run-choose".into(), "Choose…", pick))
                .into(),
        ))
        .child(form::says("first-run-remembered".into(), remembered).text_size(theme::TEXT_XS))
        .child(switch_or_none(
            move || said.get(),
            |why, _| (!why.is_empty()).then(|| form::says("first-run-said".into(), why).text_color(tok::DANGER)),
        ))
        .child(row().grow())
        .child(
            row()
                .w_full()
                .gap(8.)
                .items_center()
                .child(row().grow())
                .child(switch_or_none(
                    move || opening.get() == Stage::Opening,
                    |opening, _| opening.then(|| text("Opening…").id("first-run-opening").text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into()),
                ))
                .child(form::action("first-run-quit".into(), "Quit", move || quit.close()))
                // It stays in place while the folder opens, so the focus does not fall on Quit.
                .child(switch_or_none(
                    move || stage.get() != Stage::Ended,
                    move |going, _| {
                        let go = go.clone();
                        going.then(|| primary("first-run-continue", "Continue", move || go()))
                    },
                )),
        );
    (cx.render(view.into()), refusal)
}

fn primary(id: &str, label: &str, click: impl Fn() + 'static) -> View {
    let colours = theme::theme();
    button()
        .id(id.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(12.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(rgba(colours.primary))
        .hover(move |style| style.bg(rgba(colours.primary)))
        .child(text(label.to_string()).text_size(theme::TEXT_SM).text_color(rgba(colours.primary_text)))
        .on_click(click)
}

// ---- The smoke test ----
//
// `--smoke-first-run quit|<seeded data root>` drives this window for real. It
// saves an `install.toml`, so it runs only with `TOD_CONFIG_DIR` set.

/// What [`drive`] checks in one run of the program.
#[derive(Clone, PartialEq)]
pub(crate) enum Smoke {
    /// Refusals, then Quit: nothing is written.
    Quit,
    /// Refusals, then this folder: it is saved and the app opens on it.
    Choose(PathBuf),
}

impl Smoke {
    pub fn parse(arg: &OsStr) -> Result<Self, String> {
        if std::env::var_os(install::TOD_CONFIG_DIR_ENV).is_none_or(|dir| dir.is_empty()) {
            return Err(format!("--smoke-first-run saves an install.toml: set {} to a scratch directory first.", install::TOD_CONFIG_DIR_ENV));
        }
        Ok(if arg == "quit" { Self::Quit } else { Self::Choose(arg.into()) })
    }
}

/// Both first-run checks, each in a process of its own with a config directory
/// under `scratch`, on the seeded data root `seeded`.
pub(crate) fn smoke_test(exe: &Path, scratch: &Path, seeded: &Path) -> Result<(), String> {
    let config = scratch.join("config");
    let run = |what: &OsStr| -> Result<(), String> {
        let status = std::process::Command::new(exe)
            .args([OsStr::new("--smoke-first-run"), what])
            .env(install::TOD_CONFIG_DIR_ENV, &config)
            .env_remove(tod_store::paths::TOD_DATA_ROOT_ENV)
            .status()
            .map_err(|error| format!("Could not run the first-run check. {error}"))?;
        status.success().then_some(()).ok_or_else(|| format!("The first-run check failed ({})", what.display()))
    };
    run(OsStr::new("quit"))?;
    if config.exists() {
        return Err(format!("Quitting the first run wrote {}", config.display()));
    }
    run(seeded.as_os_str())?;
    // The one file it may write, and what is in it.
    let written = std::fs::read_to_string(config.join("install.toml")).map_err(|error| format!("The first run saved no install.toml. {error}"))?;
    let seeded = seeded.canonicalize().map_err(|error| error.to_string())?;
    if !written.contains(&seeded.display().to_string().replace('\\', "\\\\")) && !written.contains(&seeded.display().to_string()) {
        return Err(format!("install.toml does not name {}: {written}", seeded.display()));
    }
    // With a root configured the question never comes back.
    let again = std::process::Command::new(exe)
        .args(["--smoke-first-run", "quit"])
        .env(install::TOD_CONFIG_DIR_ENV, &config)
        .env_remove(tod_store::paths::TOD_DATA_ROOT_ENV)
        .output()
        .map_err(|error| format!("Could not run the first-run check. {error}"))?;
    if again.status.success() || !String::from_utf8_lossy(&again.stderr).contains("no data root configured") {
        return Err(format!("A configured data root was asked for again: {}", String::from_utf8_lossy(&again.stderr)));
    }
    println!("First-run checks passed");
    Ok(())
}

/// Closes the window when the check ends, a failed one included, so a failure never leaves the program running.
struct Closes(zgx_desktop::WindowHandle);

impl Drop for Closes {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Plays the user in the first-run window. `opened` says whether the main window is on screen.
pub(crate) fn drive(cx: &WindowContext, view: ViewHandle, said: Signal<String>, smoke: Smoke, outcome: Rc<crate::Outcome>, opened: Rc<Cell<bool>>) {
    let (ui, window, tasks) = (cx.ui.downgrade(), cx.window.clone(), cx.tasks.clone());
    tasks.spawn(async move {
        let _closes = Closes(window);
        let click = |id: &str| {
            let ui = &mut ui.upgrade().expect("the first-run window");
            ui.prepare_frame();
            let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
            let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
            let (x, y, button) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2., PointerButton::Primary);
            ui.dispatch(InputEvent::PointerDown { x, y, button });
            ui.dispatch(InputEvent::PointerUp { x, y, button });
            ui.prepare_frame();
        };
        // What the user types replaces the suggestion.
        let write = |words: &str| {
            let ui = &mut ui.upgrade().expect("the first-run window");
            let modifiers = zgx::input::Modifiers { meta: cfg!(target_os = "macos"), control: !cfg!(target_os = "macos"), ..Default::default() };
            ui.dispatch(InputEvent::KeyDown { key: zgx::input::Key::Character("a".into()), modifiers, repeat: false });
            ui.dispatch(InputEvent::Text(words.into()));
            ui.prepare_frame();
        };
        let config = install::install_config_path().expect("a config directory");
        let settle = || async {
            for _ in 0..100 {
                zgx::timer::sleep(Duration::from_millis(50)).await;
                if view.find("first-run-opening").is_none() {
                    return;
                }
            }
            panic!("the folder is still being opened");
        };
        zgx::timer::sleep(Duration::from_millis(300)).await;
        assert!(!config.exists(), "the first run starts with no install.toml");
        let program = std::env::current_exe().expect("this program").display().to_string();
        for (refused, reason) in [("", "Enter a folder."), ("not/a/full/path", "Type the full path"), (&program, "is a file, not a folder.")] {
            click("first-run-folder");
            write(refused);
            click("first-run-continue");
            settle().await;
            let shown = said.with_untracked(String::clone);
            assert!(view.find("first-run-said").is_some() && shown.contains(reason), "{refused:?} is refused with {reason:?}, not {shown:?}");
            assert!(!opened.get() && !config.exists(), "{refused:?} went no further");
        }
        match smoke {
            Smoke::Quit => {
                outcome.passed.set(true);
                click("first-run-quit");
            }
            Smoke::Choose(root) => {
                click("first-run-folder");
                write(&root.display().to_string());
                click("first-run-continue");
                // The main window's own check takes over, and closes it.
                zgx::timer::sleep(Duration::from_secs(30)).await;
                eprintln!("the app did not open on {}", root.display());
            }
        }
    });
}
