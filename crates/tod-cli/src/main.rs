//! `tod-cli` — the interface agents use to read and change tod's data.
//!
//! Every mutation goes through `tod_store`'s writer, the same path the GUI
//! uses, so invariants cannot be bypassed. Raw SQL is deliberately not
//! exposed: an agent gets a small verified vocabulary rather than the schema.
//!
//! Interview agents run with `TOD_INTERVIEW_ACTOR` set; their writes are
//! attributed to that session and refused when they would act on something
//! that changed since the session's context was built.

mod args;
mod batch;
mod capabilities;
mod decisions;
mod help;
mod changeset;
mod journey;
mod notices;
mod saved;
mod shepherd;
mod skills;
mod doc_sync;
mod guidance;
mod suggest;
mod relationships;
mod tagcheck;
mod tags;
mod improve;
mod improve_mine;
mod lessons;
mod triage;
mod incoming;
mod content;
mod context;
mod learn;
mod lifecycle;
mod node;
mod operator;
#[cfg(test)]
mod operator_tests;
mod runner;
mod stats;
mod stats_usage;
mod obligations;
mod implements;
mod phase;
mod plan;
mod pr;
mod review;
mod environment;
mod secrets;
mod access;
mod db;
mod test_runs;
mod verdicts;
mod visual_design;
mod wait;

use std::path::PathBuf;
use std::process::ExitCode;
use tod_core::interview::client::InterviewClient;

const USAGE: &str = "\
tod-cli — read and modify tod data

USAGE:
    tod-cli --data-root <PATH> <NOUN> <COMMAND> [OPTIONS]

GLOBAL OPTIONS:
    --data-root <PATH>   Directory holding the tod database (required)
    --json               Emit JSON instead of text
    -h, --help           Show this help

NOUNS:
    node                   Outline nodes: create, inspect, search, move, delete
    obligations            Requirements and constraints attached to a node
    tags                   What a tag means and carries; turn ancestors into tags
    content                A node's details, design, plan, and summary
    context                Saved context sent to a node's agents
    plan                   Structured, dependency-graph plan steps for a node
    visual-design          the UI mockup associated with one obligation
    capabilities           Enable, disable, configure a node's capabilities (spec, lifecycle, agent, ...)
    changeset              This conversation's net changes and unsure flags
    tests                  Record a test run for this implementation
    review                 Code review findings on a node, and their responses
    pr                     Opening and driving a node's pull request
    verdicts               What verification found for each obligation of a node
    incoming               Changes to what a node receives, and the verdict that resolves them
    guidance               The project's skills, files, lenses and checks a node's change needs
    suggest                Out-of-scope work worth doing, filed as a suggestion that never blocks
    learn                  A node's retrospective, stored once per pass
    lifecycle              Send a node back to the phase that got it wrong; the operator's moves
    secrets                Run a command with stored secrets, without seeing them
    db                     Log in to the user's databases through their machine, without seeing the login
    environment            Variables and credentials defined for this work; ask the user for one
    decisions              What the user answers: ask, list, show
    triage                 A triage session answers, escalates or converts the one request it reads
    improve                Sort persistent improvement patterns
    lessons                What the app learned about its own process: list, show, add, decline
    collections            The user's saved collections: list, show (writes are the user's)
    views                  The user's saved views: list, show (writes are the user's)
    notices                What tod told the user about, and muting a task's notices
    shepherd               The Shepherd that gets stalled tasks moving: status, enable, pause, resume
    phase                  Whether a node's lifecycle phase is done: status, ready, certify, reject
    wait                   What a node waits on between sessions: a time, an event, a check
    batch                  Run many commands in one call; the reply lists only the failures
    journey                Read a recorded journey: a node's, or the user's recent activity
    skills                 Skills for working with tod itself, read only when needed

Run `tod-cli <NOUN> --help` for that noun's commands, or
`tod-cli help <WORDS>` to find the commands that mention them
(e.g. `tod-cli help lifecycle`).
";

/// Every noun and its usage text, so `<noun> --help` needs no data root.
const NOUNS: &[(&str, &str)] = &[
    ("node", crate::node::USAGE),
    ("obligations", crate::obligations::USAGE),
    ("plan", crate::plan::USAGE),
    ("visual-design", crate::visual_design::USAGE),
    ("content", crate::content::CONTENT_USAGE),
    ("context", crate::context::USAGE),
    ("capabilities", crate::capabilities::USAGE),
    ("changeset", crate::changeset::USAGE),
    ("tests", crate::test_runs::USAGE),
    ("review", crate::review::USAGE),
    ("pr", crate::pr::USAGE),
    ("verdicts", crate::verdicts::USAGE),
    ("incoming", crate::incoming::USAGE),
    ("guidance", crate::guidance::USAGE),
    ("suggest", crate::suggest::USAGE),
    ("relationships", crate::relationships::USAGE),
    ("tags", crate::tags::USAGE),
    ("learn", crate::learn::USAGE),
    ("lifecycle", crate::lifecycle::USAGE),
    ("secrets", crate::secrets::USAGE),
    ("db", crate::db::USAGE),
    ("access", crate::access::USAGE),
    ("environment", crate::environment::USAGE),
    ("decisions", crate::decisions::USAGE),
    ("triage", crate::triage::USAGE),
    ("tagcheck", crate::tagcheck::USAGE),
    ("lessons", crate::lessons::USAGE),
    ("notices", crate::notices::USAGE),
    ("shepherd", crate::shepherd::USAGE),
    ("collections", crate::saved::COLLECTIONS_USAGE),
    ("views", crate::saved::VIEWS_USAGE),
    ("improve", crate::improve::USAGE),
    ("phase", crate::phase::USAGE),
    ("wait", crate::wait::USAGE),
    ("batch", crate::batch::USAGE),
    ("journey", crate::journey::USAGE),
    ("skills", crate::skills::USAGE),
];

fn main() -> ExitCode {
    tod_build_stamp::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            for message in args::take_ignored_options() {
                eprintln!("tod-cli: warning: {message}");
                report_problem(
                    tod_problems::Level::Warn,
                    &format!("{message}\n{}", failure_context(&args)),
                    data_root_flag(&args).as_deref(),
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("tod-cli: {err:#}");
            // Also to the app's problem log (log panel and toast), under the
            // data root the invocation named, else the one the app passed.
            // Options left unread because the command failed first say nothing.
            args::take_ignored_options();
            report_problem(
                if is_rejection(&err) { tod_problems::Level::Warn } else { tod_problems::Level::Error },
                &format!("{err:#}\n{}", failure_context(&args)),
                data_root_flag(&args).as_deref(),
            );
            ExitCode::FAILURE
        }
    }
}

