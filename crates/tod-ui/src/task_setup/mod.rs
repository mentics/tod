//! **Setup**, the inspector's section for what is set on one task: its
//! capabilities and their settings, where its files are, its branch and its
//! lifecycle state (`doc/redesign/task-setup.md`). The rules are
//! `tod_core::task_setup`; this shows them, and asks before a change that
//! needs it. Everything reads and writes off the UI thread, and what a change
//! said (a refusal, a question, what it could not do) is shown beside the
//! control that made it.

mod environment;
mod generator;

use crate::{
    files_impact::{self, FilesImpact},
    form::{Choice, action, effort_choices, hint, link, model_choices, named, picker, platform_choices, platforms, says, text_setting},
    live::{FleetAccess, refuse_write},
    settings::jobs,
    shell::settings::toggle,
    theme,
};

use std::rc::Rc;
use tod_core::{
    task::model::LIFECYCLE_STATES,
    task_setup::{self, Change, Plan, Setup, files_summary},
};
use tod_store::{
    fleet::AgentDocs,
    outline::{Capability, DisplayTitle, repos::NodeRepo},
    settings::lifecycle_display_name,
};
use uuid::Uuid;
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch, switch_or_none, text},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::{TaskSpawner, WindowContext};

/// A Settings page the section leads to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Goto {
    Locations,
    /// Each phase's skills, agent and checks, for this task.
    Lifecycle(Uuid),
}

/// What the section needs of the window, one for all inspectors.
#[derive(Clone)]
pub struct TaskSetup {
    access: FleetAccess,
    files: FilesImpact,
    tasks: TaskSpawner,
    /// Whether the section is open, in every inspector alike.
    open: Signal<bool>,
    go: Rc<dyn Fn(Goto)>,
}

type Ids = Rc<dyn Fn(&str) -> String>;

impl TaskSetup {
    pub fn new(cx: &WindowContext, access: FleetAccess, files: FilesImpact, go: impl Fn(Goto) + 'static) -> Self {
        Self { access, files, tasks: cx.tasks.clone(), open: cx.ui.signal(false), go: Rc::new(go) }
    }

    /// The section for `node`. `id` makes an element id of this slot's, and
    /// `changed` moves whenever the data does.
    pub fn section(&self, id: impl Fn(&str) -> String + 'static, node: Uuid, changed: Signal<u64>) -> View {
        let id: Ids = Rc::new(id);
        let (watched, toggled, me, ids) = (self.open.clone(), self.open.clone(), self.clone(), id.clone());
        column()
            .w_full()
            .mt(10.)
            .child(
                button()
                    .id(id("setup"))
                    .accessible_label("Setup: this task's capabilities, files, branch and state")
                    .p(0.)
                    .min_h(0.)
                    .h(20.)
                    .gap(4.)
                    .items_center()
                    .justify_start()
                    .bg(rgba(0))
                    .hover(|style| style.bg(rgba(0)))
                    .child(switch(
                        {
                            let open = self.open.clone();
                            move || open.get()
                        },
                        |open, _| crate::icons::icon(if open { "alt-arrow-down" } else { "alt-arrow-right" }, 11.),
                    ))
                    .child(text("SETUP").text_size(10.).font_weight(500).text_color(tok::TEXT_TERTIARY))
                    .on_click(move || {
                        toggled.update(|open| *open = !*open);
                    }),
            )
            .child(switch_or_none(
                move || watched.get(),
                move |open, _| {
                    let (me, ids, changed) = (me.clone(), ids.clone(), changed.clone());
                    open.then(|| {
                        component(move |cx| {
                            let panel = Panel {
                                window: me,
                                id: ids,
                                node,
                                changed: changed.clone(),
                                nodes: cx.state(Vec::new()),
                                shown: cx.state(None),
                                message: cx.state(Message::default()),
                            };
                            let reader = panel.clone();
                            let follow = cx.runtime().effect(move || {
                                changed.get();
                                reader.reload();
                            });
                            cx.retain(follow);
                            panel.view()
                        })
                    })
                },
            ))
    }
}

