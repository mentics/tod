use super::*;
use tod_store::fleet::places::pick_matching;
use tod_store::fleet::FilesPlace;

struct World {
    _root: std::path::PathBuf,
    fleet: FleetStore,
    list: Uuid,
}

fn world() -> World {
    let root = tod_test_util::scratch_dir("outline-edit");
    let fleet = FleetStore::open(root.join("fleet")).unwrap();
    fleet.enqueue_outline(OutlineMutation::CreateList { slug: "work".into(), title: "Work".into() }).unwrap();
    fleet.writer().flush().unwrap();
    fleet.reload_if_stale().unwrap();
    let list = fleet.list_outline_lists().unwrap()[0].id;
    World { _root: root, fleet, list }
}

impl World {
    fn plain(&self, title: &str, place: Place) -> Uuid {
        create(&self.fleet, title, place, false).unwrap().node
    }

    /// The outline as indented titles.
    fn tree(&self) -> Vec<String> {
        self.fleet
            .read(|conn| TreeLoader::new(conn).flatten_all(self.list))
            .unwrap()
            .iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.display_title()))
            .collect()
    }

    fn capabilities(&self, id: Uuid) -> Vec<Capability> {
        self.fleet.read(|conn| NodeRepo::new(conn).list_capabilities(id)).unwrap()
    }
}

fn no_linear(_: &str, ticket: &str) -> std::result::Result<LinearIssue, LinearError> {
    panic!("asked Linear for {ticket}")
}

#[test]
fn creates_beside_under_and_at_the_top_and_undoes_each_in_one_step() {
    let w = world();
    let a = w.plain("  A ", Place::Under(w.list));
    w.plain("C", Place::Under(w.list));
    w.plain("B", Place::After(a));
    let first = w.plain("A1", Place::Under(a));
    w.plain("A2", Place::Under(a));
    w.plain("A1b", Place::After(first));
    assert_eq!(w.tree(), ["A", "  A1", "  A1b", "  A2", "B", "C"]);
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), ["A", "  A1", "  A2", "B", "C"]);
    w.fleet.redo_last().unwrap();
    assert_eq!(w.tree(), ["A", "  A1", "  A1b", "  A2", "B", "C"]);
    assert_eq!(create(&w.fleet, "  ", Place::After(a), true).unwrap_err().to_string(), EMPTY_TITLE);
}

#[test]
fn a_task_can_be_worked_on_and_inherits_an_agent_it_has_above() {
    let w = world();
    let top = create(&w.fleet, "Top", Place::Under(w.list), true).unwrap().node;
    assert!(w.capabilities(top).contains(&Capability::Agent));
    let below = create(&w.fleet, "Below", Place::Under(top), true).unwrap().node;
    let has = w.capabilities(below);
    assert!(has.contains(&Capability::Spec) && has.contains(&Capability::Lifecycle));
    assert!(!has.contains(&Capability::Agent), "{has:?}");
    assert!(w.capabilities(w.plain("Folder", Place::Under(top))).is_empty());
}

#[test]
fn a_ticket_already_here_is_found_and_one_without_a_key_says_where_to_put_it() {
    let w = world();
    let parent = w.plain("Parent", Place::Under(w.list));
    let node = Uuid::new_v4();
    let at = w.fleet.read(|conn| spot(conn, Place::Under(parent))).unwrap();
    write(
        &w.fleet,
        OutlineMutation::CreateItem {
            node_id: node,
            list_id: at.list,
            parent_id: at.parent,
            anchor_id: at.anchor,
            position: at.position,
            title: "Fix login".into(),
            capabilities: vec![Capability::Lifecycle],
            ticket: Some("ENG-12".into()),
            tags: vec!["linear".into()],
            description: Some("Body".into()),
        },
    )
    .unwrap();
    let found = create_with(&w.fleet, "eng-12", Place::After(parent), true, &no_linear).unwrap();
    assert_eq!(found, Created { node, title: "ENG-12: Fix login".into(), existing: true });
    assert_eq!(read(&w.fleet, node).unwrap().description, "Body");
    let top = create_with(&w.fleet, "ENG-13", Place::Under(w.list), true, &no_linear).unwrap_err();
    assert!(top.to_string().contains("under an item"), "{top}");
}

