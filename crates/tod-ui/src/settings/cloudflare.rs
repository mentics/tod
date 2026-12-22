//! Sites behind Cloudflare Access: signing in to an app (Dagster, an admin
//! console) so agents in the cloud can open it as you
//! (`tod_store::cloudflare_access`, the existing app's own store). The sign-in
//! is `cloudflared`'s: it opens your browser, and the token it gets is kept in
//! the credential store and sent by a node's sandbox proxy to that host only, so
//! no agent holds it. It lasts as long as the site's session; signing in again
//! renews it, and an expired one is shown as expired, never dropped. The
//! sign-in waits on you and runs off the UI thread; its real error (no
//! `cloudflared`, a host not behind Access) shows beside the button. Adding and
//! removing a site is recorded in Activity, without the token.

use super::dyn_secrets::action;
use super::{jobs, secrets};
use crate::{
    live::{FleetAccess, refuse_write},
    shell::settings::{keyed_card, setting_row},
    theme,
};
use std::path::PathBuf;
use tod_store::cloudflare_access::{self as cf, AppStatus};
use tod_store::credentials::CredentialStore;
use zgx::{
    compose::{View, column, component, prelude::*, row, switch_keeping_focus, switch_or_none, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// How long until `expires_at` (unix seconds), as words.
pub fn expiry_words(expires_at: Option<i64>, now: i64) -> String {
    let Some(at) = expires_at else { return "Signed in".into() };
    let left = at - now;
    if left <= 0 {
        return "Expired: sign in again".into();
    }
    let (days, hours, minutes) = (left / 86_400, left / 3_600, left / 60);
    if days >= 1 {
        format!("Signed in, expires in {days} day{}", if days == 1 { "" } else { "s" })
    } else if hours >= 1 {
        format!("Signed in, expires in {hours} hour{}", if hours == 1 { "" } else { "s" })
    } else {
        format!("Signed in, expires in {} minute{}", minutes.max(1), if minutes <= 1 { "" } else { "s" })
    }
}

fn now_secs() -> i64 {
    tod_store::outline::now_ms() / 1000
}

/// A row of the sites card.
#[derive(Clone, PartialEq, Eq, Hash)]
enum SiteRow {
    Site(String),
    None,
    Add,
}

#[derive(Clone)]
pub struct Sites {
    root: PathBuf,
    access: Option<FleetAccess>,
    tasks: TaskSpawner,
    apps: Signal<Option<Vec<AppStatus>>>,
    error: Signal<String>,
    note: Signal<String>,
    busy: Signal<bool>,
    typed: Signal<String>,
    confirming: Signal<Option<String>>,
}

impl Sites {
    pub fn new(cx: &WindowContext, root: PathBuf, access: Option<FleetAccess>) -> Self {
        Self {
            root,
            access,
            tasks: cx.tasks.clone(),
            apps: cx.ui.signal(None),
            error: cx.ui.signal(String::new()),
            note: cx.ui.signal(String::new()),
            busy: cx.ui.signal(false),
            typed: cx.ui.signal(String::new()),
            confirming: cx.ui.signal(None),
        }
    }

    pub fn refresh(&self) {
        let (root, me) = (self.root.clone(), self.clone());
        jobs::run(&self.tasks, move || Ok(cf::status(&CredentialStore::from_data_root(&root))), move |result| match result {
            Ok(apps) => { me.apps.set(Some(apps)); }
            Err(error) => { me.error.set(error); }
        });
    }

    /// Sign in to each of `targets` (the sites already signed in to when empty).
    fn sign_in(&self, targets: Vec<String>) {
        if self.busy.get() {
            return;
        }
        if let Err(refused) = refuse_write("Signing in to a site behind Cloudflare Access") {
            self.error.set(refused);
            return;
        }
        let targets: Vec<String> = match targets.iter().map(|t| cf::app_host(t)).collect::<Result<_, _>>() {
            Ok(hosts) => hosts,
            Err(error) => {
                self.error.set(format!("{error:#}"));
                return;
            }
        };
        self.busy.set(true);
        self.error.set(String::new());
        self.note.set("Signing in… your browser may open; the sign-in finishes by itself.".into());
        let (root, access, me) = (self.root.clone(), self.access.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                let store = CredentialStore::from_data_root(&root);
                let results: Vec<(String, anyhow::Result<AppStatus>)> = if targets.is_empty() {
                    cf::login_all(&store)
                } else {
                    targets.into_iter().map(|host| (host.clone(), cf::login(&store, &host))).collect()
                };
                let mut failures = Vec::new();
                let mut said = Vec::new();
                for (host, result) in results {
                    match result {
                        Ok(_) => said.push(secrets::noted(&access, &format!("Cloudflare Access: {host}"), "set", Some(format!("Signed in to {host}.")))),
                        Err(error) => failures.push(format!("{host}: {error:#}")),
                    }
                }
                Ok((said, failures, cf::status(&store)))
            },
            move |result: Result<(Vec<String>, Vec<String>, Vec<AppStatus>), String>| {
                me.busy.set(false);
                match result {
                    Ok((said, failures, apps)) => {
                        me.apps.set(Some(apps));
                        me.note.set(if said.is_empty() && failures.is_empty() { "There is no site to sign in to again.".into() } else { said.join(" ") });
                        me.error.set(failures.join("\n"));
                    }
                    Err(error) => {
                        me.note.set(String::new());
                        me.error.set(error);
                    }
                }
            },
        );
    }

    fn add(&self) {
        let text = self.typed.with_untracked(Clone::clone);
        if let Err(error) = cf::app_host(&text) {
            self.error.set(format!("{error:#}"));
            return;
        }
        self.typed.set(String::new());
        self.sign_in(vec![text]);
    }

    fn remove(&self, host: String) {
        self.confirming.set(None);
        if self.busy.get() {
            return;
        }
        if let Err(refused) = refuse_write("Removing a site behind Cloudflare Access") {
            self.error.set(refused);
            return;
        }
        self.busy.set(true);
        self.error.set(String::new());
        let (root, access, me) = (self.root.clone(), self.access.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                let store = CredentialStore::from_data_root(&root);
                if !cf::remove(&store, &host) {
                    return Err(format!("{host} was not signed in to."));
                }
                if cf::has(&store, &host) {
                    return Err(format!("The credential store still holds the sign-in to {host}."));
                }
                Ok((secrets::noted(&access, &format!("Cloudflare Access: {host}"), "removed", Some(format!("Removed {host}."))), cf::status(&store)))
            },
            move |result| {
                me.busy.set(false);
                match result {
                    Ok((note, apps)) => {
                        me.note.set(note);
                        me.apps.set(Some(apps));
                    }
                    Err(error) => { me.error.set(format!("Not changed. {error}")); }
                }
            },
        );
    }

    /// A row for each site and the one that adds one, each changing only its
    /// own part, so an address being typed stays.
    pub fn view(&self) -> View {
        let me = self.clone();
        component(move |cx| {
            let (apps, rows) = (me.apps.clone(), me.clone());
            keyed_card(
                &cx.runtime(),
                move || {
                    let mut out: Vec<(SiteRow, Option<(AppStatus, String)>)> = Vec::new();
                    apps.with(|apps| {
                        for app in apps.iter().flatten() {
                            let words = expiry_words(app.expires_at, now_secs());
                            out.push((SiteRow::Site(app.host.clone()), Some((app.clone(), words))));
                        }
                        if apps.as_ref().is_some_and(Vec::is_empty) {
                            out.push((SiteRow::None, None));
                        }
                    });
                    out.push((SiteRow::Add, None));
                    out
                },
                move |row, site| match (row, site) {
                    (SiteRow::Site(_), Some((app, words))) => rows.site_row(app, words),
                    (SiteRow::Add, _) => rows.add_row(),
                    _ => setting_row("No sites yet", "Add one below.", column().into()),
                },
            )
        })
    }

    fn site_row(&self, app: AppStatus, words: String) -> View {
        let host = app.host.clone();
        let expired = app.expired(now_secs());
        let (confirming, busy, mine) = (self.confirming.clone(), self.busy.clone(), host.clone());
        let (me, shown) = (self.clone(), host.clone());
        let controls = switch_keeping_focus(
            move || (confirming.with(|host| host.as_deref() == Some(mine.as_str())), busy.get()),
            move |(asking, busy), _| {
                let host = shown.clone();
                if asking {
                    let (yes, no, h) = (me.clone(), me.clone(), host.clone());
                    column()
                        .gap(6.)
                        .items_end()
                        .child(text(format!("Remove {host}? Agents lose access to it, and it can’t be undone.")).id(format!("cf-{host}-ask")).text_size(theme::TEXT_SM))
                        .child(
                            row()
                                .gap(8.)
                                .child(action(format!("cf-{host}-remove-yes"), "Remove", move || yes.remove(h.clone())))
                                .child(action(format!("cf-{host}-remove-no"), "Keep it", move || { no.confirming.set(None); })),
                        )
                } else if !busy {
                    let (again, remove, h1, h2) = (me.clone(), me.clone(), host.clone(), host.clone());
                    row()
                        .gap(8.)
                        .child(action(format!("cf-{host}-again"), "Sign in again", move || again.sign_in(vec![h1.clone()])))
                        .child(action(format!("cf-{host}-remove"), "Remove", move || { remove.confirming.set(Some(h2.clone())); }))
                } else {
                    column()
                }
            },
        );
        let status = text(words)
            .id(format!("cf-{host}-status"))
            .text_size(theme::TEXT_SM)
            .text_color(if expired { tok::DANGER } else { tok::TEXT_SECONDARY });
        setting_row(&host, "Agents in the cloud can open this as you.", column().gap(6.).items_end().child(status).child(controls).into())
    }

    fn add_row(&self) -> View {
        let (add, keys, all) = (self.clone(), self.clone(), self.clone());
        let input = text_input("Site address".to_string(), self.typed.clone())
            .id("cf-add-input")
            .placeholder("https://dagster.example.com")
            .w(240.)
            .h(theme::CONTROL_HEIGHT_SM + 6.)
            .px(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .bg(tok::SURFACE_SUNKEN)
            .text_size(theme::TEXT_SM)
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key: Key::Enter, .. } = &event.event else { return };
                keys.add();
                event.prevent_default();
                event.stop_propagation();
            });
        let busy = self.busy.clone();
        let sign_in = switch_keeping_focus(
            move || busy.get(),
            move |busy, _| {
                let add = add.clone();
                if busy {
                    text("Signing in…").id("cf-busy").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY)
                } else {
                    action("cf-add".into(), "Sign in", move || add.add())
                }
            },
        );
        let (busy, apps) = (self.busy.clone(), self.apps.clone());
        let every = switch_or_none(
            move || !busy.get() && apps.with(|a| a.as_ref().is_some_and(|a| a.len() > 1)),
            move |several, _| {
                let all = all.clone();
                several.then(|| action("cf-all".into(), "Sign in again to every site", move || all.sign_in(Vec::new())))
            },
        );
        let line = |said: Signal<String>, id: &'static str, colour| {
            switch_or_none(
                move || said.get(),
                move |said, _| (!said.is_empty()).then(|| text(said).id(id).max_w(320.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(colour)),
            )
        };
        let controls = column()
            .gap(6.)
            .items_end()
            .child(row().gap(8.).items_center().child(input).child(sign_in))
            .child(every)
            .child(line(self.note.clone(), "cf-note", tok::TEXT_SECONDARY))
            .child(line(self.error.clone(), "cf-error", tok::DANGER));
        setting_row("Add a site", "Opens your browser to sign in to a site behind Cloudflare Access. Needs cloudflared.", controls.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_reads_in_the_largest_unit_and_an_expired_token_says_so() {
        assert_eq!(expiry_words(None, 100), "Signed in");
        assert_eq!(expiry_words(Some(100), 100), "Expired: sign in again");
        assert_eq!(expiry_words(Some(100 + 90_000), 100), "Signed in, expires in 1 day");
        assert_eq!(expiry_words(Some(100 + 3 * 86_400), 100), "Signed in, expires in 3 days");
        assert_eq!(expiry_words(Some(100 + 7_300), 100), "Signed in, expires in 2 hours");
        assert_eq!(expiry_words(Some(100 + 30), 100), "Signed in, expires in 1 minute");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_site_is_listed_with_its_expiry_and_removed() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-cf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = CredentialStore::from_data_root(&dir);
        // A token the way Access issues one: three parts, the middle holding `exp`.
        let payload = base64_url(br#"{"exp":4102444800}"#);
        let token = format!("{}.{payload}.{}", "a".repeat(20), "b".repeat(20));
        cf::save(&store, "dagster.example.com", &token).unwrap();
        let apps = cf::status(&store);
        assert_eq!(apps, vec![AppStatus { host: "dagster.example.com".into(), expires_at: Some(4_102_444_800) }]);
        assert!(!apps[0].expired(now_secs()));
        assert!(cf::remove(&store, "dagster.example.com"));
        assert!(cf::status(&store).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn base64_url(bytes: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
            for i in 0..=chunk.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }
}