/// Which control a message is about, so it is shown there.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum At {
    #[default]
    Top,
    State,
    Capability(Capability),
}

/// A question a change needs answered first.
#[derive(Clone, PartialEq, Debug)]
struct Question {
    title: String,
    intro: String,
    confirm: String,
    then: Change,
}

/// What the last change says.
#[derive(Clone, PartialEq, Debug, Default)]
struct Message {
    at: At,
    /// What is being done; no other change starts meanwhile.
    busy: String,
    error: String,
    notes: String,
    ask: Option<Question>,
}

#[derive(Clone, PartialEq, Debug, Default)]
struct AgentShown {
    /// The task that sets it, when it is not this one.
    from: Option<String>,
    platform: String,
    model: String,
    effort: String,
}

#[derive(Clone, PartialEq, Debug)]
struct FilesShown {
    from: Option<String>,
    place: Option<String>,
    /// The location's name, or why there is none.
    named: String,
    summary: String,
    docs: AgentDocs,
    /// "worktree" or "sandbox", when this task has one of its own.
    made: Option<&'static str>,
}

/// [`Setup`] as the section shows it. Made off the UI thread: where a task's
/// files are is looked up on disk.
#[derive(Clone, PartialEq, Debug)]
struct Shown {
    state: Option<String>,
    on: Vec<Capability>,
    /// On, or its settings come from an ancestor.
    listed: Vec<Capability>,
    agent: Option<AgentShown>,
    files: Option<FilesShown>,
    places: Vec<Choice>,
    branch: String,
    ticket: String,
    pull_request: String,
    more_pull_requests: Vec<String>,
    group: bool,
}

impl Shown {
    fn of(setup: &Setup) -> Self {
        Self {
            state: setup.state.clone(),
            on: setup.capabilities.clone(),
            listed: setup.shown(),
            agent: setup.agent.as_ref().map(|a| AgentShown {
                from: a.inherited.then(|| a.source_title.clone()),
                platform: a.agent.platform.clone().unwrap_or_default(),
                model: a.agent.model.clone().unwrap_or_default(),
                effort: a.agent.effort.clone().unwrap_or_default(),
            }),
            files: setup.files.as_ref().map(|f| FilesShown {
                from: f.inherited.then(|| f.source_title.clone()),
                place: f.place_id.clone(),
                named: match (&f.place_name, &f.place_id) {
                    (Some(name), _) => name.clone(),
                    (None, Some(_)) => "Not set up on this computer".into(),
                    (None, None) => "None chosen".into(),
                },
                summary: files_summary(f, f.inherited),
                docs: f.agent_docs,
                made: f.location.as_ref().or(f.stale_location.as_ref()).map(|l| if l.sandbox().is_some() { "sandbox" } else { "worktree" }),
            }),
            places: setup
                .places
                .iter()
                .map(|place| {
                    let mut detail = place.describe();
                    if let Some(repo) = place.repo() {
                        detail.push_str(&format!(" · {repo}"));
                    }
                    if let Some(missing) = place.incomplete() {
                        detail.push_str(&format!(" · not usable yet: {missing}"));
                    }
                    Choice { key: place.id.clone(), label: place.name.clone(), detail }
                })
                .collect(),
            branch: setup.branch.clone(),
            ticket: setup.ticket.clone(),
            pull_request: setup.pull_requests.first().cloned().unwrap_or_default(),
            more_pull_requests: setup.pull_requests.iter().skip(1).cloned().collect(),
            group: setup.group_by_lifecycle,
        }
    }
}

/// "Claude · opus · high", with what is not set left out.
fn agent_words(agent: &AgentShown) -> String {
    let platform = platforms().into_iter().find(|(key, _)| *key == agent.platform).map_or(agent.platform.clone(), |(_, label)| label.into());
    let words: Vec<_> = [platform, agent.model.clone(), agent.effort.clone()].into_iter().filter(|w| !w.is_empty()).collect();
    if words.is_empty() { "the agent chosen in Settings".into() } else { words.join(" · ") }
}