#[test]
fn renames_and_describes_as_one_undo_step_each_and_never_loses_a_newer_description() {
    let w = world();
    let a = w.plain("A", Place::Under(w.list));
    rename(&w.fleet, a, " New ").unwrap();
    describe(&w.fleet, a, "", "First").unwrap();
    let stale = describe(&w.fleet, a, "", "Mine").unwrap_err();
    assert!(stale.to_string().contains("changed while you were editing"), "{stale}");
    describe(&w.fleet, a, "First", "Second").unwrap();
    w.fleet.undo_last().unwrap();
    let now = read(&w.fleet, a).unwrap();
    assert_eq!((now.title.as_str(), now.description.as_str()), ("New", "First"));
    w.fleet.undo_last().unwrap();
    w.fleet.undo_last().unwrap();
    let now = read(&w.fleet, a).unwrap();
    assert_eq!((now.title.as_str(), now.description.as_str()), ("A", ""));
    assert_eq!(rename(&w.fleet, a, " ").unwrap_err().to_string(), EMPTY_TITLE);
    assert!(rename(&w.fleet, w.list, "X").is_err());
}

#[test]
fn moves_by_step_and_to_another_parent_and_back() {
    let w = world();
    let a = w.plain("A", Place::Under(w.list));
    let b = w.plain("B", Place::After(a));
    let c = w.plain("C", Place::After(b));
    step(&w.fleet, b, Step::In).unwrap();
    assert_eq!(w.tree(), ["A", "  B", "C"]);
    move_into(&w.fleet, c, b).unwrap();
    assert_eq!(w.tree(), ["A", "  B", "    C"]);
    assert!(move_into(&w.fleet, a, c).unwrap_err().to_string().contains("below itself"));
    step(&w.fleet, c, Step::Out).unwrap();
    assert_eq!(w.tree(), ["A", "  B", "  C"]);
    step(&w.fleet, c, Step::Up).unwrap();
    assert_eq!(w.tree(), ["A", "  C", "  B"]);
    w.fleet.undo_last().unwrap();
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), ["A", "  B", "    C"]);
    move_into(&w.fleet, c, w.list).unwrap();
    assert_eq!(w.tree(), ["A", "  B", "C"]);
    assert!(step(&w.fleet, a, Step::Up).is_err());
    assert!(step(&w.fleet, a, Step::In).is_err());
    assert!(step(&w.fleet, a, Step::Out).is_err());
}

#[test]
fn a_task_moved_away_from_its_agent_keeps_it_in_one_undo_step() {
    let w = world();
    let is_task = |id| w.fleet.read(|conn| tod_store::fleet::node_actions::is_task_node(conn, id)).unwrap();
    let above = create(&w.fleet, "Above", Place::Under(w.list), true).unwrap().node;
    write(
        &w.fleet,
        OutlineMutation::SetNodeAgent {
            node_id: above,
            platform: Some("claude".into()),
            model: Some("haiku".into()),
            effort: None,
        },
    )
    .unwrap();
    let task = create(&w.fleet, "Task", Place::Under(above), true).unwrap().node;
    assert!(!w.capabilities(task).contains(&Capability::Agent));
    step(&w.fleet, task, Step::Out).unwrap();
    assert!(is_task(task));
    let agent = w.fleet.resolve_agent_for_node(&task.to_string()).unwrap().unwrap();
    assert!(!agent.inherited);
    assert_eq!(agent.agent.model.as_deref(), Some("haiku"));
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), ["Above", "  Task"]);
    assert!(is_task(task) && !w.capabilities(task).contains(&Capability::Agent));
    w.fleet.redo_last().unwrap();
    assert_eq!(w.tree(), ["Above", "Task"]);
    assert_eq!(w.fleet.resolve_agent_for_node(&task.to_string()).unwrap().unwrap().agent.model.as_deref(), Some("haiku"));
}

