use super::host::ChatHost;
use super::*;
use crate::interview::test_support::{Fixture, fixture};
use crate::media::MediaPaths;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tod_agent::{AgentProvider, AgentRunHandle, AgentRunState, PermissionOption, PermissionRequest, RunId, SessionTurn};
use tod_store::chats::{Op, QueueOp, Send};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::OutlineMutation;

/// Every session turn sent, and the state the test gives each run.
#[derive(Default)]
struct Script {
    turns: Vec<(RunId, SessionTurn)>,
    states: HashMap<RunId, AgentRunState>,
    answered: Vec<(RunId, String)>,
    /// The sessions let go of.
    closed: Vec<String>,
    /// As an agent that takes none.
    refuses_images: bool,
}

/// An agent whose turns run until the test ends them.
#[derive(Clone, Default)]
struct Held(Arc<Mutex<Script>>);

impl Held {
    fn set(&self, run: RunId, state: AgentRunState) {
        self.0.lock().unwrap().states.insert(run, state);
    }

    /// The run of the turn whose message ends with `text`.
    fn run_of(&self, text: &str) -> RunId {
        self.turn(text).0
    }

    fn turn(&self, text: &str) -> (RunId, SessionTurn) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let found = self.0.lock().unwrap().turns.iter().find(|(_, t)| t.prompt_blocks().concat().contains(text)).cloned();
            if let Some(found) = found {
                return found;
            }
            assert!(Instant::now() < until, "`{text}` never reached the agent");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl AgentProvider for Held {
    fn start_fleet_agent(
        &mut self,
        _: &str,
        _: PathBuf,
        _: String,
        _: AgentLaunchOptions,
        _: String,
        _: tod_agent::AgentEnvironment,
    ) -> anyhow::Result<AgentRunHandle> {
        anyhow::bail!("not used")
    }
    fn send_session_turn(&mut self, turn: SessionTurn) -> anyhow::Result<AgentRunHandle> {
        let id = RunId::new();
        let mut script = self.0.lock().unwrap();
        if script.refuses_images && !turn.images.is_empty() {
            anyhow::bail!("this agent does not accept images; send the message without them");
        }
        script.states.insert(id, AgentRunState::InFlight(Some("Thinking".into())));
        script.turns.push((id, turn));
        Ok(AgentRunHandle { id })
    }
    fn session_id(&self, key: &str) -> Option<String> {
        Some(format!("agent-{key}"))
    }
    fn session_catalog(&self, _: &str) -> Option<tod_agent::AcpSessionCatalog> {
        Some(tod_agent::AcpSessionCatalog { models: vec!["brand-new".into()], efforts: vec![], accepts_images: false, can_resume: true })
    }
    fn fleet_run_session_id(&self, _: RunId) -> Option<String> {
        None
    }
    fn session_context_chars(&self, _: &str) -> Option<u64> {
        None
    }
    fn close_session(&mut self, key: &str) {
        self.0.lock().unwrap().closed.push(key.into());
    }
    fn poll_run(&mut self, id: RunId) -> Option<AgentRunState> {
        self.0.lock().unwrap().states.get(&id).cloned()
    }
    fn respond_to_permission(&mut self, id: RunId, option: &str) -> anyhow::Result<()> {
        let mut script = self.0.lock().unwrap();
        script.answered.push((id, option.into()));
        script.states.insert(id, AgentRunState::Success(Some("allowed".into())));
        Ok(())
    }
    fn cancel_run(&mut self, _: RunId) -> anyhow::Result<()> {
        Ok(())
    }
}

fn host(fx: &Fixture) -> (ChatHost, Held) {
    let agent = Held::default();
    let shared: tod_agent::SharedAgent = Arc::new(Mutex::new(Box::new(agent.clone())));
    let root = fx.root.clone();
    let host = ChatHost::new(fx.fleet.clone(), shared, move || {
        Ok(ConversationConfig {
            data_root: root.clone(),
            media: MediaPaths::from_media_root(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tod/media")).unwrap(),
            launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
            settings_path: None,
            context: Default::default(),
        })
    });
    (host, agent)
}

fn message(fx: &Fixture, conversation: Uuid, text: &str) -> Send {
    Send { conversation, focus: Focus::Node(fx.node), text: text.into(), attachments: Vec::new(), launch: None, request: None }
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the host still works on `id`. (A chat read from the store drops a
/// running state as soon as its reply is stored.)
fn replying(host: &ChatHost, id: Uuid) -> bool {
    host.snapshot().iter().any(|chat| chat.conversation == id && chat.running)
}

fn view(fx: &Fixture, host: &ChatHost, id: Uuid) -> Chat {
    let live = host.snapshot();
    fx.fleet.read(|conn| load(conn, id, &live)).unwrap().unwrap()
}

fn list(fx: &Fixture, host: &ChatHost) -> Vec<(Uuid, Option<Mark>)> {
    let live = host.snapshot();
    let entries = fx.fleet.read(|conn| entries(conn, fx.node, None, &live)).unwrap();
    entries.into_iter().map(|entry| (entry.id, entry.mark)).collect()
}

#[test]
fn ten_conversations_on_one_item_reply_at_the_same_time() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    for (n, id) in ids.iter().enumerate() {
        host.send(message(&fx, *id, &format!("question number {n}."))).unwrap();
    }
    let runs: Vec<RunId> = (0..10).map(|n| agent.run_of(&format!("question number {n}."))).collect();
    assert_eq!(host.snapshot().iter().filter(|chat| chat.running).count(), 10);
    assert!(list(&fx, &host).iter().all(|(_, mark)| *mark == Some(Mark::Working)));

    // The last one finishes first; the others go on.
    agent.set(runs[9], AgentRunState::Success(Some("answer nine".into())));
    wait("the last to finish", || !replying(&host, ids[9]));
    assert_eq!(view(&fx, &host, ids[9]).turns.last().unwrap().body, "answer nine");
    assert_eq!(host.snapshot().iter().filter(|chat| chat.running).count(), 9);

    for run in &runs[..9] {
        agent.set(*run, AgentRunState::Success(Some("done".into())));
    }
    assert!(host.wait_idle(Duration::from_secs(20)));
    assert_eq!(list(&fx, &host).len(), 10);
}

#[test]
fn a_finished_reply_is_unread_until_it_is_seen() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    host.send(message(&fx, id, "hello there")).unwrap();
    agent.set(agent.run_of("hello there"), AgentRunState::Success(Some("hi".into())));
    assert!(host.wait_idle(Duration::from_secs(20)));
    assert_eq!(list(&fx, &host), vec![(id, Some(Mark::Unread))]);
    let marks = fx.fleet.read(|conn| item_marks(conn, &host.snapshot())).unwrap();
    assert_eq!(marks.get(&fx.node), Some(&Mark::Unread));

    let seq = view(&fx, &host, id).last_seq();
    fx.fleet.interview(ACTOR_USER, InterviewCommand::Chats(Op::Seen { conversation: id, seq })).unwrap();
    assert_eq!(list(&fx, &host), vec![(id, None)]);
}

#[test]
fn a_permission_outranks_the_other_marks_and_is_answered() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let (asking, working) = (Uuid::new_v4(), Uuid::new_v4());
    host.send(message(&fx, asking, "run the tests")).unwrap();
    host.send(message(&fx, working, "something else")).unwrap();
    let run = agent.run_of("run the tests");
    let other = agent.run_of("something else");
    agent.set(run, AgentRunState::NeedsPermission(PermissionRequest {
        run,
        title: "cargo test".into(),
        options: vec![PermissionOption { id: "yes".into(), label: "Allow".into(), kind: "allow_once".into() }],
    }));
    wait("the permission", || list(&fx, &host).contains(&(asking, Some(Mark::Permission))));
    let marks = fx.fleet.read(|conn| item_marks(conn, &host.snapshot())).unwrap();
    assert_eq!(marks.get(&fx.node), Some(&Mark::Permission));

    assert!(host.respond(asking, RunId::new(), "yes").is_err(), "an answer to another run is refused");
    host.respond(asking, run, "yes").unwrap();
    wait("the reply", || !replying(&host, asking));
    assert_eq!(agent.0.lock().unwrap().answered, vec![(run, "yes".to_string())]);
    agent.set(other, AgentRunState::Success(None));
    assert!(host.wait_idle(Duration::from_secs(20)));
}

#[test]
fn a_message_runs_on_the_agent_picked_for_it_and_starts_no_other() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    let picked = AgentLaunchOptions { platform: AgentPlatform::Cursor, model: "grok-4.7".into(), effort: String::new() };
    host.send(Send { launch: Some(picked.clone()), ..message(&fx, id, "with grok") }).unwrap();
    let (run, turn) = agent.turn("with grok");
    assert_eq!((turn.options.platform, turn.options.model.as_str()), (AgentPlatform::Cursor, "grok-4.7"));
    agent.set(run, AgentRunState::Success(Some("ok".into())));
    assert!(host.wait_idle(Duration::from_secs(20)));
    assert_eq!(agent.0.lock().unwrap().turns.len(), 1);
    assert_eq!(view(&fx, &host, id).chosen, Some(picked));
    // What the provider offered is in the next chat's list, with no effort.
    let cursor = fx.fleet.read(|conn| providers(conn, Some(&[AgentPlatform::Cursor]))).unwrap().remove(0);
    assert!(cursor.models.contains(&"brand-new".to_string()) && cursor.efforts.is_empty(), "{cursor:?}");
}

