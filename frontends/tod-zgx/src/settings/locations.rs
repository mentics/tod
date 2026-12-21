//! Locations, a manager inside Settings (`settings.md`, `panel-types.md`): where
//! a task's files come from. List, add, edit and delete `FilesPlace`s, and see
//! what a change touches before it is made (`fleet::places::impact`): the tasks
//! that picked the location, and the worktrees and sandboxes made from it that
//! would be removed (each branch pushed first). Everything that reads the store,
//! runs git, Docker or the network runs off the UI thread.

use super::jobs;
use crate::{live::FleetAccess, shell::settings::{card, keyed_card, setting_row, toggle}, theme};
use tod_agent::devcontainer;
use tod_store::{
    TodPaths, TodSettings,
    fleet::{
        DevContainerSetting, FilesPlace, SandboxFrom,
        places::{self, PlaceImpact},
        provision::remove_location,
        sandbox as sandboxes,
    },
};
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text, text_input},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunsIn {
    Machine,
    Container,
    Sandbox,
}

#[derive(Clone, PartialEq, Debug)]
enum Change {
    Save(FilesPlace),
    Delete(FilesPlace),
}

#[derive(Clone, PartialEq, Debug)]
enum Mode {
    List,
    Edit,
    Confirm(Change, PlaceImpact),
}

/// A row of the form.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    Name,
    RunsIn,
    Repository,
    Container,
    OnHost,
    Treehouse,
    From,
    Fork,
    Image,
    Clone,
    Worktree,
}

/// What the list of locations shows.
#[derive(Clone, Copy, PartialEq)]
enum Saved {
    /// Not read yet; whether the read failed.
    NotRead(bool),
    None,
    Some,
}

/// A location and how many tasks picked it.
type Listed = (FilesPlace, usize);

#[derive(Clone)]
pub struct Locations {
    access: FleetAccess,
    tasks: TaskSpawner,
    mode: Signal<Mode>,
    places: Signal<Option<Vec<Listed>>>,
    /// The location being edited; none for a new one.
    editing: Signal<Option<FilesPlace>>,
    name: Signal<String>,
    repo: Signal<String>,
    container: Signal<String>,
    image: Signal<String>,
    fork_name: Signal<String>,
    clone_url: Signal<String>,
    treehouse: Signal<String>,
    runs_in: Signal<RunsIn>,
    repo_on_host: Signal<bool>,
    use_worktree: Signal<bool>,
    fork: Signal<bool>,
    /// Running containers or the workspace's sandboxes, to pick from: (name, detail).
    choices: Signal<Vec<(String, String)>>,
    choices_error: Signal<String>,
    busy: Signal<String>,
    error: Signal<String>,
}

impl Locations {
    pub fn new(cx: &WindowContext, access: FleetAccess) -> Self {
        let s = |v: &str| cx.ui.signal(v.to_string());
        Self {
            access,
            tasks: cx.tasks.clone(),
            mode: cx.ui.signal(Mode::List),
            places: cx.ui.signal(None),
            editing: cx.ui.signal(None),
            name: s(""),
            repo: s(""),
            container: s(""),
            image: s(""),
            fork_name: s(""),
            clone_url: s(""),
            treehouse: s(""),
            runs_in: cx.ui.signal(RunsIn::Machine),
            repo_on_host: cx.ui.signal(false),
            use_worktree: cx.ui.signal(true),
            fork: cx.ui.signal(false),
            choices: cx.ui.signal(Vec::new()),
            choices_error: s(""),
            busy: s(""),
            error: s(""),
        }
    }

