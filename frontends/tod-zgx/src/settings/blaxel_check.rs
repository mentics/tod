//! The Blaxel **Connection** row (`doc/redesign/settings.md`, Cloud sandboxes):
//! signs in as the page says (the Blaxel CLI session or the API key) and counts
//! the workspace's sandboxes, to show the sign-in works. It talks to the
//! network and may run `bl`, so it runs off the UI thread, and a failure shows
//! the real error, not a summary of it.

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

/// What a check found: how it signed in and how many sandboxes are there.
pub fn check(root: &Path) -> Result<String, String> {
    let (workspace, _) = tod_store::fleet::sandbox::account_settings(root);
    if workspace.trim().is_empty() {
        return Err("There is no workspace to sign in to: set one first.".into());
    }
    let how = match tod_store::fleet::sandbox::sign_in_mode(root) {
        tod_store::fleet::sandbox::AuthMode::Bl => "the Blaxel CLI",
        tod_store::fleet::sandbox::AuthMode::ApiKey => "the API key",
    };
    match tod_store::fleet::sandbox::check_sign_in(root) {
        Ok(count) => Ok(format!("Signed in to {workspace} with {how}: {count} sandbox{} there.", if count == 1 { "" } else { "es" })),
        Err(error) => Err(format!("Signing in to {workspace} with {how} failed. {error:#}")),
    }
}

#[derive(Clone)]
pub struct Connection {
    root: PathBuf,
    tasks: TaskSpawner,
    running: Signal<bool>,
    result: Signal<Option<Result<String, String>>>,
}

impl Connection {
    pub fn new(cx: &WindowContext, root: PathBuf) -> Self {
        Self { root, tasks: cx.tasks.clone(), running: cx.ui.signal(false), result: cx.ui.signal(None) }
    }

    fn run(&self) {
        if self.running.get() {
            return;
        }
        self.running.set(true);
        self.result.set(None);
        let (root, me) = (self.root.clone(), self.clone());
        jobs::run(&self.tasks, move || Ok(check(&root)), move |outcome| {
            me.running.set(false);
            me.result.set(Some(outcome.and_then(|inner| inner)));
        });
    }

    pub fn row(&self) -> View {
        let (me, running, result) = (self.clone(), self.running.clone(), self.result.clone());
        switch(
            move || (running.get(), result.get()),
            move |(running, result), _| {
                let again = me.clone();
                let mut stack = column().gap(6.).items_end().child(if running {
                    text("Checking…").id("blaxel-check-busy").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY).into()
                } else {
                    action("blaxel-check".into(), "Check", move || again.run())
                });
                match result {
                    Some(Ok(say)) => {
                        stack = stack.child(text(say).id("blaxel-check-result").max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
                    }
                    Some(Err(error)) => {
                        stack = stack.child(text(error).id("blaxel-check-error").max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER));
                    }
                    None => {}
                }
                setting_row("Connection", "Signs in as set above and counts the workspace’s sandboxes.", stack.into())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_no_workspace_the_check_says_so_and_asks_for_one() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-blaxel-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(check(&dir).unwrap_err().contains("set one first"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
