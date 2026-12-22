//! The user's own edits of the outline: create an item (also from a Linear
//! ticket), rename it, describe it, move it and delete it. Every edit is one
//! mutation written as the user, so it is one step of the undo history
//! (`doc/redesign/undo-and-activity.md`).
//!
//! Everything here reads or writes the store, and creating from a ticket and
//! deleting also use the network and git: never call it on the UI thread.

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use tod_store::fleet::node_actions::resolve_files_for_node;
use tod_store::fleet::{AffectedLocation, FleetStore, LocationState, provision};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::linear::{LinearError, LinearIssue};
use tod_store::outline::repos::{GeneratorRepo, ListRepo, NodeRepo, OutlineRepo, TreeLoader};
use tod_store::outline::types::{Capability, FlatNodeRow};
use tod_store::outline::{
    CreatePosition, DisplayTitle as _, EXTRA_CONTENT_DETAILS, OutlineMutation, PlaceAgent, TitleParts,
};
use tod_store::rusqlite::Connection;
use tod_store::{TodPaths, TodSettings};
use uuid::Uuid;

use crate::linear_import::parse_ticket_reference;

/// Where a new item goes, relative to one that exists. An outline's own id
/// stands for its top level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Right after this item, under the same parent.
    After(Uuid),
    /// The last child of this item.
    Under(Uuid),
}

/// What a create made, or found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub node: Uuid,
    /// As the user sees it.
    pub title: String,
    /// An item with this ticket was there already; nothing was made.
    pub existing: bool,
}

/// An item as its editors open it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Editable {
    /// The title as stored, without its ticket.
    pub title: String,
    pub ticket: Option<String>,
    pub description: String,
    /// Why its title cannot be edited and it cannot be moved or deleted.
    pub fixed: Option<String>,
}

/// One step of a move by key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    /// Into the item above it (its last child).
    In,
    /// Out of its parent, right after it.
    Out,
}

const EMPTY_TITLE: &str = "Title cannot be empty.";

fn write(fleet: &FleetStore, mutation: OutlineMutation) -> Result<()> {
    fleet.interview(ACTOR_USER, InterviewCommand::Outline { mutation })?;
    fleet.reload_if_stale()?;
    Ok(())
}

fn node(conn: &Connection, id: Uuid) -> Result<tod_store::outline::types::Node> {
    if ListRepo::new(conn).get(id)?.is_some() {
        bail!("An outline itself cannot be renamed, moved or deleted.");
    }
    NodeRepo::new(conn).get(id)?.context("That item no longer exists.")
}

fn managed(conn: &Connection, id: Uuid) -> Result<Option<String>> {
    Ok(GeneratorRepo::new(conn)
        .is_managed(id)?
        .then(|| "Its generator owns this item, so it cannot be renamed, moved or deleted by hand.".to_string()))
}

fn editable_node(conn: &Connection, id: Uuid) -> Result<tod_store::outline::types::Node> {
    let found = node(conn, id)?;
    if let Some(why) = managed(conn, id)? {
        bail!("{}: {why}", found.display_title());
    }
    Ok(found)
}

/// `id` as its editors open it.
pub fn read(fleet: &FleetStore, id: Uuid) -> Result<Editable> {
    fleet.read(|conn| {
        let found = node(conn, id)?;
        Ok(Editable {
            title: found.title,
            ticket: found.ticket,
            description: NodeRepo::new(conn).get_extra_content(id, EXTRA_CONTENT_DETAILS)?.unwrap_or_default(),
            fixed: managed(conn, id)?,
        })
    })
}

/// The list, parent and anchor of a new item at `place`.
struct Spot {
    list: Uuid,
    parent: Option<Uuid>,
    anchor: Option<Uuid>,
    position: CreatePosition,
}