/// Whether `err` is the command being turned down (misused, a missing
/// argument, a node that is not there, a move the lifecycle refuses), as
/// against tod failing to do something it was asked, rightly. The caller
/// sees the message and corrects itself, which an agent does constantly, so
/// it is a warning in the log and never a toast; only a failure of tod itself
/// (the store, the daemon, the disk, the network) is an error the user is told
/// of.
fn is_rejection(err: &anyhow::Error) -> bool {
    if err.chain().any(|e| e.is::<std::io::Error>()) {
        return false;
    }
    let text = format!("{err:#}").to_ascii_lowercase();
    // A refusal that says "cannot" (recording a review or a phase done before
    // its record is complete) is the command turned down, not tod failing:
    // the agent is told exactly what is missing and retries.
    const REFUSALS: &[&str] = &["cannot be recorded"];
    if REFUSALS.iter().any(|r| text.contains(r)) {
        return true;
    }
    const FAILURES: &[&str] = &[
        "another tod instance",
        "tod-agentd",
        "different build",
        "open store",
        "open the store",
        "database",
        "sqlite",
        "no space left",
        "could not",
        "cannot ",
        "failed",
        "timed out",
        "connection",
        "unauthorized",
    ];
    !FAILURES.iter().any(|f| text.contains(f))
}

/// Where this process reports problems: the data root `run` resolved.
static REPORT_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The `--data-root` value among `args`, if any.
fn data_root_flag(args: &[String]) -> Option<PathBuf> {
    let i = args.iter().position(|a| a == "--data-root")?;
    args.get(i + 1).map(PathBuf::from)
}

/// Tell the app about a failure or warning of this process, in addition to
/// stderr. With no data root known there is nowhere to tell: that is said on
/// stderr too, never dropped.
pub(crate) fn report_problem(level: tod_problems::Level, message: &str, root: Option<&std::path::Path>) {
    let root = root.or_else(|| REPORT_ROOT.get().map(PathBuf::as_path));
    if let Err(err) = tod_problems::report_to(root, "tod-cli", level, None, message) {
        eprintln!("tod-cli: could not record this in the problem log: {err}");
    }
}

/// What the invocation was doing and for whom, for the problem log: the
/// command line (long values cut), then the node and conversation the app
/// started this agent for, looked up by name. A lookup that fails is said, not
/// skipped.
fn failure_context(args: &[String]) -> String {
    use tod_core::conversation::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV};
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data-root" => i += 1,
            "--json" => {}
            word => {
                let word = word.replace('\n', " ");
                let cut: String = word.chars().take(80).collect();
                words.push(if cut.len() < word.len() { format!("{cut}…") } else { cut });
            }
        }
        i += 1;
    }
    let mut out = format!("while running: tod-cli {}", words.join(" "));
    let env = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let root = data_root_flag(args).or_else(|| REPORT_ROOT.get().cloned());
    let actor = env(tod_store::interview::ACTOR_ENV);
    if let Some(actor) = &actor {
        out.push_str(&format!("\nacting as: {actor}"));
    }
    let node = env(IMPLEMENT_NODE_ENV).map(|raw| (raw.clone(), uuid::Uuid::parse_str(&raw)));
    let conversation = env(IMPLEMENT_CONVERSATION_ENV).map(|raw| (raw.clone(), uuid::Uuid::parse_str(&raw)));
    if node.is_none() && conversation.is_none() {
        return out;
    }
    let Some(root) = root else {
        out.push_str("\n(no data root, so the node and conversation could not be named)");
        return out;
    };
    let client = tod_core::interview::client::InterviewClient::new(root, actor.unwrap_or_default());
    if let Some((raw, id)) = node {
        let line = match id {
            Err(_) => format!("\nnode: {IMPLEMENT_NODE_ENV} is not a UUID (`{raw}`)"),
            Ok(id) => match client.read(|conn| tod_store::outline::repos::NodeRepo::new(conn).get(id)) {
                Ok(Some(node)) => format!("\nnode: \"{}\" ({}, {id})", node.title, node.slug),
                Ok(None) => format!("\nnode: {id} (no longer exists)"),
                Err(err) => format!("\nnode: {id} (could not look it up: {err:#})"),
            },
        };
        out.push_str(&line);
    }
    if let Some((raw, id)) = conversation {
        let line = match id {
            Err(_) => format!("\nconversation: {IMPLEMENT_CONVERSATION_ENV} is not a UUID (`{raw}`)"),
            Ok(id) => match client.read(|conn| tod_store::conversation::ConversationRepo::new(conn).get(id)) {
                Ok(Some(c)) => format!("\nconversation: {id}, {} protocol", c.protocol.as_str()),
                Ok(None) => format!("\nconversation: {id} (not found)"),
                Err(err) => format!("\nconversation: {id} (could not look it up: {err:#})"),
            },
        };
        out.push_str(&line);
    }
    out
}

/// Parsed global options plus the remaining noun/command arguments.
pub struct Invocation {
    pub data_root: PathBuf,
    pub json: bool,
    pub rest: Vec<String>,
}

impl Invocation {
    /// Writes are an agent's unless `TOD_INTERVIEW_ACTOR` names a session:
    /// `tod-cli` is the agents' interface, and the GUI never goes through it.
    pub fn client(&self) -> InterviewClient {
        InterviewClient::from_env_or(&self.data_root, tod_store::interview::ACTOR_AGENT)
    }
}

fn run(args: &[String]) -> anyhow::Result<String> {
    run_with(args, &operator::process_env)
}

