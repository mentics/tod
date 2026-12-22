//! What `--smoke-test` runs on. None of it is shown to a user.
//!
//! The data is a scratch data root, made fresh for the run and removed when it
//! ends, seeded through `tod_store` (the store APIs the app and `tod-cli` use)
//! and read back through the app's own loaders (`live::Backend`). The writes
//! the smoke test makes never reach a store: they go to the recorders below,
//! which only log what they are asked (the saved collections' writer, the
//! inspector's tags and links, the improvement, draft and Shepherd ops).

use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, OnceLock},
};

use tod_store::{
    brief_diagram::{Diagram, Link as DiagramLink, Part},
    decisions::{EvidenceRef, NewDecision, OptionMove},
    fleet::FleetStore,
    interview::{ACTOR_AGENT, InterviewCommand, PHASE_REQUIREMENTS},
    outline::{Capability, CreatePosition, KIND_REQUIREMENT, OutlineMutation},
};
use uuid::Uuid;

use crate::collection::{
    InspectorStore, Job, LinkRequest, Taxonomy,
    draft::{Draft, Drafts, Reviewer},
    improve::Ops,
    shepherd::{Act, Board, ShepherdOps},
};

type Error = Box<dyn std::error::Error>;

// The seeded items, by name.
pub const PARENT: &str = "Parent task";
pub const CHILD_A: &str = "Child task A";
pub const GRANDCHILD: &str = "Grandchild task";
pub const CHILD_B: &str = "Child task B";
pub const CHILD_C: &str = "Child task C";
pub const SPEC_1: &str = "Spec item 1";
pub const SPEC_2: &str = "Spec item 2";
pub const SPEC_3: &str = "Spec item 3";

/// The tags the seeded items carry. The first two are the collection's default
/// tag and a tag the shipped relationship starters give a tag effect.
/// The long conversation `--seed-smoke-root` seeds on `CHILD_A`: its number of
/// messages, and the one a lesson was captured at.
pub const CONVERSATION_TURNS: i64 = 40;
pub const LESSON_TURN: i64 = 31;
pub const TAGS: [&str; 3] = ["Design", "Keyboard-first", "Specification"];

static SEEDED: OnceLock<BTreeMap<String, String>> = OnceLock::new();

/// The id the store gave the seeded item named `name`.
pub fn id(name: &str) -> Arc<str> {
    SEEDED
        .get()
        .and_then(|ids| ids.get(name))
        .unwrap_or_else(|| panic!("{name} was not seeded in this run"))
        .as_str()
        .into()
}

/// A scratch directory, removed when this is dropped, even after a failure.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("tod-ui-smoke-{}-{}", std::process::id(), Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("tod: could not remove the smoke test's scratch directory {}: {error}", self.0.display());
        }
    }
}

/// Seed the smoke test's items and its one pending decision into `root`, an
/// empty directory. Returns each item's id by name.
pub fn seed(root: &Path) -> Result<BTreeMap<String, String>, Error> {
    enum Kind {
        Node,
        Spec,
        Task,
    }
    // (name, parent, kind, tags, lifecycle state)
    let plan: [(&str, Option<&str>, Kind, &[&str], Option<&str>); 8] = [
        (PARENT, None, Kind::Node, &["Design", "Keyboard-first"], None),
        (CHILD_A, Some(PARENT), Kind::Task, &["Design"], Some("active")),
        (GRANDCHILD, Some(CHILD_A), Kind::Task, &["Design"], Some("review")),
        (CHILD_B, Some(PARENT), Kind::Task, &["Design"], Some("design")),
        (CHILD_C, Some(PARENT), Kind::Task, &["Design"], Some("proposed")),
        (SPEC_1, Some(PARENT), Kind::Spec, &["Design", "Specification"], None),
        (SPEC_2, Some(PARENT), Kind::Spec, &["Design", "Specification"], None),
        (SPEC_3, Some(PARENT), Kind::Spec, &["Design", "Specification"], None),
    ];
    let enqueue = |fleet: &FleetStore, mutation: OutlineMutation| -> Result<(), Error> {
        fleet.enqueue_outline(mutation).map_err(|error| format!("Could not seed the smoke data. {error:#}"))?;
        Ok(())
    };
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let decision_id = {
        let fleet = FleetStore::open(root).map_err(|error| format!("Could not open the scratch data root. {error}"))?;
        enqueue(&fleet, OutlineMutation::CreateList { slug: "smoke-outline".into(), title: "Smoke outline".into() })?;
        fleet.writer().flush()?;
        let list_id = fleet
            .list_outline_lists()?
            .first()
            .map(|list| list.id)
            .ok_or("the seeded outline was not made")?;
        for (name, parent, kind, tags, state) in plan {
            let node = Uuid::new_v4();
            let parent_id = parent.map(|parent| ids[parent].parse::<Uuid>()).transpose()?;
            enqueue(
                &fleet,
                OutlineMutation::CreateNode {
                    node_id: Some(node),
                    list_id,
                    parent_id,
                    anchor_id: None,
                    position: if parent_id.is_some() { CreatePosition::Child } else { CreatePosition::Below },
                    title: name.into(),
                },
            )?;
            let mut capabilities = vec![Capability::Tags];
            match kind {
                Kind::Node => {}
                Kind::Spec => capabilities.push(Capability::Spec),
                // A task holds requirements, so it has the Spec capability too.
                Kind::Task => capabilities.extend([Capability::Spec, Capability::Lifecycle, Capability::Agent]),
            }
            enqueue(&fleet, OutlineMutation::EnableCapabilities { node_id: node, capabilities })?;
            // Each write is checked against what the store holds, so the node
            // and its capabilities are committed before they are used.
            fleet.writer().flush()?;
            enqueue(&fleet, OutlineMutation::SetNodeTags { node_id: node, tags: tags.iter().map(|tag| tag.to_string()).collect() })?;
            if let Some(state) = state {
                enqueue(&fleet, OutlineMutation::SetLifecycle { node_id: node, state: state.into() })?;
            }
            fleet.writer().flush()?;
            ids.insert(name.to_string(), node.to_string());
        }
        // The one request waiting on the user: it cites a requirement of its
        // task, and its second option sends the task back to design.
        let task: Uuid = ids[GRANDCHILD].parse()?;
        let requirement = Uuid::new_v4();
        enqueue(
            &fleet,
            OutlineMutation::CreateObligation {
                obligation_id: Some(requirement),
                node_id: task,
                kind: KIND_REQUIREMENT.into(),
                after_id: None,
                before: false,
                section: None,
                body: "The item keeps working after an edit is cancelled".into(),
                phase: PHASE_REQUIREMENTS.into(),
            },
        )?;
        fleet.writer().flush()?;
        let asked = fleet
            .interview(
                ACTOR_AGENT,
                InterviewCommand::AskDecision {
                    node_id: task,
                    conversation_id: None,
                    protocol: Some("implementation".into()),
                    decision: NewDecision {
                        question: "Should the change apply to the whole group or only to this item?".into(),
                        options: vec!["Only this item".into(), "The whole group, with every other task under the same parent and everything that depends on them, so that one answer settles the lot at once".into()],
                        evidence: vec![EvidenceRef { kind: "obligation".into(), id: requirement }],
                        moves: vec![OptionMove { option: 2, to: "design".into(), asked_in: None }],
                        ..Default::default()
                    },
                },
            )
            .map_err(|error| format!("Could not seed the pending decision. {error:#}"))?;
        fleet.writer().flush()?;
        // Two notices `tod-agentd` would have made: the decision above, and an incident.
        let notice = |key: &str, kind: &str, node: Option<Uuid>, subject: &str, wanted: &str| tod_store::machine_settings::NewNotice {
            key: key.into(),
            kind: kind.into(),
            node,
            subject: subject.into(),
            wanted: wanted.into(),
            matter: String::new(),
            at: tod_store::outline::now_ms(),
        };
        fleet
            .interview(
                tod_store::machine_settings::ACTOR_DAEMON,
                InterviewCommand::MachineSettings(tod_store::machine_settings::Op::AddNotices {
                    notices: vec![
                        notice("decision:smoke:1", "decision", Some(task), GRANDCHILD, "A decision needs you"),
                        notice("incident:smoke", "incident", None, "Linear is down", "A service or sign-in is down"),
                    ],
                }),
            )
            .map_err(|error| format!("Could not seed the notices. {error:#}"))?;
        asked["id"].as_str().ok_or("the seeded decision has no id")?.parse::<Uuid>()?
    };
    // What triage would draw for it: a store function, so it needs the store
    // closed first.
    let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
    tod_store::brief_diagram::set(
        &conn,
        decision_id,
        &Diagram {
            parts: vec![
                Part {
                    id: "a".into(),
                    label: "Part A".into(),
                    value: Some("A value it holds".into()),
                    state: "ok".into(),
                    why: None,
                    code: Some("src/example.rs:10".into()),
                },
                Part {
                    id: "b".into(),
                    label: "Part B".into(),
                    value: None,
                    state: "failing".into(),
                    why: Some("Why it matters to the question".into()),
                    code: None,
                },
            ],
            links: vec![DiagramLink { from: "a".into(), to: "b".into(), label: Some("feeds".into()) }],
        },
    )?;
    Ok(ids)
}

