//! Editing a workflow graph in place: the deterministic operations the editor
//! calls, the problems it shows where they are on the graph, and the layered
//! layout and arrow-key navigation it draws and moves by.
//!
//! Every operation works on a draft `Definition` (a published revision is never
//! edited: the caller edits the draft it holds), leaves it untouched when it
//! returns an error, and names what failed. Nothing here touches storage.

use super::{
    Comparison, Condition, Definition, Node, NodeKind, Operand, Route, Value, ValueType, native,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// An edit that could not be made, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditError(pub String);

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EditError {}

type Result<T> = std::result::Result<T, EditError>;

fn refuse<T>(message: impl Into<String>) -> Result<T> {
    Err(EditError(message.into()))
}

/// What a problem is about: the place on the graph to mark.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Node(String),
    Route { from: String, route: String },
    /// The workflow as a whole (no finish, a data source, the entry).
    Workflow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub target: Target,
    pub message: String,
}

const NEW_LABEL: &str = "New step";

fn fresh(taken: impl Fn(&str) -> bool, prefix: &str) -> String {
    (1u32..)
        .map(|n| format!("{prefix}-{n}"))
        .find(|id| !taken(id))
        .expect("an unused id exists")
}

fn fresh_node_id(draft: &Definition) -> String {
    fresh(|id| draft.nodes.contains_key(id), "step")
}

fn fresh_route_id(draft: &Definition) -> String {
    fresh(
        |id| {
            draft
                .nodes
                .values()
                .flat_map(|node| &node.routes)
                .any(|route| route.id == id)
        },
        "route",
    )
}

/// The condition a new branch starts with when its node already has an
/// otherwise route: a comparison on the first data source when there is one,
/// else an empty group, which the graph marks until a clause is added.
pub fn default_condition(draft: &Definition) -> Condition {
    match draft.fields.iter().next() {
        Some((id, field)) => Condition::Compare {
            left: Operand::Field(id.clone()),
            op: Comparison::Equal,
            right: Operand::Literal(match field.value_type {
                ValueType::Boolean => Value::Boolean(false),
                ValueType::Integer => Value::Integer(0),
                ValueType::Text => Value::Text(String::new()),
            }),
        },
        None => Condition::All(Vec::new()),
    }
}

fn node_ref<'a>(draft: &'a Definition, id: &str) -> Result<&'a Node> {
    draft
        .nodes
        .get(id)
        .ok_or_else(|| EditError(format!("There is no node {id}.")))
}

fn route_ref<'a>(draft: &'a Definition, from: &str, route: &str) -> Result<&'a Route> {
    node_ref(draft, from)?
        .routes
        .iter()
        .find(|candidate| candidate.id == route)
        .ok_or_else(|| EditError(format!("{from} has no route {route}.")))
}

fn route_mut<'a>(draft: &'a mut Definition, from: &str, route: &str) -> Result<&'a mut Route> {
    route_ref(draft, from, route)?;
    Ok(draft
        .nodes
        .get_mut(from)
        .and_then(|node| node.routes.iter_mut().find(|r| r.id == route))
        .expect("the route was just found"))
}

fn has_otherwise(node: &Node) -> bool {
    node.routes.iter().any(|route| route.when.is_none())
}

/// Apply `edit` to a copy and keep it only when it succeeds.
fn atomically<T>(
    draft: &mut Definition,
    edit: impl FnOnce(&mut Definition) -> Result<T>,
) -> Result<T> {
    let mut copy = draft.clone();
    let result = edit(&mut copy)?;
    *draft = copy;
    Ok(result)
}

fn new_node(label: &str, routes: Vec<Route>) -> Node {
    Node {
        label: label.into(),
        kind: NodeKind::Decision,
        outputs: BTreeMap::new(),
        routes,
    }
}

/// A new step after `from`: a branch from it to a new node. The branch is the
/// node's otherwise route when it has none, else a conditional one.
pub fn add_after(draft: &mut Definition, from: &str) -> Result<String> {
    atomically(draft, |draft| {
        if node_ref(draft, from)?.kind == NodeKind::Finish {
            return refuse("A finish node has nothing after it.");
        }
        let id = fresh_node_id(draft);
        let route_id = fresh_route_id(draft);
        let when = has_otherwise(&draft.nodes[from]).then(|| default_condition(draft));
        draft.nodes.insert(id.clone(), new_node(NEW_LABEL, Vec::new()));
        draft
            .nodes
            .get_mut(from)
            .expect("checked above")
            .routes
            .push(Route {
                id: route_id,
                to: id.clone(),
                when,
            });
        Ok(id)
    })
}

