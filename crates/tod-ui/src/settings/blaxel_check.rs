//! The Blaxel **Connection** row (`doc/redesign/settings.md`, Cloud sandboxes):
//! signs in as the page says (the Blaxel CLI session or the API key) and counts
//! the workspace's sandboxes, to show the sign-in works. It talks to the
//! network and may run `bl`, so it runs off the UI thread, and a failure shows
//! the real error, not a summary of it.

use super::dyn_secrets::action;
use super::jobs;
use crate::{shell::settings::setting_row, theme};
use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, rc::Rc, time::Duration};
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
    /// Counts each change of the settings, so only the last of a burst is checked.
    generation: Rc<Cell<u64>>,
    /// Keeps the watch on the settings going.
    watch: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

/// How long the settings must stay as they are before they are checked.
const SETTLE: Duration = Duration::from_millis(900);

/// What the check depends on: the workspace, how to sign in and the key's state.
#[derive(Clone, PartialEq, Debug)]
pub struct Basis {
    pub workspace: String,
    pub api_key: bool,
    pub key_state: String,
}

impl Connection {
    pub fn new(cx: &WindowContext, root: PathBuf) -> Self {
        Self {
            root,
            tasks: cx.tasks.clone(),
            running: cx.ui.signal(false),
            result: cx.ui.signal(None),
            generation: Rc::default(),
            watch: Rc::default(),
        }
    }

    /// Check again, a moment after the Blaxel settings change: the workspace,
    /// how to sign in, and the API key being set, replaced or removed
    /// (`settings.md`, Cloud sandboxes). The check itself runs off the UI thread.
    pub fn watch(&self, cx: &WindowContext, account: &super::model::Model<super::sandbox_account::Account>, secrets: &super::secrets::Secrets) {
        let (me, account, secrets) = (self.clone(), account.clone(), secrets.clone());
        let last: Rc<RefCell<Option<Basis>>> = Rc::default();
        let effect = cx.ui.runtime.effect(move || {
            let basis = account.doc.with(|doc| {
                doc.as_ref().map(|doc| Basis {
                    workspace: doc.workspace.clone(),
                    api_key: matches!(doc.auth, tod_store::fleet::sandbox::AuthMode::ApiKey),
                    key_state: secrets.blaxel_state(),
                })
            });
            // Nothing is known until the page's settings and the key's state are read.
            let Some(basis) = basis.filter(|b| !b.key_state.is_empty()) else { return };
            let before = last.borrow_mut().replace(basis.clone());
            if before.is_some_and(|before| before != basis) {
                me.later(basis.workspace.is_empty());
            }
        });
        *self.watch.borrow_mut() = Some(effect);
    }

    /// Run the check once the settings have stopped changing; with no
    /// workspace there is nothing to check, so the old result goes.
    fn later(&self, no_workspace: bool) {
        let mine = self.generation.get() + 1;
        self.generation.set(mine);
        if no_workspace {
            self.result.set(None);
            return;
        }
        let me = self.clone();
        self.tasks.spawn(async move {
            zgx::timer::sleep(SETTLE).await;
            // A check still running is of the settings before this change.
            while me.running.with_untracked(|running| *running) {
                zgx::timer::sleep(Duration::from_millis(200)).await;
            }
            if me.generation.get() == mine {
                me.run();
            }
        });
    }

    fn run(&self) {
        if self.running.with_untracked(|running| *running) {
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