#[test]
fn stopping_one_reply_leaves_the_others_and_says_so() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let (stopped, kept) = (Uuid::new_v4(), Uuid::new_v4());
    host.send(message(&fx, stopped, "stop me")).unwrap();
    host.send(message(&fx, kept, "keep me")).unwrap();
    agent.run_of("stop me");
    let run = agent.run_of("keep me");
    host.cancel(stopped).unwrap();
    wait("the stop", || !replying(&host, stopped));
    let last = view(&fx, &host, stopped).turns.last().cloned().unwrap();
    assert_eq!((last.role, last.body.as_str()), (TurnRole::Error, "Stopped"));
    assert!(replying(&host, kept));
    agent.set(run, AgentRunState::Success(None));
    assert!(host.wait_idle(Duration::from_secs(20)));
}

#[test]
fn a_terminal_takes_a_conversations_session_only_while_no_reply_is_running() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    assert!(host.release(id).unwrap_err().to_string().contains("nothing has been said"));
    host.send(message(&fx, id, "go")).unwrap();
    let run = agent.run_of("go");
    assert!(host.release(id).unwrap_err().to_string().contains("still replying"));
    assert!(agent.0.lock().unwrap().closed.is_empty());
    agent.set(run, AgentRunState::Success(None));
    assert!(host.wait_idle(Duration::from_secs(20)));
    host.release(id).unwrap();
    assert_eq!(agent.0.lock().unwrap().closed, [format!("conversation-{id}")]);
}