#[test]
fn only_a_task_moves_into_an_item_grouped_by_phase() {
    let w = world();
    let group = w.plain("Group", Place::Under(w.list));
    write(&w.fleet, OutlineMutation::EnableCapabilities { node_id: group, capabilities: vec![Capability::Groups] })
        .unwrap();
    write(&w.fleet, OutlineMutation::SetNodeGroups { node_id: group, by_lifecycle: true }).unwrap();
    let plain = w.plain("Plain", Place::After(group));
    let task = create(&w.fleet, "Task", Place::After(plain), true).unwrap().node;
    assert!(move_into(&w.fleet, plain, group).unwrap_err().to_string().contains("only a task"));
    move_into(&w.fleet, task, group).unwrap();
    assert_eq!(w.tree(), ["Group", "  Task", "Plain"]);
}

#[test]
fn a_delete_shows_what_is_below_and_is_refused_when_that_changed() {
    let w = world();
    let a = w.plain("A", Place::Under(w.list));
    let b = w.plain("B", Place::Under(a));
    w.plain("C", Place::Under(b));
    w.plain("D", Place::After(a));
    let shown = delete_impact(&w.fleet, a).unwrap();
    assert!(shown.ready());
    assert_eq!(shown.below.iter().map(|(_, deep, t)| (*deep, t.as_str())).collect::<Vec<_>>(), [(1, "B"), (2, "C")]);
    w.plain("New", Place::Under(a));
    let error = delete(&w.fleet, &shown, &mut |_| {}).unwrap_err();
    assert!(error.to_string().contains("changed since"), "{error}");
    delete(&w.fleet, &delete_impact(&w.fleet, a).unwrap(), &mut |_| {}).unwrap();
    assert_eq!(w.tree(), ["D"]);
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), ["A", "  B", "    C", "  New", "D"]);
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_delete_removes_the_worktree_first_and_refuses_uncommitted_work_by_name() {
    let w = world();
    let root = w.fleet.paths().root().parent().unwrap().to_path_buf();
    let (origin, repo) = (root.join("origin.git"), root.join("repo"));
    std::fs::create_dir_all(&repo).unwrap();
    git(&root, &["init", "-q", "--bare", "-b", "main", &origin.to_string_lossy()]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
    git(&repo, &["remote", "add", "origin", &origin.to_string_lossy()]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);

    let parent = w.plain("Tasks", Place::Under(w.list));
    let child = w.plain("Fix login", Place::Under(parent));
    write(&w.fleet, OutlineMutation::EnableCapabilities { node_id: parent, capabilities: vec![Capability::Files] })
        .unwrap();
    let place = FilesPlace {
        repo: Some(repo.to_string_lossy().into_owned()),
        use_worktree: true,
        ..FilesPlace::default()
    };
    pick_matching(&w.fleet, &parent.to_string(), &place).unwrap();
    w.fleet.writer().flush().unwrap();
    w.fleet.reload_if_stale().unwrap();
    let paths = TodPaths::at(w.fleet.paths().root());
    let settings = TodSettings { worktree_backend: tod_store::WorktreeBackend::GitOnly, ..TodSettings::default() };
    let (dir, _) = provision::make_location(&w.fleet, &paths, &settings, &child.to_string(), &mut |_| {}).unwrap();
    let dir = dir.host_path().unwrap().to_path_buf();

    // Moving it out would leave the worktree behind.
    let left = step(&w.fleet, child, Step::Out).unwrap();
    assert_eq!(left.iter().map(|one| one.node_title.as_str()).collect::<Vec<_>>(), ["Fix login"]);
    assert_eq!(w.tree(), ["Tasks", "  Fix login"]);

    std::fs::write(dir.join("work.txt"), "x").unwrap();
    let shown = delete_impact(&w.fleet, parent).unwrap();
    assert!(!shown.ready());
    let error = delete(&w.fleet, &shown, &mut |_| {}).unwrap_err().to_string();
    assert!(error.contains("Fix login") && error.contains("1 uncommitted change"), "{error}");
    assert!(dir.exists());
    assert_eq!(w.tree(), ["Tasks", "  Fix login"]);

    std::fs::remove_file(dir.join("work.txt")).unwrap();
    let shown = delete_impact(&w.fleet, parent).unwrap();
    assert!(shown.ready(), "{shown:?}");
    delete(&w.fleet, &shown, &mut |_| {}).unwrap();
    assert!(!dir.exists());
    assert!(w.tree().is_empty());
}

#[test]
fn a_copy_takes_what_is_below_it_and_is_undone_in_one_step() {
    let w = world();
    let a = w.plain("A", Place::Under(w.list));
    w.plain("A1", Place::Under(a));
    let b = w.plain("B", Place::Under(w.list));
    let made = copy_into(&w.fleet, a, b).unwrap();
    assert_eq!((made.title.as_str(), made.existing), ("A", false));
    assert_eq!(w.tree(), ["A", "  A1", "B", "  A", "    A1"]);
    assert_eq!(read(&w.fleet, made.node).unwrap().title, "A");
    // Into itself: the copy is not copied again.
    copy_into(&w.fleet, a, a).unwrap();
    assert_eq!(w.tree(), ["A", "  A", "    A1", "  A1", "B", "  A", "    A1"]);
    w.fleet.undo_last().unwrap();
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), ["A", "  A1", "B"]);
    copy_into(&w.fleet, a, w.list).unwrap();
    assert_eq!(w.tree(), ["A", "  A1", "A", "  A1", "B"]);
}

