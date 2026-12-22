//! The **Golden sandboxes** row of Cloud sandboxes (`doc/redesign/settings.md`):
//! makes each repository's golden sandbox again, as `tod-sandbox golden
//! refresh` does (`tod_core::cloud_sync::golden::refresh_all_goldens`), so a
//! change made on the page reaches new sandboxes. It takes minutes and talks to
//! Blaxel, so it runs off the UI thread, shows each step as it goes, and a
//! failure shows the real error, not a summary of it.

use super::dyn_secrets::action;
use super::jobs;
use crate::{shell::settings::setting_row, theme};
use std::path::{Path, PathBuf};
use zgx::{
    compose::{View, column, prelude::*, switch, text},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// What a refresh does: remake each golden, reporting steps, and name the results.
/// `make` is what `tod-sandbox golden refresh` runs; a test gives its own.
pub fn refresh_with(
    root: &Path,
    progress: &mut dyn FnMut(&str),
    make: impl FnOnce(&Path, &mut dyn FnMut(&str)) -> anyhow::Result<Vec<String>>,
) -> Result<String, String> {
    if tod_store::fleet::sandbox::golden_repos(root).is_empty() {
        return Ok("No repository has a golden sandbox yet; one is made when a task first needs it.".into());
    }
    match make(root, progress) {
        Ok(names) => Ok(format!("Done: {}. New sandboxes have the change.", names.join(", "))),
        Err(error) => Err(format!("The refresh failed. {error:#}")),
    }
}

/// The real refresh.
pub fn refresh(root: &Path, progress: &mut dyn FnMut(&str)) -> Result<String, String> {
    refresh_with(root, progress, tod_core::cloud_sync::golden::refresh_all_goldens)
}

#[derive(Clone)]
pub struct Golden {
    root: PathBuf,
    tasks: TaskSpawner,
    running: Signal<bool>,
    step: Signal<String>,
    result: Signal<Option<Result<String, String>>>,
}

impl Golden {
    pub fn new(cx: &WindowContext, root: PathBuf) -> Self {
        Self { root, tasks: cx.tasks.clone(), running: cx.ui.signal(false), step: cx.ui.signal(String::new()), result: cx.ui.signal(None) }
    }

    fn run(&self) {
        if self.running.with_untracked(|running| *running) {
            return;
        }
        if let Err(refused) = crate::live::refuse_write("Refreshing the golden sandboxes") {
            self.result.set(Some(Err(refused)));
            return;
        }
        self.running.set(true);
        self.step.set("Starting…".into());
        self.result.set(None);
        let (root, shown, done) = (self.root.clone(), self.clone(), self.clone());
        jobs::run_progress(
            &self.tasks,
            move |progress| refresh(&root, progress),
            move |line| {
                shown.step.set(line);
            },
            move |outcome| {
                done.running.set(false);
                done.result.set(Some(outcome));
            },
        );
    }

    pub fn row(&self) -> View {
        let (me, running, step, result) = (self.clone(), self.running.clone(), self.step.clone(), self.result.clone());
        switch(
            move || (running.get(), step.get(), result.get()),
            move |(running, step, result), _| {
                let again = me.clone();
                let mut stack = column().gap(6.).items_end().child(if running {
                    text("Refreshing…").id("golden-refresh-busy").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY).into()
                } else {
                    action("golden-refresh".into(), "Refresh", move || again.run())
                });
                if running && !step.is_empty() {
                    stack = stack.child(text(step).id("golden-refresh-step").max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
                }
                match result {
                    Some(Ok(say)) => {
                        stack = stack.child(text(say).id("golden-refresh-result").max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
                    }
                    Some(Err(error)) => {
                        stack = stack.child(text(error).id("golden-refresh-error").max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER));
                    }
                    None => {}
                }
                setting_row(
                    "Golden sandboxes",
                    "New sandboxes are copies of their repository’s golden. Remake them to apply changes made here. It takes a few minutes.",
                    stack.into(),
                )
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch data root, removed when the test ends, even when it fails.
    struct Dir(PathBuf);
    impl Dir {
        fn new(toml: Option<&str>) -> Self {
            let dir = std::env::temp_dir().join(format!("tod-zgx-golden-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(toml) = toml {
                std::fs::write(dir.join("sandboxes.toml"), toml).unwrap();
            }
            Self(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap_or_else(|error| eprintln!("could not remove {}: {error}", self.0.display()));
        }
    }

    #[test]
    fn with_no_golden_there_is_nothing_to_make_and_nothing_is_called() {
        let dir = Dir::new(None);
        let result = refresh_with(&dir.0, &mut |_| {}, |_, _| panic!("no golden: nothing to refresh"));
        assert!(result.unwrap().contains("No repository has a golden"));
    }

    #[test]
    fn a_refresh_reports_each_step_and_names_what_it_made() {
        let dir = Dir::new(Some("[blaxel]\nworkspace = \"w\"\n[blaxel.goldens]\n\"acme/widget\" = \"g1\"\n"));
        let mut steps = Vec::new();
        let result = refresh_with(&dir.0, &mut |line| steps.push(line.to_string()), |_, progress| {
            progress("acme/widget: making its golden sandbox again…");
            Ok(vec!["g2".to_string()])
        });
        assert_eq!(result.unwrap(), "Done: g2. New sandboxes have the change.");
        assert_eq!(steps, ["acme/widget: making its golden sandbox again…"]);
    }

    #[test]
    fn a_failed_refresh_shows_the_real_error() {
        let dir = Dir::new(Some("[blaxel]\nworkspace = \"w\"\n[blaxel.goldens]\n\"acme/widget\" = \"g1\"\n"));
        let error = refresh_with(&dir.0, &mut |_| {}, |_, _| anyhow::bail!("refresh acme/widget's golden sandbox: Blaxel said 503")).unwrap_err();
        assert!(error.starts_with("The refresh failed. ") && error.contains("Blaxel said 503"), "{error}");
    }
}