/// A new step in the workflow with no connections, for an empty graph.
pub fn add_loose(draft: &mut Definition) -> String {
    let id = fresh_node_id(draft);
    if draft.nodes.is_empty() {
        draft.entry = id.clone();
    }
    draft.nodes.insert(id.clone(), new_node(NEW_LABEL, Vec::new()));
    id
}

/// A new step between `from` and where its route `route` goes: the route
/// keeps its condition and now leads to the new step, which carries on to the
/// old destination.
pub fn insert_on(draft: &mut Definition, from: &str, route: &str) -> Result<String> {
    atomically(draft, |draft| {
        route_ref(draft, from, route)?;
        let id = fresh_node_id(draft);
        let onward = fresh_route_id(draft);
        let target = route_mut(draft, from, route)?;
        let destination = std::mem::replace(&mut target.to, id.clone());
        draft.nodes.insert(
            id.clone(),
            new_node(
                NEW_LABEL,
                vec![Route {
                    id: onward,
                    to: destination,
                    when: None,
                }],
            ),
        );
        Ok(id)
    })
}

/// Connect `from` to `to`. A second branch from a node that already has an
/// otherwise route is conditional.
pub fn connect(draft: &mut Definition, from: &str, to: &str) -> Result<String> {
    atomically(draft, |draft| {
        let source = node_ref(draft, from)?;
        node_ref(draft, to)?;
        if source.kind == NodeKind::Finish {
            return refuse("A finish node has no outgoing routes.");
        }
        if source.routes.iter().any(|route| route.to == to) && from != to {
            return refuse("These two steps are already connected.");
        }
        let id = fresh_route_id(draft);
        let when = has_otherwise(source).then(|| default_condition(draft));
        draft
            .nodes
            .get_mut(from)
            .expect("checked above")
            .routes
            .push(Route {
                id: id.clone(),
                to: to.into(),
                when,
            });
        Ok(id)
    })
}

/// Point an existing route at another destination.
pub fn reconnect(draft: &mut Definition, from: &str, route: &str, to: &str) -> Result<()> {
    atomically(draft, |draft| {
        node_ref(draft, to)?;
        route_mut(draft, from, route)?.to = to.into();
        Ok(())
    })
}

pub fn rename(draft: &mut Definition, node: &str, label: &str) -> Result<()> {
    atomically(draft, |draft| {
        let label = label.trim();
        if label.is_empty() {
            return refuse("A step needs a name.");
        }
        node_ref(draft, node)?;
        draft.nodes.get_mut(node).expect("checked").label = label.into();
        Ok(())
    })
}

/// What deleting a node took with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    pub routes: usize,
}

/// Delete a node and every route to or from it. The entry moves to the node's
/// first successor (else any remaining node) when the entry itself goes.
pub fn delete_node(draft: &mut Definition, id: &str) -> Result<Removed> {
    atomically(draft, |draft| {
        let node = node_ref(draft, id)?;
        if draft.nodes.len() == 1 {
            return refuse("A workflow needs at least one step.");
        }
        let successor = node
            .routes
            .iter()
            .map(|route| route.to.as_str())
            .find(|to| *to != id)
            .map(str::to_owned);
        let mut routes = node.routes.len();
        draft.nodes.remove(id);
        draft.task_phases.remove(id);
        draft.adoption_points.retain(|_, node| node != id);
        for node in draft.nodes.values_mut() {
            let before = node.routes.len();
            node.routes.retain(|route| route.to != id);
            routes += before - node.routes.len();
        }
        if draft.entry == id {
            draft.entry = successor
                .filter(|next| draft.nodes.contains_key(next))
                .or_else(|| draft.nodes.keys().next().cloned())
                .expect("a node remains");
        }
        Ok(Removed { routes })
    })
}

pub fn delete_route(draft: &mut Definition, from: &str, route: &str) -> Result<()> {
    atomically(draft, |draft| {
        route_ref(draft, from, route)?;
        draft
            .nodes
            .get_mut(from)
            .expect("checked")
            .routes
            .retain(|r| r.id != route);
        Ok(())
    })
}

