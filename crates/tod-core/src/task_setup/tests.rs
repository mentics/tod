use super::phases::{PhaseEdit, checks_from_yaml, checks_to_yaml, clean_checks, edit};
use super::*;
use tod_store::fleet::DevContainerSetting;
use tod_store::fleet::repos::files_location::FilesLocation;
use tod_store::lifecycle_config::{Check, PHASES, PhaseAgent};
use tod_store::outline::CreatePosition;

struct Tree {
    fleet: FleetStore,
    root: std::path::PathBuf,
    parent: Uuid,
    child: Uuid,
}

fn tree() -> Tree {
    let root = tod_test_util::scratch_dir(format!("tod-task-setup-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let fleet = FleetStore::open(&root).unwrap();
    fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
    fleet.writer().flush().unwrap();
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let (parent, child) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, parent_id, title) in [(parent, None, "Parent"), (child, Some(parent), "Child")] {
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(id),
                list_id,
                parent_id,
                anchor_id: None,
                position: CreatePosition::Below,
                title: title.into(),
            })
            .unwrap();
    }
    fleet.writer().flush().unwrap();
    fleet.reload_if_stale().unwrap();
    Tree { fleet, root, parent, child }
}

impl Tree {
    fn go(&self, node: Uuid, change: Change) -> Vec<String> {
        match plan(&self.fleet, node, change).unwrap() {
            Plan::Nothing => panic!("nothing to do"),
            Plan::Apply(change) => apply(&self.fleet, node, &change).unwrap(),
            Plan::Ask(ask) => apply(&self.fleet, node, &ask.then).unwrap(),
        }
    }

    fn refused(&self, node: Uuid, change: Change) -> String {
        match plan(&self.fleet, node, change) {
            Err(message) => message,
            Ok(_) => panic!("not refused"),
        }
    }

    fn place(&self, name: &str, sandbox: bool) -> FilesPlace {
        let place = FilesPlace {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            repo: Some(format!("/src/{name}")),
            use_worktree: !sandbox,
            dev_container: sandbox.then(|| DevContainerSetting { sandbox: true, ..Default::default() }),
        };
        self.fleet.enqueue(FleetMutation::SaveFilesPlace { place: place.clone() }).unwrap();
        self.fleet.writer().flush().unwrap();
        self.fleet.reload_if_stale().unwrap();
        place
    }

    /// Record a worktree for `node`, made from `source`'s pick of `place`.
    fn made(&self, node: Uuid, source: Uuid, place: &FilesPlace) {
        self.fleet
            .enqueue(FleetMutation::RecordFilesLocation {
                location: FilesLocation {
                    node_id: node.to_string(),
                    source_node_id: source.to_string(),
                    recipe: place.recipe_key(),
                    repo: place.repo.clone(),
                    container: None,
                    worktree_path: Some(format!("/wt/{node}")),
                    worktree_lease_id: None,
                    worktree_lease_holder: None,
                    sandbox: None,
                    created_at: 0,
                },
            })
            .unwrap();
        self.fleet.writer().flush().unwrap();
        self.fleet.reload_if_stale().unwrap();
    }

    fn setup(&self, node: Uuid) -> Setup {
        load(&self.fleet, node).unwrap()
    }
}

fn asked(plan: Plan) -> Ask {
    match plan {
        Plan::Ask(ask) => ask,
        Plan::Nothing => panic!("nothing to do"),
        Plan::Apply(_) => panic!("not asked about"),
    }
}

#[test]
fn a_generator_and_a_lifecycle_exclude_each_other_and_a_generator_takes_no_children() {
    let t = tree();
    t.go(t.child, Change::Enable(Capability::Lifecycle));
    assert_eq!(t.setup(t.child).state.as_deref(), Some("proposed"));
    assert!(t.refused(t.child, Change::Enable(Capability::Generator)).contains("while Lifecycle is enabled"));
    assert!(t.refused(t.parent, Change::Enable(Capability::Generator)).contains("with children"));
    t.go(t.child, Change::Disable(Capability::Lifecycle));
    assert_eq!(t.setup(t.child).state, None);
    t.go(t.child, Change::Enable(Capability::Generator));
    assert!(t.refused(t.child, Change::Enable(Capability::Lifecycle)).contains("while Generator is enabled"));
    // A generator that made nothing goes without a question.
    assert!(matches!(plan(&t.fleet, t.child, Change::Disable(Capability::Generator)), Ok(Plan::Apply(_))));
    assert!(matches!(plan(&t.fleet, t.child, Change::Disable(Capability::Files)), Ok(Plan::Nothing)));
}