/// The words queued in `id`, the next first.
fn queued(fx: &Fixture, id: Uuid) -> Vec<String> {
    fx.fleet.read(|conn| chats::queue(conn, id)).unwrap().into_iter().map(|queued| queued.send.text).collect()
}

fn item(fx: &Fixture, id: Uuid, text: &str) -> Uuid {
    fx.fleet.read(|conn| chats::queue(conn, id)).unwrap().into_iter().find(|q| q.send.text == text).unwrap().id
}

fn end(agent: &Held, text: &str) {
    agent.set(agent.run_of(text), AgentRunState::Success(Some(format!("did {text}"))));
}

#[test]
fn messages_sent_while_replying_go_in_order_as_each_reply_ends() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    // Right behind the first message, before the conversation is even saved.
    assert!(!host.send(message(&fx, id, "alpha")).unwrap());
    for text in ["bravo", "charlie", "delta"] {
        assert!(host.send(message(&fx, id, text)).unwrap());
    }
    assert_eq!(queued(&fx, id), ["bravo", "charlie", "delta"]);
    host.queue(id, QueueOp::Move { item: item(&fx, id, "delta"), to: 1 }).unwrap();
    host.queue(id, QueueOp::Remove { item: item(&fx, id, "bravo") }).unwrap();
    assert_eq!(queued(&fx, id), ["delta", "charlie"]);
    for text in ["alpha", "delta", "charlie"] {
        end(&agent, text);
    }
    wait("the queue to empty", || queued(&fx, id).is_empty() && !replying(&host, id));
    let said: Vec<String> = view(&fx, &host, id).turns.into_iter().map(|turn| turn.body).collect();
    assert_eq!(said, ["alpha", "did alpha", "delta", "did delta", "charlie", "did charlie"]);
}

