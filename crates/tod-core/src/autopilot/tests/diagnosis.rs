//! The Shepherd's diagnosis inside the autopilot: a task owed one runs only
//! the diagnosis session, then the run ends.

use super::*;

fn turns(agent: &FakeAgent) -> usize {
    agent.log.lock().unwrap().iter().filter(|(kind, _)| *kind == ProtocolKind::Diagnose).count()
}

#[test]
fn a_task_owed_a_diagnosis_runs_only_that_session_and_records_what_it_found() {
    use tod_store::shepherd::Op;
    let fx = setup();
    let shepherd = |op: Op| fx.fleet.interview(tod_store::shepherd::DAEMON_ACTOR, InterviewCommand::Shepherd(op)).unwrap();
    shepherd(Op::Put {
        node: fx.node,
        group: tod_store::shepherd::MOVING.into(),
        why: Some("Failed: no checkout".into()),
        step: "moved".into(),
        attempts: Some(1),
        at: 1,
    });
    shepherd(Op::Diagnose { node: fx.node, stall: "Failed: no checkout".into(), phase: "active".into(), at: 2 });
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Stopped { reason: format!("{}no checkout", local::FAILED_PREFIX) }, "the real reason stays");
    assert_eq!(turns(&agent), 1);
    assert_eq!(agent.log.lock().unwrap().len(), 1, "nothing but the diagnosis ran");
    let sent = agent.log.lock().unwrap()[0].1.clone();
    assert!(sent.contains("no checkout"), "the session is told why it stalled: {sent}");
    // The session writes as its own conversation, which is what lets
    // `tod-cli shepherd diagnosis` record it.
    let (key, env) = &agent.envs[0];
    let conversation = Uuid::parse_str(key.strip_prefix("conversation-").unwrap()).unwrap();
    let actor = env.iter().find(|(name, _)| name == tod_store::interview::ACTOR_ENV).map(|(_, value)| value.clone());
    assert_eq!(actor, Some(tod_store::conversation::agent_actor_for(conversation)));
    let task = fx.fleet.read(|conn| Ok(tod_store::shepherd::task(conn, fx.node)?)).unwrap().unwrap();
    assert!(!task.diagnose);
    assert_eq!(task.diagnosis.as_deref(), Some(crate::shepherd::NO_CAUSE));
    assert_eq!(task.found, tod_store::shepherd::FOUND_NOTHING);
}