#[test]
fn turning_a_capability_off_says_what_is_lost() {
    let t = tree();
    t.go(t.child, Change::Enable(Capability::Tags));
    let ask = asked(plan(&t.fleet, t.child, Change::Disable(Capability::Tags)).unwrap());
    assert_eq!((ask.title.as_str(), ask.intro.as_str()), ("Disable Tags?", Capability::Tags.disable_warning()));
    assert!(ask.affected.is_empty());
}

#[test]
fn files_turned_on_below_keep_the_inherited_location_and_ask_about_what_was_made() {
    let t = tree();
    let place = t.place("a", false);
    t.go(t.parent, Change::Enable(Capability::Files));
    t.go(t.parent, Change::Location(place.id.clone()));
    assert!(t.setup(t.child).inherits(Capability::Files));
    assert_eq!(t.setup(t.child).shown(), vec![Capability::Files]);
    t.made(t.child, t.parent, &place);
    let ask = asked(plan(&t.fleet, t.child, Change::Enable(Capability::Files)).unwrap());
    assert_eq!((ask.affected.len(), ask.confirm.as_str()), (1, "Remove and enable"));
    // An inheriting task picks no location.
    assert!(t.refused(t.child, Change::Location(place.id.clone())).contains("no longer owns"));
    // The parent's own settings are what the child's was made from.
    let ask = asked(plan(&t.fleet, t.parent, Change::Disable(Capability::Files)).unwrap());
    assert_eq!((ask.affected[0].node_title.as_str(), ask.confirm.as_str()), ("Child", "Remove and disable"));
    apply(&t.fleet, t.child, &Change::Enable(Capability::Files)).unwrap();
    assert_eq!(t.setup(t.child).own_files().and_then(|f| f.place_id.clone()), Some(place.id));
}

#[test]
fn another_location_migrates_a_task_whose_files_are_made_and_asks_for_those_below() {
    let t = tree();
    let (a, b) = (t.place("a", false), t.place("b", false));
    t.go(t.parent, Change::Enable(Capability::Files));
    t.go(t.parent, Change::Location(a.id.clone()));
    assert!(matches!(plan(&t.fleet, t.parent, Change::Location(a.id.clone())), Ok(Plan::Nothing)));
    t.made(t.child, t.parent, &a);
    let ask = asked(plan(&t.fleet, t.parent, Change::Location(b.id.clone())).unwrap());
    assert_eq!((ask.confirm.as_str(), ask.affected.len()), ("Remove and change", 1));

    let t = tree();
    let (a, b) = (t.place("a", false), t.place("b", false));
    t.go(t.child, Change::Enable(Capability::Files));
    t.go(t.child, Change::Location(a.id.clone()));
    t.made(t.child, t.child, &a);
    let ask = asked(plan(&t.fleet, t.child, Change::Location(b.id.clone())).unwrap());
    assert_eq!((ask.confirm.as_str(), ask.affected.len()), ("Remove and migrate", 1));
    assert_eq!(ask.then, Change::Migrate { place: b.id, left_sandbox: false });
    // Removing is offered for what is made, and agent docs keep it.
    assert_eq!(asked(plan(&t.fleet, t.child, Change::RemoveFiles).unwrap()).affected.len(), 1);
    let ask = asked(plan(&t.fleet, t.child, Change::AgentDocs(AgentDocs::Project)).unwrap());
    assert!(ask.affected.is_empty() && ask.intro.contains("1 existing location"));
    apply(&t.fleet, t.child, &ask.then).unwrap();
    assert_eq!(t.setup(t.child).files.unwrap().agent_docs, AgentDocs::Project);
}

#[test]
fn agent_branch_pull_request_and_grouping_are_saved() {
    let t = tree();
    t.go(t.child, Change::Enable(Capability::Agent));
    t.go(t.child, Change::Agent { platform: Some("claude".into()), model: Some("opus".into()), effort: None });
    let agent = t.setup(t.child).own_agent().unwrap().agent.clone();
    assert_eq!((agent.platform.as_deref(), agent.model.as_deref()), (Some("claude"), Some("opus")));
    t.go(t.child, Change::Branch("  feature/x ".into()));
    assert_eq!(t.setup(t.child).branch, "feature/x");
    assert!(matches!(plan(&t.fleet, t.child, Change::Branch("feature/x".into())), Ok(Plan::Nothing)));
    t.go(t.child, Change::Branch(String::new()));
    assert_eq!(t.setup(t.child).branch, "");
    t.go(t.child, Change::Enable(Capability::Ticket));
    t.go(t.child, Change::PullRequest("https://github.com/o/r/pull/1".into()));
    assert_eq!(t.setup(t.child).pull_requests, ["https://github.com/o/r/pull/1"]);
    t.go(t.parent, Change::Enable(Capability::Groups));
    t.go(t.parent, Change::GroupByLifecycle(true));
    assert!(t.setup(t.parent).group_by_lifecycle);
}

