use super::*;
use std::path::PathBuf;
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_AGENT, ACTOR_USER};
use tod_store::outline::CreatePosition;
use tod_store::review::{FINDING_OUT_OF_SCOPE, NewFinding};
use tod_store::verification::VerdictHow;

struct Bench {
    store: FleetStore,
    node: Uuid,
    _root: PathBuf,
}

impl Bench {
    fn new() -> Self {
        let root = tod_test_util::scratch_dir("tod-work");
        let store = FleetStore::open(&root).unwrap();
        store.enqueue_outline(OutlineMutation::CreateList { slug: "work".into(), title: "Work".into() }).unwrap();
        store.writer().flush().unwrap();
        let list_id = store.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        let bench = Self { store, node, _root: root };
        bench.agent(outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Trace failed webhooks".into(),
        }));
        bench.agent(outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Spec] }));
        bench
    }

    fn agent(&self, command: InterviewCommand) {
        self.store.interview(ACTOR_AGENT, command).unwrap();
    }

    fn user(&self, command: InterviewCommand) {
        self.store.interview(ACTOR_USER, command).unwrap();
    }

    fn work(&self) -> Work {
        self.store.read(|conn| load(conn, self.node)).unwrap()
    }

    /// The agent writes an obligation, as an agent's.
    fn obligation(&self, kind: &str, section: &str, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        let at = NewObligation { kind: kind.into(), phase: PHASE_REQUIREMENTS.into(), section: None, after: None };
        self.agent(self.work().add_obligation(self.node, id, &at, section, body).unwrap());
        id
    }

    fn step(&self, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.agent(self.work().add_step(self.node, id, None, body).unwrap());
        id
    }

    fn verify(&self, obligation_id: Uuid, method: &str) {
        self.agent(InterviewCommand::RecordObligationVerdict {
            node_id: self.node,
            obligation_id,
            conversation_id: None,
            status: "verified".into(),
            evidence: "Sent a webhook and read the trace".into(),
            method: VerdictHow::method(method).method,
            ran: None,
        });
    }

    fn finding(&self, importance: &str, complexity: &str, summary: &str) -> Uuid {
        self.agent(InterviewCommand::AddReviewFinding {
            node_id: self.node,
            conversation_id: None,
            finding: NewFinding::scored(importance, "medium", complexity, summary),
        });
        self.work().findings.iter().find(|f| f.summary == summary).unwrap().id
    }

    /// The user's edit is one step: undoing it puts back exactly what was
    /// there, and doing it again gives exactly what it made.
    fn undoable(&self, label: &str, edit: impl FnOnce(&Work) -> InterviewCommand) -> Work {
        let before = self.work();
        self.user(edit(&before));
        let after = self.work();
        assert_ne!(before, after, "{label} changes something");
        assert_eq!(self.store.undo_last().unwrap().as_deref(), Some(label));
        assert_eq!(same(self.work()), same(before.clone()), "undoing {label}");
        assert_eq!(self.store.redo_last().unwrap().as_deref(), Some(label));
        assert_eq!(same(self.work()), same(after.clone()), "redoing {label}");
        after
    }
}

/// `work` without when its rows were last written, which undo moves on.
fn same(mut work: Work) -> Work {
    for finding in &mut work.findings {
        finding.updated_at = 0;
    }
    work
}

fn bodies(work: &Work) -> Vec<&str> {
    work.obligations.iter().map(|l| l.obligation.body.as_str()).collect()
}

fn step_bodies(work: &Work) -> Vec<&str> {
    work.steps.iter().map(|l| l.step.body.as_str()).collect()
}

#[test]
fn obligations_read_by_kind_then_section_with_who_stands_behind_them() {
    let bench = Bench::new();
    bench.obligation(KIND_CONSTRAINT, "", "Never drop an event");
    let a = bench.obligation(KIND_REQUIREMENT, "Trace", "Shows every retry");
    bench.obligation(KIND_REQUIREMENT, "Export", "Exports a trace");
    let c = bench.obligation(KIND_REQUIREMENT, "Trace", "Shows the backoff");
    bench.verify(a, "static");
    bench.verify(c, "live");
    let work = bench.work();
    assert!(work.editable);
    assert_eq!(bodies(&work), ["Shows every retry", "Shows the backoff", "Exports a trace", "Never drop an event"]);
    let line = |id| work.obligation(id).unwrap();
    assert_eq!(line(a).standing(), "verified · static (not accepted: needs a live check)");
    assert!(line(a).alarming());
    assert_eq!(line(c).standing(), "verified · live");
    assert!(!line(c).alarming());
    assert_eq!(line(c).authority(), None);
    assert!(line(c).can_approve());
    assert_eq!(group_label(&work.obligations[3].obligation), "Constraints");
}