fn spot(conn: &Connection, place: Place) -> Result<Spot> {
    let (Place::After(at) | Place::Under(at)) = place;
    if ListRepo::new(conn).get(at)?.is_some() {
        return Ok(Spot { list: at, parent: None, anchor: None, position: CreatePosition::Below });
    }
    let entry = OutlineRepo::new(conn)
        .get_entry(at)?
        .context("The item to add this beside no longer exists.")?;
    Ok(match place {
        Place::Under(_) => {
            Spot { list: entry.list_id, parent: Some(at), anchor: Some(at), position: CreatePosition::Child }
        }
        Place::After(_) => Spot {
            list: entry.list_id,
            parent: entry.parent_id,
            anchor: Some(at),
            position: CreatePosition::Below,
        },
    })
}

/// Create an item at `place`: a task (Spec and Lifecycle, and Agent when no
/// ancestor has it), or a plain item to hold others. `text` that is a ticket id
/// or a Linear link makes a task from that ticket instead, or finds the item
/// that already has it.
pub fn create(fleet: &FleetStore, text: &str, place: Place, task: bool) -> Result<Created> {
    create_with(fleet, text, place, task, &|key, ticket| tod_store::fetch_issue(key, ticket))
}

type Fetch<'a> = &'a dyn Fn(&str, &str) -> std::result::Result<LinearIssue, LinearError>;

fn create_with(fleet: &FleetStore, text: &str, place: Place, task: bool, fetch: Fetch<'_>) -> Result<Created> {
    let text = text.trim();
    ensure!(!text.is_empty(), EMPTY_TITLE);
    let at = fleet.read(|conn| spot(conn, place))?;
    let Some(ticket) = parse_ticket_reference(text) else {
        return make(fleet, at, text.to_string(), task, None, Vec::new(), None);
    };
    if let Some(found) = fleet.read(|conn| with_ticket(conn, &ticket))? {
        return Ok(Created { node: found.node.id, title: found.display_title(), existing: true });
    }
    let Some(parent) = at.parent else {
        bail!(
            "Add {ticket} under an item: the Linear API key is kept in an item's Environment, \
             and the top level has none."
        );
    };
    let key = tod_store::environment::linear_api_key_for(fleet, parent)
        .context("Could not read the Linear API key.")?
        .with_context(|| {
            format!(
                "No Linear API key reaches this place, so {ticket} cannot be read. Add a secret named \
                 {} to the Environment of the item above it, or of any item above that.",
                tod_store::environment::LINEAR_ENTRY
            )
        })?;
    let issue = fetch(&key, &ticket).map_err(|error| anyhow!("Could not read {ticket} from Linear: {error}"))?;
    let title = issue.title.trim().to_string();
    ensure!(!title.is_empty(), "Linear returned no title for {ticket}.");
    let description = issue.description.filter(|body| !body.trim().is_empty());
    let ticket = if issue.identifier.trim().is_empty() { ticket } else { issue.identifier };
    make(fleet, at, title, true, Some(ticket), vec!["linear".into()], description)
}

