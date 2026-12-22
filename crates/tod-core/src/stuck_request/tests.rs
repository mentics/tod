use super::*;
use std::sync::Arc;
use tod_store::decisions::{DECISION_ANSWERED, NewDecision};
use tod_store::outline::{Capability, CreatePosition};
use tod_store::run_state::{Draft, Phase, RESUMABLE_BY_YOU};

const VALUE: &str = "s3cret-value-never-shown";

struct Fixture {
    fleet: Arc<FleetStore>,
    node: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let root = tod_test_util::scratch_dir(format!("stuck-request-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = Arc::new(FleetStore::open(&root).unwrap());
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        let fixture = Self { fleet, node };
        fixture.outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Node".into(),
        });
        fixture.outline(OutlineMutation::EnableCapabilities {
            node_id: node,
            capabilities: vec![Capability::Spec, Capability::Lifecycle, Capability::Environment],
        });
        fixture
    }

    fn root(&self) -> &Path {
        self.fleet.paths().root()
    }

    fn outline(&self, mutation: OutlineMutation) {
        self.fleet.enqueue_outline(mutation).unwrap();
        self.fleet.writer().flush().unwrap();
    }

    fn ask(&self, decision: NewDecision, protocol: Option<&str>) -> Uuid {
        let asked = self
            .fleet
            .interview(
                "test",
                InterviewCommand::AskDecision {
                    node_id: self.node,
                    conversation_id: None,
                    protocol: protocol.map(str::to_string),
                    decision,
                },
            )
            .unwrap();
        asked["id"].as_str().unwrap().parse().unwrap()
    }

    fn ask_credential(&self) -> Uuid {
        self.ask(
            NewDecision {
                question: environment_request::question("growthbook", "to read the flags"),
                options: environment_request::options(),
                reason: "access".into(),
                ..Default::default()
            },
            Some(environment_request::PROTOCOL),
        )
    }

    /// The request's status, and the option it was last answered with.
    fn answered(&self, id: Uuid) -> (String, Option<i64>) {
        let full = self.fleet.read(|c| DecisionRepo::new(c).get_with_answers(id)).unwrap().unwrap();
        (full.decision.status, full.answers.last().and_then(|a| a.option))
    }

    fn stored(&self) -> Option<String> {
        CredentialStore::from_data_root(self.root())
            .get_named(&tod_store::environment::secret_account(self.node, "growthbook"))
    }

    fn hand_back(&self, status: &str, reason: Option<HandoffReason>, note: Option<&str>) -> Uuid {
        let step_id = Uuid::new_v4();
        self.outline(OutlineMutation::CreatePlanStep {
            step_id: Some(step_id),
            node_id: self.node,
            after_id: None,
            before: false,
            body: format!("Apply the plan ({status}, {step_id})"),
        });
        self.outline(OutlineMutation::UpdatePlanStepStatus {
            step_id,
            status: status.into(),
            note: note.map(str::to_string),
            reason,
        });
        step_id
    }

    fn handoffs(&self) -> Vec<Handoff> {
        self.fleet.read(|c| handoffs(c, &[self.node])).unwrap()
    }

    fn step(&self, id: Uuid) -> PlanStep {
        self.fleet.read(|c| Ok(PlanStepRepo::new(c).get(id)?)).unwrap().unwrap()
    }

    fn recorded_answers(&self) -> String {
        self.fleet.read(|c| Ok(crate::node_context::render_recent_answers(c, self.node, "")?)).unwrap()
    }
}

fn access() -> HandoffReason {
    HandoffReason::Access { needs: "the AWS key".into(), tried: "plan: 403".into() }
}

#[test]
fn saving_stores_the_value_and_answers_without_showing_it() {
    let f = Fixture::new();
    let id = f.ask_credential();
    let shown = credential(&f.fleet, f.root(), id).unwrap();
    assert_eq!((shown.name.as_str(), shown.why.as_str(), shown.already_set), ("growthbook", "to read the flags", false));
    let outcome = save_credential(&f.fleet, f.root(), id, VALUE).unwrap();
    assert_eq!(outcome, Outcome::Answered { warning: None });
    assert_eq!(f.stored().as_deref(), Some(VALUE));
    assert_eq!(f.answered(id), (DECISION_ANSWERED.to_string(), Some(1)));
    assert!(!f.recorded_answers().contains(VALUE));
}

#[test]
fn an_empty_value_answers_nothing() {
    let f = Fixture::new();
    let id = f.ask_credential();
    assert!(save_credential(&f.fleet, f.root(), id, "  \n").is_err());
    assert_eq!(f.answered(id), (DECISION_PENDING.to_string(), None));
    assert_eq!(f.stored(), None);
}