/// One task's Setup, while it is shown.
#[derive(Clone)]
struct Panel {
    window: TaskSetup,
    id: Ids,
    node: Uuid,
    /// Moves whenever the data does.
    changed: Signal<u64>,
    /// Every other task and list, for the forms that name one; read when one
    /// opens. The key is its id, the detail its slug.
    nodes: Signal<Vec<Choice>>,
    /// None until it was first read.
    shown: Signal<Option<Shown>>,
    message: Signal<Message>,
}

impl Panel {
    /// Run `work` on the store off the UI thread.
    fn run<T: Send + 'static>(
        &self,
        work: impl Fn(&tod_store::fleet::FleetStore, &std::path::Path) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(Result<T, String>) + 'static,
    ) {
        let access = self.window.access.clone();
        jobs::run(&self.window.tasks, move || access.run(|fleet, root| work(fleet, root)), done);
    }

    fn reload(&self) {
        let (node, me) = (self.node, self.clone());
        self.run(
            move |fleet, _| task_setup::load(fleet, node).map(|setup| Shown::of(&setup)),
            move |result| match result {
                Ok(shown) => {
                    if me.shown.with_untracked(|now| now.as_ref() != Some(&shown)) {
                        me.shown.set(Some(shown));
                    }
                }
                Err(error) => me.say(At::Top, |m| m.error = error),
            },
        );
    }

    fn load_nodes(&self) {
        let (node, me) = (self.node, self.clone());
        self.run(
            move |fleet, _| {
                let nodes = fleet.read(|conn| NodeRepo::new(conn).list_all()).map_err(|e| format!("Could not list the tasks: {e:#}"))?;
                Ok(nodes
                    .into_iter()
                    .filter(|n| n.id != node)
                    .map(|n| Choice { key: n.id.to_string(), label: format!("{} ({})", n.display_title(), n.slug), detail: n.slug })
                    .collect::<Vec<_>>())
            },
            move |read| match read {
                Ok(nodes) => {
                    me.nodes.set(nodes);
                }
                Err(error) => me.say(At::Top, |m| m.error = error),
            },
        );
    }

    fn say(&self, at: At, change: impl FnOnce(&mut Message)) {
        let mut message = Message { at, ..Default::default() };
        change(&mut message);
        self.message.set(message);
    }

    fn busy(&self) -> bool {
        self.message.with_untracked(|m| !m.busy.is_empty())
    }

    /// Make `change`, asking first when it needs it.
    fn request(&self, at: At, change: Change) {
        if self.busy() {
            return;
        }
        if let Err(error) = refuse_write("The change") {
            return self.say(at, |m| m.error = error);
        }
        self.say(at, |m| m.busy = "Checking…".into());
        let (node, me) = (self.node, self.clone());
        self.run(
            move |fleet, _| task_setup::plan(fleet, node, change.clone()),
            move |plan| match plan {
                Ok(Plan::Nothing) => me.say(at, |_| {}),
                Ok(Plan::Apply(change)) => me.make(at, change),
                Ok(Plan::Ask(ask)) if ask.affected.is_empty() => me.say(at, |m| {
                    m.ask = Some(Question { title: ask.title, intro: ask.intro, confirm: ask.confirm, then: ask.then });
                }),
                Ok(Plan::Ask(ask)) => {
                    me.say(at, |_| {});
                    let (then, maker) = (ask.then, me.clone());
                    me.window.files.confirm(
                        files_impact::Ask { affected: ask.affected, title: ask.title, intro: ask.intro, confirm: ask.confirm },
                        move || maker.make(at, then),
                    );
                }
                Err(error) => me.say(at, |m| m.error = error),
            },
        );
    }

    fn make(&self, at: At, change: Change) {
        self.say(at, |m| m.busy = "Saving…".into());
        let (node, me) = (self.node, self.clone());
        self.run(
            move |fleet, _| task_setup::apply(fleet, node, &change),
            move |result| {
                match result {
                    Ok(notes) => me.say(at, |m| m.notes = notes.join("\n")),
                    Err(error) => me.say(at, |m| m.error = error),
                }
                me.reload();
            },
        );
    }

    fn id(&self, name: &str) -> String {
        (self.id)(&format!("setup-{name}"))
    }

    /// Something of what is shown, followed. Nothing until it was read.
    fn part<T: 'static>(&self, take: impl Fn(&Shown) -> Option<T> + 'static) -> Box<dyn Fn() -> Option<T>> {
        let shown = self.shown.clone();
        Box::new(move || shown.with(|shown| shown.as_ref().and_then(&take)))
    }

    /// A text of what is shown.
    fn words(&self, take: impl Fn(&Shown) -> String + 'static) -> Box<dyn Fn() -> String> {
        let part = self.part(move |shown| Some(take(shown)));
        Box::new(move || part().unwrap_or_default())
    }

    fn view(&self) -> View {
        let (loading, state) = (self.shown.clone(), self.clone());
        let mut body = column()
            .id(self.id("body"))
            .w_full()
            .gap(8.)
            .pt(4.)
            .child(self.message_view(At::Top))
            .child(switch_or_none(
                move || loading.with(Option::is_none),
                |loading, _| loading.then(|| hint("Reading this task’s setup…")),
            ))
            .child(switch_or_none(self.part(|s| Some(s.state.is_some())), move |has, _| {
                (has == Some(true)).then(|| state.state_view())
            }));
        for cap in Capability::ALL {
            body = body.child(self.capability(cap));
        }
        body
    }

    /// What the last change says, where it was made.
    fn message_view(&self, at: At) -> View {
        let (message, me) = (self.message.clone(), self.clone());
        switch_or_none(
            move || message.with(|m| (m.at == at).then(|| m.clone())),
            move |message, _| {
                let m = message.filter(|m| *m != Message { at, ..Default::default() })?;
                let mut out = column().w_full().gap(4.);
                if !m.busy.is_empty() {
                    out = out.child(hint(m.busy));
                }
                if !m.error.is_empty() {
                    out = out.child(says(me.id("error"), m.error).text_color(tok::DANGER));
                }
                if !m.notes.is_empty() {
                    out = out.child(says(me.id("notes"), m.notes).text_color(tok::WARNING));
                }
                if let Some(ask) = m.ask {
                    let (yes, no) = (me.clone(), me.clone());
                    let then = ask.then.clone();
                    out = out.child(
                        column()
                            .id(me.id("ask"))
                            .w_full()
                            .gap(6.)
                            .p(8.)
                            .rounded(theme::RADIUS_MD)
                            .border(1.)
                            .border_color(tok::BORDER_STRONG)
                            .child(text(ask.title).w_full().text_wrap(true).text_size(theme::TEXT_SM).font_weight(500))
                            .child(says(me.id("ask-intro"), ask.intro))
                            .child(
                                row()
                                    .gap(8.)
                                    .child(action(me.id("confirm"), &ask.confirm, move || yes.make(at, then.clone())))
                                    .child(action(me.id("cancel"), "Cancel", move || no.say(at, |_| {}))),
                            ),
                    );
                }
                Some(out)
            },
        )
    }

    fn state_view(&self) -> View {
        let me = self.clone();
        column()
            .w_full()
            .gap(3.)
            .child(named(
                "Lifecycle state",
                picker(
                    self.id("state"),
                    "Lifecycle state",
                    self.words(|s| s.state.clone().unwrap_or_default()),
                    || LIFECYCLE_STATES.iter().map(|state| Choice::new(*state, lifecycle_display_name(state))).collect(),
                    move |state| me.request(At::State, Change::State(state)),
                ),
            ))
            .child(self.message_view(At::State))
    }

    fn capability(&self, cap: Capability) -> View {
        let key = cap.as_str().replace('_', "-");
        let on = self.part(move |s| Some(s.on.contains(&cap)));
        let (me, settings) = (self.clone(), self.clone());
        column()
            .w_full()
            .gap(4.)
            .child(
                row()
                    .w_full()
                    .gap(10.)
                    .items_center()
                    .child(
                        column()
                            .grow()
                            .min_w(0.)
                            .child(text(cap.label()).text_size(theme::TEXT_SM).font_weight(500))
                            .child(hint(cap.description())),
                    )
                    .child(
                        toggle(&self.id(&key), move || on() == Some(true), move |on| {
                            me.request(At::Capability(cap), if on { Change::Enable(cap) } else { Change::Disable(cap) });
                        })
                        .shrink_0(),
                    ),
            )
            .child(self.message_view(At::Capability(cap)))
            .child(switch_or_none(self.part(move |s| Some((s.listed.contains(&cap), s.on.contains(&cap)))), move |shown, _| {
                let (listed, own) = shown?;
                let view = if listed { settings.settings(cap, own) } else { None };
                view.map(|view| column().w_full().gap(6.).pl(10.).pb(4.).child(view))
            }))
    }

    /// The settings of a capability that is on, or that an ancestor gives.
    fn settings(&self, cap: Capability, own: bool) -> Option<View> {
        match cap {
            Capability::Agent if own => Some(self.agent_view()),
            Capability::Agent => Some(self.inherited_agent()),
            Capability::Files => Some(self.files_view(own)),
            Capability::Ticket => Some(self.ticket_view()),
            Capability::Environment => Some(environment::view(self)),
            Capability::Generator => Some(generator::view(self)),
            Capability::LifecycleConfig => {
                let (go, node) = (self.window.go.clone(), self.node);
                Some(link(
                    self.id("open-lifecycle"),
                    "Skills, agents and checks by phase",
                    "Open this task's phases in Settings".into(),
                    move || go(Goto::Lifecycle(node)),
                ))
            }
            Capability::Groups => {
                let (on, me) = (self.part(|s| Some(s.group)), self.clone());
                Some(
                    row()
                        .w_full()
                        .gap(10.)
                        .items_center()
                        .child(text("Group children by lifecycle state").grow().min_w(0.).text_wrap(true).text_size(theme::TEXT_SM))
                        .child(toggle(&self.id("group-by-lifecycle"), move || on() == Some(true), move |on| {
                            me.request(At::Capability(cap), Change::GroupByLifecycle(on));
                        })),
                )
            }
            Capability::Spec | Capability::Lifecycle | Capability::Tags => None,
        }
    }

    fn inherited_agent(&self) -> View {
        let id = self.id("agent-inherited");
        switch_or_none(self.part(|s| s.agent.clone()), move |agent, _| {
            let agent = agent?;
            Some(says(id.clone(), format!("From {}: {}. Turn Agent on to choose this task’s own.", agent.from.as_deref()?, agent_words(&agent))))
        })
    }

    fn agent_view(&self) -> View {
        const AT: At = At::Capability(Capability::Agent);
        let agent = |take: fn(&AgentShown) -> String| self.words(move |s| s.agent.as_ref().map(take).unwrap_or_default());
        let change = |change: fn(AgentShown, String) -> AgentShown| {
            let me = self.clone();
            move |value: String| {
                let now = me.shown.with_untracked(|s| s.as_ref().and_then(|s| s.agent.clone())).unwrap_or_default();
                let next = change(now, value);
                let set = |text: String| Some(text).filter(|t| !t.is_empty());
                me.request(AT, Change::Agent { platform: set(next.platform), model: set(next.model), effort: set(next.effort) });
            }
        };
        let platform = agent(|a| a.platform.clone());
        let (models, efforts) = (self.part(|s| s.agent.clone()), self.part(|s| s.agent.clone()));
        column()
            .w_full()
            .gap(6.)
            .child(named(
                "Provider",
                picker(
                    self.id("platform"),
                    "Provider",
                    agent(|a| a.platform.clone()),
                    move || platform_choices(&platform(), UNSET),
                    // Another provider has other models and efforts.
                    change(|_, platform| AgentShown { platform, ..Default::default() }),
                ),
            ))
            .child(named(
                "Model",
                picker(
                    self.id("model"),
                    "Model",
                    agent(|a| a.model.clone()),
                    move || models().map(|a| model_choices(&a.platform, &a.model, UNSET)).unwrap_or_default(),
                    change(|now, model| AgentShown { model, ..now }),
                ),
            ))
            .child(named(
                "Effort",
                picker(
                    self.id("effort"),
                    "Effort",
                    agent(|a| a.effort.clone()),
                    move || efforts().map(|a| effort_choices(&a.platform, &a.effort, UNSET)).unwrap_or_default(),
                    change(|now, effort| AgentShown { effort, ..now }),
                ),
            ))
    }

    fn files_view(&self, own: bool) -> View {
        const AT: At = At::Capability(Capability::Files);
        let me = self.clone();
        let mut out = column().w_full().gap(6.);
        if own {
            let (go, places, none) = (self.window.go.clone(), self.part(|s| Some(s.places.clone())), self.part(|s| Some(s.places.is_empty())));
            out = out
                .child(named(
                    "Location",
                    picker(
                        self.id("location"),
                        "Location",
                        // One this computer lacks, or none, says so in the button.
                        self.words(|s| {
                            let files = s.files.as_ref();
                            files
                                .and_then(|f| f.place.clone().filter(|id| s.places.iter().any(|p| p.key == *id)))
                                .or_else(|| files.map(|f| f.named.clone()))
                                .unwrap_or_default()
                        }),
                        move || places().unwrap_or_default(),
                        {
                            let me = me.clone();
                            move |place| me.request(AT, Change::Location(place))
                        },
                    ),
                ))
                .child(switch_or_none(none, |none, _| {
                    (none == Some(true)).then(|| hint("No locations yet. Create one with Manage locations."))
                }))
                .child(link(self.id("manage-locations"), "Manage locations", "Open Locations in Settings".into(), move || go(Goto::Locations)));
        } else {
            let id = self.id("files-inherited");
            out = out.child(switch_or_none(self.part(|s| s.files.clone()), move |files, _| {
                let files = files?;
                Some(says(id.clone(), format!("{}, from {}. Turn Files on to choose this task’s own.", files.named, files.from?)))
            }));
        }
        let (summary, remover) = (self.id("files-summary"), me.clone());
        out = out
            .child(named(
                "This task’s files",
                switch_or_none(self.part(|s| s.files.as_ref().map(|f| f.summary.clone())), move |text, _| Some(says(summary.clone(), text?))),
            ))
            .child(switch_or_none(self.part(|s| s.files.as_ref().and_then(|f| f.made)), move |made, _| {
                let (made, me) = (made?, remover.clone());
                Some(link(
                    me.id("remove-files"),
                    &format!("Remove its {made}…"),
                    format!("Remove this task's {made}; its branch is pushed first"),
                    move || me.request(AT, Change::RemoveFiles),
                ))
            }))
            .child(named(
                "Branch",
                text_setting(self.id("branch"), "Branch", "Named when its files are made", self.words(|s| s.branch.clone()), {
                    let me = me.clone();
                    move |branch| me.request(AT, Change::Branch(branch))
                }),
            ));
        if own {
            out = out.child(named(
                "Agent docs",
                picker(
                    self.id("agent-docs"),
                    "Agent docs",
                    self.words(|s| docs_key(s.files.as_ref().map(|f| f.docs).unwrap_or_default()).into()),
                    || {
                        [AgentDocs::Overlay, AgentDocs::Project]
                            .map(|mode| Choice {
                                key: docs_key(mode).into(),
                                label: docs_key(mode).into(),
                                detail: match mode {
                                    AgentDocs::Overlay => "Agents read tod’s own instructions in place of the project’s.",
                                    AgentDocs::Project => "Agents read the project’s own AGENTS.md and CLAUDE.md.",
                                }
                                .into(),
                            })
                            .to_vec()
                    },
                    move |key| {
                        let mode = if key == docs_key(AgentDocs::Project) { AgentDocs::Project } else { AgentDocs::Overlay };
                        me.request(AT, Change::AgentDocs(mode));
                    },
                ),
            ));
        }
        out
    }

    fn ticket_view(&self) -> View {
        const AT: At = At::Capability(Capability::Ticket);
        let (ticket, pull, more) = (self.clone(), self.clone(), self.id("more-pull-requests"));
        column()
            .w_full()
            .gap(6.)
            .child(named(
                "Ticket",
                text_setting(self.id("ticket-key"), "Ticket", "TOD-123 or a Linear link", self.words(|s| s.ticket.clone()), move |to| {
                    ticket.request(AT, Change::Ticket(to));
                }),
            ))
            // The field edits the id; this is the ticket it names, as a link.
            .child(switch_or_none(self.part(|s| Some(s.ticket.clone())), |ticket, _| {
                ticket.filter(|t| !t.is_empty()).map(|ticket| crate::links::text(ticket).text_size(crate::theme::TEXT_SM).into())
            }))
            .child(named(
                "Pull request",
                text_setting(self.id("pull-request"), "Pull request", "https://github.com/…/pull/1", self.words(|s| s.pull_request.clone()), move |to| {
                    pull.request(AT, Change::PullRequest(to));
                }),
            ))
            // The first link, as one to open; the others below it.
            .child(switch_or_none(self.part(|s| Some(s.pull_request.clone())), |link, _| {
                link.filter(|l| !l.is_empty()).map(|link| crate::links::text(link).text_wrap(true).text_size(crate::theme::TEXT_SM).into())
            }))
            .child(switch_or_none(self.part(|s| Some(s.more_pull_requests.join("\n"))), move |links, _| {
                links.filter(|l| !l.is_empty()).map(|links| says(more.clone(), links))
            }))
    }
}