#[test]
fn a_generated_ticket_is_accepted_into_its_lists_destination() {
    let w = world();
    let source = w.plain("From Linear", Place::Under(w.list));
    let into = w.plain("Mine", Place::Under(w.list));
    let ticket = Uuid::new_v4();
    let run = |mutation| write(&w.fleet, mutation).unwrap();
    run(OutlineMutation::EnableCapabilities { node_id: source, capabilities: vec![Capability::Generator] });
    run(OutlineMutation::SetGeneratorConfig {
        node_id: source,
        data_source_type: "linear".into(),
        config_json: "{}".into(),
    });
    run(OutlineMutation::CreateManagedNode {
        node_id: Some(ticket),
        list_id: w.list,
        parent_id: source,
        title: "Fix it".into(),
        external_id: "ABC-1".into(),
        tags: vec![],
        body: String::new(),
        metadata: None,
    });
    let refused = accept(&w.fleet, ticket).unwrap_err().to_string();
    assert!(refused.contains("no place for accepted ones"), "{refused}");
    assert_eq!(crate::generated_list::shown(&w.fleet, ticket).unwrap(), None);
    run(OutlineMutation::SetGeneratorAcceptConfig {
        node_id: source,
        destination_node_id: Some(into),
        capabilities: vec![Capability::Spec],
    });
    assert_eq!(
        crate::generated_list::shown(&w.fleet, ticket).unwrap(),
        Some(crate::generated_list::Shown::Ticket { into: "Mine".into() })
    );
    let before = w.tree();
    let made = accept(&w.fleet, ticket).unwrap();
    assert!(w.tree().contains(&"  ABC-1: Fix it".to_string()), "{:?}", w.tree());
    assert_eq!(read(&w.fleet, made.node).unwrap().ticket.as_deref(), Some("ABC-1"));
    assert!(w.capabilities(made.node).contains(&Capability::Spec));
    assert!(copy_into(&w.fleet, into, source).unwrap_err().to_string().contains("generator fills"));
    w.fleet.undo_last().unwrap();
    assert_eq!(w.tree(), before);
}