/// For `--seed-smoke-root` only (a lesson adds tags and Lessons items the
/// in-memory smoke test's counts do not expect): a long conversation on
/// `CHILD_A`, and a lesson captured at message `LESSON_TURN` of it, whose
/// evidence links to that message (the `tod.chat.focus` ask).
fn seed_chat_fixture(root: &Path, ids: &BTreeMap<String, String>) -> Result<(), Error> {
    let chat_node: Uuid = ids[CHILD_A].parse()?;
    let conversation = Uuid::new_v4();
    {
        let fleet = FleetStore::open(root).map_err(|error| format!("Could not open the scratch data root. {error}"))?;
        let made = fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                InterviewCommand::Lessons(tod_store::lessons::Op::Add {
                    node: chat_node,
                    text: "The agent should have asked before changing the group".into(),
                    category: None,
                    target: String::new(),
                }),
            )
            .map_err(|error| format!("Could not seed the lesson. {error:#}"))?;
        let lesson: Uuid = made["id"].as_str().ok_or("the seeded lesson has no id")?.parse()?;
        fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                InterviewCommand::ImprovementLocal(tod_store::improvement_local::Op::RecordOrigin {
                    lesson,
                    origin: tod_store::improvement_local::Origin {
                        surface: "chat".into(),
                        key: chat_node.to_string(),
                        session: conversation.to_string(),
                        turn: Some(LESSON_TURN),
                        excerpt: format!("Message {LESSON_TURN} of the conversation"),
                    },
                    at: tod_store::outline::now_ms(),
                }),
            )
            .map_err(|error| format!("Could not seed the lesson's origin. {error:#}"))?;
        fleet.writer().flush()?;
    }
    // The conversation itself: many messages, so the transcript has to scroll
    // to reach the one the lesson names.
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
    let repo = ConversationRepo::new(&conn);
    repo.create_with_id(conversation, Focus::Node(chat_node), ProtocolKind::Outline, None, None, None)?;
    for n in 1..=CONVERSATION_TURNS {
        let (role, who) = if n % 2 == 1 { (TurnRole::User, "You") } else { (TurnRole::Agent, "Agent") };
        let body = format!("{who} message {n}. {}", "It carries enough words to take a few lines in the transcript, so that forty of them are taller than the window. ".repeat(2));
        repo.append_turn(conversation, role, &body)?;
    }
    Ok(())
}

/// For `--seed-smoke-root` only: a credential `CHILD_B` asks for, and two plan
/// steps `CHILD_C` handed back (a choice, and one to retry).
fn seed_stuck_fixture(root: &Path, ids: &BTreeMap<String, String>) -> Result<(), Error> {
    use tod_core::environment_request;
    use tod_store::outline::repos::plan_steps::HandoffReason;
    let (asks, steps): (Uuid, Uuid) = (ids[CHILD_B].parse()?, ids[CHILD_C].parse()?);
    let fleet = FleetStore::open(root).map_err(|error| format!("Could not open the scratch data root. {error}"))?;
    let enqueue = |mutation| -> Result<(), Error> {
        fleet.enqueue_outline(mutation).map_err(|error| format!("Could not seed the stuck requests. {error:#}"))?;
        fleet.writer().flush().map_err(|error| format!("Could not seed the stuck requests. {error:#}"))?;
        Ok(())
    };
    enqueue(OutlineMutation::EnableCapabilities { node_id: asks, capabilities: vec![Capability::Environment] })?;
    let mut entry = tod_store::environment::Entry::secret("example_key");
    entry.description = Some("Reads the example service's settings".into());
    entry.hosts = vec!["example.invalid".into()];
    entry.test_url = Some("https://example.invalid/check".into());
    enqueue(OutlineMutation::SetNodeEnvironment { node_id: asks, entries: vec![entry] })?;
    fleet
        .interview(
            ACTOR_AGENT,
            InterviewCommand::AskDecision {
                node_id: asks,
                conversation_id: None,
                protocol: Some(environment_request::PROTOCOL.into()),
                decision: NewDecision {
                    question: environment_request::question("example_key", "to read which settings are on"),
                    options: environment_request::options(),
                    reason: "access".into(),
                    ..Default::default()
                },
            },
        )
        .map_err(|error| format!("Could not seed the credential request. {error:#}"))?;
    for (body, status, reason) in [
        ("Rename the setting", "partial", HandoffReason::Decision { options: vec!["Keep the old name too".into(), "Drop the old name".into()] }),
        ("Apply the change to the test account", "blocked", HandoffReason::Access { needs: "a sign-in to the test account".into(), tried: "the apply command: 403".into() }),
    ] {
        let step = Uuid::new_v4();
        enqueue(OutlineMutation::CreatePlanStep { step_id: Some(step), node_id: steps, after_id: None, before: false, body: body.into() })?;
        enqueue(OutlineMutation::UpdatePlanStepStatus { step_id: step, status: status.into(), note: None, reason: Some(reason) })?;
    }
    Ok(())
}

/// Seed a directory that does not exist yet or is empty (never a data root in
/// use), for `--seed-smoke-root`.
pub fn seed_new_root(dir: &Path) -> Result<(), Error> {
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        return Err(format!("{} is not empty; seed a new directory", dir.display()).into());
    }
    std::fs::create_dir_all(dir)?;
    let ids = seed(dir)?;
    seed_chat_fixture(dir, &ids)?;
    seed_stuck_fixture(dir, &ids)?;
    Ok(())
}

/// Make the seeded ids available to [`id`]. Once per process.
pub fn install(ids: BTreeMap<String, String>) {
    SEEDED.set(ids).expect("the smoke data is seeded once per run");
}

// ---- the recorders -------------------------------------------------------

/// What the smoke test's ops were asked to do, and the Shepherd's board they
/// keep in memory.
#[derive(Clone, Default)]
pub struct Doubles {
    pub improve_log: Rc<RefCell<Vec<String>>>,
    pub draft_log: Rc<RefCell<Vec<String>>>,
    pub shepherd_board: Rc<RefCell<Board>>,
    pub shepherd_log: Rc<RefCell<Vec<String>>>,
    pub stuck_log: Rc<RefCell<Vec<String>>>,
    pub suggestions: Rc<RefCell<Vec<tod_store::suggestions::Suggestion>>>,
    pub open_log: Rc<RefCell<Vec<tod_core::open_work::Open>>>,
    pub pull_log: Rc<RefCell<Vec<String>>>,
    /// The request and the words last flagged as confusing.
    pub flagged: Rc<RefCell<Option<(uuid::Uuid, String)>>>,
    pub generated_log: Rc<RefCell<Vec<Uuid>>>,
}

thread_local! {
    static DOUBLES: Doubles = Doubles::default();
}

pub fn doubles() -> Doubles {
    DOUBLES.with(Clone::clone)
}