#[test]
fn editing_the_first_link_keeps_the_others() {
    let mut linked = vec!["a".to_string(), "b".into()];
    edit_first_link(&mut linked, "c");
    assert_eq!(linked, ["c", "b"]);
    edit_first_link(&mut linked, "");
    assert_eq!(linked, ["b"]);
}

#[test]
fn the_state_is_set_by_hand() {
    let t = tree();
    t.go(t.child, Change::Enable(Capability::Lifecycle));
    t.go(t.child, Change::State("active".into()));
    assert_eq!(t.setup(t.child).state.as_deref(), Some("active"));
}

#[test]
fn a_phase_is_saved_only_where_the_config_is_on_and_clearing_it_inherits_again() {
    let t = tree();
    let change = PhaseEdit {
        skills: Some("a, b; c".into()),
        agent: PhaseAgent { model: Some("haiku".into()), ..Default::default() },
        checks: vec![Check { command: " cargo check ".into(), ..Default::default() }, Check::default()],
    };
    assert!(phases::save(&t.fleet, t.child, "review", change.clone()).unwrap_err().contains("Lifecycle config is off"));
    t.go(t.child, Change::Enable(Capability::LifecycleConfig));
    phases::save(&t.fleet, t.child, "implement", change).unwrap();
    let read = || {
        t.fleet
            .read(|conn| {
                use tod_store::lifecycle_config as c;
                Ok((c::skills(conn, t.child)?, c::agents(conn, t.child)?, c::checks(conn, t.child)?))
            })
            .unwrap()
    };
    let (skills, agents, checks) = read();
    assert_eq!(tod_store::lifecycle_config::format_list(&skills["implement"]), "a, b; c");
    assert_eq!(agents["implement"].model.as_deref(), Some("haiku"));
    assert_eq!(checks["implement"].len(), 1);
    assert_eq!(checks["implement"][0].command, "cargo check");
    phases::save(&t.fleet, t.child, "implement", PhaseEdit::default()).unwrap();
    let (skills, agents, checks) = read();
    assert!(skills.is_empty() && agents.is_empty() && checks.is_empty());
}

#[test]
fn a_check_needs_a_command_and_survives_yaml() {
    let named = Check { label: "types".into(), ..Default::default() };
    assert_eq!(clean_checks(vec![named]).unwrap_err(), "the check `types` has no command");
    let (mut skills, mut agents, mut checks) = Default::default();
    let row = Check { label: "types".into(), command: "tsc".into(), skip_quick_fix: true, ..Default::default() };
    let change = PhaseEdit { skills: Some(String::new()), checks: vec![row], ..Default::default() };
    edit("verify", change, &mut skills, &mut agents, &mut checks).unwrap();
    // An empty list turns an ancestor's skills off, which is not inheriting.
    assert_eq!(skills.get("verify"), Some(&Vec::new()));
    assert_eq!(checks_from_yaml(&checks_to_yaml(&checks).unwrap()).unwrap(), checks);
    assert!(checks_from_yaml("  ").unwrap().is_empty());
    assert!(checks_from_yaml("verify: 3").unwrap_err().starts_with("the checks are not valid"));
}

#[test]
fn every_phase_has_a_label_of_its_own() {
    for phase in PHASES {
        assert_ne!(phases::label(phase), "Phase", "{phase}");
    }
}

#[test]
fn a_secret_is_written_but_never_read_back() {
    use super::environment as env;
    use tod_store::credentials::CredentialStore;
    use tod_store::environment::{Entry, secret_account};
    let t = tree();
    t.go(t.parent, Change::Enable(Capability::Environment));
    env::save(&t.fleet, &t.root, t.parent, None, Entry::variable("region", "eu"), "").unwrap();
    let mut secret = Entry::secret("token");
    secret.hosts = env::hosts("https://API.example.com/v1, other.test");
    assert_eq!(secret.hosts, ["api.example.com", "other.test"]);
    env::save(&t.fleet, &t.root, t.parent, None, secret.clone(), "").unwrap();
    let rows = env::rows(&t.fleet, &t.root, t.child).unwrap();
    assert_eq!(rows[0].detail(), "$REGION · variable · eu · from Parent");
    assert_eq!(rows[1].detail(), "$TOKEN · secret · not set · api.example.com, other.test (Bearer token) · from Parent");
    let twice = env::save(&t.fleet, &t.root, t.parent, None, Entry::variable("Token", "x"), "").unwrap_err();
    assert!(twice.contains("already defined"), "{twice}");
    env::remove(&t.fleet, &t.root, t.parent, "token").unwrap();
    assert_eq!(env::rows(&t.fleet, &t.root, t.parent).unwrap().len(), 1);
    assert!(!CredentialStore::from_data_root(&t.root).has_named(&secret_account(t.parent, "token")));
    for style in ["bearer", "header", "basic", "custom"] {
        assert_eq!(env::auth_fields(&env::auth(style, "x", "T {value}")).0, style);
    }
}