    /// Read the locations and who uses each, off the UI thread.
    pub fn reload(&self) {
        let (access, me) = (self.access.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                access.run(|fleet, _| {
                    let all = places::list(fleet).map_err(|error| format!("{error:#}"))?;
                    let mut out = Vec::new();
                    for place in all {
                        let used = places::impact(fleet, &place.id, None).map_err(|error| format!("{error:#}"))?.users.len();
                        out.push((place, used));
                    }
                    Ok(out)
                })
            },
            move |result| match result {
                Ok(list) => {
                    me.error.set(String::new());
                    me.places.set(Some(list));
                }
                Err(error) => {
                    me.error.set(format!("Could not read the locations. {error}"));
                }
            },
        );
    }

    fn begin(&self, place: Option<FilesPlace>) {
        let draft = place.clone().unwrap_or(FilesPlace { use_worktree: true, ..Default::default() });
        let dev = draft.dev_container.clone().unwrap_or_default();
        self.runs_in.set(match &draft.dev_container {
            Some(dev) if dev.sandbox => RunsIn::Sandbox,
            Some(_) => RunsIn::Container,
            None => RunsIn::Machine,
        });
        self.repo_on_host.set(dev.repo_on_host);
        self.use_worktree.set(draft.use_worktree);
        let (fork, fork_name, image) = match &dev.sandbox_from {
            SandboxFrom::Fork(name) => (true, name.clone(), String::new()),
            SandboxFrom::Image(image) => (false, String::new(), image.clone()),
        };
        self.fork.set(fork);
        self.fork_name.set(fork_name);
        self.image.set(image);
        self.name.set(draft.name.clone());
        self.repo.set(draft.repo().unwrap_or_default().to_string());
        self.container.set(dev.container().unwrap_or_default().to_string());
        self.clone_url.set(dev.repo_url().unwrap_or_default().to_string());
        self.treehouse.set(dev.treehouse().unwrap_or_default().to_string());
        self.editing.set(place);
        self.error.set(String::new());
        self.choices.set(Vec::new());
        self.choices_error.set(String::new());
        self.mode.set(Mode::Edit);
        if self.runs_in.get() != RunsIn::Machine {
            self.refresh_choices();
        }
    }

    /// The location the form describes.
    fn draft(&self) -> FilesPlace {
        let get = |signal: &Signal<String>| signal.get().trim().to_string();
        let runs_in = self.runs_in.get();
        let dev_container = match runs_in {
            RunsIn::Machine => None,
            RunsIn::Container => Some(DevContainerSetting {
                container: Some(get(&self.container)).filter(|c| !c.is_empty()),
                repo_on_host: self.repo_on_host.get(),
                treehouse: Some(get(&self.treehouse)).filter(|t| !t.is_empty()),
                ..Default::default()
            }),
            RunsIn::Sandbox => Some(DevContainerSetting {
                sandbox: true,
                sandbox_from: if self.fork.get() { SandboxFrom::Fork(get(&self.fork_name)) } else { SandboxFrom::Image(get(&self.image)) },
                clone_url: Some(get(&self.clone_url)).filter(|u| !u.is_empty()),
                ..Default::default()
            }),
        };
        FilesPlace {
            id: self.editing.with_untracked(|p| p.as_ref().map(|p| p.id.clone()).unwrap_or_default()),
            name: get(&self.name),
            repo: Some(get(&self.repo)).filter(|r| !r.is_empty()),
            use_worktree: self.use_worktree.get() && runs_in != RunsIn::Sandbox,
            dev_container,
        }
        .normalized()
    }

    /// `docker ps`, or the workspace's sandboxes, off the UI thread.
    fn refresh_choices(&self) {
        let runs_in = self.runs_in.get();
        if runs_in == RunsIn::Machine {
            return;
        }
        self.choices_error.set(String::new());
        let (access, me) = (self.access.clone(), self.clone());
        jobs::run(
            &self.tasks,
            move || {
                if runs_in == RunsIn::Sandbox {
                    access.run(|_, root| {
                        sandboxes::list(root)
                            .map(|all| {
                                all.into_iter()
                                    .map(|s| (s.name.clone(), format!("{} · {}", s.status.to_lowercase(), s.image)))
                                    .collect::<Vec<_>>()
                            })
                            .map_err(|error| format!("{error:#}"))
                    })
                } else {
                    devcontainer::list_running()
                        .map(|all| all.into_iter().map(|c| (c.name, c.image)).collect::<Vec<_>>())
                        .map_err(|error| format!("{error:#}"))
                }
            },
            move |result| match result {
                Ok(list) => {
                    me.choices.set(list);
                }
                Err(error) => {
                    me.choices_error.set(format!("Could not list them. {error}"));
                }
            },
        );
    }

    /// Check the form, then store it, asking first when the change touches anything.
    fn save(&self) {
        if !self.busy.get().is_empty() {
            return;
        }
        let draft = self.draft();
        self.busy.set("Checking…".into());
        self.error.set(String::new());
        let (access, me, id, to_save) = (self.access.clone(), self.clone(), draft.id.clone(), draft.clone());
        jobs::run(
            &self.tasks,
            move || {
                access.run(|fleet, _| {
                    let others = places::list(fleet).map_err(|error| format!("{error:#}"))?;
                    if let Some(problem) = to_save.problem(&others) {
                        return Err(problem);
                    }
                    if id.is_empty() {
                        return Ok(PlaceImpact::default());
                    }
                    places::impact(fleet, &id, Some(&to_save)).map_err(|error| format!("{error:#}"))
                })
            },
            move |result| {
                me.busy.set(String::new());
                match result {
                    Err(error) => {
                        me.error.set(error);
                    }
                    Ok(impact) if impact.is_empty() => me.apply(Change::Save(draft), Vec::new()),
                    Ok(impact) => {
                        me.mode.set(Mode::Confirm(Change::Save(draft), impact));
                    }
                }
            },
        );
    }

    fn ask_delete(&self, place: FilesPlace) {
        if !self.busy.get().is_empty() {
            return;
        }
        self.busy.set("Checking what it touches…".into());
        self.error.set(String::new());
        let (access, me, id) = (self.access.clone(), self.clone(), place.id.clone());
        jobs::run(
            &self.tasks,
            move || access.run(|fleet, _| places::impact(fleet, &id, None).map_err(|error| format!("{error:#}"))),
            move |result| {
                me.busy.set(String::new());
                match result {
                    Ok(impact) => {
                        me.mode.set(Mode::Confirm(Change::Delete(place), impact));
                    }
                    Err(error) => {
                        me.error.set(format!("Could not check what deleting it touches. {error}"));
                    }
                }
            },
        );
    }

    /// Remove what the change leaves behind (pushing each branch first), then make it.
    fn apply(&self, change: Change, remove: Vec<(String, String)>) {
        if let Err(refused) = crate::live::refuse_write("Changing the locations") {
            self.error.set(refused);
            return;
        }
        self.busy.set(if remove.is_empty() { "Saving…".into() } else { "Removing, then saving…".into() });
        self.error.set(String::new());
        let (access, me, undone) = (self.access.clone(), self.clone(), change.clone());
        jobs::run(
            &self.tasks,
            move || {
                access.run(|fleet, root| {
                    let paths = TodPaths::at(root);
                    let settings = TodSettings::load(&paths).map_err(|error| format!("Could not read the settings. {error:#}"))?;
                    for (node, title) in &remove {
                        remove_location(fleet, &paths, &settings, node, &mut |_| {})
                            .map_err(|error| format!("Could not remove {title}’s files. {error:#}"))?;
                    }
                    match &change {
                        Change::Save(place) => places::save(fleet, place).map(|_| ()),
                        Change::Delete(place) => places::delete(fleet, &place.id),
                    }
                    .map_err(|error| format!("{error:#}"))
                })
            },
            move |result| {
                me.busy.set(String::new());
                match result {
                    Ok(()) => {
                        me.mode.set(Mode::List);
                        me.reload();
                    }
                    Err(error) => {
                        // Back to where the user was: the form still holds the edit.
                        me.mode.set(match undone {
                            Change::Save(_) => Mode::Edit,
                            Change::Delete(_) => Mode::List,
                        });
                        me.error.set(error);
                    }
                }
            },
        );
    }

    pub fn view(&self) -> View {
        let me = self.clone();
        let watch = self.clone();
        // Only the mode: each view follows its own data in place.
        switch(
            move || watch.mode.get(),
            move |mode, _| match mode {
                Mode::List => me.list_view(),
                Mode::Edit => me.edit_view(),
                Mode::Confirm(change, impact) => me.confirm_view(change, impact),
            },
        )
    }

    fn message(&self) -> View {
        let (busy, error) = (self.busy.clone(), self.error.clone());
        switch(
            move || (busy.get(), error.get()),
            |(busy, error), _| {
                let mut out = column().gap(4.);
                if !busy.is_empty() {
                    out = out.child(text(busy).id("locations-busy").text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY));
                }
                if !error.is_empty() {
                    out = out.child(text(error).id("locations-error").selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER));
                }
                out.into()
            },
        )
    }

    fn list_view(&self) -> View {
        let me = self.clone();
        let listed = self.places.clone();
        let add = self.clone();
        let mut out = column().w_full().gap(8.);
        out = out
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(text("Each has a name and says where a task’s files are made.").grow().text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                    .child(small_button("location-new", "Add location", move || add.begin(None))),
            )
            .child(self.message());
        let failed = self.error.clone();
        let retry = self.clone();
        out.child(switch(
            move || match listed.with(|places| places.as_ref().map(Vec::is_empty)) {
                None => Saved::NotRead(failed.with(|e| !e.is_empty())),
                Some(true) => Saved::None,
                Some(false) => Saved::Some,
            },
            move |state, cx| match state {
                // Never "Loading…" for good: a failed read says so (above) and can be tried again.
                Saved::NotRead(true) => {
                    let again = retry.clone();
                    small_button("locations-retry", "Try again", move || {
                        again.error.set(String::new());
                        again.reload();
                    })
                }
                Saved::NotRead(false) => text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
                Saved::None => text("No locations yet. A task picks one to say where its files are made.")
                    .id("locations-empty")
                    .text_size(theme::TEXT_SM)
                    .text_color(tok::TEXT_TERTIARY),
                Saved::Some => {
                    let (places, rows) = (me.places.clone(), me.clone());
                    keyed_card(
                        &cx.runtime(),
                        move || {
                            places.with(|places| {
                                places
                                    .iter()
                                    .flatten()
                                    .enumerate()
                                    .map(|(index, (place, used))| (place.id.clone(), (index, place.clone(), *used)))
                                    .collect()
                            })
                        },
                        move |_, (index, place, used)| rows.list_row(index, &place, used),
                    )
                }
            },
        ))
        .into()
    }

    fn list_row(&self, index: usize, place: &FilesPlace, used: usize) -> View {
        let (edit, delete) = (self.clone(), self.clone());
        let (to_edit, to_delete) = (place.clone(), place.clone());
        let uses = match used {
            0 => "No task uses it".to_string(),
            1 => "1 task".to_string(),
            n => format!("{n} tasks"),
        };
        let detail = format!(
            "{} · {}{}",
            place.describe(),
            place.repo().unwrap_or("no directory yet"),
            if place.dev_container.is_some() { "" } else { "" }
        );
        setting_row(
            &place.name,
            &format!("{detail} · {uses}"),
            row()
                .gap(6.)
                .child(small_button(&format!("location-edit-{index}"), "Edit", move || edit.begin(Some(to_edit.clone()))))
                .child(small_button(&format!("location-delete-{index}"), "Delete", move || delete.ask_delete(to_delete.clone())))
                .into(),
        )
    }

    /// The form, built once: rows come and go with the choices above them, and
    /// the fields that stay keep their focus and text.
    fn edit_view(&self) -> View {
        let title = if self.editing.with_untracked(Option::is_some) { "Edit location" } else { "New location" };
        let (save, cancel) = (self.clone(), self.clone());
        let me = self.clone();
        let form = component(move |cx| {
            let (runs_in, fork, rows) = (me.runs_in.clone(), me.fork.clone(), me.clone());
            keyed_card(
                &cx.runtime(),
                move || {
                    let runs_in = runs_in.get();
                    let mut out = vec![(Field::Name, false), (Field::RunsIn, false), (Field::Repository, runs_in == RunsIn::Sandbox)];
                    let more: &[Field] = match runs_in {
                        RunsIn::Machine => &[Field::Worktree],
                        RunsIn::Container => &[Field::Container, Field::OnHost, Field::Treehouse, Field::Worktree],
                        RunsIn::Sandbox if fork.get() => &[Field::From, Field::Fork, Field::Clone],
                        RunsIn::Sandbox => &[Field::From, Field::Image, Field::Clone],
                    };
                    out.extend(more.iter().map(|field| (*field, false)));
                    out
                },
                move |row, sandbox| rows.form_row(row, sandbox),
            )
        });
        let (watch, choices) = (self.runs_in.clone(), self.clone());
        let choices = switch_or_none(
            move || watch.get() != RunsIn::Machine,
            move |elsewhere, _| elsewhere.then(|| choices.choices_view()),
        );
        column()
            .w_full()
            .gap(8.)
            .child(crate::shell::settings::section(title))
            .child(column().w_full().gap(8.).child(form).child(choices))
            .child(self.message())
            .child(
                row()
                    .gap(8.)
                    .child(small_button("location-save", "Save", move || save.save()))
                    .child(small_button("location-cancel", "Cancel", move || {
                        cancel.error.set(String::new());
                        cancel.mode.set(Mode::List);
                    })),
            )
            .into()
    }

    fn form_row(&self, which: Field, sandbox: bool) -> View {
        match which {
            Field::Name => setting_row("Name", "What a task’s location picker shows.", field("location-name", "Name", &self.name, "Main repository")),
            Field::RunsIn => {
                let (watch, me) = (self.runs_in.clone(), self.clone());
                let choice = switch_keeping_focus(move || watch.get(), move |runs_in, _| me.runs_in_choice(runs_in));
                setting_row("Runs in", "Where the files are and work runs.", choice)
            }
            Field::Repository => setting_row(
                "Repository",
                if sandbox { "A directory in the sandbox, or empty when a GitHub address is given below." } else { "The workspace directory." },
                field("location-repo", "Repository", &self.repo, "~/dev/project"),
            ),
            Field::Container => setting_row("Container", "A running dev container. tod never starts one.", field("location-container", "Container", &self.container, "Choose or type a name")),
            Field::OnHost => setting_row("Repository is on this computer", "Mounted into the container; git runs here.", self.switched("location-on-host", &self.repo_on_host)),
            Field::Treehouse => setting_row(
                "Treehouse in the container",
                "An absolute path in the container. Empty finds it on the container’s PATH.",
                field("location-treehouse", "Treehouse", &self.treehouse, "The one on the container’s PATH"),
            ),
            Field::From => {
                let (watch, me) = (self.fork.clone(), self.clone());
                let choice = switch_keeping_focus(move || watch.get(), move |fork, _| me.from_choice(fork));
                setting_row("Starts from", "What each task’s sandbox is made from.", choice)
            }
            Field::Fork => setting_row(
                "Sandbox to fork",
                "`golden` forks the repository’s golden sandbox.",
                field("location-fork", "Sandbox to fork", &self.fork_name, "golden"),
            ),
            Field::Image => setting_row("Image", "Empty uses the default image (Cloud sandboxes).", field("location-image", "Image", &self.image, "Default image")),
            Field::Clone => setting_row(
                "Repository address",
                "The GitHub HTTPS address tod clones, or whose golden is forked.",
                field("location-clone", "Repository address", &self.clone_url, "https://github.com/owner/repo"),
            ),
            Field::Worktree => setting_row("A worktree for each task", "Each task works in a worktree of its own.", self.switched("location-worktree", &self.use_worktree)),
        }
    }

    fn switched(&self, id: &'static str, value: &Signal<bool>) -> View {
        let (watch, set) = (value.clone(), value.clone());
        switch_keeping_focus(
            move || watch.get(),
            move |on, _| {
                let set = set.clone();
                flag(id, on, move |on| {
                    set.set(on);
                })
            },
        )
    }

    fn runs_in_choice(&self, current: RunsIn) -> View {
        let mut group = segmented();
        for (kind, label, id) in [
            (RunsIn::Machine, "This computer", "location-runs-machine"),
            (RunsIn::Container, "Dev container", "location-runs-container"),
            (RunsIn::Sandbox, "Cloud sandbox", "location-runs-sandbox"),
        ] {
            let me = self.clone();
            group = group.child(segment(id, label, kind == current, move || {
                if me.runs_in.get() != kind {
                    me.runs_in.set(kind);
                    me.choices.set(Vec::new());
                    me.refresh_choices();
                }
            }));
        }
        group.into()
    }

    fn from_choice(&self, fork: bool) -> View {
        let mut group = segmented();
        for (is_fork, label, id) in [(false, "An image", "location-from-image"), (true, "A fork of a sandbox", "location-from-fork")] {
            let me = self.clone();
            group = group.child(segment(id, label, is_fork == fork, move || {
                me.fork.set(is_fork);
            }));
        }
        group.into()
    }

    /// The running containers or the workspace's sandboxes, to pick one by a click.
    fn choices_view(&self) -> View {
        let (watch, me) = (self.runs_in.clone(), self.clone());
        let heading = switch(
            move || watch.get() == RunsIn::Sandbox,
            |sandbox, _| {
                let what = if sandbox { "sandboxes" } else { "running containers" };
                text(format!("Your {what}")).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY)
            },
        );
        let refresh = small_button("location-refresh", "Refresh", move || me.refresh_choices());
        let failed = self.choices_error.clone();
        let error = switch_or_none(
            move || failed.get(),
            |error, _| {
                (!error.is_empty())
                    .then(|| text(error).id("locations-choices-error").selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER))
            },
        );
        let me = self.clone();
        let chips = component(move |cx| {
            let choices = me.choices.clone();
            crate::list::rows(
                &cx.runtime(),
                move || choices.get().into_iter().enumerate().map(|(index, (name, detail))| (name, (index, detail))).collect(),
                move |name: String, (index, detail)| me.choice(index, name, detail),
            )
            .flex_row()
            .flex_wrap()
            .gap(6.)
        });
        column()
            .gap(4.)
            .child(row().gap(8.).items_center().child(heading).child(refresh))
            .child(error)
            .child(chips)
            .into()
    }

    fn choice(&self, index: usize, name: String, detail: String) -> View {
        let me = self.clone();
        let picked = name.clone();
        button()
            .id(format!("location-choice-{index}"))
            .accessible_label(format!("{name}, {detail}"))
            .h(theme::CONTROL_HEIGHT_SM + 4.)
            .px(10.)
            .rounded(theme::RADIUS_MD)
            .items_center()
            .gap(6.)
            .bg(tok::BUTTON_BG)
            .hover(|style| style.bg(tok::BUTTON_HOVER))
            .child(text(name).text_size(theme::TEXT_SM))
            .child(text(detail).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
            .on_click(move || {
                if me.runs_in.get() == RunsIn::Sandbox {
                    me.fork.set(true);
                    me.fork_name.set(picked.clone());
                } else {
                    me.container.set(picked.clone());
                }
            })
            .into()
    }

    /// What the change touches, before it is made (the old Locations dialog's
    /// confirmation): tasks that picked the location, worktrees and sandboxes to remove.
    fn confirm_view(&self, change: Change, impact: PlaceImpact) -> View {
        let (place, deleting) = match &change {
            Change::Save(place) => (place, false),
            Change::Delete(place) => (place, true),
        };
        let heading = if deleting { "Delete this location?" } else { "Change this location?" };
        let mut rows: Vec<View> = Vec::new();
        if !impact.users.is_empty() {
            let titles = impact.users.iter().map(|user| user.node_title.clone()).collect::<Vec<_>>().join(", ");
            rows.push(setting_row(
                &format!("{} task(s) use {}", impact.users.len(), place.name),
                if deleting { "They have no location afterwards, and the tasks under them inherit none." } else { "The tasks under them inherit the change." },
                text(titles).max_w(300.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into(),
            ));
        }
        for (index, affected) in impact.locations.iter().enumerate() {
            rows.push(setting_row(
                &affected.node_title,
                "Made from the old settings; removed first, its branch pushed before it goes.",
                text(affected.location.describe()).id(format!("location-affected-{index}")).max_w(300.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into(),
            ));
        }
        let remove: Vec<(String, String)> = impact.locations.iter().map(|a| (a.node_id.clone(), a.node_title.clone())).collect();
        let label = match (deleting, remove.is_empty()) {
            (true, true) => "Delete",
            (true, false) => "Remove and delete",
            (false, true) => "Change",
            (false, false) => "Remove and change",
        };
        let (confirm, cancel) = (self.clone(), self.clone());
        let back = if deleting { Mode::List } else { Mode::Edit };
        column()
            .w_full()
            .gap(8.)
            .child(crate::shell::settings::section(heading))
            .child(card(rows))
            .child(self.message())
            .child(
                row()
                    .gap(8.)
                    .child(small_button("location-confirm", label, move || confirm.apply(change.clone(), remove.clone())))
                    .child(small_button("location-keep", "Keep it as it is", move || {
                        cancel.error.set(String::new());
                        cancel.mode.set(back.clone());
                    })),
            )
            .into()
    }
}

fn small_button(id: &str, label: &str, click: impl Fn() + 'static) -> View {
    button()
        .id(id.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
        .into()
}

fn segmented() -> View {
    row().p(2.).gap(2.).rounded(theme::RADIUS_MD).border(1.).border_color(tok::BORDER).bg(tok::SURFACE_SUNKEN)
}

fn segment(id: &str, label: &str, selected: bool, click: impl Fn() + 'static) -> View {
    button()
        .id(id.to_string())
        .accessible_label(if selected { format!("{label}, selected") } else { label.to_string() })
        .h(theme::CONTROL_HEIGHT_SM)
        .px(10.)
        .rounded(theme::RADIUS_SM)
        .items_center()
        .border(1.)
        .border_color(if selected { tok::BORDER_STRONG } else { tok::SURFACE_SUNKEN })
        .bg(if selected { tok::BUTTON_HOVER } else { tok::SURFACE_SUNKEN })
        .text_color(if selected { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY })
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
        .into()
}

fn field(id: &str, label: &str, value: &Signal<String>, placeholder: &str) -> View {
    text_input(label.to_string(), value.clone())
        .id(id.to_string())
        .placeholder(placeholder.to_string())
        .w(260.)
        .h(theme::CONTROL_HEIGHT_SM + 6.)
        .px(8.)
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::SURFACE_SUNKEN)
        .text_size(theme::TEXT_SM)
        .into()
}

fn flag(id: &str, on: bool, change: impl Fn(bool) + 'static) -> View {
    toggle(id, on, change)
}