#[test]
fn a_stopped_or_failed_reply_holds_the_queue_until_the_user_sends() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    host.send(message(&fx, id, "alpha")).unwrap();
    agent.run_of("alpha");
    host.send(message(&fx, id, "bravo")).unwrap();
    host.cancel(id).unwrap();
    wait("the stop", || !replying(&host, id));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!host.has_running());
    assert_eq!(queued(&fx, id), ["bravo"]);
    // A new message goes at once, and the queue after it.
    assert!(!host.send(message(&fx, id, "charlie")).unwrap());
    end(&agent, "charlie");
    agent.run_of("bravo");
    host.send(message(&fx, id, "delta")).unwrap();
    agent.set(agent.run_of("bravo"), AgentRunState::Failure("no credit".into()));
    wait("the failure", || !replying(&host, id));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(queued(&fx, id), ["delta"]);
    // Sending the held one starts it.
    host.queue(id, QueueOp::SendNow { item: item(&fx, id, "delta") }).unwrap();
    end(&agent, "delta");
    wait("the last reply", || queued(&fx, id).is_empty() && !replying(&host, id));
}

#[test]
fn send_now_stops_the_reply_and_goes_first() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    host.send(message(&fx, id, "alpha")).unwrap();
    agent.run_of("alpha");
    host.send(message(&fx, id, "bravo")).unwrap();
    host.send(message(&fx, id, "charlie")).unwrap();
    host.queue(id, QueueOp::SendNow { item: item(&fx, id, "charlie") }).unwrap();
    end(&agent, "charlie");
    end(&agent, "bravo");
    wait("the queue to empty", || queued(&fx, id).is_empty() && !replying(&host, id));
    let said: Vec<String> = view(&fx, &host, id).turns.into_iter().map(|turn| turn.body).collect();
    assert_eq!(said, ["alpha", "Stopped to send your next message", "charlie", "did charlie", "bravo", "did bravo"]);
}

#[test]
fn a_message_being_edited_is_not_sent_until_the_edit_ends() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let (id, me) = (Uuid::new_v4(), Uuid::new_v4());
    host.send(message(&fx, id, "alpha")).unwrap();
    host.send(message(&fx, id, "bravo")).unwrap();
    let bravo = item(&fx, id, "bravo");
    host.queue(id, QueueOp::Edit { item: bravo, by: me }).unwrap();
    assert!(host.queue(id, QueueOp::Edit { item: bravo, by: Uuid::new_v4() }).is_err(), "one editor at a time");
    end(&agent, "alpha");
    wait("the reply", || !replying(&host, id));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(queued(&fx, id), ["bravo"]);
    assert!(host.has_work(), "the daemon stays for it");
    host.queue(id, QueueOp::Save { item: bravo, by: me, text: "better".into(), attachments: Vec::new() }).unwrap();
    end(&agent, "better");
    wait("the queue to empty", || queued(&fx, id).is_empty() && !replying(&host, id));
    assert!(host.queue(id, QueueOp::Save { item: bravo, by: me, text: "late".into(), attachments: Vec::new() }).is_err());
}

