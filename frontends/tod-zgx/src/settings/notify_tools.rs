//! The Notifications page's rows that are not choices (`doc/redesign/settings.md`,
//! REQ-NOTIFY-01): the ways to be told (adapters), **Permission**, and **Test
//! sending**. Reading the system and sending run off the UI thread; the test
//! is sent by `tod-agentd` through its own delivery, so what it shows is what
//! a real notification would do (`tod_core::notifications::serve_test_requests`).

use super::{jobs, model::Store};
use crate::{shell::settings::{card, setting_row}, theme};
use std::time::{Duration, Instant};
use tod_core::notifications::{self, Adapter, Permission};
use tod_store::{
    interview::{ACTOR_USER, InterviewCommand},
    machine_settings::{self, Op},
};
use zgx::{
    compose::{View, button, column, prelude::*, switch, text},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// How long a test waits for the daemon's answer before saying it has not come.
const WAIT: Duration = Duration::from_secs(90);

/// What the system says, read once when the page is shown.
#[derive(Clone, Default, PartialEq)]
struct System {
    adapters: Vec<(&'static str, bool, String)>,
    permission: String,
}

#[derive(Clone)]
pub struct Tools {
    store: Store,
    tasks: TaskSpawner,
    system: Signal<Option<System>>,
    /// What the Permission button last did, or why it could not.
    opened: Signal<String>,
    /// How the last test went, or what it is waiting for.
    test: Signal<String>,
    sending: Signal<bool>,
}

fn permission_text(permission: &Permission) -> String {
    match permission {
        Permission::Granted => "macOS allows tod’s notifications.".into(),
        Permission::Denied => "macOS blocks tod’s notifications. Open notification settings and allow them.".into(),
        Permission::Unknown(why) => why.clone(),
    }
}

fn when(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms).single().map_or_else(|| "just now".into(), |t| t.format("%H:%M:%S").to_string())
}

impl Tools {
    pub fn new(cx: &WindowContext, store: Store) -> Self {
        Self {
            store,
            tasks: cx.tasks.clone(),
            system: cx.ui.signal(None),
            opened: cx.ui.signal(String::new()),
            test: cx.ui.signal(String::new()),
            sending: cx.ui.signal(false),
        }
    }

    /// Read the system's side (the notifier on disk, the permission), off the UI thread.
    fn load(&self) {
        if self.system.with_untracked(Option::is_some) {
            return;
        }
        let me = self.clone();
        jobs::run(
            &self.tasks,
            || {
                let adapters = notifications::adapters().into_iter().map(|Adapter { name, available, note }| (name, available, note)).collect();
                Ok(System { adapters, permission: permission_text(&notifications::permission()) })
            },
            move |result| {
                match result {
                    Ok(system) => me.system.set(Some(system)),
                    Err(error) => me.opened.set(error),
                };
            },
        );
    }

    /// Open the system's notification settings.
    pub fn open_permission(&self) {
        self.opened.set(String::new());
        let me = self.clone();
        jobs::run(&self.tasks, || notifications::open_permission_settings().map_err(|e| format!("{e:#}")), move |result| {
            me.opened.set(match result {
                Ok(()) => "Opened. Find tod’s notifier in the list and allow notifications.".to_string(),
                Err(error) => error,
            });
        });
    }

    /// Ask the daemon to send one test notification, and wait for how it went.
    pub fn send_test(&self) {
        if self.sending.with_untracked(|s| *s) {
            return;
        }
        if let Err(refused) = crate::live::refuse_write("Sending a test notification") {
            self.test.set(refused);
            return;
        }
        let Some(access) = self.store.clone() else {
            self.test.set("tod has no store to ask its background service through.".into());
            return;
        };
        self.sending.set(true);
        self.test.set("Asking tod’s background service to send it…".into());
        let me = self.clone();
        jobs::run(
            &self.tasks,
            move || {
                let asked = tod_store::outline::now_ms();
                let first = access.run(|fleet, _| {
                    fleet
                        .interview(ACTOR_USER, InterviewCommand::MachineSettings(Op::RequestTest { at: asked }))
                        .map_err(|e| format!("Could not ask for a test. {e:#}"))?;
                    fleet.read(machine_settings::latest_test).map_err(|e| format!("Could not read the test. {e:#}"))
                })?;
                let Some(first) = first else { return Err("The request was not recorded.".to_string()) };
                let started = Instant::now();
                loop {
                    let latest = access.run(|fleet, _| fleet.read(machine_settings::latest_test).map_err(|e| format!("Could not read the test. {e:#}")))?;
                    if let Some(test) = latest.filter(|t| t.id >= first.id && t.done_at.is_some()) {
                        return match test.error {
                            None => Ok(format!("Sent at {}. If nothing appeared, check Permission above.", when(test.done_at.unwrap_or(asked)))),
                            Some(error) => Err(format!("Could not send it. {error}")),
                        };
                    }
                    if started.elapsed() > WAIT {
                        return Err("tod’s background service has not answered. Is tod-agentd running? Its log says why.".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            },
            move |result| {
                me.sending.set(false);
                me.test.set(match result {
                    Ok(done) | Err(done) => done,
                });
            },
        );
    }

    fn action(id: &'static str, label: &'static str, run: impl Fn() + 'static) -> View {
        button()
            .id(id)
            .accessible_label(label)
            .h(theme::CONTROL_HEIGHT_SM + 4.)
            .px(10.)
            .rounded(theme::RADIUS_MD)
            .items_center()
            .bg(tok::BUTTON_BG)
            .hover(|style| style.bg(tok::BUTTON_HOVER))
            .child(text(label).text_size(theme::TEXT_SM))
            .on_click(run)
            .into()
    }

    fn status(id: &'static str, say: String) -> View {
        text(say).id(id).max_w(300.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into()
    }

    /// The rows: Permission, Test sending, and one for each way to be told.
    pub fn view(&self) -> View {
        self.load();
        let me = self.clone();
        switch(
            {
                let (system, opened, test, sending) = (self.system.clone(), self.opened.clone(), self.test.clone(), self.sending.clone());
                move || (system.get(), opened.get(), test.get(), sending.get())
            },
            move |(system, opened, test, sending), _| {
                let permission = system.as_ref().map_or("Reading…".to_string(), |s| s.permission.clone());
                let (open, send) = (me.clone(), me.clone());
                let mut perm = column().gap(4.).items_end().child(Self::action("notify-permission", "Open notification settings", move || open.open_permission()));
                perm = perm.child(Self::status("notify-permission-status", permission));
                if !opened.is_empty() {
                    perm = perm.child(Self::status("notify-permission-opened", opened));
                }
                let mut test_col = column().gap(4.).items_end().child(Self::action(
                    "notify-test",
                    if sending { "Sending…" } else { "Send a test notification" },
                    move || send.send_test(),
                ));
                if !test.is_empty() {
                    test_col = test_col.child(Self::status("notify-test-status", test));
                }
                let mut rows = vec![
                    setting_row("Permission", "macOS decides whether tod may show them.", perm.into()),
                    setting_row("Test sending", "Sends one notification through tod’s background service, as a real one goes.", test_col.into()),
                ];
                for (name, available, note) in system.map(|s| s.adapters).unwrap_or_default() {
                    rows.push(setting_row(
                        &format!("{name} delivery"),
                        &note,
                        text(if available { "Available" } else { "Not available" })
                            .id(format!("notify-adapter-{}", name.to_lowercase()))
                            .text_size(theme::TEXT_SM)
                            .text_color(if available { tok::TEXT_SECONDARY } else { tok::TEXT_DISABLED })
                            .into(),
                    ));
                }
                column().w_full().gap(8.).child(crate::shell::settings::section("Desktop delivery")).child(card(rows)).into()
            },
        )
    }
}
