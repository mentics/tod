//! The **Claude adapter** row of Agents (`doc/redesign/settings.md`): which ACP
//! adapter runs Claude, whether it is the latest, and installing one for tod
//! or updating the user's global one (`tod_agent::claude_adapter`).
//! `tod-agentd` keeps tod's own up to date; a global one is the user's, so it
//! only changes when they press the button that says so.

use super::{dyn_secrets::action, jobs};
use crate::{shell::settings::setting_row, theme};
use std::path::PathBuf;
use tod_agent::claude_adapter::{self, AdapterSource, AdapterStatus};
use zgx::{
    compose::{View, column, prelude::*, row, switch, text},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// What `status` means for the user, and whether it needs them.
fn says(status: &AdapterStatus) -> (String, bool) {
    let Some(installed) = &status.installed else {
        return (
            "Not installed, so tod cannot run Claude. (The older claude-code-acp is not used: it ignores the model and effort settings.)".into(),
            true,
        );
    };
    let version = installed.version.as_deref().unwrap_or("version unknown");
    let old = status.out_of_date();
    let newest = match (&status.latest, &status.latest_error) {
        (Some(latest), _) if old => format!(" {latest} is out."),
        (Some(_), _) => " It is the latest.".into(),
        (None, Some(error)) => format!(" Could not check for a newer version: {error}"),
        (None, None) => String::new(),
    };
    let place = match installed.source {
        AdapterSource::Local => "Installed for tod only, which keeps it up to date".to_string(),
        AdapterSource::Global => "Installed for everyone on this computer".to_string(),
        AdapterSource::Override => format!("Using {} from {}", installed.bin.display(), claude_adapter::BIN_ENV),
    };
    (format!("{place} ({version}).{newest}"), old)
}

/// Whether the user's global install is in use and behind.
fn global_behind(status: &AdapterStatus) -> bool {
    status.out_of_date() && status.installed.as_ref().is_some_and(|installed| installed.source == AdapterSource::Global)
}

#[derive(Clone, Copy)]
enum Act {
    Check,
    InstallForTod,
    UpdateGlobal,
}

fn perform(act: Act) -> Result<(), String> {
    match act {
        Act::Check => Ok(()),
        Act::InstallForTod => {
            let dir = claude_adapter::local_dir().ok_or("There is no directory to install tod's adapter in.")?;
            claude_adapter::install_local(&dir).map(|_| ()).map_err(|error| format!("The install failed. {error:#}"))
        }
        Act::UpdateGlobal => match claude_adapter::update_global() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err("npm finished, but the adapter is still not found.".into()),
            Err(error) => Err(format!("The update failed. {error:#}")),
        },
    }
}

#[derive(Clone)]
pub struct Adapter {
    tasks: TaskSpawner,
    status: Signal<Option<AdapterStatus>>,
    /// What is being done.
    busy: Signal<Option<&'static str>>,
    error: Signal<Option<String>>,
}

impl Adapter {
    pub fn new(cx: &WindowContext, local: Option<PathBuf>) -> Self {
        claude_adapter::set_local_dir(local);
        Self { tasks: cx.tasks.clone(), status: cx.ui.signal(None), busy: cx.ui.signal(None), error: cx.ui.signal(None) }
    }

    /// Look, the first time the page is shown.
    pub fn ensure_checked(&self) {
        if self.status.with_untracked(Option::is_none) {
            self.run(Act::Check, "Checking…");
        }
    }

    fn run(&self, act: Act, doing: &'static str) {
        if self.busy.with_untracked(Option::is_some) {
            return;
        }
        if !matches!(act, Act::Check)
            && let Err(refused) = crate::live::refuse_write("Installing the Claude adapter")
        {
            self.error.set(Some(refused));
            return;
        }
        self.busy.set(Some(doing));
        self.error.set(None);
        let me = self.clone();
        jobs::run(
            &self.tasks,
            move || {
                let did = perform(act);
                Ok((did, claude_adapter::status(true)))
            },
            move |result| {
                me.busy.set(None);
                match result {
                    Ok((did, status)) => {
                        me.status.set(Some(status));
                        me.error.set(did.err());
                    }
                    Err(error) => {
                        me.error.set(Some(error));
                    }
                }
            },
        );
    }

    pub fn row(&self) -> View {
        let (me, status, busy, error) = (self.clone(), self.status.clone(), self.busy.clone(), self.error.clone());
        switch(
            move || (status.get(), busy.get(), error.get()),
            move |(status, busy, error), _| {
                let line = |id: &str, words: String, color| {
                    text(words).id(id.to_string()).max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(color)
                };
                let mut stack = column().gap(6.).items_end();
                if let Some(status) = &status {
                    let (words, needed) = says(status);
                    stack = stack.child(line("claude-adapter-status", words, if needed { tok::DANGER } else { tok::TEXT_SECONDARY }));
                }
                if let Some(error) = error {
                    stack = stack.child(line("claude-adapter-error", error, tok::DANGER));
                }
                let press = |id: &str, label: &'static str, act: Act, doing: &'static str| {
                    let me = me.clone();
                    action(id.to_string(), label, move || me.run(act, doing))
                };
                stack = match (busy, &status) {
                    (Some(doing), _) => stack.child(line("claude-adapter-busy", doing.into(), tok::TEXT_TERTIARY)),
                    (None, status) => {
                        let mut buttons = row().gap(6.).child(press("claude-adapter-check", "Check again", Act::Check, "Checking…"));
                        if let Some(status) = status {
                            if global_behind(status) {
                                buttons = buttons.child(press("claude-adapter-update", "Update it", Act::UpdateGlobal, "Updating…"));
                            }
                            if !status.installed.as_ref().is_some_and(|installed| installed.source != AdapterSource::Global) {
                                buttons = buttons.child(press("claude-adapter-install", "Install for tod only", Act::InstallForTod, "Installing…"));
                            }
                        }
                        stack.child(buttons)
                    }
                };
                setting_row("Claude adapter", "The program tod runs Claude through on this computer.", stack.into())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_agent::claude_adapter::InstalledAdapter;

    fn status(source: AdapterSource, version: &str, latest: &str) -> AdapterStatus {
        AdapterStatus {
            installed: Some(InstalledAdapter { bin: "claude-agent-acp".into(), source, version: Some(version.into()) }),
            latest: Some(latest.into()),
            latest_error: None,
        }
    }

    #[test]
    fn says_what_is_installed_and_what_needs_the_user() {
        let (words, needed) = says(&AdapterStatus::default());
        assert!(needed && words.starts_with("Not installed"), "{words}");
        let old = status(AdapterSource::Global, "0.29.0", "0.30.0");
        let (words, needed) = says(&old);
        assert!(needed && global_behind(&old) && words.contains("0.30.0 is out"), "{words}");
        let mine = status(AdapterSource::Local, "0.30.0", "0.30.0");
        let (words, needed) = says(&mine);
        assert!(!needed && !global_behind(&mine) && words.contains("for tod only") && words.ends_with("It is the latest."), "{words}");
        let offline = AdapterStatus { latest: None, latest_error: Some("no network".into()), ..mine };
        assert!(says(&offline).0.contains("no network"));
    }
}