/// [`run`] with the environment given, so a test can turn the hidden operator
/// tier on (`TOD_OPERATOR=shepherd`) or play an agent session.
fn run_with(args: &[String], env: operator::Env) -> anyhow::Result<String> {
    let operator = operator::enabled(env);
    let top = operator::top_usage(USAGE, operator);
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") && args.len() == 1 {
        return Ok(top.trim_end().to_string());
    }

    let mut data_root: Option<PathBuf> = None;
    let mut json = false;
    let mut rest: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--data-root" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| anyhow::anyhow!("--data-root requires a path"))?;
                data_root = Some(PathBuf::from(value));
            }
            "--json" => json = true,
            // Everything after `--` belongs to the command `secrets run`
            // starts, including its own `--json`.
            "--" => {
                rest.extend(args[i..].iter().cloned());
                break;
            }
            other => rest.push(other.to_string()),
        }
        i += 1;
    }

    if rest.is_empty() {
        return Ok(top.trim_end().to_string());
    }
    match rest[0].as_str() {
        "help" => return Ok(help::run(&rest[1..], &top, operator)),
        "--build-stamp" => return Ok(tod_core::build_info::get().cli_stamp.clone()),
        // The build the daemon compares this program with (`direct_store::through_daemon`).
        "--daemon-stamp" => return Ok(tod_core::build_info::get().agentd_stamp.clone()),
        _ => {}
    }

    // Help needs no data root: answer it before requiring one.
    let wants_help = rest
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "-h" || a == "--help");
    if wants_help {
        return match operator::noun_usage(&rest[0], operator) {
            Some(usage) => Ok(usage.trim_end().to_string()),
            None => Ok(top.trim_end().to_string()),
        };
    }

    // `db` reads no database: the user's machine answers it through the
    // orchestrator's broker. A sandbox no supervisor runs has no data root.
    if rest[0] == "db" {
        rest.remove(0);
        return db::run(&rest, json);
    }
    // `access` is the same: the user's machine makes the call.
    if rest[0] == "access" {
        rest.remove(0);
        return access::run(&rest, json);
    }

    let data_root = data_root.ok_or_else(|| {
        anyhow::anyhow!(
            "--data-root <PATH> is required (the agent context message supplies the value)"
        )
    })?;
    if !data_root.is_dir() {
        anyhow::bail!("data root {} does not exist", data_root.display());
    }

    let _ = REPORT_ROOT.set(data_root.clone());
    let noun = rest.remove(0);
    let invocation = Invocation {
        data_root,
        json,
        rest,
    };

    match noun.as_str() {
        "node" => node::run(invocation),
        "obligations" => obligations::run(invocation),
        "content" => content::content(invocation),
        "context" => context::run(invocation),
        "plan" => plan::run(invocation),
        "visual-design" => visual_design::run(invocation),
        "capabilities" => capabilities::run(invocation),
        "changeset" => changeset::run(invocation),
        "tests" => test_runs::run(invocation),
        "review" => review::run(invocation),
        "pr" => pr::run(invocation),
        "verdicts" => verdicts::run(invocation),
        "incoming" => incoming::run(invocation),
        "guidance" => guidance::run(invocation, env),
        "suggest" => suggest::run(invocation),
        "relationships" => relationships::run(invocation),
        "tags" => tags::run(invocation),
        "learn" => learn::run(invocation),
        "lifecycle" => lifecycle::run(invocation),
        "secrets" => secrets::run(invocation),
        "environment" => environment::run(invocation),
        "decisions" => decisions::run_with(invocation, env),
        "triage" => triage::run(invocation),
        "tagcheck" => tagcheck::run(invocation),
        "lessons" => lessons::run(invocation),
        "notices" => notices::run(invocation, env),
        "shepherd" => shepherd::run(invocation, env),
        "collections" => saved::run_collections(invocation, env),
        "views" => saved::run_views(invocation, env),
        "improve" => improve::run(invocation, env),
        "runner" if operator => runner::run(invocation, env),
        "stats" if operator => stats::run(invocation, env),
        "phase" => phase::run(invocation),
        "wait" => wait::run(invocation),
        "batch" => batch::run(invocation),
        "journey" => journey::run(invocation),
        "skills" => skills::run(invocation),
        other => anyhow::bail!(
            "unknown noun `{other}` (expected: node, obligations, content, context, plan, visual-design, capabilities, changeset, tests, review, pr, verdicts, incoming, guidance, suggest, learn, lifecycle, secrets, db, environment, decisions, triage, lessons, shepherd, collections, views, improve, phase, wait, batch, journey, skills)"
        ),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::run;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tod_store::fleet::FleetStore;
    use tod_store::outline::{Capability, CreatePosition, OutlineMutation};
    use uuid::Uuid;

    #[test]
    fn noun_help_needs_no_data_root() {
        let help = |args: &[&str]| run(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(help(&["secrets", "--help"]).unwrap(), crate::secrets::USAGE.trim_end());
        assert_eq!(help(&["secrets", "run", "-h"]).unwrap(), crate::secrets::USAGE.trim_end());
        // After `--` the flag belongs to the command `secrets run` starts.
        assert!(help(&["secrets", "run", "--", "tool", "--help"]).is_err());
    }

    #[test]
    fn retired_interview_commands_are_not_advertised() {
        let help = run(&[]).unwrap();
        for noun in ["questions", "memory", "interview"] {
            assert!(!help.lines().any(|line| line.trim_start().starts_with(noun)), "{noun}: {help}");
        }
        assert_eq!(run(&["content".into(), "--help".into()]).unwrap(), crate::content::CONTENT_USAGE.trim_end());
    }

    #[test]
    fn db_needs_no_data_root() {
        let run = |args: &[&str]| run(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(run(&["db"]).unwrap(), crate::db::USAGE.trim_end());
        let err = run(&["db", "query", "select 1"]).unwrap_err().to_string();
        assert!(err.contains("unknown command `query`"), "{err}");
    }

    /// A data root holding one Spec node. The store
    /// is closed again so `tod-cli` opens it itself, as with no app running.
    pub(crate) fn data_root() -> (PathBuf, Uuid) {
        let root = tod_test_util::scratch_dir(format!("tod-cli-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = Arc::new(FleetStore::open(&root).unwrap());
        fleet
            .enqueue_outline(OutlineMutation::CreateList {
                slug: "t".into(),
                title: "T".into(),
            })
            .unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        for mutation in [
            OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Node".into(),
            },
            OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Spec],
            },
        ] {
            fleet.enqueue_outline(mutation).unwrap();
        }
        fleet.writer().flush().unwrap();
        // The one location the tests pick for Files.
        tod_store::fleet::places::save(
            &fleet,
            &tod_store::fleet::FilesPlace {
                name: "Main".into(),
                repo: Some(root.join("repo").display().to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        drop(fleet);
        (root, node)
    }

    /// Sets a node's lifecycle state straight in the store, as a test's setup.
    pub(crate) fn set_lifecycle(root: &PathBuf, node_id: Uuid, state: &str) {
        let fleet = FleetStore::open(root).unwrap();
        fleet
            .enqueue_outline(OutlineMutation::SetLifecycle { node_id, state: state.into() })
            .unwrap();
        fleet.writer().flush().unwrap();
    }

    fn cli(root: &PathBuf, args: &[&str]) -> anyhow::Result<String> {
        let mut full = vec!["--data-root".to_string(), root.display().to_string()];
        full.extend(args.iter().map(|a| a.to_string()));
        run(&full)
    }

    #[test]
    fn a_task_is_muted_and_unmuted_and_a_notice_is_read_from_the_command_line() {
        let (root, node) = data_root();
        assert_eq!(cli(&root, &["notices", "muted"]).unwrap(), "no muted tasks");
        assert_eq!(cli(&root, &["notices", "list"]).unwrap(), "no notices");
        cli(&root, &["notices", "mute", &node.to_string()]).unwrap();
        assert_eq!(cli(&root, &["notices", "muted"]).unwrap(), node.to_string());
        cli(&root, &["notices", "unmute", &node.to_string()]).unwrap();
        assert_eq!(cli(&root, &["notices", "muted"]).unwrap(), "no muted tasks");
        let error = cli(&root, &["notices", "read", "no-such-key"]).unwrap_err();
        assert!(format!("{error:#}").contains("no notice no-such-key"), "{error:#}");
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .interview(
                tod_store::machine_settings::ACTOR_DAEMON,
                tod_store::interview::InterviewCommand::MachineSettings(tod_store::machine_settings::Op::AddNotices {
                    notices: vec![tod_store::machine_settings::NewNotice {
                        key: "decision:x:1".into(),
                        kind: "decision".into(),
                        node: Some(node),
                        subject: "Node".into(),
                        wanted: "A decision needs you".into(),
                        matter: String::new(),
                        at: 1,
                    }],
                }),
            )
            .unwrap();
        drop(fleet);
        assert!(cli(&root, &["notices", "list"]).unwrap().starts_with("* decision:x:1"));
        cli(&root, &["notices", "read", "decision:x:1"]).unwrap();
        assert!(cli(&root, &["notices", "list"]).unwrap().starts_with("  decision:x:1"));
    }

    #[test]
    fn node_search_finds_by_fuzzy_title() {
        let (root, node) = data_root();

        // `data_root()` already created a node titled "Node"; add a second,
        // more distinctively titled node to search for.
        let fleet = Arc::new(FleetStore::open(&root).unwrap());
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let login = Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(login),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Reusable Login Component".into(),
            })
            .unwrap();
        drop(fleet);

        // Missing a letter ("logn" for "login") should still match via the
        // subsequence fallback.
        let results = cli(&root, &["node", "search", "--query", "logn"]).unwrap();
        let first_line = results.lines().next().unwrap();
        assert!(first_line.contains(&login.to_string()), "{results}");
        assert!(first_line.contains("Reusable Login Component"), "{results}");
        assert!(!results.contains(&node.to_string()), "{results}");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn node_notes_append_without_touching_existing_ones() {
        let (root, node) = data_root();
        let node = node.to_string();
        assert_eq!(cli(&root, &["node", "notes", &node]).unwrap(), "(none)");

        let first = cli(&root, &["node", "add-note", &node, "--body", "First."]).unwrap();
        let first = first.strip_prefix("ok ").expect("one-line ack").to_string();
        cli(&root, &["node", "add-note", &node, "--body", "Second."]).unwrap();
        let err = cli(&root, &["node", "add-note", &node, "--body", "  "]).unwrap_err();
        assert!(err.to_string().contains("required"), "{err}");

        let listed = cli(&root, &["node", "notes", &node]).unwrap();
        assert!(listed.starts_with(&format!("[{first}]
First.

[")), "{listed}");
        assert!(listed.ends_with("]
Second."), "{listed}");

        let fleet = FleetStore::open(&root).unwrap();
        let notes = fleet
            .read(|conn| {
                Ok(tod_store::fleet::repos::task::TaskRepo::new(conn)
                    .notes(node.parse().unwrap())?)
            })
            .unwrap();
        assert_eq!(notes.len(), 2);
        drop(fleet);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn obligations_round_trip_with_short_ids_and_sections() {
        let (root, node) = data_root();
        let node = node.to_string();
        let added = cli(
            &root,
            &[
                "obligations", "add", "--node", &node, "--kind", "req", "--body",
                "Keep it simple.", "--section", "Core",
            ],
        )
        .unwrap();
        let short = added.strip_prefix("ok ").expect("one-line ack").to_string();
        assert_eq!(short.len(), 8);

        let listed = cli(&root, &["obligations", "list", "--node", &node]).unwrap();
        assert_eq!(
            listed,
            format!("[{short}] requirements/requirement (Core): Keep it simple.")
        );

        // Obligations carry no marks, so listings show none.
        assert!(!listed.contains('<'), "{listed}");

        // References must name a node that exists.
        let err = cli(&root, &["obligations", "add", "--node", &node, "--kind", "req", "--body", "…"])
            .unwrap_err();
        assert!(err.to_string().contains("has no words"), "{err}");
        let err = cli(
            &root,
            &["obligations", "add", "--node", &node, "--kind", "req", "--body", "Uses [[no-such-node]]."],
        )
        .unwrap_err();
        assert!(err.to_string().contains("[[no-such-node]]"), "{err}");
        assert_eq!(cli(&root, &["obligations", "check-refs"]).unwrap(), "(none)");

        let updated = cli(
            &root,
            &["obligations", "update", &short, "--body", "Keep it simpler.", "--section", ""],
        )
        .unwrap();
        assert_eq!(updated, format!("ok {short}"));
        let shown = cli(&root, &["obligations", "show", &short]).unwrap();
        assert!(shown.contains("Keep it simpler."), "{shown}");
        assert!(!shown.contains("(Core)"), "section cleared: {shown}");

        assert_eq!(
            cli(&root, &["obligations", "delete", &short]).unwrap(),
            format!("ok {short}")
        );
        assert_eq!(
            cli(&root, &["obligations", "list", "--node", &node]).unwrap(),
            "(none)"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// A batch applies every line it can, binds `$name` to what a line
    /// created, and reports only the line that failed.
    #[test]
    fn batch_applies_what_it_can_and_reports_only_failures() {
        let (root, node) = data_root();
        let slug = {
            let out = cli(&root, &["--json", "node", "show", &node.to_string()]).unwrap();
            let json: serde_json::Value = serde_json::from_str(&out).unwrap();
            json["slug"].as_str().unwrap().to_string()
        };
        let script = root.join("script.txt");
        std::fs::write(
            &script,
            format!(
                "$a = node create --parent {slug} --title \"Batch Parent\"
                 node create --parent $a --title Kid
                 node rename no-such-node --title Nope
                 node list --parent $a
"
            ),
        )
        .unwrap();
        let err = cli(&root, &["batch", "run", "--file", script.to_str().unwrap()]).unwrap_err();
        let eq = cli(&root, &["batch", "run", &format!("--file={}", script.to_str().unwrap())]).unwrap_err();
        assert!(format!("{eq:#}").starts_with("batch: 3 applied") || format!("{eq:#}").contains("FAILED"), "{eq:#}");
        let report = format!("{err:#}");
        assert!(report.starts_with("batch: 3 applied, 1 failed"), "{report}");
        assert!(report.contains("[3] FAILED node rename no-such-node"), "{report}");
        assert!(!report.contains("[2]"), "{report}");
        assert!(report.contains("[4] node list --parent $a"), "{report}");
        assert!(report.contains("kid"), "{report}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn node_round_trip_with_slugs() {
        let (root, node) = data_root();
        let node_str = node.to_string();
        let node_slug = {
            let output = cli(&root, &["--json", "node", "show", &node_str]).unwrap();
            let json: serde_json::Value = serde_json::from_str(&output).unwrap();
            json["slug"].as_str().unwrap().to_string()
        };

        let created = cli(
            &root,
            &[
                "--json", "node", "create", "--parent", &node_slug, "--title", "Child One",
            ],
        )
        .unwrap();
        let created_json: serde_json::Value = serde_json::from_str(&created).unwrap();
        let child_id = created_json["id"].as_str().unwrap().to_string();
        let child_slug = created_json["slug"].as_str().unwrap().to_string();

        let listed = cli(&root, &["node", "list", "--parent", &node_slug]).unwrap();
        assert_eq!(listed, format!("{child_slug}  Child One"));

        // Addressable by id as well as by slug.
        let shown = cli(&root, &["node", "show", &child_id]).unwrap();
        assert!(shown.contains("Child One"), "{shown}");
        assert!(shown.contains(&node_str), "{shown}");

        // Renaming may resync the (non-manual) slug, so keep addressing by id.
        let renamed = cli(&root, &["node", "rename", &child_id, "--title", "Child Renamed"])
            .unwrap();
        assert!(renamed.starts_with("ok "), "{renamed}");

        // Move it to be a top-level (root) node in the same list.
        let moved = cli(&root, &["node", "move", &child_id, "--parent", "root"]).unwrap();
        assert!(moved.starts_with("ok "), "{moved}");
        let listed = cli(&root, &["node", "list", "--parent", &node_slug]).unwrap();
        assert_eq!(listed, "(none)");

        assert!(
            cli(&root, &["node", "delete", &child_id])
                .unwrap()
                .starts_with("ok "),
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn visual_design_save_writes_file_and_links_obligation() {
        let (root, node) = data_root();
        let node_str = node.to_string();

        let created = cli(
            &root,
            &[
                "obligations",
                "add",
                "--node",
                &node_str,
                "--kind",
                "requirement",
                "--phase",
                "design",
                "--body",
                "Login screen mockup",
            ],
        )
        .unwrap();
        let short = created
            .strip_prefix("ok ")
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .to_string();

        let html_path = root.join("mockup.html");
        std::fs::write(&html_path, "<div style=\"display:flex\">Hello</div>").unwrap();

        let saved = cli(
            &root,
            &[
                "visual-design",
                "save",
                "--obligation",
                &short,
                "--html-file",
                html_path.to_str().unwrap(),
            ],
        )
        .unwrap();
        assert!(saved.starts_with("ok "), "{saved}");

        let saved_file = root.join("visual-design").join(&node_str);
        let entries: Vec<_> = std::fs::read_dir(&saved_file).unwrap().collect();
        assert_eq!(entries.len(), 1, "expected exactly one saved mockup file");
        let saved_file = entries.into_iter().next().unwrap().unwrap().path();
        assert_eq!(
            std::fs::read_to_string(&saved_file).unwrap(),
            "<div style=\"display:flex\">Hello</div>"
        );

        let shown = cli(&root, &["visual-design", "show", "--obligation", &short]).unwrap();
        // macOS temp paths reach the CLI through a symlink (`/var` → `/private/var`).
        let same_file = std::fs::canonicalize(shown.trim()).ok()
            == std::fs::canonicalize(&saved_file).ok();
        assert!(shown.contains("mockup.html") || same_file, "{shown}");

        // Saving again overwrites rather than creating a second file.
        let saved2 = cli(
            &root,
            &[
                "visual-design",
                "save",
                "--obligation",
                &short,
                "--html-file",
                html_path.to_str().unwrap(),
            ],
        )
        .unwrap();
        assert!(saved2.starts_with("ok "), "{saved2}");
        let entries: Vec<_> = std::fs::read_dir(root.join("visual-design").join(&node_str))
            .unwrap()
            .collect();
        assert_eq!(entries.len(), 1, "expected the mockup file to be overwritten, not duplicated");

        // A <script> tag is rejected.
        let script_path = root.join("bad.html");
        std::fs::write(&script_path, "<script>alert(1)</script>").unwrap();
        let err = cli(
            &root,
            &[
                "visual-design",
                "save",
                "--obligation",
                &short,
                "--html-file",
                script_path.to_str().unwrap(),
            ],
        )
        .unwrap_err();
        assert!(err.to_string().contains("<script>"), "{err}");

        // Clearing removes the link.
        let cleared = cli(&root, &["visual-design", "clear", "--obligation", &short]).unwrap();
        assert!(cleared.starts_with("ok "), "{cleared}");
        let shown = cli(&root, &["visual-design", "show", "--obligation", &short]).unwrap();
        assert_eq!(shown, "(none)");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plan_round_trip_with_dependencies_and_obligations() {
        let (root, node) = data_root();
        let node = node.to_string();

        let req_added = cli(
            &root,
            &[
                "obligations", "add", "--node", &node, "--kind", "req", "--body",
                "Ship the thing.",
            ],
        )
        .unwrap();
        let req_short = req_added.strip_prefix("ok ").unwrap().to_string();

        let step_a = cli(&root, &["plan", "add", "--node", &node, "--body", "Do part A"]).unwrap();
        let step_a_short = step_a.strip_prefix("ok ").unwrap().to_string();
        let step_b = cli(
            &root,
            &[
                "plan", "add", "--node", &node, "--body", "Do part B", "--depends-on",
                &step_a_short, "--satisfies", &req_short,
            ],
        )
        .unwrap();
        let step_b_short = step_b.strip_prefix("ok ").unwrap().to_string();

        let listed = cli(&root, &["plan", "list", "--node", &node]).unwrap();
        assert!(listed.contains(&format!("[{step_a_short}] pending: Do part A")), "{listed}");
        assert!(
            listed.contains(&format!(
                "[{step_b_short}] pending deps=[{step_a_short}] satisfies=[{req_short}]: Do part B"
            )),
            "{listed}"
        );

        // A cycle is rejected.
        let cycle_err = cli(&root, &["plan", "depend", &step_a_short, "--on", &step_b_short])
            .unwrap_err();
        assert!(cycle_err.to_string().contains("cycle"), "{cycle_err}");

        // Only step A is ready until it's implemented.
        assert_eq!(cli(&root, &["plan", "ready", "--node", &node]).unwrap(), step_a_short);

        assert_eq!(
            cli(&root, &["plan", "update", &step_a_short, "--status", "implemented"]).unwrap(),
            format!("ok {step_a_short}")
        );
        // Step B auto-promotes to ready once its dependency is implemented.
        assert_eq!(cli(&root, &["plan", "ready", "--node", &node]).unwrap(), step_b_short);

        assert_eq!(
            cli(&root, &["plan", "delete", &step_b_short]).unwrap(),
            format!("ok {step_b_short}")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// A top-level Spec node titled `title` in the data root's one list, plus
    /// `children` Spec nodes, each a child of the one before (a chain).
    fn add_chain(root: &PathBuf, title: &str, children: &[&str]) -> Vec<Uuid> {
        let fleet = Arc::new(FleetStore::open(root).unwrap());
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let mut ids = Vec::new();
        let mut parent = None;
        for title in std::iter::once(&title).chain(children) {
            let id = Uuid::new_v4();
            fleet
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(id),
                    list_id,
                    parent_id: parent,
                    anchor_id: None,
                    position: if parent.is_some() {
                        CreatePosition::Child
                    } else {
                        CreatePosition::Below
                    },
                    title: title.to_string(),
                })
                .unwrap();
            fleet
                .enqueue_outline(OutlineMutation::EnableCapabilities {
                    node_id: id,
                    capabilities: vec![Capability::Spec],
                })
                .unwrap();
            ids.push(id);
            parent = Some(id);
        }
        ids
    }

    fn slug(root: &PathBuf, node: Uuid) -> String {
        let output = cli(root, &["--json", "node", "show", &node.to_string()]).unwrap();
        let json: serde_json::Value = serde_json::from_str(&output).unwrap();
        json["slug"].as_str().unwrap().to_string()
    }

    #[test]
    fn an_ancestor_becomes_a_tag_only_on_apply_and_its_constraints_reach_the_child_through_it() {
        let (root, _) = data_root();
        let chain = add_chain(&root, "Payments", &["Card refunds"]);
        let (parent, child) = (chain[0].to_string(), chain[1].to_string());
        cli(&root, &["obligations", "add", "--node", &parent, "--kind", "constraint", "--body", "Amounts are integer cents", "--phase", "requirements"])
            .unwrap();
        // Being under it brings nothing.
        assert!(!cli(&root, &["obligations", "list", "--node", &child, "--from-tags"]).unwrap().contains("integer cents"));

        let preview = cli(&root, &["tags", "from-ancestors"]).unwrap();
        assert!(preview.contains("-> tag \"Payments\""), "{preview}");
        assert!(preview.contains("Preview only"), "{preview}");
        assert_eq!(cli(&root, &["tags", "list"]).unwrap(), "(no tags defined)", "the preview changed nothing");

        let applied = cli(&root, &["tags", "from-ancestors", "--apply"]).unwrap();
        assert!(applied.starts_with("Defined 1 tag(s); tagged 1 task(s)"), "{applied}");
        let listed = cli(&root, &["obligations", "list", "--node", &child, "--from-tags"]).unwrap();
        assert!(listed.contains("[from tag \"Payments\"]: Amounts are integer cents"), "{listed}");
        assert!(!cli(&root, &["obligations", "list", "--node", &child]).unwrap().contains("integer cents"));

        cli(&root, &["tags", "describe", "--name", "payments", "--description", "Money moves in cents."]).unwrap();
        assert_eq!(cli(&root, &["tags", "list"]).unwrap(), "Payments: Money moves in cents.");
        let shown = cli(&root, &["tags", "show", "Payments"]).unwrap();
        assert!(shown.contains("Amounts are integer cents") && shown.contains("Carried by 1 task(s)"), "{shown}");
        // A second run converts nothing more.
        assert!(cli(&root, &["tags", "from-ancestors", "--apply"]).unwrap().starts_with("Defined 0 tag(s); tagged 0 task(s)"));
    }

    #[test]
    fn obligations_and_plan_search_the_whole_project_without_a_node() {
        let (root, first) = data_root();
        let second = add_chain(&root, "Billing", &[])[0];
        let (first_str, second_str) = (first.to_string(), second.to_string());
        for (node, body) in [
            (&first_str, "Passwords are hashed with argon2."),
            (&second_str, "Invoices list every password reset fee."),
            (&second_str, "Totals round to the cent."),
        ] {
            cli(&root, &["obligations", "add", "--node", node, "--kind", "req", "--body", body])
                .unwrap();
            cli(&root, &["plan", "add", "--node", node, "--body", body]).unwrap();
        }

        // Neither a node nor a search: refused, with the reason.
        let err = cli(&root, &["obligations", "list"]).unwrap_err();
        assert!(err.to_string().contains("--search"), "{err}");
        let err = cli(&root, &["plan", "list"]).unwrap_err();
        assert!(err.to_string().contains("--search"), "{err}");
        let err = cli(&root, &["obligations", "list", "--search", "x", "--from-tags"]).unwrap_err();
        assert!(err.to_string().contains("--node"), "{err}");

        let (first_slug, second_slug) = (slug(&root, first), slug(&root, second));
        let found = cli(&root, &["obligations", "list", "--search", "password"]).unwrap();
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(lines.len(), 2, "{found}");
        assert!(
            found.contains(&format!(" on {first_slug}: Passwords are hashed")),
            "{found}"
        );
        assert!(found.contains(&format!(" on {second_slug}: Invoices")), "{found}");
        assert!(!found.contains("Totals"), "{found}");

        let json = cli(&root, &["--json", "obligations", "list", "--search", "password"]).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 2);
        assert!(json[0]["node_slug"].is_string(), "{json}");

        let steps = cli(&root, &["plan", "list", "--search", "password"]).unwrap();
        assert_eq!(steps.lines().count(), 2, "{steps}");
        assert!(steps.contains(&format!(" on {first_slug}: Passwords")), "{steps}");
        assert!(steps.contains(&format!(" on {second_slug}: Invoices")), "{steps}");

        // With a node, a search narrows that node's list and names no node.
        let steps = cli(&root, &["plan", "list", "--node", &second_str, "--search", "cent"]).unwrap();
        assert!(steps.ends_with(": Totals round to the cent."), "{steps}");
        assert!(!steps.contains(" on "), "{steps}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn node_tree_indents_counts_and_respects_depth() {
        let (root, _) = data_root();
        let chain = add_chain(&root, "Top", &["Middle", "Bottom"]);
        let top = chain[0].to_string();
        cli(&root, &["obligations", "add", "--node", &top, "--kind", "req", "--body", "One."]).unwrap();
        cli(&root, &["obligations", "add", "--node", &top, "--kind", "con", "--body", "Two."]).unwrap();
        cli(&root, &["plan", "add", "--node", &chain[1].to_string(), "--body", "Step."]).unwrap();
        let slugs: Vec<String> = chain.iter().map(|id| slug(&root, *id)).collect();

        let full = cli(&root, &["node", "tree", &slugs[0]]).unwrap();
        assert_eq!(
            full,
            format!(
                "{}  Top  (obligations: 2, plan steps: 0)\n  {}  Middle  (obligations: 0, plan steps: 1)\n    {}  Bottom  (obligations: 0, plan steps: 0)",
                slugs[0], slugs[1], slugs[2]
            )
        );

        let one = cli(&root, &["node", "tree", &top, "--depth", "1"]).unwrap();
        assert_eq!(
            one,
            format!(
                "{}  Top  (obligations: 2, plan steps: 0)\n  {}  Middle  (obligations: 0, plan steps: 1, 1 more below)",
                slugs[0], slugs[1]
            )
        );

        let zero = cli(&root, &["node", "tree", &top, "--depth", "0"]).unwrap();
        assert_eq!(zero, format!("{}  Top  (obligations: 2, plan steps: 0, 1 more below)", slugs[0]));

        let json = cli(&root, &["--json", "node", "tree", &slugs[1]]).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json.as_array().unwrap().len(), 2, "{json}");
        assert_eq!(json[1]["depth"], 1);

        assert!(cli(&root, &["node", "tree", &top, "--depth", "-1"]).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    /// A node without the Agent capability still lists the Files, Tags, and
    /// Ticket settings it was given, and a later `set` keeps the ones it
    /// does not name.
    #[test]
    fn capabilities_set_then_list_without_the_agent_capability() {
        let (root, node) = data_root();
        let node = node.to_string();
        cli(&root, &["capabilities", "enable", &node, "files", "tags", "ticket"]).unwrap();
        let dir = root.join("repo").display().to_string();
        cli(&root, &["capabilities", "set", &node, "files", "--location", "Main", "--branch", "feat"])
            .unwrap();
        cli(&root, &["capabilities", "set", &node, "tags", "--add", "ui"]).unwrap();
        cli(&root, &["capabilities", "set", &node, "ticket", "--ticket", "ABC-1"]).unwrap();
        // Naming only the location leaves the branch alone.
        cli(&root, &["capabilities", "set", &node, "files", "--location", "Main"]).unwrap();

        let listed = cli(&root, &["capabilities", "list", &node]).unwrap();
        assert!(
            listed.contains("files: location Main (") && listed.contains(&format!("dir {dir}")) && listed.contains("branch feat"),
            "{listed}"
        );
        assert!(listed.contains("tags: ui"), "{listed}");
        assert!(listed.contains("ticket: ticket ABC-1;"), "{listed}");

        // One ticket per node: a second replaces it, two at once are refused,
        // and an empty one clears it.
        cli(&root, &["capabilities", "set", &node, "ticket", "--ticket", "ABC-2"]).unwrap();
        let listed = cli(&root, &["capabilities", "list", &node]).unwrap();
        assert!(listed.contains("ticket: ticket ABC-2;"), "{listed}");
        let err = cli(
            &root,
            &["capabilities", "set", &node, "ticket", "--ticket", "A-1", "--ticket", "A-2"],
        )
        .unwrap_err();
        assert!(err.to_string().contains("at most one ticket"), "{err}");
        cli(&root, &["capabilities", "set", &node, "ticket", "--ticket", ""]).unwrap();
        let listed = cli(&root, &["capabilities", "list", &node]).unwrap();
        assert!(listed.contains("ticket: ticket (none);"), "{listed}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn wait_round_trip_add_list_and_close() {
        let (root, node) = data_root();
        let node = node.to_string();
        assert_eq!(cli(&root, &["wait", "list", "--node", &node]).unwrap(), "(no pending waits)");
        let err = cli(&root, &["wait", "--node", &node, "--until", "2h", "--check", "true"]).unwrap_err();
        assert!(err.to_string().contains("exactly one"), "{err}");

        let a = cli(&root, &["wait", "--node", &node, "--until", "2h"]).unwrap();
        let a = a.strip_prefix("ok ").unwrap().to_string();
        cli(&root, &["wait", "add", "--node", &node, "--event", "github:pr 12 checks"]).unwrap();
        cli(&root, &["wait", "add", "--node", &node, "--check", "test -f x", "--every", "5m"]).unwrap();
        let listed = cli(&root, &["wait", "list", "--node", &node]).unwrap();
        assert_eq!(listed.lines().count(), 3, "{listed}");
        assert!(listed.contains("check `test -f x` every 300s"), "{listed}");

        assert_eq!(cli(&root, &["wait", "satisfy", &a]).unwrap(), "ok");
        assert_eq!(cli(&root, &["wait", "list", "--node", &node]).unwrap().lines().count(), 2);
        assert!(cli(&root, &["wait", "show", &a]).unwrap().contains("satisfied"));
        assert!(cli(&root, &["wait", "reschedule", &a, "--at", "1h"]).is_err());
        assert_eq!(cli(&root, &["wait", "list", "--node", &node, "--all"]).unwrap().lines().count(), 3);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn decisions_round_trip_ask_list_and_show() {
        let (root, node) = data_root();
        let node = node.to_string();

        assert_eq!(
            cli(&root, &["decisions", "list", "--node", &node]).unwrap(),
            "(no pending decisions)"
        );

        let asked = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "Round per line or per invoice?",
                "--option", "per line", "--option", "per invoice",
                "--evidence", &format!("node:{node}"),
            ],
        )
        .unwrap();
        let short = asked.strip_prefix("ok ").expect("one-line ack").to_string();
        assert_eq!(short.len(), 8);

        let listed = cli(&root, &["decisions", "list", "--node", &node]).unwrap();
        assert!(listed.contains("pending Round per line or per invoice?"), "{listed}");
        assert!(listed.contains("1. per line | 2. per invoice"), "{listed}");

        let shown = cli(&root, &["decisions", "show", &short]).unwrap();
        assert!(shown.contains("(no answers yet)"), "{shown}");

        // An obligation is named by the 8-character prefix listings show.
        let added = cli(
            &root,
            &["obligations", "add", "--node", &node, "--kind", "req", "--body", "Keep it simple."],
        )
        .unwrap();
        let ob = added.strip_prefix("ok ").expect("one-line ack").to_string();
        cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "Which obligation wins?",
                "--option", "a", "--evidence", &format!("obligation:{ob}"),
            ],
        )
        .unwrap();
        let err = cli(
            &root,
            &["decisions", "ask", "--node", &node, "Unknown?", "--option", "a", "--evidence", "obligation:ffffffff"],
        )
        .unwrap_err();
        assert!(err.to_string().contains("obligation"), "{err}");

        // Bad evidence kind is refused before anything is recorded.
        let err = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "Bad evidence?",
                "--option", "a", "--evidence", "spaceship:not-a-real-id",
            ],
        )
        .unwrap_err();
        assert!(err.to_string().contains("evidence kind"), "{err}");

        // No --reason defaults to `other`; an unknown one is refused.
        assert!(shown.contains(" · other"), "{shown}");
        let err = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "Bad reason?",
                "--option", "a", "--reason", "spaceship",
            ],
        )
        .unwrap_err();
        assert!(err.to_string().contains("--reason"), "{err}");

        let with_reason = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "Missing a permission?",
                "--option", "a", "--reason", "access",
            ],
        )
        .unwrap();
        let short = with_reason.strip_prefix("ok ").expect("one-line ack");
        let shown = cli(&root, &["decisions", "show", short]).unwrap();
        assert!(shown.contains(" · access"), "{shown}");

        // No --option asks for a free-text answer.
        let free = cli(
            &root,
            &["decisions", "ask", "--node", &node, "What is this node for?", "--reason", "intent"],
        )
        .unwrap();
        let short = free.strip_prefix("ok ").expect("one-line ack");
        let shown = cli(&root, &["decisions", "show", short]).unwrap();
        assert!(shown.contains("(free text)"), "{shown}");
        assert!(shown.contains(" · intent"), "{shown}");

        let _ = std::fs::remove_dir_all(root);
    }

    /// The fields of an access or broken request, and the refusal of a repeat.
    #[test]
    fn a_structured_request_keeps_its_fields_and_a_repeat_is_refused_with_the_existing_id() {
        let (root, node) = data_root();
        let node = node.to_string();

        // `broken` needs the exact error.
        let err = cli(&root, &["decisions", "ask", "--node", &node, "--reason", "broken", "--need", "Redis is down"]).unwrap_err();
        assert!(err.to_string().contains("--error"), "{err}");
        // The fields belong to access, broken and capability only.
        let err = cli(&root, &["decisions", "ask", "--node", &node, "Q?", "--option", "a", "--need", "x"]).unwrap_err();
        assert!(err.to_string().contains("--reason access|broken|capability"), "{err}");

        // The need stands in for the question; no options means the defaults.
        let asked = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "--reason", "broken", "--need", "Redis is down",
                "--command", "redis-cli ping", "--error", "ECONNREFUSED 10.0.0.5:6379 at 2026-11-20T10:00:00Z",
                "--tried", "retried twice", "--tried", "other host", "--after", "I rerun the scan",
            ],
        )
        .unwrap();
        let short = asked.strip_prefix("ok ").expect("one-line ack").to_string();
        let shown = cli(&root, &["decisions", "show", &short]).unwrap();
        assert!(shown.contains("Redis is down") && shown.contains("1. Done, continue | 2. Do not do it"), "{shown}");
        let json = cli(&root, &["--json", "decisions", "show", &short]).unwrap();
        assert!(json.contains("\"command\":\"redis-cli ping\"") && json.contains("retried twice"), "{json}");

        // The same failure, worded differently and at another time, is the same request.
        let err = cli(
            &root,
            &[
                "decisions", "ask", "--node", &node, "--reason", "broken", "--need", "Cache unreachable",
                "--error", "ECONNREFUSED 10.0.0.5:6379 at 2026-11-22T08:00:00Z",
            ],
        )
        .unwrap_err();
        assert!(err.to_string().contains(&short) && err.to_string().contains("same failure"), "{err}");

        let _ = std::fs::remove_dir_all(root);
    }
    /// Six drafts stopped on a "<bot> did not review" request the pull
    /// request agent raised despite its prompt (2026-11): the refusal is the
    /// command's.
    #[test]
    fn a_pull_request_agent_is_refused_a_request_about_a_review_bot_or_a_github_hiccup() {
        let (root, node_id) = data_root();
        let node = node_id.to_string();
        let conversation = Uuid::new_v4();
        {
            let fleet = FleetStore::open(&root).unwrap();
            fleet
                .interview(
                    tod_store::interview::ACTOR_AGENT,
                    tod_store::interview::InterviewCommand::CreateConversation {
                        id: conversation,
                        focus: tod_store::conversation::Focus::Node(node_id),
                        protocol: tod_store::conversation::ProtocolKind::Pr,
                        platform: None,
                        model: None,
                        effort: None,
                    },
                )
                .unwrap();
        }
        set_lifecycle(&root, node_id, "pr_draft");
        // SAFETY: one process per test under nextest; nothing else reads it here.
        unsafe { std::env::set_var(tod_core::conversation::implement::IMPLEMENT_CONVERSATION_ENV, conversation.to_string()) };
        let bot = tod_core::pr_readiness::builtin_bots()[0].name;
        let err = cli(&root, &["decisions", "ask", "--node", &node, &format!("Check why {bot} is not reviewing PR #7")]).unwrap_err();
        assert!(err.to_string().contains("do not ask the user about the review bot"), "{err}");
        let err = cli(
            &root,
            &["decisions", "ask", "--node", &node, "Fix GitHub: GraphQL: Something went wrong while executing your query"],
        )
        .unwrap_err();
        assert!(err.to_string().contains("transient GitHub failure"), "{err}");
        assert_eq!(cli(&root, &["decisions", "list", "--node", &node]).unwrap(), "(no pending decisions)");
        // A real question still goes through.
        let asked = cli(&root, &["decisions", "ask", "--node", &node, "Should the migration land before the API change?"]).unwrap();
        assert!(asked.starts_with("ok "), "{asked}");
        // And so does the same question in another state.
        set_lifecycle(&root, node_id, "active");
        let asked = cli(&root, &["decisions", "ask", "--node", &node, &format!("{bot} is silent, why?")]).unwrap();
        assert!(asked.starts_with("ok "), "{asked}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn phase_round_trip_status_ready_certify_and_reject() {
        let (root, node_id) = data_root();
        let set_lifecycle = |state: &str| {
            let fleet = FleetStore::open(&root).unwrap();
            fleet
                .enqueue_outline(OutlineMutation::SetLifecycle {
                    node_id,
                    state: state.into(),
                })
                .unwrap();
            fleet.writer().flush().unwrap();
        };
        set_lifecycle("proposed");
        let node = node_id.to_string();

        let status = cli(&root, &["phase", "status", "--node", &node]).unwrap();
        assert!(status.contains("state: proposed"), "{status}");
        assert!(status.contains("gate proposed → design:"), "{status}");
        assert!(status.contains("fail proposed-design.has-requirements"), "{status}");
        assert!(status.contains("fail proposed-design.phase-certified: not certified"), "{status}");
        assert!(status.contains("certificate: none"), "{status}");

        assert_eq!(cli(&root, &["phase", "ready", "--node", &node]).unwrap(), "ok");
        let err = cli(&root, &["phase", "certify", "--node", &node]).unwrap_err();
        assert!(err.to_string().contains("--note"), "{err}");
        // With independent evaluation on (the default) only the evaluator
        // certifies; off, the agent that did the work may.
        let err = cli(&root, &["phase", "certify", "--node", &node, "--note", "A real task"])
            .unwrap_err();
        assert!(err.to_string().contains("phase ready"), "{err}");
        std::fs::write(root.join("tod.yml"), "lifecycle:\n  independent_evaluation: false\n")
            .unwrap();
        assert_eq!(
            cli(&root, &["phase", "certify", "--node", &node, "--note", "A real task"]).unwrap(),
            "ok"
        );
        let status = cli(&root, &["phase", "status", "--node", &node]).unwrap();
        assert!(status.contains("certificate: current (self): A real task"), "{status}");
        assert!(status.contains("pass proposed-design.phase-certified"), "{status}");

        // An edit to what the phase covers makes it stale, and says what changed.
        let obligation = Uuid::new_v4();
        {
            let fleet = FleetStore::open(&root).unwrap();
            fleet
                .enqueue_outline(OutlineMutation::CreateObligation {
                    obligation_id: Some(obligation),
                    node_id,
                    kind: "requirement".into(),
                    after_id: None,
                    before: false,
                    section: None,
                    body: "Export to CSV".into(),
                    phase: "requirements".into(),
                })
                .unwrap();
            fleet.writer().flush().unwrap();
        }
        let status = cli(&root, &["phase", "status", "--node", &node]).unwrap();
        assert!(status.contains("certificate: stale (self): A real task"), "{status}");
        let short = &obligation.simple().to_string()[..8];
        assert!(status.contains(&format!("obligation {short} added")), "{status}");
        assert!(status.contains("pass proposed-design.has-requirements"), "{status}");

        let err = cli(&root, &["phase", "reject", "--node", &node]).unwrap_err();
        assert!(err.to_string().contains("--fix"), "{err}");
        assert_eq!(
            cli(
                &root,
                &["phase", "reject", "--node", &node, "--fix", "Say which format", "--fix", "Name the columns"],
            )
            .unwrap(),
            "ok"
        );

        // Only a certifiable state can be certified.
        set_lifecycle("ready");
        let status = cli(&root, &["phase", "status", "--node", &node]).unwrap();
        assert!(status.contains("certificate: not needed in `ready`"), "{status}");
        assert!(cli(&root, &["phase", "certify", "--node", &node, "--note", "x"]).is_err());

        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod rejection_tests {
    use super::is_rejection;

    #[test]
    fn a_misused_command_is_a_rejection_and_a_broken_tod_is_not() {
        for text in [
            "--parent or --list is required",
            "node `ENG-3419` not found",
            "unknown noun `runner` (expected: node, obligations)",
            "refused: node x is in `verifying`, past planning, and the obligations change only with approval",
            "`resume` (Resume) is not offered for this node now (it is running)",
            "malformed batch, nothing ran: the script has no commands",
            "the review cannot be recorded done yet; its coverage record is missing:\n- an entry for 3 of the 5 lenses",
            "`design` cannot be recorded ready: dispute 1 is open",
        ] {
            assert!(is_rejection(&anyhow::anyhow!("{text}")), "{text}");
        }
        for text in [
            "open store at /x: another tod instance is using the fleet storage root",
            "tod-agentd (pid 1) serves the store, but this program is from a different build",
            "get sandbox: not authorized (401 Unauthorized)",
        ] {
            assert!(!is_rejection(&anyhow::anyhow!("{text}")), "{text}");
        }
        let io = anyhow::Error::new(std::io::Error::other("disk")).context("save the plan");
        assert!(!is_rejection(&io));
    }
}