fn with_ticket(conn: &Connection, ticket: &str) -> Result<Option<FlatNodeRow>> {
    for list in ListRepo::new(conn).list_all()? {
        let found = TreeLoader::new(conn)
            .flatten_all(list.id)?
            .into_iter()
            .find(|row| row.ticket_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(ticket)));
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn make(
    fleet: &FleetStore,
    at: Spot,
    title: String,
    task: bool,
    ticket: Option<String>,
    tags: Vec<String>,
    description: Option<String>,
) -> Result<Created> {
    let mut capabilities = Vec::new();
    if task {
        capabilities.extend([Capability::Spec, Capability::Lifecycle]);
        // Without an Agent above it, nothing could work on it and it would not
        // be listed as a task.
        let inherited = match at.parent {
            Some(parent) => fleet.read(|conn| {
                for id in tod_store::environment::ancestry(conn, parent)? {
                    if NodeRepo::new(conn).list_capabilities(id)?.contains(&Capability::Agent) {
                        return Ok(true);
                    }
                }
                Ok(false)
            })?,
            None => false,
        };
        if !inherited {
            capabilities.push(Capability::Agent);
        }
    }
    let node = Uuid::new_v4();
    let shown = TitleParts::new(ticket.as_deref(), &title).to_string();
    write(
        fleet,
        OutlineMutation::CreateItem {
            node_id: node,
            list_id: at.list,
            parent_id: at.parent,
            anchor_id: at.anchor,
            position: at.position,
            title,
            capabilities,
            ticket,
            tags,
            description,
        },
    )?;
    Ok(Created { node, title: shown, existing: false })
}

/// Give `id` a new title. The same title changes nothing.
pub fn rename(fleet: &FleetStore, id: Uuid, title: &str) -> Result<()> {
    let title = title.trim();
    ensure!(!title.is_empty(), EMPTY_TITLE);
    if fleet.read(|conn| editable_node(conn, id))?.title == title {
        return Ok(());
    }
    write(fleet, OutlineMutation::UpdateNodeTitle { node_id: id, title: title.into() })
}

/// Replace `id`'s description. `opened` is the text the edit started from:
/// when it has changed since, nothing is written, so nobody's words are lost.
pub fn describe(fleet: &FleetStore, id: Uuid, opened: &str, body: &str) -> Result<()> {
    let now = read(fleet, id)?.description;
    if now == body {
        return Ok(());
    }
    ensure!(
        now == opened,
        "The description changed while you were editing it, so yours was not saved. Copy what you need, \
         cancel, and edit it again."
    );
    write(
        fleet,
        OutlineMutation::SetExtraContent {
            node_id: id,
            content_type: EXTRA_CONTENT_DETAILS.into(),
            body: body.into(),
        },
    )
}

fn children(conn: &Connection, list: Uuid, parent: Option<Uuid>) -> Result<Vec<Uuid>> {
    let mut entries: Vec<_> =
        OutlineRepo::new(conn).list_for_list(list)?.into_iter().filter(|entry| entry.parent_id == parent).collect();
    entries.sort_by_key(|entry| entry.ordinal);
    Ok(entries.into_iter().map(|entry| entry.node_id).collect())
}

/// Whether `id` may go under `parent`: the same outline, not below itself, not
/// where a generator writes, and only a task where children are grouped by
/// lifecycle.
fn check_parent(conn: &Connection, id: Uuid, list: Uuid, parent: Option<Uuid>) -> Result<()> {
    let Some(parent) = parent else { return Ok(()) };
    let entry = OutlineRepo::new(conn).get_entry(parent)?.context("The item to move it to no longer exists.")?;
    ensure!(entry.list_id == list, "An item cannot move to another outline.");
    ensure!(
        !tod_store::outline::ancestor_chain(conn, parent)?.contains(&id),
        "An item cannot move below itself."
    );
    ensure!(
        !GeneratorRepo::new(conn).is_in_generator_subtree(parent)?,
        "A generator fills that item, so nothing can be moved into it."
    );
    ensure!(
        tod_store::groups::accepts(conn, parent, id)?,
        "That item groups what is in it by phase, so only a task can go there."
    );
    Ok(())
}

/// Move `id` to `index` among `parent`'s children. A task keeps the agent it
/// inherited. When that would leave worktrees or sandboxes made from Files
/// settings that no longer reach them, nothing moves and those are returned:
/// they are removed first, then the move is asked for again.
fn place(fleet: &FleetStore, id: Uuid, parent: Option<Uuid>, index: usize) -> Result<Vec<AffectedLocation>> {
    let source = |conn: &Connection, node: Uuid| {
        Ok::<_, anyhow::Error>(resolve_files_for_node(conn, &node.to_string())?.map(|files| files.source_node_id))
    };
    let (now, then) = fleet.read(|conn| Ok((source(conn, id)?, parent.map(|parent| source(conn, parent)).transpose()?.flatten())))?;
    if let Some(now) = now.filter(|now| *now != id.to_string() && Some(now) != then.as_ref()) {
        let mut left = provision::locations_in_subtree(fleet, &id.to_string())?;
        left.retain(|one| one.location.source_node_id == now);
        if !left.is_empty() {
            return Ok(left);
        }
    }
    write(fleet, OutlineMutation::PlaceNode { node_id: id, parent_id: parent, index: index as i32, agent: PlaceAgent::Keep })?;
    Ok(Vec::new())
}

/// Move `id` under `target` (an item, or its outline for the top level), as
/// its last child. What is returned kept it from moving, as in [`step`].
pub fn move_into(fleet: &FleetStore, id: Uuid, target: Uuid) -> Result<Vec<AffectedLocation>> {
    let (parent, index) = fleet.read(|conn| {
        editable_node(conn, id)?;
        let list = OutlineRepo::new(conn).get_entry(id)?.context("That item is not in an outline.")?.list_id;
        let parent = if ListRepo::new(conn).get(target)?.is_some() {
            ensure!(target == list, "An item cannot move to another outline.");
            None
        } else {
            check_parent(conn, id, list, Some(target))?;
            Some(target)
        };
        Ok((parent, children(conn, list, parent)?.into_iter().filter(|child| *child != id).count()))
    })?;
    place(fleet, id, parent, index)
}

/// Move `id` one step. Says so when there is nowhere to go. Returns the
/// worktrees and sandboxes that must go before it can move; empty: it moved.
pub fn step(fleet: &FleetStore, id: Uuid, step: Step) -> Result<Vec<AffectedLocation>> {
    let (parent, index) = fleet.read(|conn| {
        editable_node(conn, id)?;
        let outline = OutlineRepo::new(conn);
        let entry = outline.get_entry(id)?.context("That item is not in an outline.")?;
        let siblings = children(conn, entry.list_id, entry.parent_id)?;
        let at = siblings.iter().position(|sibling| *sibling == id).context("That item is not in its outline.")?;
        match step {
            Step::Up => {
                ensure!(at > 0, "It is already the first item there.");
                Ok((entry.parent_id, at - 1))
            }
            Step::Down => {
                ensure!(at + 1 < siblings.len(), "It is already the last item there.");
                Ok((entry.parent_id, at + 1))
            }
            Step::In => {
                ensure!(at > 0, "There is no item above it to move it into.");
                let parent = siblings[at - 1];
                check_parent(conn, id, entry.list_id, Some(parent))?;
                Ok((Some(parent), children(conn, entry.list_id, Some(parent))?.len()))
            }
            Step::Out => {
                let parent = entry.parent_id.context("It is already at the top level.")?;
                let up = outline.get_entry(parent)?.context("Its parent is not in an outline.")?.parent_id;
                check_parent(conn, id, entry.list_id, up)?;
                let beside = children(conn, entry.list_id, up)?;
                let after = beside.iter().position(|sibling| *sibling == parent).context("Its parent is not in its outline.")?;
                Ok((up, after + 1))
            }
        }
    })?;
    place(fleet, id, parent, index)
}

/// Copy `source` and everything below it into `target` (an item, or its
/// outline for the top level), as its first child. The copy is an item of its
/// own: its lifecycle, plan, branch and secrets start fresh
/// (`OutlineMutation::CopyNodeSubtree`). A generated item's copy keeps its
/// ticket, so refreshes still reach it.
pub fn copy_into(fleet: &FleetStore, source: Uuid, target: Uuid) -> Result<Created> {
    let (title, generated, list, parent) = fleet.read(|conn| {
        let found = node(conn, source)?;
        let generators = GeneratorRepo::new(conn);
        let generated = generators.is_managed(source)?;
        let from = OutlineRepo::new(conn).get_entry(source)?.context("The copied item is not in an outline.")?.list_id;
        if ListRepo::new(conn).get(target)?.is_some() {
            ensure!(generated || from == target, "An item cannot be copied to another outline.");
            return Ok((found.display_title(), generated, target, None));
        }
        let at = OutlineRepo::new(conn).get_entry(target)?.context("The item to paste it into no longer exists.")?;
        ensure!(generated || from == at.list_id, "An item cannot be copied to another outline.");
        ensure!(
            !generators.is_in_generator_subtree(target)?,
            "A generator fills that item, so nothing can be pasted into it."
        );
        Ok((found.display_title(), generated, at.list_id, Some(target)))
    })?;
    let copy = Uuid::new_v4();
    let (source_node_id, new_node_id, list_id, parent_id, ordinal) = (source, Some(copy), list, parent, 0);
    write(
        fleet,
        if generated {
            OutlineMutation::PasteManagedNodeCopy { source_node_id, new_node_id, list_id, parent_id, ordinal }
        } else {
            OutlineMutation::CopyNodeSubtree { source_node_id, new_node_id, list_id, parent_id, ordinal }
        },
    )?;
    Ok(Created { node: copy, title, existing: false })
}

/// Where accepting the generated ticket `id` puts its copy: the title of its
/// list's destination. None when it is not one, or its list has no destination.
pub fn accepts_into(conn: &Connection, id: Uuid) -> Result<Option<String>> {
    let generators = GeneratorRepo::new(conn);
    let Some(link) = generators.get_link(id)? else { return Ok(None) };
    let Some(into) = generators.get_config(link.generator_node_id)?.and_then(|config| config.accept_destination_node_id)
    else {
        return Ok(None);
    };
    let into = NodeRepo::new(conn).get(into)?.context("The place its list puts accepted tickets no longer exists.")?;
    Ok(Some(into.display_title()))
}

/// Accept a generated ticket: copy it to its list's destination, with the
/// capabilities the list gives accepted tickets, and tell Linear (in the
/// background) that it is up next and the user's.
pub fn accept(fleet: &FleetStore, id: Uuid) -> Result<Created> {
    let title = fleet.read(|conn| {
        let found = node(conn, id)?;
        accepts_into(conn, id)?.with_context(|| {
            format!(
                "{} cannot be accepted: it is not a generated ticket, or its list has no place for accepted ones (Setup).",
                found.display_title()
            )
        })?;
        Ok(found.display_title())
    })?;
    let copy = Uuid::new_v4();
    write(fleet, OutlineMutation::AcceptGeneratedTicket { source_node_id: id, new_node_id: copy })?;
    crate::linear_sync::accept(fleet, copy);
    Ok(Created { node: copy, title, existing: false })
}

/// A worktree or sandbox a delete removes first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// It, and the item it belongs to.
    pub made: AffectedLocation,
    /// "worktree /x", "sandbox y".
    pub described: String,
    pub state: LocationState,
}