#[test]
fn a_generators_form_round_trips_and_says_what_is_missing() {
    use super::generator as g;
    let t = tree();
    t.go(t.child, Change::Enable(Capability::Generator));
    assert_eq!(g::load(&t.fleet, t.child).unwrap(), g::Generator::default());
    for source in ["linear", "mock"] {
        assert!(!g::fields(source).is_empty(), "{source}");
    }
    let values = [("_linear_filters".to_string(), "nonsense ~~".to_string())].into();
    assert!(g::save(&t.fleet, t.child, "linear", &values).unwrap_err().starts_with("Filter query: "));
    let values = g::fields("mock").into_iter().map(|f| (f.name, "3".to_string())).collect();
    assert_eq!(g::impact(&t.fleet, t.child, "mock", &values).unwrap(), None, "nothing to lose yet");
    assert!(g::save(&t.fleet, t.child, "mock", &values).unwrap(), "its items are to be fetched");
    assert!(!g::save(&t.fleet, t.child, "mock", &values).unwrap(), "the same settings again fetch nothing");
    let back = g::load(&t.fleet, t.child).unwrap();
    assert_eq!((back.source.as_deref(), &back.values), (Some("mock"), &values));
    assert!(g::save_accept(&t.fleet, t.child, "nowhere", vec![]).unwrap_err().contains("No node with slug"));
    g::save_accept(&t.fleet, t.child, &t.parent.to_string(), vec![Capability::Files]).unwrap();
    let back = g::load(&t.fleet, t.child).unwrap();
    assert_eq!((back.accept_to, back.accept), (t.parent.to_string(), vec![Capability::Files]));
}

#[test]
fn saving_a_generators_settings_says_what_happens_to_its_items() {
    use super::generator as g;
    use crate::generated_list::{self, Refresh};
    use tod_integration::{DataSourceItem, MockDataSource};
    let t = tree();
    assert_eq!(generated_list::load(&t.fleet, t.child).unwrap(), None);
    assert!(generated_list::of(&t.fleet, t.child).unwrap_err().contains("not in one"));
    t.go(t.child, Change::Enable(Capability::Generator));
    let shown = || generated_list::load(&t.fleet, t.child).unwrap().unwrap();
    assert!(shown().words(None).starts_with("No source yet"));
    let values = |text: &str| g::fields("mock").into_iter().map(|f| (f.name, text.to_string())).collect();
    g::save(&t.fleet, t.child, "mock", &values("a")).unwrap();
    assert!(shown().words(None).ends_with("not refreshed yet"));
    let item = |id: &str| DataSourceItem {
        external_id: id.into(),
        title: id.into(),
        tags: vec![],
        body: String::new(),
        metadata: None,
        children: vec![],
    };
    let source = MockDataSource::new().with_items(vec![item("ENG-1"), item("ENG-2")]);
    crate::generator::refresh_generator_with(&t.fleet, t.child, &source, &Default::default()).unwrap();
    assert_eq!((shown().items, shown().refresh), (2, Refresh::Done));
    let made = t.fleet.read(|conn| tod_store::outline::repos::GeneratorRepo::new(conn).managed_descendants(t.child)).unwrap()[0];
    assert_eq!(generated_list::of(&t.fleet, made).unwrap(), t.child, "from an item in it");

    let ask = |source: &str, text: &str| g::impact(&t.fleet, t.child, source, &values(text)).unwrap();
    assert_eq!(ask("mock", "a"), None, "unchanged");
    let said = ask("mock", "b").unwrap();
    assert!(said.contains("It has 2 items; those the new settings no longer find are removed"), "{said}");
    let said = g::impact(&t.fleet, t.child, "linear", &Default::default()).unwrap().unwrap();
    assert!(said.contains("from Linear Tickets instead of Mock") && said.contains("2 items in the list now are removed"), "{said}");
    // The source can be changed, not only its settings.
    assert!(g::save(&t.fleet, t.child, "linear", &Default::default()).unwrap());
    assert_eq!(g::load(&t.fleet, t.child).unwrap().source.as_deref(), Some("linear"));
}