/// Improvement ops that only record what they are asked.
pub fn improvement() -> Ops {
    use tod_core::self_improvement::{
        detail::{Action, Detail, Line, Link, Section},
        items,
    };
    let log = doubles().improve_log;
    let (a, b, c, d, e) = (log.clone(), log.clone(), log.clone(), log.clone(), log);
    Ops {
        detail: Rc::new(|id| {
            Box::pin(async move {
                Ok(Detail {
                    sections: vec![Section {
                        heading: "Evidence".into(),
                        lines: vec![Line {
                            label: "Recorded on".into(),
                            text: format!("the task behind {id}"),
                            link: Some(Link::Item(id_string(CHILD_A))),
                        }],
                    }],
                    actions: vec![Action::Decline(Uuid::nil())],
                })
            })
        }),
        act: Rc::new(move |action| {
            a.borrow_mut().push(format!("act {}", action.label()));
            Box::pin(async { Ok("Done.".into()) })
        }),
        capture: Rc::new(move |capture| {
            b.borrow_mut().push(format!("capture {} {} {}", capture.surface, capture.item, capture.text));
            Box::pin(async { Ok(items::lesson_id(Uuid::nil())) })
        }),
        analyze: Rc::new(move |args| {
            c.borrow_mut().push(format!("analyze {} {} {}", args.source, args.members.len(), args.name));
            Box::pin(async { Ok(items::analysis_id("recorded")) })
        }),
        watch: Rc::new(move |args| {
            d.borrow_mut().push(format!("watch {} {} {}", args.measure, args.view, args.threshold));
            Box::pin(async { Ok(items::metric_id("recorded")) })
        }),
        commit: Rc::new(move |node, sha| {
            e.borrow_mut().push(format!("commit {node} {sha}"));
            Box::pin(async { Ok("1 file changed".into()) })
        }),
    }
}

fn id_string(name: &str) -> String {
    id(name).to_string()
}

/// Drafts: one reviewer and two priorities; every send succeeds and is logged.
pub fn drafts() -> Drafts {
    let log = doubles().draft_log;
    let ready = log.clone();
    Drafts {
        load: Rc::new(|_| {
            Box::pin(async {
                Ok(Draft {
                    url: "https://example.invalid/pull/1".into(),
                    reviewers: vec![Reviewer { login: "reviewer".into(), label: "Reviewer (reviewer)".into() }],
                    priorities: vec!["P1".into(), "P2".into()],
                    priority: None,
                    why_ready: "The review of its head is clean, its checks pass, and nothing is left for an agent.".into(),
                    warnings: vec!["It is behind its base; marking it ready merges the base in first.".into()],
                    brief: Some(tod_core::draft_handoff::DraftBrief {
                        id: Uuid::nil(),
                        node_id: Uuid::nil(),
                        head: "abcdef1234".into(),
                        summary: "A summary of the change.".into(),
                        diagram: Some(tod_core::draft_handoff::BriefDiagram {
                            parts: vec![
                                tod_core::draft_handoff::BriefPart {
                                    id: "a".into(),
                                    label: "Part A".into(),
                                    value: Some("A value".into()),
                                    state: "changed".into(),
                                    why: Some("Where the change is".into()),
                                    code: Some("src/example.rs:40".into()),
                                },
                                tod_core::draft_handoff::BriefPart {
                                    id: "b".into(),
                                    label: "Part B".into(),
                                    value: None,
                                    state: "affected".into(),
                                    why: None,
                                    code: None,
                                },
                            ],
                            links: Vec::new(),
                        }),
                        created_at: 0,
                    }),
                    brief_stale: true,
                })
            })
        }),
        mark_ready: Rc::new(move |task, reviewer, priority| {
            ready.borrow_mut().push(format!("ready {task} {reviewer} {}", priority.unwrap_or_default()));
            Box::pin(async { Ok(()) })
        }),
        send_back: Rc::new(move |task, note| {
            log.borrow_mut().push(format!("back {task} {note}"));
            Box::pin(async { Ok(()) })
        }),
    }
}

/// Answers to credentials and plan steps: logged, never the value; nothing is
/// ever stored, so a retry finds nothing.
pub fn stuck() -> crate::collection::stuck::Ops {
    use crate::collection::stuck::{Act, Credential, Ops, Outcome};
    let log = doubles().stuck_log;
    let (acts, steps, wakes) = (log.clone(), log.clone(), log);
    Ops {
        credential: Rc::new(|_| {
            Box::pin(async {
                Ok(Credential {
                    name: "growthbook".into(),
                    why: String::new(),
                    description: None,
                    hosts: vec!["example.invalid".into()],
                    already_set: false,
                    can_test: true,
                })
            })
        }),
        test: Rc::new(|_, _| Box::pin(async { Ok((true, "It works.".into())) })),
        act: Rc::new(move |id, act| {
            let (name, outcome) = match act {
                Act::Save(_) => ("save", Outcome::Answered { warning: None }),
                Act::Retry => ("retry", Outcome::StillUnset("It is still not set.".into())),
                Act::Recreate => ("recreate", Outcome::Answered { warning: None }),
                Act::Keep => ("keep", Outcome::Answered { warning: None }),
                Act::Decline => ("decline", Outcome::Answered { warning: None }),
            };
            acts.borrow_mut().push(format!("{name} {id}"));
            Box::pin(async move { Ok(outcome) })
        }),
        step: Rc::new(move |id, label| {
            steps.borrow_mut().push(format!("step {id} {label}"));
            Box::pin(async { Ok(()) })
        }),
        wake: Rc::new(move |task| {
            wakes.borrow_mut().push(format!("wake {task}"));
            Box::pin(async { Ok(()) })
        }),
    }
}

/// Two suggestions on `GRANDCHILD`, in memory: Accept is refused as it is with
/// no Linear key (nothing here reaches Linear), Dismiss is recorded.
pub fn suggestions() -> crate::collection::suggestions::Ops {
    use crate::collection::suggestions::{Act, Ops};
    use tod_store::suggestions::{Duplicate, FILED_BY_AGENT, KIND_FOLLOW_UP_TICKET, STATUS_DISMISSED, STATUS_OPEN, Suggestion};
    let kept = doubles().suggestions;
    let node = id(GRANDCHILD).parse::<Uuid>().expect("a smoke item's id is a uuid");
    let suggestion = |title: &str, body: &str, duplicates: Vec<Duplicate>, note: &str| Suggestion {
        id: Uuid::new_v4(),
        node_id: node,
        kind: KIND_FOLLOW_UP_TICKET.into(),
        title: title.into(),
        body: body.into(),
        duplicates_checked_at: note.is_empty().then_some(1),
        duplicates,
        duplicates_note: note.into(),
        status: STATUS_OPEN.into(),
        conversation_id: None,
        filed_by: FILED_BY_AGENT.into(),
        result_id: String::new(),
        result_url: String::new(),
        created_at: 1,
        updated_at: 1,
        resolved_at: None,
        resolved_by: None,
    };
    *kept.borrow_mut() = vec![
        suggestion(
            "Tidy the example",
            "The rest of `src/example.rs:10` could go.",
            vec![Duplicate { id: "SMOKE-1".into(), title: "Tidy an example".into(), url: "https://example.invalid/SMOKE-1".into() }],
            "",
        ),
        suggestion("Write the guide", "", Vec::new(), "Linear was not searched."),
    ];
    let read = kept.clone();
    Ops {
        load: Rc::new(move |node| {
            let found: Vec<_> = read.borrow().iter().filter(|one| one.node_id == node).cloned().collect();
            Box::pin(async move { Ok(found) })
        }),
        act: Rc::new(move |id, act| {
            let result = match act {
                Act::Accept => Err("Could not accept the suggestion: no linear_api_key in this task's Environment".into()),
                Act::Dismiss => {
                    kept.borrow_mut().iter_mut().filter(|one| one.id == id).for_each(|one| one.status = STATUS_DISMISSED.into());
                    Ok(())
                }
            };
            Box::pin(async move { result })
        }),
    }
}