impl Location {
    /// What happens to it, or why it cannot be removed now.
    pub fn says(&self) -> String {
        match &self.state {
            LocationState::Clean => "Nothing uncommitted: its branch is pushed, then it is removed.".into(),
            LocationState::Gone => "Already gone: only the record of it is removed.".into(),
            LocationState::Busy(why) => why.clone(),
            LocationState::Dirty(lines) => format!(
                "{} uncommitted {}: commit or discard {} first.",
                lines.len(),
                if lines.len() == 1 { "change" } else { "changes" },
                if lines.len() == 1 { "it" } else { "them" },
            ),
        }
    }

    /// Whether it holds work to commit or discard.
    pub fn dirty(&self) -> bool {
        matches!(self.state, LocationState::Dirty(_))
    }

    pub fn ready(&self) -> bool {
        matches!(self.state, LocationState::Clean | LocationState::Gone)
    }
}

/// What deleting an item removes, shown before it is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Impact {
    pub node: Uuid,
    pub title: String,
    /// Everything below it, in order: how deep (1 is its child) and its title.
    pub below: Vec<(Uuid, usize, String)>,
    pub locations: Vec<Location>,
    /// Why it cannot be deleted now, whatever the locations say.
    pub refused: Option<String>,
}

impl Impact {
    /// Whether the delete can go ahead.
    pub fn ready(&self) -> bool {
        self.refused.is_none() && self.locations.iter().all(Location::ready)
    }