/// What a value that is not set shows.
const UNSET: &str = "Default";

fn docs_key(mode: AgentDocs) -> &'static str {
    match mode {
        AgentDocs::Overlay => "Overlay",
        AgentDocs::Project => "Project",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::fleet::{NodeAgent, ResolvedAgent};

    #[test]
    fn an_inherited_agent_is_listed_with_the_task_it_comes_from() {
        let mut setup = Setup {
            title: "Child".into(),
            state: Some("active".into()),
            capabilities: vec![Capability::Lifecycle],
            agent: Some(ResolvedAgent {
                source_node_id: "p".into(),
                source_title: "Parent".into(),
                inherited: true,
                agent: NodeAgent { platform: Some("claude".into()), effort: Some("high".into()), ..Default::default() },
            }),
            files: None,
            places: Vec::new(),
            branch: String::new(),
            ticket: String::new(),
            pull_requests: vec!["one".into(), "two".into()],
            group_by_lifecycle: false,
        };
        let shown = Shown::of(&setup);
        let agent = shown.agent.unwrap();
        assert!(shown.listed.contains(&Capability::Agent) && !shown.on.contains(&Capability::Agent));
        assert_eq!((agent.from.as_deref(), agent_words(&agent).as_str()), (Some("Parent"), "Claude · high"));
        assert_eq!((shown.pull_request.as_str(), shown.more_pull_requests), ("one", vec!["two".to_string()]));
        setup.agent.as_mut().unwrap().inherited = false;
        assert_eq!(Shown::of(&setup).agent.unwrap().from, None);
    }
}