/// One task with a draft pull request that tod has not cleared; what is asked
/// of GitHub is only recorded, and an update is refused.
pub fn pull_requests() -> crate::collection::pull_requests::Ops {
    use tod_core::{
        pr_actions::PrFacts,
        pr_choices::Choice,
        pr_panel::{Board, Line, Links, Pull, Repo, Standing, Tone},
    };
    use tod_store::github::{NodePr, PullState, PullSummary, RepoLabel, Reviewer};
    let task = id(GRANDCHILD).parse::<Uuid>().expect("a smoke item's id is a uuid");
    let pr = NodePr::new("smoke", "app", 7);
    let labels = || ["bug", "docs"].map(|name| RepoLabel { name: name.into(), color: String::new() }).to_vec();
    let people = || vec![Reviewer { login: "ann".into(), name: Some("Ann".into()), suggested: true }];
    let facts = PrFacts {
        pr: pr.clone(),
        draft: true,
        merged: false,
        review_clean: false,
        not_clean_because: "Checks are still running.".into(),
        waiting_on: "CI is running".into(),
        labels: Vec::new(),
        only_behind: false,
        requested_reviewers: Vec::new(),
        outstanding: vec!["the pull request itself: CI is running".into()],
        dependency_hold: None,
        head: Some("abc1234".into()),
    };
    let kept = Rc::new(RefCell::new(Choice::default()));
    let (load_log, send_log, load_kept) = (doubles().pull_log, doubles().pull_log, kept.clone());
    let linked = pr.clone();
    crate::collection::pull_requests::Ops {
        settle: Rc::new(|| Box::pin(async { Ok(()) })),
        links: Rc::new(move |node| {
            let links = if node == task {
                Links { linked: vec![linked.clone()], invalid: Vec::new(), phase: "pr_draft".into(), has_files: true }
            } else {
                Links::default()
            };
            Box::pin(async move { Ok(links) })
        }),
        load: Rc::new(move |_, which, again| {
            load_log.borrow_mut().push(format!("load {which:?}{}", if again { " again" } else { "" }));
            let standing = Standing {
                facts: facts.clone(),
                lines: vec![Line { name: "Checks", text: "Running; 1 of 2 passed".into(), tone: Tone::Plain }],
                choice: load_kept.borrow().clone(),
                labels: labels(),
                reviewers: people(),
            };
            let summary = PullSummary {
                number: 7,
                title: "Exercise the example".into(),
                url: pr.url.clone(),
                state: PullState::Draft,
                author: None,
                head: "task/example".into(),
                base: "main".into(),
                updated_at: String::new(),
            };
            let pulls = vec![Pull { pr: pr.clone(), summary, standing: Some(Ok(standing)) }];
            let repos = vec![Repo { heading: "smoke/app".into(), pulls, note: None, failed: None }];
            Box::pin(async move { Ok(Board { which, branch: Some("task/example".into()), repos, warnings: Vec::new() }) })
        }),
        choose: Rc::new(move |_, choice| {
            *kept.borrow_mut() = choice;
            Box::pin(async { Ok(()) })
        }),
        labels: Rc::new(move |_| Box::pin(async move { Ok(labels()) })),
        reviewers: Rc::new(move |_| Box::pin(async move { Ok(people()) })),
        send: Rc::new(move |_, _, choice| {
            let labels = choice.labels.unwrap_or_default().join(", ");
            send_log.borrow_mut().push(format!(
                "send labels {labels}, open {}, reviewer {}",
                choice.open.unwrap_or_default(),
                choice.reviewer.unwrap_or_default()
            ));
            Box::pin(async { Err("smoke/app#7 can't be opened for review yet".into()) })
        }),
    }
}

/// `GRANDCHILD`'s guidance, kept in memory: one skill, selected.
pub fn guidance() -> crate::collection::guidance::Ops {
    use crate::collection::guidance::Act;
    use tod_core::guidance_view::GuidanceView;
    let task = id(GRANDCHILD).parse::<Uuid>().expect("a smoke item's id is a uuid");
    let selected = Rc::new(std::cell::Cell::new(true));
    let read = selected.clone();
    crate::collection::guidance::Ops {
        load: Rc::new(move |node| {
            let row = tod_store::guidance::Guidance {
                id: Uuid::nil(),
                node_id: node,
                item: "sql".into(),
                kind: "skill".into(),
                applies: true,
                reason: "The change writes a query".into(),
                stage: "actual".into(),
                change_ref: String::new(),
                selected_by: "app".into(),
                run_id: None,
                created_at: 1,
                last_selected_at: 1,
                removed_at: None,
                removed_by: None,
            };
            let (rows, addable) = if read.get() { (vec![row], vec![]) } else { (vec![], vec![("skill".to_string(), "sql".to_string())]) };
            let found = (node == task).then_some(GuidanceView { rows, addable, has_run: true });
            Box::pin(async move { Ok(found) })
        }),
        act: Rc::new(move |_, act| {
            selected.set(matches!(act, Act::Add { .. }));
            Box::pin(async { Ok(()) })
        }),
    }
}

/// One generated list, `CHILD_B`, whose last refresh failed; one asked for only
/// starts. Any other item is refused as the app refuses it.
pub fn generated() -> crate::collection::generated::Ops {
    use tod_core::generated_list::{GeneratedList, Refresh, Shown};
    let log = doubles().generated_log;
    let list = id(CHILD_B).parse::<Uuid>().expect("a smoke item's id is a uuid");
    let started = log.clone();
    crate::collection::generated::Ops {
        load: Rc::new(move |node| {
            let refresh = if started.borrow().is_empty() {
                Refresh::Failed("Linear did not answer".into())
            } else {
                Refresh::Running { here: true }
            };
            let found = (node == list).then(|| Shown::List(GeneratedList { source: Some("Linear".into()), items: 2, refresh, at: Some(1) }));
            Box::pin(async move { Ok(found) })
        }),
        refresh: Rc::new(move |node| {
            let result = if node == list {
                log.borrow_mut().push(node);
                Ok(format!("Refreshing {CHILD_B}"))
            } else {
                Err("This item is not a generated list, and is not in one.".into())
            };
            Box::pin(async move { result })
        }),
    }
}

/// What opens a task's work, only recorded: a terminal says it opened, Zed
/// that its container has no SSH server.
pub fn opens() -> crate::collection::open_work::Opens {
    use tod_core::open_work::{Failure, Open};
    let log = doubles().open_log;
    Rc::new(move |what, _| {
        log.borrow_mut().push(what.clone());
        let result = match what {
            Open::Editor(_) => Err(Failure { message: "Could not open Zed: no SSH server".into(), no_sshd: Some("smoke".into()) }),
            _ => Ok("Opened".to_string()),
        };
        Box::pin(async move { Ok(result) })
    })
}

/// Flags in memory: only the smoke check's own request was read by a session.
pub fn flags() -> crate::collection::confusing::Flags {
    use crate::collection::confusing::{ASKS, SESSION};
    use tod_core::confusing::Flagged;
    let log = doubles().flagged;
    Rc::new(move |request, words| {
        let flagged = if request == ASKS {
            Flagged::Ask { node: uuid::Uuid::from_u128(1), request, conversation: SESSION, message: words.clone() }
        } else {
            Flagged::Noted
        };
        log.replace(Some((request, words)));
        Box::pin(async move { Ok(flagged) })
    })
}

/// Shepherd ops: a board in memory; every act is applied to it and logged.
pub fn shepherd() -> ShepherdOps {
    let Doubles { shepherd_board: board, shepherd_log: log, .. } = doubles();
    let read = board.clone();
    ShepherdOps {
        load: Rc::new(move || {
            let board = read.borrow().clone();
            Box::pin(async move { Ok(board) })
        }),
        act: Rc::new(move |act| {
            log.borrow_mut().push(format!("{act:?}"));
            let result = apply(&mut board.borrow_mut(), &act);
            Box::pin(async move { result })
        }),
    }
}

