//! Improvement proposals under the Workflows settings page (REQ-LIFECYCLE-04):
//! cite the lessons recorded against the open workflow, say why it should
//! change, replay the draft over a recorded run, and see the proposal close
//! when a revision is published. The rules are `tod_core::lifecycle::workflow::proposal`.

use tod_core::lifecycle::workflow::proposal::{Candidate, Proposal};
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    reactive::{Runtime, Signal},
};
use zgx_desktop::WindowContext;

use crate::{BACKGROUND, MUTED, PANEL, control};

#[derive(Clone, Debug)]
pub enum Command {
    Load,
    Propose { lessons: Vec<Uuid>, reason: String },
    Replay(String),
    Decline(String),
}

#[derive(Clone)]
pub struct Panel {
    /// The workflow the editor has open.
    pub workflow: Signal<String>,
    pub proposals: Signal<Vec<Proposal>>,
    pub candidates: Signal<Vec<Candidate>>,
    /// A published proposal's measurement against its cohort, by proposal id.
    pub measurements: Signal<std::collections::BTreeMap<String, String>>,
    chosen: Signal<Vec<Uuid>>,
    reason: Signal<String>,
    pub notice: Signal<String>,
    pub busy: Signal<bool>,
    open: Signal<bool>,
}

impl Panel {
    pub fn new(cx: &WindowContext) -> Self {
        Self::in_runtime(&cx.ui.runtime)
    }

    fn in_runtime(runtime: &Runtime) -> Self {
        Self {
            workflow: runtime.signal(String::new()),
            proposals: runtime.signal(Vec::new()),
            candidates: runtime.signal(Vec::new()),
            measurements: runtime.signal(Default::default()),
            chosen: runtime.signal(Vec::new()),
            reason: runtime.signal(String::new()),
            notice: runtime.signal(String::new()),
            busy: runtime.signal(false),
            open: runtime.signal(false),
        }
    }

    /// What a finished command returned.
    pub fn accept(
        &self,
        proposals: Vec<Proposal>,
        candidates: Vec<Candidate>,
        measurements: std::collections::BTreeMap<String, String>,
        notice: String,
    ) {
        self.measurements.set(measurements);
        self.chosen.update(|chosen| chosen.retain(|id| candidates.iter().any(|c| c.id == *id)));
        self.proposals.set(proposals);
        self.candidates.set(candidates);
        self.notice.set(notice);
    }