#[test]
fn every_obligation_edit_is_one_step_to_undo() {
    let bench = Bench::new();
    let a = bench.obligation(KIND_REQUIREMENT, "Trace", "Shows every retry");
    let b = bench.obligation(KIND_REQUIREMENT, "Export", "Exports a trace");
    bench.verify(a, "live");
    let added = Uuid::new_v4();
    let node = bench.node;
    let work = bench.undoable("Added obligation", |w| {
        let at = w.new_obligation(None, Some(a));
        assert_eq!((at.section.as_deref(), at.after), (Some("Trace"), Some(a)));
        w.add_obligation(node, added, &at, "Trace", "  Names the endpoint ").unwrap()
    });
    assert_eq!(bodies(&work), ["Shows every retry", "Names the endpoint", "Exports a trace"]);
    assert_eq!(work.obligation(added).unwrap().authority(), Some("yours"));

    let work = bench.undoable("Approved obligation", |w| w.approve_obligation(a).unwrap().unwrap());
    assert_eq!(work.obligation(a).unwrap().authority(), Some("approved"));
    assert!(work.approve_obligation(a).unwrap().is_none(), "already stood behind");

    let work = bench.undoable("Updated obligation", |w| w.edit_obligation(b, "Files", "Exports a trace as JSON").unwrap().unwrap());
    let line = work.obligation(b).unwrap();
    assert_eq!((line.obligation.section.as_deref(), line.authority()), (Some("Files"), Some("yours")));
    assert!(work.edit_obligation(b, "Files", " Exports a trace as JSON ").unwrap().is_none(), "nothing changed");
    assert!(work.edit_obligation(b, "Files", "  ").unwrap_err().contains("cannot be empty"));

    let work = bench.undoable("Deleted obligation", |w| w.delete_obligation(a).unwrap());
    assert_eq!(bodies(&work), ["Names the endpoint", "Exports a trace as JSON"]);
    bench.store.undo_last().unwrap().expect("undone");
    assert_eq!(bench.work().obligation(a).unwrap().standing(), "verified · live", "its verdict is back with it");
}

#[test]
fn an_obligation_moves_through_its_sections_and_stops_at_the_ends() {
    let bench = Bench::new();
    let a = bench.obligation(KIND_REQUIREMENT, "Trace", "One");
    let b = bench.obligation(KIND_REQUIREMENT, "Trace", "Two");
    bench.obligation(KIND_REQUIREMENT, "Export", "Three");
    bench.obligation(KIND_CONSTRAINT, "", "Four");
    let work = bench.undoable("Moved obligation", |w| w.move_obligation(b, true).unwrap().unwrap());
    assert_eq!(bodies(&work), ["Two", "One", "Three", "Four"]);
    assert!(work.move_obligation(b, true).unwrap().is_none());
    let work = bench.undoable("Moved obligation", |w| w.move_obligation(a, false).unwrap().unwrap());
    assert_eq!(work.obligation(a).unwrap().obligation.section.as_deref(), Some("Export"), "over the edge into the next section");
    assert_eq!(bodies(&work), ["Two", "One", "Three", "Four"]);
    let work = bench.undoable("Moved obligation", |w| w.move_obligation(a, false).unwrap().unwrap());
    assert_eq!(bodies(&work), ["Two", "Three", "One", "Four"]);
    assert!(work.move_obligation(a, false).unwrap().is_none(), "a requirement never lands among the constraints");
}

