//! Cloud VMs, a manager inside Settings (`settings.md`, `panel-types.md`): the
//! workspace's sandboxes that tod manages, how each is billed, the task it
//! belongs to, and deleting one after its impact is shown. What a sandbox is
//! for, whether it may be deleted and what that does are
//! `tod_core::cloud_vms`; this draws them. Blaxel and the store are asked off
//! the UI thread, and listing wakes no sandbox.

use super::{dyn_secrets::action, jobs};
use crate::{live::FleetAccess, shell::settings::keyed_card, theme};
use std::{
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};
use tod_core::cloud_vms::{self, CloudVm, Question, Removal, Section};
use zgx::{
    compose::{View, column, component, prelude::*, row, switch, switch_or_none, text},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

#[derive(Clone, PartialEq, Debug)]
enum Mode {
    List,
    /// Deleting this one waits for the user's answer.
    Confirm(CloudVm, Question),
}

/// How a delete ended.
enum Outcome {
    Deleted(String),
    /// It failed; the question as it stands now (the task may have started or
    /// stopped meanwhile), when it can still be asked.
    Failed(String, Option<Question>),
}

#[derive(Clone)]
pub struct CloudVms {
    access: FleetAccess,
    tasks: TaskSpawner,
    /// Opens a task by its id.
    open: Rc<dyn Fn(String)>,
    mode: Signal<Mode>,
    /// The sandboxes and when Blaxel was asked; none until it has answered.
    listed: Signal<Option<(Vec<CloudVm>, u64)>>,
    loading: Signal<bool>,
    list_error: Signal<String>,
    /// What a delete is doing.
    busy: Signal<String>,
    /// How the last delete ended.
    said: Signal<String>,
    error: Signal<String>,
}

impl CloudVms {
    pub fn new(cx: &WindowContext, access: FleetAccess, open: Rc<dyn Fn(String)>) -> Self {
        let s = || cx.ui.signal(String::new());
        Self {
            access,
            tasks: cx.tasks.clone(),
            open,
            mode: cx.ui.signal(Mode::List),
            listed: cx.ui.signal(None),
            loading: cx.ui.signal(false),
            list_error: s(),
            busy: s(),
            said: s(),
            error: s(),
        }
    }

    /// Ask Blaxel for the list. What was listed stays on screen meanwhile, and
    /// when it fails.
    pub fn reload(&self) {
        if self.loading.with_untracked(|l| *l) {
            return;
        }
        self.loading.set(true);
        let (access, me) = (self.access.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                let rows = access.run(|fleet, _| cloud_vms::list(fleet).map_err(|error| format!("{error:#}")))?;
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|error| format!("Could not read the clock. {error}"))?;
                Ok((rows, now.as_secs()))
            },
            move |result| {
                me.loading.set(false);
                match result {
                    Ok(listed) => {
                        me.list_error.set(String::new());
                        me.listed.set(Some(listed));
                    }
                    Err(error) => {
                        me.list_error.set(format!("Could not list the sandboxes. {error}"));
                    }
                }
            },
        );
    }

    fn ask(&self, vm: CloudVm) {
        if !self.busy.with_untracked(String::is_empty) {
            return;
        }
        self.busy.set("Checking what it touches…".into());
        self.said.set(String::new());
        self.error.set(String::new());
        let (access, me, asked) = (self.access.clone(), self.clone(), vm.clone());
        jobs::run(
            &self.tasks,
            move || access.run(|fleet, _| cloud_vms::question(fleet, &asked).map_err(|error| format!("{error:#}"))),
            move |result| {
                me.busy.set(String::new());
                match result {
                    Ok(question) => {
                        me.mode.set(Mode::Confirm(vm, question));
                    }
                    Err(error) => {
                        me.error.set(format!("Could not check what deleting it touches. {error}"));
                    }
                }
            },
        );
    }

    fn delete(&self, vm: CloudVm, stop: bool, keep_changes: bool) {
        if !self.busy.with_untracked(String::is_empty) {
            return;
        }
        if let Err(refused) = crate::live::refuse_write("Deleting the sandbox") {
            self.error.set(refused);
            return;
        }
        self.busy.set(if stop { "Stopping, then deleting…".into() } else { "Deleting…".into() });
        self.error.set(String::new());
        let (access, me, step, target) = (self.access.clone(), self.clone(), self.busy.clone(), vm.clone());
        jobs::run_progress(
            &self.tasks,
            move |progress| {
                access.run(|fleet, _| {
                    Ok(match cloud_vms::delete(fleet, &target, stop, keep_changes, progress) {
                        Ok(said) => Outcome::Deleted(said),
                        // When the question cannot be asked again, the first failure is what to show.
                        Err(error) => match cloud_vms::question(fleet, &target) {
                            Ok(question) => Outcome::Failed(error, Some(question)),
                            Err(again) => Outcome::Failed(format!("{error}\n{again:#}"), None),
                        },
                    })
                })
            },
            move |line| {
                step.set(line);
            },
            move |result| {
                me.busy.set(String::new());
                match result {
                    Ok(Outcome::Deleted(said)) => {
                        me.said.set(said);
                        me.mode.set(Mode::List);
                        me.reload();
                    }
                    Ok(Outcome::Failed(error, question)) => {
                        me.mode.set(question.map_or(Mode::List, |question| Mode::Confirm(vm, question)));
                        me.error.set(error);
                    }
                    Err(error) => {
                        me.error.set(error);
                    }
                }
            },
        );
    }

    pub fn view(&self) -> View {
        let (me, watch) = (self.clone(), self.mode.clone());
        switch(
            move || watch.get(),
            move |mode, _| match mode {
                Mode::List => me.list_view(),
                Mode::Confirm(vm, question) => me.confirm_view(vm, question),
            },
        )
    }

    /// What a delete is doing, or how it ended.
    fn message(&self) -> View {
        let (busy, said, error) = (self.busy.clone(), self.said.clone(), self.error.clone());
        switch(
            move || (busy.get(), said.get(), error.get()),
            |(busy, said, error), _| {
                let mut out = column().w_full().gap(4.);
                for (id, line, color) in [("cloud-vms-busy", busy, tok::TEXT_SECONDARY), ("cloud-vms-said", said, tok::TEXT_SECONDARY), ("cloud-vms-error", error, tok::DANGER)] {
                    if !line.is_empty() {
                        out = out.child(text(line).id(id).w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(color));
                    }
                }
                out.into()
            },
        )
    }

    fn list_view(&self) -> View {
        let again = self.clone();
        let (loading, listed, failed) = (self.loading.clone(), self.listed.clone(), self.list_error.clone());
        let status = switch(
            move || match (loading.get(), listed.with(|l| l.as_ref().map(|(rows, at)| (rows.len(), *at)))) {
                (true, _) => "Asking Blaxel…".to_string(),
                (false, Some((count, at))) => cloud_vms::status_line(count, at),
                (false, None) => String::new(),
            },
            |line, _| text(line).id("cloud-vms-status").selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
        );
        let error = switch_or_none(
            move || failed.get(),
            |error, _| {
                (!error.is_empty())
                    .then(|| text(error).id("cloud-vms-list-error").w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER))
            },
        );
        let listed = self.listed.clone();
        let empty = switch_or_none(
            move || listed.with(|l| l.as_ref().is_some_and(|(rows, _)| rows.is_empty())),
            |empty, _| empty.then(|| text(cloud_vms::EMPTY).id("cloud-vms-empty").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY)),
        );
        let mut out = column()
            .w_full()
            .gap(8.)
            .child(row().w_full().gap(8.).items_center().child(row().grow().min_w(0.).child(status)).child(action("cloud-vms-refresh".into(), "Refresh", move || again.reload())))
            .child(error)
            .child(self.message())
            .child(empty);
        for section in Section::ALL {
            out = out.child(self.section_view(section));
        }
        out.into()
    }

    /// One part of the list, there only while it has a sandbox.
    fn section_view(&self, section: Section) -> View {
        let (me, listed) = (self.clone(), self.listed.clone());
        switch_or_none(
            move || listed.with(|l| l.as_ref().is_some_and(|(rows, _)| rows.iter().any(|vm| vm.section == section))),
            move |any, _| {
                any.then(|| {
                    let me = me.clone();
                    column()
                        .w_full()
                        .gap(6.)
                        .child(text(section.title()).mt(6.).text_size(theme::TEXT_SM).font_weight(600).text_color(tok::TEXT_SECONDARY))
                        .child(component(move |cx| {
                            let (listed, rows) = (me.listed.clone(), me.clone());
                            keyed_card(
                                &cx.runtime(),
                                move || {
                                    listed.with(|l| {
                                        l.iter().flat_map(|(rows, _)| rows).filter(|vm| vm.section == section).map(|vm| (vm.name.clone(), vm.clone())).collect()
                                    })
                                },
                                move |_, vm| rows.vm_row(vm),
                            )
                        }))
                        .into()
                })
            },
        )
    }

    fn vm_row(&self, vm: CloudVm) -> View {
        let line = |id: &str, words: String, color| {
            text(words).id(format!("cloud-vm-{id}-{}", vm.name)).w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(color)
        };
        let mut about = column()
            .grow()
            .min_w(0.)
            .gap(2.)
            .child(text(vm.name.clone()).id(format!("cloud-vm-name-{}", vm.name)).w_full().selectable(true).text_wrap(true).text_size(theme::TEXT_MD));
        if let Some(task) = vm.used_by() {
            about = about.child(line("task", task, tok::TEXT_SECONDARY));
        }
        about = about
            .child(line("state", format!("{} · created {}", vm.billing, vm.created), if vm.trouble { tok::DANGER } else { tok::TEXT_SECONDARY }))
            .child(line("labels", format!("Labels: {}", vm.labels), tok::TEXT_TERTIARY));
        if let Removal::No(why) = vm.removal {
            about = about.child(line("kept", why.to_string(), tok::TEXT_TERTIARY));
        }
        let mut actions = row().gap(6.);
        if let [owner] = vm.owners.as_slice() {
            let (open, id) = (self.open.clone(), owner.node_id.to_string());
            actions = actions.child(action(format!("cloud-vm-open-{}", vm.name), "Open task", move || open(id.clone())));
        }
        if !matches!(vm.removal, Removal::No(_)) {
            let (me, target) = (self.clone(), vm.clone());
            actions = actions.child(action(format!("cloud-vm-delete-{}", vm.name), "Delete…", move || me.ask(target.clone())));
        }
        row().w_full().px(12.).py(9.).gap(16.).items_center().child(about).child(actions).into()
    }

    fn confirm_view(&self, vm: CloudVm, question: Question) -> View {
        let mut out = column().w_full().gap(8.).child(text(question.heading.clone()).id("cloud-vm-question").w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_MD).font_weight(600));
        for (index, line) in question.impact.iter().enumerate() {
            out = out.child(text(line.clone()).id(format!("cloud-vm-impact-{index}")).w_full().max_w(760.).selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
        }
        let (me, target, stop) = (self.clone(), vm.clone(), question.stop);
        // Offered only once a delete that saves the changes has failed.
        let (failed, anyway) = (self.error.clone(), self.clone());
        let is_task = matches!(vm.removal, Removal::Task(_));
        let without = switch_or_none(
            move || is_task && failed.with(|error| !error.is_empty()),
            move |offered, _| {
                let (anyway, vm) = (anyway.clone(), vm.clone());
                offered.then(|| action("cloud-vm-delete-anyway".into(), "Delete and lose uncommitted changes", move || anyway.delete(vm.clone(), stop, false)))
            },
        );
        let cancel = self.clone();
        out.child(self.message())
            .child(
                row()
                    .gap(8.)
                    .child(action("cloud-vm-confirm".into(), question.confirm, move || me.delete(target.clone(), stop, true)))
                    .child(without)
                    .child(action("cloud-vm-cancel".into(), "Cancel", move || {
                        // A delete under way finishes; its answer must not land on a list that looks idle.
                        if cancel.busy.with_untracked(String::is_empty) {
                            cancel.error.set(String::new());
                            cancel.mode.set(Mode::List);
                        }
                    })),
            )
            .into()
    }
}