    /// Why it cannot, naming the first thing in the way.
    fn blocked(&self) -> Option<String> {
        self.refused.clone().or_else(|| {
            self.locations
                .iter()
                .find(|location| !location.ready())
                .map(|location| format!("{} ({}): {}", location.described, location.made.node_title, location.says()))
        })
    }
}

/// What deleting `id` removes. Checks each worktree and sandbox at or below
/// it, so git and maybe the network.
pub fn delete_impact(fleet: &FleetStore, id: Uuid) -> Result<Impact> {
    let paths = TodPaths::at(fleet.paths().root());
    let (title, below, mut refused) = fleet.read(|conn| {
        let title = node(conn, id)?.display_title();
        let list = OutlineRepo::new(conn).get_entry(id)?.context("That item is not in an outline.")?.list_id;
        let rows = TreeLoader::new(conn).flatten_all(list)?;
        let at = rows.iter().position(|row| row.node.id == id).context("That item is not in its outline.")?;
        let depth = rows[at].depth;
        let below: Vec<_> = rows[at + 1..]
            .iter()
            .take_while(|row| row.depth > depth)
            .map(|row| (row.node.id, row.depth - depth, row.display_title()))
            .collect();
        Ok((title, below, managed(conn, id)?))
    })?;
    let mut locations = Vec::new();
    for affected in provision::locations_in_subtree(fleet, &id.to_string())? {
        let described = affected.location.describe();
        let state = provision::location_state(fleet, &paths, &affected.node_id)
            .with_context(|| format!("Could not check {described} ({}).", affected.node_title))?;
        locations.push(Location { made: affected, described, state });
    }
    // Something at work on an item with no location of its own.
    for (node, name) in std::iter::once((id, title.as_str())).chain(below.iter().map(|(id, _, name)| (*id, name.as_str()))) {
        if refused.is_some() {
            break;
        }
        if locations.iter().any(|location| location.made.node_id == node.to_string()) {
            continue;
        }
        refused = fleet.location_blocker(&node.to_string())?.map(|why| format!("{name}: {why}"));
    }
    if refused.is_none() && locations.iter().all(Location::ready) {
        refused = fleet
            .read(|conn| Ok(tod_store::outline::archive::validate_delete(conn, id).err()))?
            .map(|error| format!("{error:#}"));
    }
    Ok(Impact { node: id, title, below, locations, refused })
}