#[test]
fn a_queue_goes_on_after_a_restart_unless_the_reply_was_cut_off() {
    let fx = fixture();
    let (first, agent) = host(&fx);
    let (ended, cut) = (Uuid::new_v4(), Uuid::new_v4());
    for id in [ended, cut] {
        first.send(message(&fx, id, &format!("alpha {id}"))).unwrap();
        first.send(message(&fx, id, &format!("bravo {id}"))).unwrap();
        agent.run_of(&format!("alpha {id}"));
    }
    // One reply ends as the daemon shuts down; the other is cut off.
    first.inner_draining_for_test();
    end(&agent, &format!("alpha {ended}"));
    wait("the reply", || !replying(&first, ended));
    first.drain(Duration::from_millis(50));
    assert_eq!((queued(&fx, ended).len(), queued(&fx, cut).len()), (1, 1));

    let (second, agent) = host(&fx);
    second.recover().unwrap();
    second.resume_queues().unwrap();
    end(&agent, &format!("bravo {ended}"));
    wait("the queued message", || queued(&fx, ended).is_empty() && !replying(&second, ended));
    assert_eq!(queued(&fx, cut), [format!("bravo {cut}")]);
    assert!(!replying(&second, cut));
}

#[test]
fn draining_stops_what_is_left_and_takes_no_more() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    host.send(message(&fx, id, "long work")).unwrap();
    agent.run_of("long work");
    host.drain(Duration::from_millis(50));
    assert!(!host.has_running());
    assert!(view(&fx, &host, id).turns.last().unwrap().body.starts_with("Interrupted"));
    assert!(host.send(message(&fx, Uuid::new_v4(), "more")).is_err());
}

#[test]
fn a_chat_kept_in_a_file_becomes_a_conversation_and_the_file_moves() {
    let fx = fixture();
    let hex = |key: &str| key.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let id = Uuid::new_v4();
    let dir = fx.root.join("zgx-chats").join(hex(&fx.node.to_string()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}.json"));
    std::fs::write(&file, serde_json::json!({
        "id": id, "harness": "Claude", "updated": 1_797_894_995_330i64,
        "messages": [
            {"user": true, "text": "why?", "started": 1797894973.3, "blocks": [], "switch": null},
            {"user": false, "text": "because", "started": 1797894990.9, "blocks": [], "switch": null},
        ],
    }).to_string()).unwrap();
    // One about an item that is gone stays.
    let gone = fx.root.join("zgx-chats").join(hex(&Uuid::new_v4().to_string()));
    std::fs::create_dir_all(&gone).unwrap();
    let left = gone.join(format!("{}.json", Uuid::new_v4()));
    std::fs::copy(&file, &left).unwrap();

    let (done, problems) = import::run(&fx.fleet);
    assert_eq!((done, problems.len()), (1, 1), "{problems:?}");
    assert!(!file.exists() && left.exists());
    assert!(fx.root.join("zgx-chats-imported").join(hex(&fx.node.to_string())).join(format!("{id}.json")).exists());
    let chat = fx.fleet.read(|conn| load(conn, id, &[])).unwrap().unwrap();
    assert_eq!(chat.title, "why?");
    assert_eq!(chat.turns.iter().map(|t| t.body.as_str()).collect::<Vec<_>>(), ["why?", "because"]);
    // Imported chats were read already.
    assert!(fx.fleet.read(|conn| conversation_marks(conn, &[])).unwrap().is_empty());
}

/// A conversation on the fixture's node, and what its agent wrote.
fn agent_writes(fx: &Fixture, mutations: Vec<OutlineMutation>) -> Uuid {
    let id = Uuid::new_v4();
    fx.user(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Node(fx.node),
        protocol: ProtocolKind::Outline,
        platform: None,
        model: None,
        effort: None,
    });
    for mutation in mutations {
        fx.act(&tod_store::conversation::actor_for(id), InterviewCommand::Outline { mutation }).unwrap();
    }
    id
}

fn changes_of(fx: &Fixture, id: Uuid) -> Vec<changes::Change> {
    fx.fleet.read(|conn| changes::list(conn, id)).unwrap()
}

fn requirement(node: Uuid, id: Uuid, body: &str) -> OutlineMutation {
    OutlineMutation::CreateObligation {
        obligation_id: Some(id),
        node_id: node,
        kind: "requirement".into(),
        after_id: None,
        before: false,
        section: None,
        body: body.into(),
        phase: "requirements".into(),
    }
}