    pub fn view(&self, dispatch: impl Fn(Command) + 'static) -> View {
        let dispatch = std::rc::Rc::new(dispatch);
        let panel = self.clone();
        let header = {
            let (open, proposals) = (self.open.clone(), self.proposals.clone());
            let toggle = self.open.clone();
            row().w_full().gap(10.).items_center().child(
                button().id("workflow-proposals-toggle").h(30.).px(10.).rounded(5.).bg(PANEL)
                    .on_click(move || { toggle.update(|open| *open = !*open); }).child(
                    text_signal(move || {
                        let waiting = proposals.with(|all| all.iter().filter(|p| p.status == "open").count());
                        format!("{} Improvement proposals · {waiting} open", if open.get() { "▾" } else { "▸" })
                    }),
                ),
            )
        };
        column().w_full().gap(8.).child(header).child(switch(
            {
                let panel = panel.clone();
                move || {
                    (
                        panel.open.get(),
                        panel.workflow.get(),
                        panel.proposals.get(),
                        panel.measurements.get(),
                        panel.candidates.get(),
                        panel.chosen.get(),
                        panel.busy.get(),
                    )
                }
            },
            move |(open, workflow, proposals, measurements, candidates, chosen, busy), _| {
                if !open {
                    return column();
                }
                if workflow.is_empty() {
                    return column().child(hint("Save the workflow first: a proposal improves a saved one."));
                }
                let mut body = column().w_full().gap(8.).p(8.).rounded(6.).bg(BACKGROUND);
                for proposal in &proposals {
                    body = body.child(proposal_row(proposal, measurements.get(&proposal.id).map(String::as_str), busy, dispatch.clone()));
                }
                if proposals.is_empty() {
                    body = body.child(hint("No proposals for this workflow yet."));
                }
                body = body.child(hint(if candidates.is_empty() {
                    "Record a lesson on a node, route, source or prompt from a run to cite it here."
                } else {
                    "Cite the lessons that prompted the change, then say why."
                }));
                for candidate in &candidates {
                    let id = candidate.id;
                    let picked = chosen.contains(&id);
                    let state = panel.clone();
                    body = body.child(
                        row().w_full().gap(8.).items_start().child(
                            control(if picked { "✓" } else { "·" })
                                .id(format!("proposal-lesson-{id}"))
                                .on_click(move || {
                                    state.chosen.update(|chosen| {
                                        if let Some(at) = chosen.iter().position(|c| *c == id) {
                                            chosen.remove(at);
                                        } else {
                                            chosen.push(id);
                                        }
                                    });
                                }),
                        ).child(
                            column().grow().min_w(0.).child(
                                text(first_line(&candidate.summary)).text_wrap(true).selectable(true),
                            ).child(hint(candidate.target.clone()).selectable(true)),
                        ),
                    );
                }
                if !candidates.is_empty() {
                    let (send, state) = (dispatch.clone(), panel.clone());
                    body = body
                        .child(
                            text_input("Why should the workflow change?", panel.reason.clone())
                                .id("proposal-reason")
                                .w_full()
                                .h(30.)
                                .px(7.)
                                .rounded(5.)
                                .bg(PANEL),
                        )
                        .child(control("Propose change").id("proposal-create").on_click(move || {
                            send(Command::Propose {
                                lessons: state.chosen.get(),
                                reason: state.reason.get(),
                            })
                        }));
                }
                body
            },
        ))
        .child(text_signal({
            let (notice, busy) = (self.notice.clone(), self.busy.clone());
            move || if busy.get() { "Working…".into() } else { notice.get() }
        })
        .text_wrap(true)
        .text_color(MUTED)
        .selectable(true))
        .into()
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_string()
}

fn hint(title: impl Into<String>) -> View {
    text(title.into()).text_size(12.).text_wrap(true).text_color(MUTED)
}

fn proposal_row(proposal: &Proposal, measured: Option<&str>, busy: bool, dispatch: std::rc::Rc<dyn Fn(Command)>) -> View {
    let id = proposal.id.clone();
    let status = match (proposal.status.as_str(), proposal.published_revision) {
        ("published", Some(revision)) => format!("Published as revision {revision}"),
        ("published", None) => "Published".into(),
        ("declined", _) => "Declined".into(),
        _ => "Open".into(),
    };
    let mut details = column().grow().min_w(0.).gap(3.).child(
        text(proposal.reason.clone()).text_wrap(true).selectable(true),
    ).child(hint(format!(
        "{status} · based on revision {} · {} lesson(s) · affects {} workflow(s)",
        proposal.base_revision,
        proposal.lessons.len(),
        proposal.affects.len()
    )).selectable(true));
    if let Some(replay) = &proposal.replay {
        let count = |key: &str| replay.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
        details = details.child(hint(format!(
            "Replay of the draft over a recorded run: {} visit(s), {} changed, {} need fresh evidence, {} skipped",
            count("visits"),
            count("changed"),
            count("unknown"),
            count("skipped")
        )).selectable(true));
    }
    if let Some(measured) = measured {
        details = details.child(
            column().gap(2.).child(hint("Measured against its cohort (the runs of the revision it was published as, next to the runs of the one it was based on)"))
                .child(text(measured.to_string()).text_size(12.).text_wrap(true).selectable(true)).id(format!("proposal-measure-{id}")),
        );
    }
    let mut actions = row().gap(6.);
    if proposal.status == "open" && !busy {
        let (replay, decline) = (dispatch.clone(), dispatch);
        let (a, b) = (id.clone(), id.clone());
        actions = actions
            .child(control("Replay").id(format!("proposal-replay-{id}")).on_click(move || replay(Command::Replay(a.clone()))))
            .child(control("Decline").id(format!("proposal-decline-{id}")).on_click(move || decline(Command::Decline(b.clone()))));
    }
    row().w_full().gap(8.).items_start().child(details).child(actions).into()
}