#[test]
fn every_plan_step_edit_is_one_step_to_undo() {
    let bench = Bench::new();
    let owed = bench.obligation(KIND_REQUIREMENT, "", "Shows every retry");
    let first = bench.step("Record the attempt");
    let second = bench.step("Show it in the trace");
    bench.agent(outline(OutlineMutation::AddPlanStepDependency { step_id: second, depends_on_step_id: first }));
    bench.agent(outline(OutlineMutation::LinkPlanStepObligation { step_id: second, obligation_id: owed }));
    let work = bench.work();
    assert_eq!(work.obligation(owed).unwrap().status, "planned");
    assert_eq!(work.step_links(work.step(second).unwrap()), ["After step 1".to_string(), format!("Satisfies {}", short_id(owed))]);

    let node = bench.node;
    let work = bench.undoable("Added plan step", |w| w.add_step(node, Uuid::new_v4(), Some(first), "Write the test").unwrap());
    assert_eq!(step_bodies(&work), ["Record the attempt", "Write the test", "Show it in the trace"]);
    let work = bench.undoable("Updated plan step", |w| w.edit_step(first, "Record each attempt").unwrap().unwrap());
    assert!(work.edit_step(first, "Record each attempt").unwrap().is_none());
    assert!(work.edit_step(first, "").is_err());
    let work = bench.undoable("Moved plan step", |w| w.move_step(second, true).unwrap().unwrap());
    assert_eq!(step_bodies(&work), ["Record each attempt", "Show it in the trace", "Write the test"]);
    assert!(work.move_step(first, true).unwrap().is_none());
    let work = bench.undoable("Updated plan step", |w| w.set_step_status(first, "in_progress").unwrap().unwrap());
    assert!(work.set_step_status(first, "in_progress").unwrap().is_none());
    let work = bench.undoable("Deleted plan step", |w| w.delete_step(second).unwrap());
    assert_eq!(work.obligation(owed).unwrap().status, "not planned");
    bench.store.undo_last().unwrap().expect("undone");
    assert_eq!(bench.work().step_links(bench.work().step(second).unwrap()).len(), 2, "its links are back with it");
}

#[test]
fn a_steps_note_stays_only_while_it_is_left_for_the_user() {
    let bench = Bench::new();
    let step = bench.step("Rotate the key");
    bench.agent(outline(OutlineMutation::UpdatePlanStepStatus {
        step_id: step,
        status: "blocked".into(),
        note: Some("Needs the vault".into()),
        reason: None,
    }));
    bench.user(bench.work().set_step_status(step, "partial").unwrap().unwrap());
    assert_eq!(bench.work().step(step).unwrap().step.note.as_deref(), Some("Needs the vault"));
    let work = bench.undoable("Updated plan step", |w| w.set_step_status(step, "ready").unwrap().unwrap());
    assert_eq!(work.step(step).unwrap().step.note, None);
}

#[test]
fn findings_are_answered_and_scored_and_each_is_one_step_to_undo() {
    let bench = Bench::new();
    let id = bench.finding("minor", "simple", "The retry is logged twice");
    let work = bench.undoable("Marked a finding out of scope", |w| w.answer_finding(id, FINDING_OUT_OF_SCOPE).unwrap().unwrap());
    assert!(work.answer_finding(id, FINDING_OUT_OF_SCOPE).unwrap().is_none());
    bench.undoable("Marked a finding open", |w| w.answer_finding(id, FINDING_OPEN).unwrap().unwrap());
    let work = bench.undoable("Scored a finding", |w| w.next_score(id, Score::Complexity).unwrap());
    assert_eq!(work.finding(id).unwrap().complexity, "involved");
    assert_eq!(work.finding(id).unwrap().importance, "minor", "the other scores stay");
}

#[test]
fn a_finding_offers_the_users_answers_but_the_one_it_has() {
    let labels = |status: &str| finding_choices(status).into_iter().map(|c| c.1).collect::<Vec<_>>();
    assert!(labels(FINDING_LEFT).contains(&"Reopen (it will block)".to_string()));
    assert!(labels(FINDING_OUT_OF_SCOPE).contains(&"Reopen".to_string()));
    assert!(!labels(FINDING_OUT_OF_SCOPE).contains(&"Out of scope".to_string()));
    assert!(labels(FINDING_OPEN).contains(&"Out of scope".to_string()));
    assert_eq!(Work::step_choices("ready").len(), PLAN_STEP_STATUSES.len() - 1);
    assert_eq!(Score::Importance.next("nit"), "blocker", "round again");
    assert_eq!(Score::Impact.next("unheard of"), IMPACTS[0]);
}

#[test]
fn a_product_obligation_is_shown_but_not_edited_here() {
    let bench = Bench::new();
    let id = bench.obligation(KIND_REQUIREMENT, "", "Shows every retry");
    let mut work = bench.work();
    let mut line = work.obligations.remove(0);
    line.product = Some("Webhooks".into());
    work.chosen.push(line);
    assert!(!work.obligation(id).unwrap().can_approve());
    assert_eq!(work.delete_obligation(id).unwrap_err(), "This obligation belongs to Webhooks. Edit it there.");
    assert!(work.edit_obligation(id, "", "Else").is_err());
    assert!(work.move_obligation(id, true).is_err());
}