fn body(id: Uuid, body: &str) -> OutlineMutation {
    OutlineMutation::UpdateObligationBody { obligation_id: id, body: body.into() }
}

#[test]
fn a_chats_change_is_listed_reversed_and_applied_again() {
    let fx = fixture();
    let old = fx.obligation("Exports are CSV.");
    let id = agent_writes(&fx, vec![body(old, "Exports are JSON.")]);

    let changes = changes_of(&fx, id);
    assert_eq!(changes.len(), 1);
    let change = &changes[0];
    assert_eq!(
        (change.what.as_str(), change.was.as_deref(), change.text.as_str(), change.on.as_deref()),
        ("Changed requirement", Some("Exports are CSV."), "Exports are JSON.", Some("Interview node"))
    );
    assert_eq!(changes::reverse(&fx.fleet, id, &change.actions, None).unwrap(), changes::Outcome::Reversed);

    let again = &changes_of(&fx, id)[0];
    assert!(again.reversed);
    assert_eq!((again.was.as_deref(), again.text.as_str()), (None, "Exports are CSV."));
    assert_eq!(changes::reverse(&fx.fleet, id, &again.actions, None).unwrap(), changes::Outcome::Reversed);
    assert_eq!(changes_of(&fx, id)[0].text, "Exports are JSON.");
}

#[test]
fn reversing_past_a_later_edit_asks_first_and_asks_again_when_that_changes() {
    let fx = fixture();
    let old = fx.obligation("One.");
    let id = agent_writes(&fx, vec![body(old, "Two.")]);
    fx.outline(body(old, "Three, by hand."));
    let actions = changes_of(&fx, id)[0].actions.clone();

    let changes::Outcome::Confirm(ask) = changes::reverse(&fx.fleet, id, &actions, None).unwrap() else { panic!("reversed unasked") };
    assert_eq!(ask.changed_since[0].text, "Three, by hand.");
    assert_eq!(changes_of(&fx, id)[0].text, "Three, by hand.");

    fx.outline(body(old, "Four, by hand."));
    let changes::Outcome::Confirm(next) = changes::reverse(&fx.fleet, id, &actions, Some(&ask)).unwrap() else {
        panic!("lost an edit the user was not shown")
    };
    assert_eq!(changes::reverse(&fx.fleet, id, &actions, Some(&next)).unwrap(), changes::Outcome::Reversed);
    assert_eq!(changes_of(&fx, id)[0].text, "One.");
}

#[test]
fn reversing_an_added_task_names_all_that_goes_with_it() {
    let fx = fixture();
    let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
    let (task, by_agent, by_hand) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let id = agent_writes(
        &fx,
        vec![
            OutlineMutation::CreateNode {
                node_id: Some(task),
                list_id,
                parent_id: Some(fx.node),
                anchor_id: None,
                position: tod_store::outline::CreatePosition::Child,
                title: "Fresh".into(),
            },
            OutlineMutation::EnableCapabilities { node_id: task, capabilities: vec![tod_store::outline::Capability::Spec] },
            requirement(task, by_agent, "Made in the chat."),
        ],
    );
    fx.outline(requirement(task, by_hand, "Made by hand."));

    let changes = changes_of(&fx, id);
    let added = changes.iter().find(|change| change.item == task).unwrap();
    let changes::Outcome::Confirm(ask) = changes::reverse(&fx.fleet, id, &added.actions, None).unwrap() else { panic!("reversed unasked") };
    assert_eq!(ask.also.iter().map(|change| change.text.as_str()).collect::<Vec<_>>(), ["Made in the chat."]);
    assert_eq!(ask.others, ["Requirement on \"Fresh\": Made by hand."]);

    // Reversing everything at once still names what was made by hand.
    let all: Vec<i64> = changes.iter().flat_map(|change| change.actions.clone()).collect();
    let changes::Outcome::Confirm(whole) = changes::reverse(&fx.fleet, id, &all, None).unwrap() else { panic!("reversed unasked") };
    assert_eq!((whole.also.len(), whole.others.len()), (0, 1));

    assert_eq!(changes::reverse(&fx.fleet, id, &added.actions, Some(&ask)).unwrap(), changes::Outcome::Reversed);
    let left = changes_of(&fx, id);
    assert!(left.iter().all(|change| change.reversed), "{left:?}");
    assert_eq!(left.iter().find(|change| change.item == task).unwrap().text, "Fresh");
}