thread_local! {
    /// The runner actions the smoke test asked for.
    pub static RUNNER_ACTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Runner ops with no data root: one stopped task's board, and a log of what
/// was asked.
pub fn runner() -> crate::collection::runner::Ops {
    use tod_core::runner_actions::{Board, Confirm, Deferring, Offer, Target, confirms};
    use tod_core::runner_operator::Verb;
    let offer = |verb: Verb| Offer { verb, label: verb.action().label(), confirms: confirms(verb) };
    let board = Board {
        run: "stopped".into(),
        active: false,
        runs_on: "this machine".into(),
        default: Some(offer(Verb::Resume)),
        entries: [Verb::CheckNow, Verb::Migrate, Verb::ResetEnvironment].map(offer).to_vec(),
        locations: vec![
            Target { id: "here".into(), name: "Worktrees".into(), about: "a worktree on this machine".into(), current: true },
            Target { id: "there".into(), name: "Sandboxes".into(), about: "a cloud sandbox".into(), current: false },
        ],
        deferring: Deferring::Offered,
    };
    crate::collection::runner::Ops {
        load: Rc::new(move |_| {
            let board = board.clone();
            Box::pin(async move { Ok(board) })
        }),
        confirm: Rc::new(|_, verb, location| {
            Box::pin(async move {
                match location.as_deref() {
                    Some("here") => Err("This task is already in Worktrees.".into()),
                    _ => Ok(Confirm {
                        question: format!("{}?", verb.action().label()),
                        impact: vec!["Its files are removed.".into()],
                        apply: "Migrate",
                        stop: false,
                        affected: Vec::new(),
                    }),
                }
            })
        }),
        act: Rc::new(|_, act, _| {
            RUNNER_ACTS.with(|acts| acts.borrow_mut().push(format!("{act:?}")));
            Box::pin(async { Ok("Done.".into()) })
        }),
        remove: Rc::new(|_, then| then()),
    }
}

/// The grandchild's own obligation, for the designer's check.
const SMOKE_DESIGNABLE: &str = "The settings screen shows every option.";
const SMOKE_OBLIGATION: Uuid = Uuid::from_u128(0xde51);

/// A designer with no data root, agent or browser: one design in memory, whose
/// agent answers each message with a draft at once.
pub fn designer() -> crate::collection::designer::Ops {
    use crate::collection::designer::{Command, Ops, Snapshot, dock_of};
    use tod_core::visual_design::session::{DesignState, Designable};
    let (shown, follow) = tokio::sync::watch::channel(Snapshot::default());
    let accepted: Rc<RefCell<Option<String>>> = Default::default();
    let saved = accepted.clone();
    let grandchild = id(GRANDCHILD).parse::<Uuid>().ok();
    Ops {
        follow,
        send: Rc::new(move |command| {
            shown.send_modify(|shown| match command {
                Command::Begin { obligation, title, .. } => {
                    *shown = Snapshot { active: Some(obligation), title, ..Default::default() };
                    shown.state.accepted = accepted.borrow().clone();
                }
                Command::Say(_) => shown.state = DesignState { draft: true, differs: true, accepted: accepted.borrow().clone(), ..Default::default() },
                Command::Accept => {
                    *accepted.borrow_mut() = Some("mockup.html".into());
                    shown.state.accepted = accepted.borrow().clone();
                    shown.state.differs = false;
                }
                Command::Window(_) => shown.window_open = true,
                Command::End => *shown = Snapshot::default(),
                Command::Retry | Command::Stop | Command::Permit(_) => {}
            });
        }),
        list: Rc::new(move |node| {
            let own = (Some(node) == grandchild).then(|| Designable {
                id: SMOKE_OBLIGATION,
                label: "requirement-1".into(),
                text: SMOKE_DESIGNABLE.into(),
                accepted: saved.borrow().clone(),
            });
            Box::pin(std::future::ready(Ok(own.into_iter().collect())))
        }),
        dock: Rc::new(|| dock_of(&zgx_desktop::WindowBounds::new(1160, 750), &[], None)),
    }
}

/// Notices ops with no data root: a board in memory, with the store's rules
/// (a notice read once stays read; an unknown key is refused).
pub fn notices() -> crate::collection::notices::Ops {
    use crate::collection::notices::{Act, Board, Ops};
    use std::cell::RefCell;
    // The two notices the daemon would have made (the scratch root holds the same two).
    let notice = |key: &str, kind: &str, node: Option<Uuid>, subject: &str, wanted: &str, at: i64| tod_store::machine_settings::Notice {
        key: key.into(),
        kind: kind.into(),
        node,
        subject: subject.into(),
        wanted: wanted.into(),
        matter: String::new(),
        created_at: at,
        read_at: None,
        settled_at: None,
        desktop_group: None,
        desktop_at: None,
    };
    let task = id(GRANDCHILD).parse::<Uuid>().ok();
    let board = Rc::new(RefCell::new(Board::new(
        vec![
            notice("incident:smoke", "incident", None, "Linear is down", "A service or sign-in is down", 2),
            notice("decision:smoke:1", "decision", task, GRANDCHILD, "A decision needs you", 1),
        ],
        Default::default(),
    )));
    let read = board.clone();
    Ops {
        load: Rc::new(move || {
            let board = read.borrow().clone();
            Box::pin(async move { Ok(board) })
        }),
        act: Rc::new(move |act| {
            let mut board = board.borrow_mut();
            let result = match &act {
                Act::Read(key) => match board.notices.iter_mut().find(|n| &n.key == key) {
                    Some(n) => {
                        n.read_at.get_or_insert(1);
                        Ok(())
                    }
                    None => Err(format!("there is no notice {key}")),
                },
                Act::ReadAll => {
                    board.notices.iter_mut().for_each(|n| {
                        n.read_at.get_or_insert(1);
                    });
                    Ok(())
                }
                Act::Mute(node, true) => {
                    board.muted.insert(node.clone());
                    Ok(())
                }
                Act::Mute(node, false) => {
                    board.muted.remove(node);
                    Ok(())
                }
            };
            Box::pin(async move { result })
        }),
    }
}

/// Incidents with no data root: one that parks two tasks, and a notice whose
/// Dismiss is refused.
pub fn incidents() -> crate::collection::incidents::Ops {
    use std::cell::RefCell;
    use tod_core::incident::board::{Open, Task};
    let task = |node: &str, title: &str, trying: bool| Task {
        node: id(node).parse().expect("a seeded id is a UUID"),
        title: title.into(),
        operation: "Implement".into(),
        trying,
    };
    let now = chrono::Utc::now().timestamp_millis();
    let open = |n: u128, summary: &str| Open {
        id: Uuid::from_u128(n),
        summary: summary.into(),
        notice: false,
        first_seen: now - 600_000,
        last_seen: now - 60_000,
        failed_tries: 0,
        next_try_at: None,
        investigating: false,
        asked_on: None,
        parked: Vec::new(),
        error: String::new(),
    };
    let board = Rc::new(RefCell::new(vec![
        Open {
            failed_tries: 2,
            next_try_at: Some(now + 240_000),
            parked: vec![task(GRANDCHILD, "Grandchild", true), task(CHILD_A, "Child A", false)],
            error: "HTTP 503 from Linear".into(),
            ..open(1, "Linear is down")
        },
        Open { notice: true, ..open(2, "A review bot is silent") },
    ]));
    let read = board.clone();
    crate::collection::incidents::Ops {
        load: Rc::new(move || {
            let board = read.borrow().clone();
            Box::pin(async move { Ok(board) })
        }),
        dismiss: Rc::new(move |id| {
            let result = if id == Uuid::from_u128(1) {
                board.borrow_mut().retain(|open| open.id != id);
                Ok(())
            } else {
                Err("It is already over.".to_string())
            };
            Box::pin(async move { result })
        }),
    }
}

/// The store's rules (`tod_store::shepherd::apply`), for the in-memory board.
fn apply(board: &mut Board, act: &Act) -> Result<(), String> {
    use crate::collection::shepherd::{LEFT, UP_NEXT};
    let find = |board: &mut Board, id: &str| -> Result<usize, String> {
        board.tasks.iter().position(|t| t.id.as_ref() == id).ok_or_else(|| "The Shepherd does not hold that task.".into())
    };
    match act {
        Act::Enable(on) => {
            board.enabled = *on;
            board.paused = false;
        }
        Act::Pause(_) if !board.enabled => return Err("The Shepherd is off: turn it on first.".into()),
        Act::Pause(paused) => board.paused = *paused,
        Act::Next(id) => {
            let at = find(board, id)?;
            for task in &mut board.tasks {
                task.first = false;
            }
            board.tasks[at].first = true;
        }
        Act::NotNext(id) => {
            let at = find(board, id)?;
            board.tasks[at].first = false;
        }
        Act::Limits(slots, limit) => {
            board.slots = *slots;
            board.day_limit_usd = *limit;
        }
        Act::Triage(on) => board.triage = *on,
        Act::Fixed(ids) | Act::Unfixed(ids) | Act::Dismiss(ids) | Act::Reopen(ids) => {
            let status = match act {
                Act::Fixed(_) => "applied",
                Act::Dismiss(_) => "declined",
                _ => "new",
            };
            for fix in board.fixes.iter_mut().filter(|fix| fix.lessons == *ids) {
                fix.status = status.into();
            }
        }
        Act::Source(source) => board.source = source.clone(),
        Act::Leave(id) => {
            let at = find(board, id)?;
            board.tasks[at].group = LEFT.into();
        }
        Act::GiveBack(id) => {
            let at = find(board, id)?;
            board.tasks[at].group = UP_NEXT.into();
        }
    }
    Ok(())
}

/// The saved collections' writer: a change is accepted at once, except the
/// deletion of the collection named `protected-source`, which is refused as
/// the store refuses one the Shepherd takes its tasks from.
pub fn config_writer() -> crate::collection::Writer {
    use crate::collection::ConfigWrite;
    Rc::new(|write| {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let result = match write {
            ConfigWrite::Delete(id) if id == "protected-source" => {
                Err(format!("the Shepherd takes its tasks from collection {id}: choose another source first"))
            }
            _ => Ok(()),
        };
        reply.send(result).expect("the answer is held here");
        answer
    })
}

/// The inspector's store: the starter relationship types and tag effects in
/// memory, with no history; links and tags are held, not saved.
pub fn inspector() -> Rc<dyn InspectorStore> {
    use tod_core::collection::{
        links::{Effect, Links, Named, RelationshipType},
        tags::TagEffect,
    };
    // The same file the store seeds from (`tod_store::relationships::starters`).
    #[derive(serde::Deserialize)]
    struct Starters {
        types: Vec<StarterType>,
        tag_effects: Vec<StarterEffect>,
    }
    #[derive(serde::Deserialize)]
    struct StarterType {
        id: Uuid,
        name: String,
        reverse_name: String,
        effect: String,
    }
    #[derive(serde::Deserialize)]
    struct StarterEffect {
        id: Uuid,
        tag: String,
        obligation_id: String,
        obligation_text: String,
    }
    struct Memory {
        types: RefCell<Vec<RelationshipType>>,
        links: RefCell<Vec<Named>>,
        effects: Vec<TagEffect>,
        tags: RefCell<Vec<tod_core::collection::tags::Tag>>,
        /// Spec item 1's obligations: (id, every revision's text, newest revision verified).
        product: RefCell<Vec<(Uuid, Vec<String>, Option<i64>)>>,
        /// (task, obligation, revision chosen).
        chosen: RefCell<Vec<(Uuid, Uuid, i64)>>,
    }
    impl Memory {
        fn obligation(&self, id: Uuid, bodies: &[String], verified: Option<i64>) -> tod_core::collection::product::ProductObligation {
            use tod_core::collection::product::{ProductObligation, State};
            let current = bodies.len() as i64;
            let state = State::of(current, verified);
            ProductObligation {
                id,
                kind: "requirement".into(),
                body: bodies.last().cloned().unwrap_or_default(),
                current_revision: current,
                verified_revision: verified,
                state,
                verified_body: (state == State::Changed).then(|| bodies[verified.unwrap_or(1) as usize - 1].clone()),
                chosen_by: self.chosen.borrow().iter().filter(|c| c.1 == id).map(|c| c.0).collect(),
            }
        }
    }
    // The seeded items have no obligations, plan or findings of their own.
    impl crate::collection::WorkStore for Memory {
        fn work(&self, item: &str) -> Job<tod_core::collection::work::Work> {
            use tod_core::collection::work::{ObligationLine, Work};
            use tod_store::outline::repos::obligations::AUTHORITY_AGENT;
            use tod_store::outline::{ACTS_IN_ACTIVE, KIND_REQUIREMENT, NodeObligation};
            let own = item.parse().ok().filter(|_| item == &*id(GRANDCHILD)).map(|node_id| ObligationLine {
                obligation: NodeObligation {
                    id: SMOKE_OBLIGATION,
                    node_id,
                    kind: KIND_REQUIREMENT.into(),
                    ordinal: 1,
                    section: None,
                    body: SMOKE_DESIGNABLE.into(),
                    phase: "requirements".into(),
                    acts_in: ACTS_IN_ACTIVE.into(),
                    visual_design_path: None,
                    code_only: None,
                    authority: AUTHORITY_AGENT.into(),
                },
                status: "not verified".into(),
                method: None,
                evidence: None,
                unaccepted: false,
                blocked_on: None,
                product: None,
            });
            Box::pin(std::future::ready(Ok(Work { obligations: own.into_iter().collect(), ..Default::default() })))
        }

        fn edit(&self, _command: tod_store::interview::InterviewCommand) -> Job<()> {
            Box::pin(async { Err("the smoke store holds no obligations, plan or findings".into()) })
        }
    }
    impl InspectorStore for Memory {
        fn scope(&self, item: &str) -> Job<tod_core::collection::product::Scope> {
            use tod_core::collection::product::{NamedPicker, Picker, PickerRow, ProductScope, Scope, diff};
            let spec = id(SPEC_1);
            let mut scope = Scope::default();
            let obligations: Vec<_> = self.product.borrow().iter().map(|(id, bodies, verified)| self.obligation(*id, bodies, *verified)).collect();
            let product_id: Uuid = spec.parse().expect("the seeded id is a uuid");
            let names = [CHILD_A, CHILD_B, CHILD_C, GRANDCHILD];
            for name in names {
                scope.tasks.insert(id(name).to_string(), name.to_string());
            }
            if item == spec.as_ref() {
                let unclaimed = obligations.iter().filter(|o| o.state.needs_work() && o.chosen_by.is_empty()).map(|o| o.id).collect();
                scope.product = Some(ProductScope { obligations, unclaimed });
            } else if let Ok(task) = item.parse::<Uuid>() {
                let linked = self.links.borrow().iter().any(|l| (l.from == item && l.to == spec.as_ref()) || (l.to == item && l.from == spec.as_ref()));
                if linked {
                    let mine: Vec<(Uuid, i64)> = self.chosen.borrow().iter().filter(|c| c.0 == task).map(|c| (c.1, c.2)).collect();
                    let rows = obligations
                        .into_iter()
                        .map(|obligation| PickerRow {
                            chosen: mine.iter().any(|m| m.0 == obligation.id),
                            chosen_revision: mine.iter().find(|m| m.0 == obligation.id).map(|m| m.1),
                            difference: obligation.verified_body.as_deref().map(|old| diff(old, &obligation.body)).unwrap_or_default(),
                            obligation,
                        })
                        .collect();
                    scope.pickers.push(NamedPicker { name: SPEC_1.into(), picker: Picker { task, product: product_id, rows } });
                }
            }
            Box::pin(async move { Ok(scope) })
        }

        fn implement(&self, op: tod_core::collection::product::Op) -> Job<()> {
            use tod_core::collection::product::{Op, State};
            let result = (|| {
                let mut chosen = self.chosen.borrow_mut();
                match op {
                    Op::Choose { task, obligations, .. } => {
                        for o in obligations {
                            let revision = self.product.borrow().iter().find(|p| p.0 == o).ok_or("no such obligation")?.1.len() as i64;
                            if !chosen.iter().any(|c| c.0 == task && c.1 == o) {
                                chosen.push((task, o, revision));
                            }
                        }
                    }
                    Op::Unchoose { task, obligations } => chosen.retain(|c| !(c.0 == task && obligations.contains(&c.1))),
                    Op::TakeChangeSet { task, .. } => {
                        let wanted: Vec<_> = self
                            .product
                            .borrow()
                            .iter()
                            .filter(|(_, bodies, verified)| State::of(bodies.len() as i64, *verified).needs_work())
                            .map(|(id, bodies, _)| (*id, bodies.len() as i64))
                            .collect();
                        for (o, revision) in wanted {
                            if !chosen.iter().any(|c| c.0 == task && c.1 == o) {
                                chosen.push((task, o, revision));
                            }
                        }
                    }
                }
                Ok::<(), String>(())
            })();
            Box::pin(async move { result })
        }

        fn taxonomy(&self) -> Job<Taxonomy> {
            let taxonomy = Taxonomy {
                links: Links::build_named(self.types.borrow().clone(), &self.links.borrow()),
                effects: self.effects.clone(),
                tags: self.tags.borrow().clone(),
            };
            Box::pin(async move { Ok(taxonomy) })
        }

        fn detail(&self, _item: &str) -> Job<tod_core::collection::detail::Detail> {
            Box::pin(async { Ok(Default::default()) })
        }

        fn set_tags(&self, _item: &str, _tags: Vec<String>) -> Job<()> {
            Box::pin(async { Ok(()) })
        }

        fn link(&self, request: LinkRequest) -> Job<()> {
            let result = (|| {
                let mut types = self.types.borrow_mut();
                let id = match types.iter().find(|t| {
                    t.name.eq_ignore_ascii_case(&request.label) || t.reverse_name.eq_ignore_ascii_case(&request.label)
                }) {
                    Some(kind) => kind.id,
                    None => {
                        let define = request.define.clone().ok_or_else(|| format!("{} is not a relationship type", request.label))?;
                        let id = Uuid::new_v4();
                        types.push(RelationshipType {
                            id,
                            name: request.label.clone(),
                            reverse_name: define.reverse,
                            effect: if define.blocks { Effect::Blocks } else { Effect::None },
                            from_kinds: vec![],
                            to_kinds: vec![],
                        });
                        id
                    }
                };
                // Linked by the reverse label, the link runs the other way.
                let from_end = types.iter().find(|t| t.id == id).is_some_and(|t| t.name.eq_ignore_ascii_case(&request.label));
                for target in &request.targets {
                    let (from, to) = if from_end { (&request.from, target) } else { (target, &request.from) };
                    let mut links = self.links.borrow_mut();
                    if !links.iter().any(|l| l.type_id == id && l.from == *from && l.to == *to) {
                        links.push(Named {
                            id: Uuid::new_v4().to_string(),
                            type_id: id,
                            from: from.clone(),
                            to: to.clone(),
                            created_by: "user".into(),
                        });
                    }
                }
                Ok(())
            })();
            Box::pin(async move { result })
        }

        fn unlink(&self, link: &str) -> Job<()> {
            self.links.borrow_mut().retain(|l| l.id != link);
            Box::pin(async { Ok(()) })
        }

        fn describe_tag(&self, tag: &str, description: &str) -> Job<()> {
            let mut tags = self.tags.borrow_mut();
            match tags.iter_mut().find(|t| t.name.eq_ignore_ascii_case(tag)) {
                Some(held) => held.description = description.to_string(),
                None => tags.push(tod_core::collection::tags::Tag {
                    id: tod_core::collection::tags::tag_id(tag),
                    name: tag.to_string(),
                    description: description.to_string(),
                    holds: None,
                }),
            }
            Box::pin(async { Ok(()) })
        }
    }
    let starters: Starters = serde_json::from_str(include_str!("../../../crates/tod-store/defaults/relationships.json"))
        .expect("the shipped relationship starters parse");
    Rc::new(Memory {
        types: RefCell::new(
            starters
                .types
                .into_iter()
                .map(|t| RelationshipType {
                    id: t.id,
                    name: t.name,
                    reverse_name: t.reverse_name,
                    effect: if t.effect == "blocks" { Effect::Blocks } else { Effect::None },
                    from_kinds: vec![],
                    to_kinds: vec![],
                })
                .collect(),
        ),
        links: RefCell::new(Vec::new()),
        effects: starters
            .tag_effects
            .into_iter()
            .map(|e| TagEffect {
                id: e.id,
                tag: e.tag,
                obligation_id: e.obligation_id,
                obligation_text: e.obligation_text,
                applies_to_kinds: vec![],
                obligation_ref: None,
                kind: "constraint".into(),
                phase: "unknown".into(),
            })
            .collect(),
        tags: RefCell::new(Vec::new()),
        product: RefCell::new(
            [
                (vec!["Opens from the keyboard"], Some(1)),
                (vec!["Shows results as you type", "Shows results as you type, ranked by recent use"], Some(1)),
                (vec!["Keeps its focus ring visible"], None),
                (vec!["Restores focus when it closes"], None),
                (vec!["Names every control for screen readers"], Some(1)),
            ]
            .into_iter()
            .map(|(bodies, verified)| (Uuid::new_v4(), bodies.into_iter().map(String::from).collect(), verified))
            .collect(),
        ),
        chosen: RefCell::new(Vec::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A credential and both kinds of handed-back step load as decisions, and
    /// answered in the store (`tod_core::stuck_request`, whose own tests cover
    /// each answer) they are gone.
    #[test]
    fn stuck_requests_load_until_they_are_answered() {
        use crate::collection::{decision::{Decision, Kind}, stuck::{Act, Outcome}};
        use tod_core::stuck_request;
        let scratch = Scratch::new().unwrap();
        let root = scratch.path().join("root");
        seed_new_root(&root).unwrap();
        let load = |kind: Kind| -> Vec<Decision> {
            let backend = crate::live::Backend::open_scratch(&root).unwrap();
            backend.load_collection().unwrap().1.into_iter().filter(|d| d.kind == kind).collect()
        };
        let asked = load(Kind::Credential).remove(0);
        let steps = load(Kind::Step);
        assert_eq!(steps.iter().map(|step| step.options.len()).collect::<Vec<_>>(), [2, 1], "a choice, and a retry");
        assert!(steps.iter().all(|step| step.item == steps[0].item && step.item != asked.item));
        {
            // The app's own ops: what the card shows, and a retry with nothing stored.
            let backend = crate::live::Backend::open_scratch(&root).unwrap();
            let ops = backend.stuck_ops();
            let wait = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let shown = wait.block_on((ops.credential)(asked.id.to_string())).unwrap();
            assert!(shown.can_test && !shown.already_set && shown.hosts == ["example.invalid"]);
            let retried = wait.block_on((ops.act)(asked.id.to_string(), Act::Retry)).unwrap();
            assert!(matches!(retried, Outcome::StillUnset(_)));
        }
        assert_eq!(load(Kind::Credential).len(), 1, "still waiting");
        {
            let fleet = FleetStore::open(&root).unwrap();
            let saved = stuck_request::save_credential(&fleet, &root, asked.id.parse().unwrap(), "scratch-value").unwrap();
            assert_eq!(saved, Outcome::Answered { warning: None });
            for step in &steps {
                stuck_request::answer_handoff(&fleet, step.id.parse().unwrap(), &step.options[0]).unwrap();
            }
        }
        assert!(load(Kind::Credential).is_empty() && load(Kind::Step).is_empty());
    }

    #[test]
    fn the_seeded_root_loads_through_the_apps_loaders() {
        let scratch = Scratch::new().unwrap();
        let ids = seed(scratch.path()).unwrap();
        let backend = crate::live::Backend::open_scratch(scratch.path()).unwrap();
        let (everything, decisions) = backend.load_collection().unwrap();
        // Activity is its own opt-in kinds, checked below.
        let activity: Vec<_> = everything.iter().filter(|item| tod_core::collection::model::ACTIVITY_KINDS.contains(&item.kind)).cloned().collect();
        let items: Vec<_> = everything.iter().filter(|item| !tod_core::collection::model::ACTIVITY_KINDS.contains(&item.kind)).cloned().collect();
        // The outline, the parent with its children, a grandchild and three specs.
        assert_eq!(items.len(), 9, "{:?}", items.iter().map(|i| (i.name.to_string(), i.kind)).collect::<Vec<_>>());
        // What seeding did is in Activity: each node, obligation and tag write as an Edit
        // (a direct edit: not reversible here), the phase changes as Events.
        let edits = activity.iter().filter(|item| item.kind == "Edit").count();
        assert!(edits >= 9, "the seeding's edits are Activity: {edits}");
        assert!(activity.iter().any(|item| item.kind == "Event" && item.name.contains("proposed")), "a phase change is an Event");
        assert!(activity.iter().all(|item| item.at > 0 || item.kind == "Session"), "an entry is dated");
        let shipped = crate::saved::shipped_collections().collections.into_iter().find(|c| c.id == "activity").expect("an Activity collection ships");
        let shown = tod_core::collection::model::rows(&everything, &shipped, &Default::default());
        let times: Vec<i64> = shown.iter().filter_map(|row| row.item.as_ref().map(|item| item.at)).collect();
        assert_eq!(times.len(), edits + activity.iter().filter(|item| item.kind == "Event").count());
        assert!(times.windows(2).all(|pair| pair[0] >= pair[1]), "newest first");
        let ordinary = tod_core::collection::model::rows(&everything, &crate::saved::shipped_collections().collections.into_iter().find(|c| c.id == "all-items").unwrap(), &Default::default());
        assert!(ordinary.iter().all(|row| row.item.as_ref().is_none_or(|item| !tod_core::collection::model::ACTIVITY_KINDS.contains(&item.kind))), "All items stays free of Activity");
        let one = activity.iter().find(|item| item.kind == "Edit").unwrap();
        let detail = backend.improvement_detail(one.id.to_string());
        let detail = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(detail).unwrap().unwrap();
        assert!(detail.sections.iter().any(|s| s.heading == "Before and after"), "an Edit shows its before and after");
        assert!(detail.actions.is_empty(), "a direct edit offers no Reverse here");
        let named = |name: &str| items.iter().find(|item| item.name.as_ref() == name).unwrap_or_else(|| panic!("{name} loads"));
        assert_eq!(named(PARENT).id.as_ref(), ids[PARENT]);
        assert_eq!(named(PARENT).kind, "Node");
        assert_eq!(named(CHILD_A).kind, "Task");
        assert_eq!(named(SPEC_1).kind, "Product definition");
        assert_eq!(named(GRANDCHILD).parent.as_deref(), Some(ids[CHILD_A].as_str()));
        assert_eq!(named(PARENT).tags.to_vec(), ["Design", "Keyboard-first"]);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].item.as_ref(), ids[GRANDCHILD]);
        assert!(decisions[0].brief.diagram.is_some() && !decisions[0].brief.found.is_empty() && !decisions[0].brief.requirements.is_empty());
        assert!(decisions[0].brief.effects[1].is_some(), "the second option says what it changes");
        drop(backend);
        let dir = scratch.path().to_path_buf();
        drop(scratch);
        assert!(!dir.exists(), "the scratch root is removed");
    }

    /// The app's own ops over a store: a suggestion loads, Accept without a
    /// Linear key is refused and leaves it open, Dismiss is recorded, and the
    /// task never waits on the user for it.
    #[test]
    fn a_suggestion_is_read_and_decided_through_the_store() {
        use tod_store::interview::ACTOR_USER;
        use tod_store::suggestions::{FILED_BY_APP, NewSuggestion};
        let scratch = Scratch::new().unwrap();
        let ids = seed(scratch.path()).unwrap();
        let node: Uuid = ids[CHILD_A].parse().unwrap();
        let fleet = FleetStore::open(scratch.path()).unwrap();
        let new = NewSuggestion::follow_up_ticket(node, "Follow up", "As written.", FILED_BY_APP);
        fleet.interview(FILED_BY_APP, InterviewCommand::FileSuggestion(new)).unwrap();
        fleet.writer().flush().unwrap();
        let read = |fleet: &FleetStore| fleet.read(|conn| tod_store::suggestions::list_for_node(conn, node)).unwrap();
        let one = read(&fleet).remove(0);
        let refused = tod_core::suggestions::accept_from_panel(&fleet, one.id, ACTOR_USER).unwrap_err();
        assert!(refused.to_string().contains("cannot create the ticket"), "{refused:#}");
        assert!(read(&fleet)[0].is_open());
        drop(fleet);
        {
            let backend = crate::live::Backend::open_scratch(scratch.path()).unwrap();
            let wait = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let shown = wait.block_on((backend.suggestion_ops().load)(node)).unwrap();
            assert_eq!(shown, [one.clone()]);
            assert_eq!(backend.load_collection().unwrap().1.len(), 1, "only the seeded decision waits");
        }
        let fleet = FleetStore::open(scratch.path()).unwrap();
        tod_core::suggestions::dismiss(&fleet, one.id, ACTOR_USER).unwrap();
        assert!(!read(&fleet)[0].is_open());
    }

    #[test]
    fn the_seeded_notices_load_and_reading_and_muting_go_through_the_store() {
        let scratch = Scratch::new().unwrap();
        let ids = seed(scratch.path()).unwrap();
        let backend = crate::live::Backend::open_scratch(scratch.path()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let board = rt.block_on(backend.load_notices()).unwrap().unwrap();
        assert_eq!(board.unread(), 2);
        assert!(board.muted.is_empty());
        let decision = board.notices.iter().find(|n| n.kind == "decision").unwrap();
        assert_eq!(decision.node.map(|n| n.to_string()).as_deref(), Some(ids[GRANDCHILD].as_str()));
        // The scratch reader refuses every write, and says so.
        let refused = rt.block_on(backend.notices_act(crate::collection::notices::Act::ReadAll)).unwrap();
        assert!(refused.is_err(), "{refused:?}");
    }

    #[test]
    fn the_board_double_keeps_the_stores_rules() {
        let mut board = Board::default();
        assert!(apply(&mut board, &Act::Pause(true)).is_err(), "off: no pause");
        apply(&mut board, &Act::Enable(true)).unwrap();
        apply(&mut board, &Act::Pause(true)).unwrap();
        assert_eq!(board.status(), "Paused");
    }
}

/// A conversation of `turns` messages (odd ones the user's), as core gives it.
pub(crate) fn conversation(turns: usize) -> tod_core::chat::Page {
    use tod_store::conversation::{Focus, ProtocolKind, Turn, TurnRole};
    let (node, conversation) = (Uuid::new_v4(), Uuid::new_v4());
    let launch = tod_agent::AgentLaunchOptions {
        platform: tod_agent::AgentPlatform::Claude,
        model: "opus".into(),
        effort: "high".into(),
    };
    let turns = (1..=turns)
        .map(|n| Turn {
            seq: n as i64,
            role: if n % 2 == 1 { TurnRole::User } else { TurnRole::Agent },
            body: format!("Message {n}. {}", "It carries enough words to take a few lines in the transcript. ".repeat(4)),
            parts: Vec::new(),
            sent_context: None,
            attachments: Vec::new(),
            created_at: n as i64 * 1000,
        })
        .collect();
    tod_core::chat::Page {
        title: "A conversation".into(),
        question: None,
        entries: Vec::new(),
        id: Some(conversation),
        chat: Some(tod_core::chat::Chat {
            id: conversation,
            focus: Focus::Node(node),
            protocol: ProtocolKind::Outline,
            title: "A conversation".into(),
            chosen: None,
            used: None,
            turns,
            queue: Vec::new(),
            changes: Vec::new(),
            live: None,
            error: None,
            writable: true,
        }),
        default_launch: launch,
    }
}