#[test]
fn retry_waits_until_the_value_is_there() {
    let f = Fixture::new();
    let id = f.ask_credential();
    assert!(matches!(retry_credential(&f.fleet, f.root(), id).unwrap(), Outcome::StillUnset(_)));
    assert_eq!(f.answered(id).0, DECISION_PENDING);
    let mut entry = Entry::secret("growthbook");
    entry.hosts = vec!["example.invalid".into()];
    f.outline(OutlineMutation::SetNodeEnvironment { node_id: f.node, entries: vec![entry] });
    CredentialStore::from_data_root(f.root())
        .set_named(&tod_store::environment::secret_account(f.node, "growthbook"), VALUE)
        .unwrap();
    assert!(credential(&f.fleet, f.root(), id).unwrap().already_set);
    assert_eq!(retry_credential(&f.fleet, f.root(), id).unwrap(), Outcome::Answered { warning: None });
    assert_eq!(f.answered(id), (DECISION_ANSWERED.to_string(), Some(1)));
}

#[test]
fn declining_answers_and_a_second_answer_is_refused() {
    let f = Fixture::new();
    let id = f.ask_credential();
    decline_credential(&f.fleet, id).unwrap();
    assert_eq!(f.answered(id), (DECISION_ANSWERED.to_string(), Some(2)));
    let late = save_credential(&f.fleet, f.root(), id, VALUE).unwrap_err().to_string();
    assert!(late.contains("no longer waiting"), "{late}");
    assert_eq!(f.stored(), None, "a refused save stores nothing");
}

#[test]
fn an_ordinary_decision_is_not_a_credential_request() {
    let f = Fixture::new();
    let id = f.ask(NewDecision { question: "Which?".into(), options: vec!["a".into()], ..Default::default() }, None);
    assert!(decline_credential(&f.fleet, id).is_err());
    assert_eq!(f.answered(id).0, DECISION_PENDING);
}

#[test]
fn a_blocked_step_is_retried_and_the_answer_reaches_the_next_session() {
    let f = Fixture::new();
    let id = f.hand_back("blocked", Some(access()), Some("ask ops"));
    let waiting = f.handoffs();
    assert_eq!(waiting.len(), 1);
    let asked = &waiting[0].question;
    assert!(asked.starts_with("Apply the plan"), "{asked}");
    assert!(asked.ends_with("\n\nIt needs: the AWS key\n\nThe agent tried: plan: 403\n\nask ops"), "{asked}");
    answer_handoff(&f.fleet, id, "Retry").unwrap();
    let step = f.step(id);
    assert_eq!((step.status.as_str(), step.reason), (STATUS_IN_PROGRESS, None));
    assert!(f.handoffs().is_empty());
    assert!(f.recorded_answers().contains("the access it needed is in place now"));
    assert!(answer_handoff(&f.fleet, id, "Retry").unwrap_err().to_string().contains("no longer waiting"));
}

#[test]
fn a_choice_and_a_conflict_offer_their_own_answers() {
    let f = Fixture::new();
    let (kept, other) = (Uuid::new_v4(), Uuid::new_v4());
    let choose = f.hand_back("partial", Some(HandoffReason::Decision { options: vec!["Drop it".into(), "Keep it".into()] }), None);
    let conflict = f.hand_back("blocked", Some(HandoffReason::Conflict { obligations: vec![kept, other] }), None);
    let labels: Vec<Vec<String>> =
        f.handoffs().iter().map(|h| h.choices.iter().map(|c| c.label.clone()).collect()).collect();
    assert_eq!(labels.len(), 2);
    assert!(labels.contains(&vec!["Drop it".to_string(), "Keep it".to_string()]));
    let keep = format!("Keep {}", short_id(kept));
    assert!(labels.contains(&vec![keep.clone(), format!("Keep {}", short_id(other))]));
    assert!(answer_handoff(&f.fleet, choose, "Something else").is_err(), "an answer it does not offer");
    assert_eq!(f.step(choose).status, "partial");
    answer_handoff(&f.fleet, choose, "Keep it").unwrap();
    answer_handoff(&f.fleet, conflict, &keep).unwrap();
    let told = f.recorded_answers();
    assert!(told.contains("go with \"Keep it\""), "{told}");
    assert!(told.contains(&format!("keep obligation [{}]", short_id(kept))), "{told}");
}

#[test]
fn a_step_held_up_by_a_pending_request_is_not_asked_apart() {
    let f = Fixture::new();
    let id = f.hand_back("blocked", None, None);
    f.ask(NewDecision { question: "Which?".into(), blocks: vec![id], ..Default::default() }, None);
    assert!(f.handoffs().is_empty());
}

/// The answer is what the daemon resumes a run waiting on a request from.
#[test]
fn a_run_waiting_on_the_step_goes_on_once_it_is_answered() {
    let f = Fixture::new();
    let id = f.hand_back("blocked", Some(access()), None);
    let draft = Draft {
        phase: Phase::Waiting,
        reason_kind: crate::run_state::kind::REQUEST.into(),
        reason_text: "waits".into(),
        resumable_by: RESUMABLE_BY_YOU.into(),
    };
    crate::run_state::record(&f.fleet, f.node, draft, "local").unwrap();
    assert!(crate::run_state::stale_request_waits(&f.fleet).unwrap().is_empty());
    answer_handoff(&f.fleet, id, "Retry").unwrap();
    assert_eq!(crate::run_state::stale_request_waits(&f.fleet).unwrap().len(), 1);
}