/// Make a route the otherwise route (`true`) or give it a starting condition.
pub fn set_otherwise(draft: &mut Definition, from: &str, route: &str, otherwise: bool) -> Result<()> {
    atomically(draft, |draft| {
        route_ref(draft, from, route)?;
        if otherwise {
            let node = &draft.nodes[from];
            if node
                .routes
                .iter()
                .any(|r| r.id != route && r.when.is_none())
            {
                return refuse("This step already has an otherwise route.");
            }
            route_mut(draft, from, route)?.when = None;
        } else {
            let condition = default_condition(draft);
            let target = route_mut(draft, from, route)?;
            if target.when.is_none() {
                target.when = Some(condition);
            }
        }
        Ok(())
    })
}

pub fn set_condition(
    draft: &mut Definition,
    from: &str,
    route: &str,
    condition: Option<Condition>,
) -> Result<()> {
    atomically(draft, |draft| {
        if condition.is_none()
            && draft.nodes.get(from).is_some_and(|node| {
                node.routes
                    .iter()
                    .any(|r| r.id != route && r.when.is_none())
            })
        {
            return refuse("This step already has an otherwise route.");
        }
        route_mut(draft, from, route)?.when = condition;
        Ok(())
    })
}

/// Move a route earlier (`delta < 0`) or later among its node's routes, the
/// order they are tried and drawn in. Returns the new position.
pub fn move_route(draft: &mut Definition, from: &str, route: &str, delta: isize) -> Result<usize> {
    atomically(draft, |draft| {
        let routes = &mut draft
            .nodes
            .get_mut(from)
            .ok_or_else(|| EditError(format!("There is no node {from}.")))?
            .routes;
        let at = routes
            .iter()
            .position(|r| r.id == route)
            .ok_or_else(|| EditError(format!("{from} has no route {route}.")))?;
        let to = at
            .saturating_add_signed(delta)
            .min(routes.len().saturating_sub(1));
        let moved = routes.remove(at);
        routes.insert(to, moved);
        Ok(to)
    })
}

pub fn set_entry(draft: &mut Definition, node: &str) -> Result<()> {
    atomically(draft, |draft| {
        node_ref(draft, node)?;
        draft.entry = node.into();
        Ok(())
    })
}

/// Change what a step is. A finish has no outgoing routes, so they go with
/// the change (returned, to say so); an action gets the outputs it requires.
pub fn set_kind(draft: &mut Definition, node: &str, kind: NodeKind) -> Result<usize> {
    atomically(draft, |draft| {
        node_ref(draft, node)?;
        let target = draft.nodes.get_mut(node).expect("checked");
        let mut dropped = 0;
        if kind == NodeKind::Finish {
            dropped = target.routes.len();
            target.routes.clear();
        }
        if let NodeKind::Action { action } = &kind {
            for &(name, ty) in native::required_outputs(&action.id) {
                target.outputs.entry(name.into()).or_insert(ty);
            }
        }
        target.kind = kind;
        Ok(dropped)
    })
}

// ---------------------------------------------------------------------------
// Problems, shown where they are

/// Everything that stops this draft being published, each tied to the node or
/// route it is about. A graph with no problems validates.
pub fn problems(draft: &Definition) -> Vec<Problem> {
    let mut checked = draft.clone();
    if checked.revision.id.is_empty() {
        checked.revision.id = "draft".into();
    }
    let mut found = Vec::new();
    if let Err(diagnostics) = checked.validate() {
        for diagnostic in diagnostics {
            found.push(Problem {
                target: locate(&checked, &diagnostic.location),
                message: diagnostic.message,
            });
        }
    }
    let reachable = reachable(draft);
    let finishing = finishing(draft);
    for (id, node) in &draft.nodes {
        // A node with no routes already says so; a loop with no way out is the
        // one case validation cannot name.
        if reachable.contains(id.as_str())
            && !node.routes.is_empty()
            && node.kind != NodeKind::Finish
            && !finishing.contains(id.as_str())
        {
            found.push(Problem {
                target: Target::Node(id.clone()),
                message: "Nothing from here reaches a finish: this runs in a loop.".into(),
            });
        }
    }
    found
}

fn locate(draft: &Definition, location: &str) -> Target {
    if let Some(rest) = location.strip_prefix("nodes.") {
        // Ids may contain dots: the longest known id that fits wins.
        let owner = draft
            .nodes
            .keys()
            .filter(|id| {
                rest == id.as_str()
                    || rest
                        .strip_prefix(id.as_str())
                        .is_some_and(|tail| tail.starts_with(".routes."))
            })
            .max_by_key(|id| id.len());
        if let Some(id) = owner {
            if let Some(index) = rest[id.len()..]
                .strip_prefix(".routes.")
                .and_then(|tail| tail.split('.').next())
                .and_then(|index| index.parse::<usize>().ok())
                && let Some(route) = draft.nodes[id].routes.get(index)
            {
                return Target::Route {
                    from: id.clone(),
                    route: route.id.clone(),
                };
            }
            return Target::Node(id.clone());
        }
    }
    if let Some(id) = location.strip_prefix("task_phases.")
        && draft.nodes.contains_key(id)
    {
        return Target::Node(id.into());
    }
    Target::Workflow
}