#[test]
fn a_task_with_files_of_its_own_is_not_deleted_by_a_reversal() {
    let fx = fixture();
    let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
    let task = Uuid::new_v4();
    let id = agent_writes(
        &fx,
        vec![OutlineMutation::CreateNode {
            node_id: Some(task),
            list_id,
            parent_id: Some(fx.node),
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Child,
            title: "Fresh".into(),
        }],
    );
    rusqlite::Connection::open(fx.root.join("tod.db"))
        .unwrap()
        .execute(
            "INSERT INTO node_files_locations (node_id, source_node_id, recipe, sandbox, created_at, updated_at) VALUES (?1, ?1, 'r', 'tod-x', 1, 1)",
            [tod_store::outline::uuid_blob::uuid_to_blob(task)],
        )
        .unwrap();
    let error = changes::reverse(&fx.fleet, id, &changes_of(&fx, id)[0].actions, None).unwrap_err().to_string();
    assert!(error.contains("\"Fresh\", which has files of its own"), "{error}");
    assert!(!changes_of(&fx, id)[0].reversed);
}

/// An image attached to a message reaches the agent with it, also when the
/// message waited in the queue and was edited there.
#[test]
fn a_messages_images_go_to_the_agent_with_it_and_stay_with_the_turn() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    let id = Uuid::new_v4();
    let image = |shade: u8| {
        let pixels = images::Picture::Pixels { width: 1, height: 1, rgba: vec![shade, 0, 0, 255] };
        images::attach(&fx.root, id, pixels).unwrap()
    };
    let (first, second, third) = (image(1), image(2), image(3));
    let data = |kept: &tod_store::conversation::TurnAttachment| tod_agent::PromptImage { mime_type: "image/png".into(), data: kept.read(&fx.root).unwrap() };
    host.send(Send { attachments: vec![first.clone()], ..message(&fx, id, "look at this") }).unwrap();
    let (run, turn) = agent.turn("look at this");
    assert_eq!(turn.images, [data(&first)]);

    // Images alone, queued, then changed.
    assert!(host.send(Send { attachments: vec![second], ..message(&fx, id, "") }).unwrap());
    let item = view(&fx, &host, id).queue[0].id;
    let by = Uuid::new_v4();
    host.queue(id, QueueOp::Edit { item, by }).unwrap();
    host.queue(id, QueueOp::Save { item, by, text: "and this".into(), attachments: vec![third.clone()] }).unwrap();
    agent.set(run, AgentRunState::Success(Some("seen".into())));
    let (run, turn) = agent.turn("and this");
    assert_eq!(turn.images, [data(&third)]);
    agent.set(run, AgentRunState::Success(Some("seen too".into())));
    wait("the last reply", || !replying(&host, id));
    let sent: Vec<_> = view(&fx, &host, id).turns.into_iter().filter(|turn| turn.role == TurnRole::User).map(|turn| turn.attachments).collect();
    assert_eq!(sent, [vec![first.clone()], vec![third]]);

    std::fs::remove_file(first.path(&fx.root)).unwrap();
    let error = host.send(Send { attachments: vec![first], ..message(&fx, id, "again") }).unwrap_err();
    assert!(format!("{error:#}").contains("an attached image is gone"), "{error:#}");
}