/// Delete `shown.node` and everything below it: first each worktree and sandbox
/// (its branch is pushed), then the item. Refused, with nothing removed, when
/// what is there is no longer what was shown or something is in the way.
pub fn delete(fleet: &FleetStore, shown: &Impact, progress: &mut dyn FnMut(&str)) -> Result<()> {
    let now = delete_impact(fleet, shown.node)?;
    let ids = |impact: &Impact| -> Vec<Uuid> { impact.below.iter().map(|(id, ..)| *id).collect() };
    let places = |impact: &Impact| -> Vec<String> { impact.locations.iter().map(|l| l.described.clone()).collect() };
    ensure!(
        ids(&now) == ids(shown) && places(&now) == places(shown),
        "What is in {} changed since it was shown. Look again, then delete it.",
        now.title
    );
    if let Some(why) = now.blocked() {
        bail!("{} was not deleted. {why}", now.title);
    }
    let paths = TodPaths::at(fleet.paths().root());
    let settings = TodSettings::load(&paths).context("read the settings")?;
    let affected = provision::locations_in_subtree(fleet, &shown.node.to_string())?;
    for one in affected {
        let title = &one.node_title;
        provision::remove_location(fleet, &paths, &settings, &one.node_id, &mut |step| progress(&format!("{title}: {step}")))
            .with_context(|| format!("{} was not deleted. Could not remove {}", now.title, one.location.describe()))?;
        if one.location.sandbox().is_some() {
            crate::cloud_sync::lost::announce_left_cloud(fleet, &one.node_id).with_context(|| {
                format!("{} was removed, but the cloud was not told, so {} was not deleted", one.location.describe(), now.title)
            })?;
        }
    }
    progress(&format!("deleting {}…", now.title));
    write(fleet, OutlineMutation::DeleteNode { node_id: shown.node })
}

#[cfg(test)]
mod tests;
