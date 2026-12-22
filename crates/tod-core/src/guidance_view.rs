//! What the user sees of a task's guidance (`tod_store::guidance`): what the
//! selector, the skills' own triggers and the user picked of the project's
//! skills, files, lenses and checks, each with its reason, and what the user
//! may add. Every implement, verify, review and fix session's opening carries
//! the selection.

use anyhow::Result;
use tod_store::{
    fleet::FleetStore,
    guidance::{self as store, Guidance, KIND_LENS, Selection},
    interview::{ACTOR_USER, InterviewCommand},
    outline::{Capability, repos::NodeRepo},
};
use uuid::Uuid;

/// One task's guidance, as shown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuidanceView {
    /// The live selection: what applies first, then the lenses that do not.
    pub rows: Vec<Guidance>,
    /// What the user may add: the latest run's candidates and every lens, less
    /// what is selected, as `(kind, item)`.
    pub addable: Vec<(String, String)>,
    /// Whether a selection has run for this task yet.
    pub has_run: bool,
}

impl GuidanceView {
    fn from_rows(live: Vec<Guidance>, runs: &[store::Run]) -> Self {
        let candidates = runs.last().map(|run| run.candidates.clone()).unwrap_or_default();
        let mut offered: Vec<(String, String)> = Vec::new();
        for (kind, items) in [
            (store::KIND_SKILL, &candidates.skills),
            (store::KIND_FILE, &candidates.files),
            (store::KIND_CHECK, &candidates.checks),
        ] {
            offered.extend(items.iter().map(|item| (kind.to_string(), item.clone())));
        }
        offered.extend(tod_store::review::LENSES.iter().map(|lens| (KIND_LENS.to_string(), lens.slug.to_string())));
        // A lens recorded as not applying can still be added as applying.
        let addable = offered
            .into_iter()
            .filter(|(kind, item)| !live.iter().any(|g| &g.kind == kind && &g.item == item && g.applies))
            .collect();
        let (mut rows, not): (Vec<_>, Vec<_>) = live.into_iter().partition(|g| g.applies);
        rows.extend(not);
        Self { rows, addable, has_run: !runs.is_empty() }
    }
}

/// `node`'s guidance; None on an item that is not worked on (no Lifecycle) and
/// has none.
pub fn load(fleet: &FleetStore, node: Uuid) -> Result<Option<GuidanceView>> {
    fleet.read(|conn| {
        let (live, runs) = (store::live(conn, node)?, store::runs(conn, node)?);
        if live.is_empty() && runs.is_empty() && !NodeRepo::new(conn).list_capabilities(node)?.contains(&Capability::Lifecycle) {
            return Ok(None);
        }
        Ok(Some(GuidanceView::from_rows(live, &runs)))
    })
}

/// Add `item` as the user.
pub fn add(fleet: &FleetStore, node: Uuid, kind: &str, item: &str) -> Result<()> {
    let selection = Selection {
        node_id: node,
        conversation_id: None,
        kind: kind.into(),
        item: item.into(),
        applies: true,
        reason: "Added by the user.".into(),
    };
    fleet.interview(ACTOR_USER, InterviewCommand::SelectGuidance(selection))?;
    Ok(())
}

/// Remove `item` as the user: it is not selected again until the user adds it back.
pub fn remove(fleet: &FleetStore, node: Uuid, kind: &str, item: &str) -> Result<()> {
    fleet.interview(ACTOR_USER, InterviewCommand::RemoveGuidance { node_id: node, kind: kind.into(), item: item.into() })?;
    Ok(())
}

/// One row's words: kind and item, why, who picked it and at which stage.
pub fn row_text(g: &Guidance) -> String {
    let what = if g.applies { g.kind.clone() } else { format!("{} (does not apply)", g.kind) };
    format!("{what} {}: {} ({}, {})", g.item, g.reason, g.selected_by_label(), g.stage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::guidance::{Candidates, Run};

    fn row(kind: &str, item: &str, applies: bool, by: &str) -> Guidance {
        Guidance {
            id: Uuid::new_v4(),
            node_id: Uuid::nil(),
            item: item.into(),
            kind: kind.into(),
            applies,
            reason: "because".into(),
            stage: "actual".into(),
            change_ref: "abc".into(),
            selected_by: by.into(),
            run_id: None,
            created_at: 1,
            last_selected_at: 1,
            removed_at: None,
            removed_by: None,
        }
    }

    fn run(candidates: Candidates) -> Run {
        Run {
            id: Uuid::new_v4(),
            node_id: Uuid::nil(),
            stage: "actual".into(),
            change_ref: "abc".into(),
            areas: Vec::new(),
            candidates,
            material: String::new(),
            conversation_id: None,
            outcome: "finished".into(),
            started_at: 1,
            finished_at: Some(2),
            added: Vec::new(),
            dropped: Vec::new(),
        }
    }

    #[test]
    fn what_applies_is_first_and_only_what_is_not_selected_is_offered() {
        let lens = tod_store::review::LENSES[0].slug;
        let live = vec![row(KIND_LENS, lens, false, "conversation:x"), row("skill", "style", true, "app")];
        let candidates = Candidates {
            skills: vec!["style".into(), "sql".into()],
            files: vec!["REVIEW.md".into()],
            checks: Vec::new(),
        };
        let view = GuidanceView::from_rows(live, &[run(candidates)]);
        let shown: Vec<&str> = view.rows.iter().map(|g| g.item.as_str()).collect();
        assert_eq!(shown, ["style", lens]);
        assert_eq!(row_text(&view.rows[0]), "skill style: because (its triggers, actual)");
        assert!(row_text(&view.rows[1]).starts_with("lens (does not apply)"));
        assert!(view.addable.contains(&("skill".into(), "sql".into())));
        assert!(view.addable.contains(&("file".into(), "REVIEW.md".into())));
        assert!(!view.addable.contains(&("skill".into(), "style".into())));
        assert!(view.addable.contains(&(KIND_LENS.into(), lens.into())));
        assert!(view.has_run);
        assert!(!GuidanceView::from_rows(Vec::new(), &[]).has_run);
    }

    #[test]
    fn the_user_adds_and_removes_on_a_task_and_a_plain_item_shows_none() {
        use crate::outline_edit::{Place, create};
        use tod_store::outline::OutlineMutation;
        let root = tod_test_util::scratch_dir("guidance-view");
        let fleet = FleetStore::open(root.join("fleet")).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "work".into(), title: "Work".into() }).unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        let list = fleet.list_outline_lists().unwrap()[0].id;
        let plain = create(&fleet, "Plain", Place::Under(list), false).unwrap().node;
        assert_eq!(load(&fleet, plain).unwrap(), None);
        let lens = tod_store::review::LENSES[0].slug;
        add(&fleet, plain, KIND_LENS, lens).unwrap();
        let shown = load(&fleet, plain).unwrap().unwrap();
        assert_eq!((shown.rows.len(), shown.rows[0].item.as_str(), shown.has_run), (1, lens, false));
        remove(&fleet, plain, KIND_LENS, lens).unwrap();
        assert_eq!(load(&fleet, plain).unwrap(), None);
    }
}