/// The user must not be left thinking the agent saw it.
#[test]
fn an_agent_that_takes_no_images_fails_the_message_and_says_so() {
    let fx = fixture();
    let (host, agent) = host(&fx);
    agent.0.lock().unwrap().refuses_images = true;
    let id = Uuid::new_v4();
    let image = images::attach(&fx.root, id, images::Picture::Pixels { width: 1, height: 1, rgba: vec![0; 4] }).unwrap();
    host.send(Send { attachments: vec![image], ..message(&fx, id, "look") }).unwrap();
    wait("the refusal", || !replying(&host, id) && view(&fx, &host, id).turns.len() > 1);
    let turns = view(&fx, &host, id).turns;
    assert_eq!(turns.iter().map(|turn| turn.role).collect::<Vec<_>>(), [TurnRole::User, TurnRole::Error]);
    assert!(turns[1].body.contains("does not accept images"), "{}", turns[1].body);
    assert!(agent.0.lock().unwrap().turns.is_empty(), "nothing was sent without it");
}

/// Words of a request that confuse the user go to the session that read it,
/// which takes the user's messages while the request waits for them; with no
/// session they become a lesson.
#[test]
fn confusing_words_go_to_the_session_that_read_the_request_or_become_a_lesson() {
    use crate::confusing::{Flagged, flag};
    use tod_store::{decisions::NewDecision, triage};
    let fx = fixture();
    let (host, agent) = host(&fx);
    // (The session reads the request in the task's files.)
    fx.fleet
        .enqueue_outline(tod_store::outline::OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![tod_store::outline::Capability::Files] })
        .unwrap();
    let place = tod_store::fleet::FilesPlace {
        id: Uuid::new_v4().to_string(),
        name: "here".into(),
        repo: Some(fx.root.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let place_id = Some(place.id.clone());
    fx.fleet.enqueue(tod_store::fleet::FleetMutation::SaveFilesPlace { place }).unwrap();
    fx.fleet.enqueue(tod_store::fleet::FleetMutation::SetNodeFilesPlace { node_id: fx.node.to_string(), place_id }).unwrap();
    fx.fleet.writer().flush().unwrap();
    let ask = |question: &str| -> Uuid {
        let command = InterviewCommand::AskDecision {
            node_id: fx.node,
            conversation_id: None,
            protocol: Some("implementation".into()),
            decision: NewDecision { question: question.into(), reason: "intent".into(), guard_reask: true, ..Default::default() },
        };
        fx.fleet.interview(tod_store::interview::ACTOR_AGENT, command).unwrap()["id"].as_str().unwrap().parse().unwrap()
    };
    let request = ask("Which cohort gets it?");
    let conn = tod_store::rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    let session = ConversationRepo::new(&conn).create(Focus::Node(fx.node), ProtocolKind::Triage, None, None, None).unwrap().id;
    let op = |op| fx.fleet.interview("autopilot", InterviewCommand::Triage(op)).unwrap();
    op(triage::Op::Start { decision: request, conversation: session });
    let error = host.send(message(&fx, session, "hello")).unwrap_err();
    assert!(format!("{error:#}").contains("only the task's runner continues"), "{error:#}");

    op(triage::Op::Escalate { decision: request, conversation: session, brief: "Pick the cohort.".into(), options: None, recommended: None });
    let asked = flag(&fx.fleet, request, " the cohort ").unwrap();
    let Flagged::Ask { node, request: about, conversation, message: said } = asked else { panic!("{asked:?}") };
    assert_eq!((node, about, conversation), (fx.node, request, session));
    assert!(said.contains("\"the cohort\""), "{said}");
    assert!(view(&fx, &host, session).writable);
    host.send(Send { request: Some(request), ..message(&fx, session, &said) }).unwrap();
    agent.set(agent.run_of("\"the cohort\""), AgentRunState::Success(Some("The first ten customers.".into())));
    assert!(host.wait_idle(Duration::from_secs(20)));
    assert_eq!(view(&fx, &host, session).turns.last().unwrap().body, "The first ten customers.");

    let alone = ask("And when?");
    assert_eq!(flag(&fx.fleet, alone, "when").unwrap(), Flagged::Noted);
    let lessons = fx.fleet.read(|conn| Ok(tod_store::lessons::for_decision(conn, alone)?)).unwrap();
    assert_eq!(lessons.iter().map(|lesson| lesson.user_quote.as_str()).collect::<Vec<_>>(), ["when"]);
    assert!(flag(&fx.fleet, alone, "  ").is_err());
}