/// The nodes a run from the entry can reach.
pub fn reachable(draft: &Definition) -> BTreeSet<&str> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![draft.entry.as_str()];
    while let Some(id) = pending.pop() {
        if let Some(node) = draft.nodes.get(id)
            && seen.insert(id)
        {
            pending.extend(node.routes.iter().map(|route| route.to.as_str()));
        }
    }
    seen
}

/// The nodes from which some finish is reachable.
fn finishing(draft: &Definition) -> BTreeSet<&str> {
    let mut found: BTreeSet<&str> = draft
        .nodes
        .iter()
        .filter(|(_, node)| node.kind == NodeKind::Finish)
        .map(|(id, _)| id.as_str())
        .collect();
    loop {
        let before = found.len();
        for (id, node) in &draft.nodes {
            if node.routes.iter().any(|route| found.contains(route.to.as_str())) {
                found.insert(id.as_str());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// How a route reads on the graph: its condition in a few words.
pub fn route_summary(draft: &Definition, route: &Route) -> String {
    let operand = |operand: &Operand| match operand {
        Operand::Field(id) => id.clone(),
        Operand::Literal(Value::Boolean(value)) => value.to_string(),
        Operand::Literal(Value::Integer(value)) => value.to_string(),
        Operand::Literal(Value::Text(value)) => format!("\"{value}\""),
    };
    fn summarize(condition: &Condition, operand: &dyn Fn(&Operand) -> String) -> String {
        match condition {
            Condition::Compare { left, op, right } => {
                let symbol = match op {
                    Comparison::Equal => "=",
                    Comparison::NotEqual => "≠",
                    Comparison::Less => "<",
                    Comparison::LessOrEqual => "≤",
                    Comparison::Greater => ">",
                    Comparison::GreaterOrEqual => "≥",
                };
                format!("{} {symbol} {}", operand(left), operand(right))
            }
            Condition::All(children) if children.is_empty() => "(no clause yet)".into(),
            Condition::Any(children) if children.is_empty() => "(no clause yet)".into(),
            Condition::All(children) => children
                .iter()
                .map(|child| summarize(child, operand))
                .collect::<Vec<_>>()
                .join(" and "),
            Condition::Any(children) => children
                .iter()
                .map(|child| summarize(child, operand))
                .collect::<Vec<_>>()
                .join(" or "),
            Condition::Not(child) => format!("not {}", summarize(child, operand)),
        }
    }
    let _ = draft;
    match &route.when {
        None => "otherwise".into(),
        Some(condition) => summarize(condition, &operand),
    }
}

/// Read a condition typed on a route: `field op value`, several joined by
/// `and` or by `or` (not both). The value is `true`/`false`, a whole number,
/// text (quoted, or bare when it has no spaces), or another data source. Only
/// what `route_summary` writes is read back, so typing what the graph shows
/// changes nothing.
pub fn parse_condition(draft: &Definition, text: &str) -> Result<Condition> {
    let text = text.trim();
    let (parts, any) = if text.contains(" or ") {
        if text.contains(" and ") {
            return refuse("Use and, or or, not both: edit mixed conditions in the panel.");
        }
        (text.split(" or ").collect::<Vec<_>>(), true)
    } else {
        (text.split(" and ").collect::<Vec<_>>(), false)
    };
    let mut clauses = Vec::new();
    for part in parts {
        clauses.push(parse_comparison(draft, part.trim())?);
    }
    Ok(match (clauses.len(), any) {
        (1, _) => clauses.remove(0),
        (_, true) => Condition::Any(clauses),
        (_, false) => Condition::All(clauses),
    })
}

fn parse_comparison(draft: &Definition, text: &str) -> Result<Condition> {
    const OPERATORS: [(&str, Comparison); 9] = [
        ("<=", Comparison::LessOrEqual),
        (">=", Comparison::GreaterOrEqual),
        ("!=", Comparison::NotEqual),
        ("≤", Comparison::LessOrEqual),
        ("≥", Comparison::GreaterOrEqual),
        ("≠", Comparison::NotEqual),
        ("=", Comparison::Equal),
        ("<", Comparison::Less),
        (">", Comparison::Greater),
    ];
    let Some((at, symbol, op)) = text
        .char_indices()
        .find_map(|(at, _)| {
            OPERATORS
                .iter()
                .find(|(symbol, _)| text[at..].starts_with(symbol))
                .map(|(symbol, op)| (at, *symbol, *op))
        })
    else {
        return refuse(format!(
            "\"{text}\" needs a comparison: a data source, then =, ≠, <, ≤, > or ≥, then a value."
        ));
    };
    let name = text[..at].trim();
    let value = text[at + symbol.len()..].trim();
    let Some(field) = draft.fields.get(name) else {
        return refuse(format!("\"{name}\" is not a data source of this workflow."));
    };
    if value.is_empty() {
        return refuse("Give a value to compare with.");
    }
    let right = if let Some(quoted) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        Operand::Literal(Value::Text(quoted.into()))
    } else if draft.fields.contains_key(value) {
        Operand::Field(value.into())
    } else {
        match field.value_type {
            ValueType::Boolean => match value {
                "true" => Operand::Literal(Value::Boolean(true)),
                "false" => Operand::Literal(Value::Boolean(false)),
                _ => return refuse(format!("{name} is true or false.")),
            },
            ValueType::Integer => match value.parse() {
                Ok(number) => Operand::Literal(Value::Integer(number)),
                Err(_) => return refuse(format!("{name} is compared with a whole number.")),
            },
            ValueType::Text => Operand::Literal(Value::Text(value.into())),
        }
    };
    Ok(Condition::Compare {
        left: Operand::Field(name.into()),
        op,
        right,
    })
}

/// Whether typing `route_summary` back reads as the same condition, so the
/// route can be edited as one line on the graph.
pub fn editable_inline(draft: &Definition, condition: &Condition) -> bool {
    let route = Route {
        id: String::new(),
        to: String::new(),
        when: Some(condition.clone()),
    };
    parse_condition(draft, &route_summary(draft, &route)).as_ref() == Ok(condition)
}

// ---------------------------------------------------------------------------
// Layout and navigation

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Distance from the entry along the longest forward path: the row, top down.
    pub rank: usize,
    /// Position within the rank, left to right.
    pub col: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub cells: BTreeMap<String, Cell>,
    /// Routes that return to a step already on the way here (rework, retry):
    /// drawn round the side, not through the layers.
    pub returns: BTreeSet<(String, String)>,
    pub ranks: usize,
    pub columns: usize,
}

/// A layered layout: the same graph always gives the same places, and an edit
/// moves only what it must.
pub fn layout(draft: &Definition) -> Layout {
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    let mut on_path: BTreeSet<&str> = BTreeSet::new();
    let mut order: Vec<&str> = Vec::new();
    let mut post: Vec<&str> = Vec::new();
    let mut returns = BTreeSet::new();
    let roots: Vec<&str> = std::iter::once(draft.entry.as_str())
        .chain(draft.nodes.keys().map(String::as_str))
        .filter(|id| draft.nodes.contains_key(*id))
        .collect();
    for root in roots {
        if visited.contains(root) {
            continue;
        }
        // Iterative depth-first search: (node, next route index).
        let mut stack = vec![(root, 0usize)];
        visited.insert(root);
        on_path.insert(root);
        order.push(root);
        while let Some(&mut (id, ref mut next)) = stack.last_mut() {
            let node = &draft.nodes[id];
            if let Some(route) = node.routes.get(*next) {
                *next += 1;
                let to = route.to.as_str();
                if !draft.nodes.contains_key(to) {
                    continue;
                }
                if on_path.contains(to) {
                    returns.insert((id.to_owned(), route.id.clone()));
                } else if visited.insert(to) {
                    on_path.insert(to);
                    order.push(to);
                    stack.push((to, 0));
                }
            } else {
                on_path.remove(id);
                post.push(id);
                stack.pop();
            }
        }
    }
    let mut rank: BTreeMap<&str, usize> = BTreeMap::new();
    for id in post.iter().rev() {
        let here = *rank.entry(id).or_insert(0);
        for route in &draft.nodes[*id].routes {
            if returns.contains(&((*id).to_owned(), route.id.clone()))
                || !draft.nodes.contains_key(&route.to)
            {
                continue;
            }
            let entry = rank.entry(route.to.as_str()).or_insert(0);
            *entry = (*entry).max(here + 1);
        }
    }
    let mut filled: BTreeMap<usize, usize> = BTreeMap::new();
    let mut cells = BTreeMap::new();
    for id in order {
        let rank = rank.get(id).copied().unwrap_or(0);
        let col = filled.entry(rank).or_insert(0);
        cells.insert(id.to_owned(), Cell { rank, col: *col });
        *col += 1;
    }
    Layout {
        ranks: filled.keys().next_back().map_or(0, |last| last + 1),
        columns: filled.values().copied().max().unwrap_or(0),
        cells,
        returns,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Where an arrow key goes from `from`: the nearest step in that direction on
/// the layout, preferring the one straight along (same column going up or
/// down, next to it going sideways).
pub fn neighbor(layout: &Layout, from: &str, direction: Direction) -> Option<String> {
    let here = *layout.cells.get(from)?;
    let candidates = layout.cells.iter().filter(|(id, _)| id.as_str() != from);
    let pick = |score: &dyn Fn(Cell) -> Option<(usize, usize)>| {
        candidates
            .clone()
            .filter_map(|(id, cell)| score(*cell).map(|score| (score, id)))
            .min()
            .map(|(_, id)| id.clone())
    };
    match direction {
        Direction::Up => pick(&|cell| {
            (cell.rank < here.rank).then(|| (here.rank - cell.rank, cell.col.abs_diff(here.col)))
        }),
        Direction::Down => pick(&|cell| {
            (cell.rank > here.rank).then(|| (cell.rank - here.rank, cell.col.abs_diff(here.col)))
        }),
        Direction::Left => pick(&|cell| {
            (cell.rank == here.rank && cell.col < here.col).then(|| (here.col - cell.col, 0))
        }),
        Direction::Right => pick(&|cell| {
            (cell.rank == here.rank && cell.col > here.col).then(|| (cell.col - here.col, 0))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::workflow::{Revision, builtin};

    fn two() -> Definition {
        let mut draft = Definition {
            format: super::super::FORMAT_VERSION,
            revision: Revision {
                id: "w".into(),
                number: 1,
            },
            entry: "start".into(),
            nodes: BTreeMap::new(),
            fields: BTreeMap::new(),
            task_phases: BTreeMap::new(),
            adoption_points: BTreeMap::new(),
        };
        draft
            .nodes
            .insert("start".into(), new_node("Start", Vec::new()));
        draft
    }

    /// start -> step-1 -> done, valid.
    fn valid() -> Definition {
        let mut draft = two();
        let step = add_after(&mut draft, "start").unwrap();
        let done = add_after(&mut draft, &step).unwrap();
        set_kind(&mut draft, &done, NodeKind::Finish).unwrap();
        assert_eq!(problems(&draft), Vec::new());
        draft
    }

    #[test]
    fn add_after_connects_a_new_step_and_marks_it_until_it_leads_on() {
        let mut draft = two();
        let id = add_after(&mut draft, "start").unwrap();
        assert_eq!(draft.nodes["start"].routes[0].to, id);
        assert!(draft.nodes["start"].routes[0].when.is_none());
        let found = problems(&draft);
        assert!(found.contains(&Problem {
            target: Target::Node(id),
            message: "Connect this node to a successor.".into()
        }));
    }

    #[test]
    fn a_second_branch_from_a_node_is_conditional() {
        let mut draft = valid();
        let other = add_after(&mut draft, "start").unwrap();
        let route = draft.nodes["start"].routes.last().unwrap();
        assert_eq!(route.to, other);
        assert!(route.when.is_some());
        // Its empty group is marked on that route.
        let marked: Vec<_> = problems(&draft)
            .into_iter()
            .filter(|p| matches!(&p.target, Target::Route { route: r, .. } if *r == draft.nodes["start"].routes[1].id))
            .collect();
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0].message, "Add a clause to the group.");
    }

    #[test]
    fn finish_nodes_take_no_new_steps_or_routes() {
        let mut draft = valid();
        let done = draft
            .nodes
            .iter()
            .find(|(_, node)| node.kind == NodeKind::Finish)
            .unwrap()
            .0
            .clone();
        let before = draft.clone();
        assert!(add_after(&mut draft, &done).is_err());
        assert!(connect(&mut draft, &done, "start").is_err());
        assert_eq!(draft, before, "a refused edit changes nothing");
    }

    #[test]
    fn inserting_keeps_the_condition_and_the_destination() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        let route = draft.nodes["start"].routes[0].id.clone();
        let old_target = draft.nodes[&step].routes[0].to.clone();
        let _ = old_target;
        let inserted = insert_on(&mut draft, "start", &route).unwrap();
        assert_eq!(draft.nodes["start"].routes[0].to, inserted);
        assert_eq!(draft.nodes[&inserted].routes[0].to, step);
        assert_eq!(problems(&draft), Vec::new());
    }

    #[test]
    fn connecting_refuses_a_duplicate_and_allows_a_return() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        assert!(connect(&mut draft, "start", &step).is_err());
        // A rework route back to the start is a cycle, and is allowed while a
        // finish stays reachable.
        let back = connect(&mut draft, &step, "start").unwrap();
        assert!(draft.nodes[&step].routes.iter().any(|r| r.id == back && r.when.is_some()));
        assert!(layout(&draft).returns.contains(&(step.clone(), back)));
    }

    #[test]
    fn a_loop_with_no_way_out_is_marked() {
        let mut draft = two();
        let a = add_after(&mut draft, "start").unwrap();
        connect(&mut draft, &a, "start").unwrap();
        let found = problems(&draft);
        assert!(
            found
                .iter()
                .any(|p| p.target == Target::Node("start".into()) && p.message.contains("loop")),
            "{found:?}"
        );
        assert!(found.iter().any(|p| p.target == Target::Workflow));
        assert!(draft.validate().is_err());
    }

    #[test]
    fn rename_trims_and_refuses_empty() {
        let mut draft = valid();
        rename(&mut draft, "start", "  Begin ").unwrap();
        assert_eq!(draft.nodes["start"].label, "Begin");
        assert!(rename(&mut draft, "start", "  ").is_err());
        assert_eq!(draft.nodes["start"].label, "Begin");
        assert!(rename(&mut draft, "nope", "x").is_err());
    }

    #[test]
    fn deleting_a_node_takes_its_routes_and_moves_the_entry() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        let removed = delete_node(&mut draft, &step).unwrap();
        assert_eq!(removed.routes, 2, "one in and one out");
        assert!(draft.nodes["start"].routes.is_empty());
        let removed = delete_node(&mut draft, "start").unwrap();
        assert_eq!(removed.routes, 0);
        assert_eq!(draft.nodes.len(), 1);
        assert!(draft.nodes.contains_key(&draft.entry));
        let last = draft.entry.clone();
        assert!(delete_node(&mut draft, &last).is_err());
    }

    #[test]
    fn deleting_the_entry_hands_it_to_its_successor() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        delete_node(&mut draft, "start").unwrap();
        assert_eq!(draft.entry, step);
    }

    #[test]
    fn otherwise_is_one_per_node() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        let second = connect(&mut draft, "start", "start").unwrap();
        assert!(set_otherwise(&mut draft, "start", &second, true).is_err());
        let first = draft.nodes["start"].routes[0].id.clone();
        set_otherwise(&mut draft, "start", &first, false).unwrap();
        set_otherwise(&mut draft, "start", &second, true).unwrap();
        assert!(draft.nodes["start"].routes[1].when.is_none());
        let _ = step;
    }

    #[test]
    fn routes_reorder_within_their_node() {
        let mut draft = valid();
        let second = connect(&mut draft, "start", "start").unwrap();
        let first = draft.nodes["start"].routes[0].id.clone();
        assert_eq!(move_route(&mut draft, "start", &second, -1).unwrap(), 0);
        assert_eq!(draft.nodes["start"].routes[0].id, second);
        assert_eq!(draft.nodes["start"].routes[1].id, first);
        assert_eq!(move_route(&mut draft, "start", &second, -5).unwrap(), 0);
        assert_eq!(move_route(&mut draft, "start", &second, 9).unwrap(), 1);
    }

    #[test]
    fn a_node_made_a_finish_loses_its_routes() {
        let mut draft = valid();
        let dropped = set_kind(&mut draft, "start", NodeKind::Finish).unwrap();
        assert_eq!(dropped, 1);
        assert!(draft.nodes["start"].routes.is_empty());
    }

    #[test]
    fn a_node_off_the_entry_path_is_marked_where_it_is() {
        let mut draft = valid();
        let loose = add_loose(&mut draft);
        let found = problems(&draft);
        assert!(found.contains(&Problem {
            target: Target::Node(loose),
            message: "Connect this node to the entry path.".into()
        }));
    }

    #[test]
    fn a_dangling_route_is_marked_on_the_route() {
        let mut draft = valid();
        draft.nodes.get_mut("start").unwrap().routes[0].to = "gone".into();
        let route = draft.nodes["start"].routes[0].id.clone();
        assert!(problems(&draft).contains(&Problem {
            target: Target::Route { from: "start".into(), route },
            message: "Choose an existing destination node.".into()
        }));
    }

    #[test]
    fn layout_layers_forward_routes_and_sets_returns_aside() {
        let mut draft = valid();
        let step = draft.nodes["start"].routes[0].to.clone();
        let back = connect(&mut draft, &step, "start").unwrap();
        let laid = layout(&draft);
        assert_eq!(laid.cells["start"], Cell { rank: 0, col: 0 });
        assert_eq!(laid.cells[&step].rank, 1);
        assert_eq!(laid.ranks, 3);
        assert!(laid.returns.contains(&(step, back)));
        assert_eq!(layout(&draft), laid, "the same graph lays out the same");
    }

    #[test]
    fn layout_keeps_unconnected_nodes_and_every_builtin_lays_out() {
        let mut draft = valid();
        let loose = add_loose(&mut draft);
        assert!(layout(&draft).cells.contains_key(&loose));
        for builtin in [
            builtin::review_workflow(),
            builtin::default_template(),
            builtin::automated_default(),
        ] {
            let laid = layout(&builtin);
            assert_eq!(laid.cells.len(), builtin.nodes.len());
            let cells: BTreeSet<_> = laid.cells.values().map(|c| (c.rank, c.col)).collect();
            assert_eq!(cells.len(), builtin.nodes.len(), "no two share a place");
            assert!(problems(&builtin).is_empty(), "{:?}", problems(&builtin));
        }
    }

    #[test]
    fn arrows_move_between_layers_and_along_a_layer() {
        let mut draft = two();
        let a = add_after(&mut draft, "start").unwrap();
        let b = add_after(&mut draft, "start").unwrap();
        let laid = layout(&draft);
        assert_eq!(neighbor(&laid, "start", Direction::Down).as_deref(), Some(a.as_str()));
        assert_eq!(neighbor(&laid, &a, Direction::Right).as_deref(), Some(b.as_str()));
        assert_eq!(neighbor(&laid, &b, Direction::Left).as_deref(), Some(a.as_str()));
        assert_eq!(neighbor(&laid, &a, Direction::Up).as_deref(), Some("start"));
        assert_eq!(neighbor(&laid, "start", Direction::Up), None);
    }

    #[test]
    fn route_summary_reads_the_condition() {
        let mut draft = valid();
        let first = draft.nodes["start"].routes[0].clone();
        assert_eq!(route_summary(&draft, &first), "otherwise");
        let mut route = first;
        route.when = Some(Condition::Compare {
            left: Operand::Field("findings".into()),
            op: Comparison::Greater,
            right: Operand::Literal(Value::Integer(0)),
        });
        assert_eq!(route_summary(&draft, &route), "findings > 0");
        draft.entry = "start".into();
    }

    #[test]
    fn conditions_typed_on_a_route_read_back_and_round_trip() {
        let mut draft = valid();
        draft.fields.insert(
            "findings".into(),
            super::super::Field {
                value_type: ValueType::Integer,
                source: super::super::Source::Provider {
                    binding: "task".into(),
                    field: "findings".into(),
                },
            },
        );
        draft.fields.insert(
            "approved".into(),
            super::super::Field {
                value_type: ValueType::Boolean,
                source: super::super::Source::Provider {
                    binding: "task".into(),
                    field: "approved".into(),
                },
            },
        );
        let parsed = parse_condition(&draft, "findings > 0 and approved = false").unwrap();
        assert!(editable_inline(&draft, &parsed));
        assert_eq!(
            route_summary(
                &draft,
                &Route { id: "r".into(), to: "x".into(), when: Some(parsed.clone()) }
            ),
            "findings > 0 and approved = false"
        );
        assert!(parse_condition(&draft, "findings > 0 or approved = true").is_ok());
        assert!(parse_condition(&draft, "findings > 0 or approved = true and findings = 1").is_err());
        assert!(parse_condition(&draft, "missing = 1").unwrap_err().0.contains("not a data source"));
        assert!(parse_condition(&draft, "findings = many").is_err());
        assert!(parse_condition(&draft, "approved = maybe").is_err());
        assert!(parse_condition(&draft, "findings").is_err());
        assert!(parse_condition(&draft, "findings >").is_err());
        assert!(!editable_inline(&draft, &Condition::All(Vec::new())));
        assert!(!editable_inline(
            &draft,
            &Condition::Not(Box::new(parse_condition(&draft, "findings > 0").unwrap()))
        ));
    }
}
