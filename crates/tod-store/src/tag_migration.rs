//! Turning what used to be inherited through the outline into tags
//! (`tod-cli tags from-ancestors`; `doc/redesign/tags-and-relationships.md`).
//!
//! Before schema 164 a node received, from every ancestor with the Spec
//! capability, that ancestor's summary and its constraint-kind obligations
//! (`tod_core::node_context`, the old "Inherited context (ancestors)"). Now a
//! node receives obligations only through its own tags. This turns each such
//! ancestor into a tag that **holds** its constraints (live: a constraint
//! added to the ancestor later is carried too), with the ancestor's summary as
//! the tag's description, and applies the tag to each node that inherited
//! from it. The ancestor's own obligations stay where they are: nothing is
//! copied, so verdicts recorded on them and plan steps that satisfy them stay
//! attached.
//!
//! It never runs by itself. [`plan`] reads and changes nothing (the preview);
//! [`apply`] carries a plan out in the writer's transaction. Running it twice
//! changes nothing the second time: a tag that already holds the ancestor is
//! reused, and a node that already carries it is left alone.

use crate::outline::repos::{NodeRepo, ObligationRepo};
use crate::outline::references::subtree_node_ids;
use crate::outline::types::Capability;
use crate::outline::KIND_CONSTRAINT;
use crate::relationships;
use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One ancestor turned into a tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversion {
    pub ancestor: Uuid,
    pub ancestor_slug: String,
    pub ancestor_title: String,
    pub tag: String,
    /// Whether the tag already holds this ancestor (an earlier run).
    pub tag_exists: bool,
    /// The ancestor's summary; empty when it has none.
    pub description: String,
    /// The constraints the tag holds (id, text).
    pub constraints: Vec<(Uuid, String)>,
    /// How many of the ancestor's obligations are requirements: never sent
    /// to descendants one by one before (only the summary covered them), and
    /// not carried now. They stay on the ancestor.
    pub requirements_left: usize,
    /// The nodes that get the tag (they inherited from the ancestor).
    pub targets: Vec<Target>,
    /// Nodes that carried the tag already.
    pub already_tagged: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub node: Uuid,
    pub slug: String,
    pub title: String,
    /// Its lifecycle state, when it has one.
    pub state: Option<String>,
}

/// Something that cannot be converted as it is, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub node: Uuid,
    pub slug: String,
    pub title: String,
    pub problem: String,
}

/// The whole preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub conversions: Vec<Conversion>,
    /// Notes on conversions that go ahead but lose or leave something the
    /// user should see (no summary, a name changed to stay unique).
    pub warnings: Vec<Problem>,
    /// Ancestors or targets left out, and why.
    pub skipped: Vec<Problem>,
}

impl Plan {
    pub fn tagged_nodes(&self) -> usize {
        self.conversions.iter().map(|c| c.targets.len()).sum()
    }
}

/// What [`apply`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub tags_defined: usize,
    pub nodes_tagged: usize,
    pub baselines_updated: usize,
}

fn slug_title(nodes: &NodeRepo<'_>, id: Uuid) -> Result<(String, String)> {
    Ok(nodes.get(id)?.map(|n| (n.slug, n.title)).unwrap_or_else(|| (id.to_string(), String::new())))
}

fn state_of(conn: &Connection, id: Uuid) -> Result<Option<String>> {
    NodeRepo::new(conn).get_lifecycle(id)
}

/// The preview: every ancestor that passes something down, the tag it
/// becomes, and the nodes that get it. Reads only.
pub fn plan(conn: &Connection) -> Result<Plan> {
    let nodes = NodeRepo::new(conn);
    let obligations = ObligationRepo::new(conn);
    let generators = crate::outline::repos::GeneratorRepo::new(conn);
    let defined = relationships::tags(conn)?;
    let mut used: Vec<String> = {
        let mut stmt = conn.prepare("SELECT DISTINCT j.value FROM node_tags t, json_each(t.tags) j")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    used.extend(defined.iter().map(|t| t.name.clone()));

    let mut out = Plan::default();
    let spec_nodes: Vec<Uuid> = {
        let mut stmt = conn.prepare(
            "SELECT c.node_id FROM node_capabilities c JOIN outline_entries e ON e.node_id = c.node_id
             WHERE c.capability = ?1 ORDER BY c.node_id",
        )?;
        let rows = stmt.query_map([Capability::Spec.as_str()], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|r| Ok(crate::outline::uuid_blob::blob_to_uuid_sql(&r?)?)).collect::<Result<_>>()?
    };
    for ancestor in spec_nodes {
        let below: Vec<Uuid> = subtree_node_ids(conn, ancestor)?.into_iter().filter(|n| *n != ancestor).collect();
        if below.is_empty() {
            continue;
        }
        let (slug, title) = slug_title(&nodes, ancestor)?;
        let own = obligations.list_for_node(ancestor)?;
        let constraints: Vec<(Uuid, String)> =
            own.iter().filter(|o| o.kind == KIND_CONSTRAINT).map(|o| (o.id, o.body.clone())).collect();
        let requirements_left = own.len() - constraints.len();
        let description = nodes.get_summary(ancestor)?.map(|s| s.body.trim().to_string()).unwrap_or_default();
        if constraints.is_empty() && description.is_empty() {
            if requirements_left > 0 {
                out.skipped.push(Problem {
                    node: ancestor,
                    slug,
                    title,
                    problem: format!(
                        "has {requirements_left} requirement(s) but no constraint and no summary: descendants were only pointed at them, so no tag is made; they stay on it"
                    ),
                });
            }
            continue;
        }
        // The tag: one that already holds this ancestor, else its title, made
        // unique when another tag already has that name.
        let existing = defined.iter().find(|t| t.holds == Some(ancestor));
        let (tag, tag_exists) = match existing {
            Some(t) => (t.name.clone(), true),
            None => {
                let base = if title.trim().is_empty() { slug.clone() } else { title.trim().to_string() };
                let taken = |name: &str| {
                    used.iter().any(|u| u.eq_ignore_ascii_case(name))
                        || out.conversions.iter().any(|c| c.tag.eq_ignore_ascii_case(name))
                };
                let name = if taken(&base) {
                    let other = format!("{base} ({slug})");
                    out.warnings.push(Problem {
                        node: ancestor,
                        slug: slug.clone(),
                        title: title.clone(),
                        problem: format!("a tag named {base} is in use already, so this one is named {other}"),
                    });
                    other
                } else {
                    base
                };
                (name, false)
            }
        };
        if description.is_empty() {
            out.warnings.push(Problem {
                node: ancestor,
                slug: slug.clone(),
                title: title.clone(),
                problem: "has no summary, so the tag's description is empty; describe it with `tod-cli tags describe`"
                    .into(),
            });
        }
        let mut targets = Vec::new();
        let mut already_tagged = 0;
        for node in below {
            let capabilities = nodes.list_capabilities(node)?;
            if !capabilities.contains(&Capability::Spec) && !capabilities.contains(&Capability::Lifecycle) {
                continue;
            }
            if nodes.get_tags(node)?.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                already_tagged += 1;
                continue;
            }
            let (node_slug, node_title) = slug_title(&nodes, node)?;
            if generators.is_managed(node)? {
                out.skipped.push(Problem {
                    node,
                    slug: node_slug,
                    title: node_title,
                    problem: format!(
                        "is managed by its generator, so it cannot be tagged {tag}; it no longer receives {title}'s constraints"
                    ),
                });
                continue;
            }
            targets.push(Target { node, slug: node_slug, title: node_title, state: state_of(conn, node)? });
        }
        if targets.is_empty() && already_tagged == 0 && !tag_exists {
            // Nothing below it does lifecycle or spec work, so no tag is
            // needed; its obligations stay on it, and saying so is enough.
            out.warnings.retain(|w| w.node != ancestor);
            out.skipped.push(Problem {
                node: ancestor,
                slug,
                title,
                problem: format!(
                    "no task below it has Spec or Lifecycle, so no tag is made; its {} constraint(s){} stay on it",
                    constraints.len(),
                    if description.is_empty() { "" } else { " and its summary" }
                ),
            });
            continue;
        }
        out.conversions.push(Conversion {
            ancestor,
            ancestor_slug: slug,
            ancestor_title: title,
            tag,
            tag_exists,
            description,
            constraints,
            requirements_left,
            targets,
            already_tagged,
        });
    }
    Ok(out)
}

/// Carry out `plan` (run inside one writer transaction). Each tag is defined
/// holding its ancestor (a tag that already does keeps the description it
/// has, since the user may have edited it), each target gets the Tags
/// capability and the tag, and a target with a lifecycle snapshot records
/// its tags in it, so the change of form is not read as a change of content.
pub fn apply(conn: &Connection, plan: &Plan, at: i64) -> Result<Applied> {
    let nodes = NodeRepo::new(conn);
    let mut applied = Applied::default();
    let mut touched: Vec<Uuid> = Vec::new();
    for conversion in &plan.conversions {
        if !conversion.tag_exists {
            relationships::define_holding_tag(conn, &conversion.tag, &conversion.description, conversion.ancestor, at)?;
            applied.tags_defined += 1;
        }
        for target in &conversion.targets {
            if !nodes.list_capabilities(target.node)?.contains(&Capability::Tags) {
                nodes.enable_capability(target.node, Capability::Tags)?;
            }
            let mut tags = nodes.get_tags(target.node)?;
            if tags.iter().any(|t| t.eq_ignore_ascii_case(&conversion.tag)) {
                continue;
            }
            tags.push(conversion.tag.clone());
            crate::fleet::repos::task::TaskRepo::new(conn).update_tags(&target.node.to_string(), &tags)?;
            applied.nodes_tagged += 1;
            if !touched.contains(&target.node) {
                touched.push(target.node);
            }
        }
    }
    let baselines = crate::lifecycle_baseline::BaselineRepo::new(conn);
    for node in touched {
        if baselines.get(node)?.is_some() {
            baselines.record_tags(node)?;
            applied.baselines_updated += 1;
        }
    }
    Ok(applied)
}

/// The preview as text, for `tod-cli tags from-ancestors`.
pub fn render(plan: &Plan) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} ancestor(s) become tags; {} node(s) get a tag.",
        plan.conversions.len(),
        plan.tagged_nodes()
    );
    for c in &plan.conversions {
        let _ = writeln!(out, "\n## {} ({}) -> tag \"{}\"{}", c.ancestor_title, c.ancestor_slug, c.tag, if c.tag_exists { " (exists)" } else { "" });
        let _ = writeln!(
            out,
            "Description: {}",
            if c.description.is_empty() { "(none: it has no summary)".to_string() } else { c.description.replace('\n', " ") }
        );
        if c.constraints.is_empty() {
            let _ = writeln!(out, "Holds no constraint yet (carries its description only).");
        } else {
            let _ = writeln!(out, "Holds {} constraint(s):", c.constraints.len());
            for (id, body) in &c.constraints {
                let _ = writeln!(out, "  - [{}] {}", crate::interview::short_id(*id), body.replace('\n', " "));
            }
        }
        if c.requirements_left > 0 {
            let _ = writeln!(
                out,
                "Leaves {} requirement(s) on it (descendants only ever got these through the summary).",
                c.requirements_left
            );
        }
        let _ = writeln!(out, "Tagged: {} node(s){}", c.targets.len(), if c.already_tagged > 0 { format!(", {} already carry it", c.already_tagged) } else { String::new() });
        for t in &c.targets {
            let _ = writeln!(out, "  - {} {}{}", t.slug, t.title, t.state.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default());
        }
    }
    if !plan.warnings.is_empty() {
        let _ = writeln!(out, "\nWarnings:");
        for p in &plan.warnings {
            let _ = writeln!(out, "  - {} {}: {}", p.slug, p.title, p.problem);
        }
    }
    if !plan.skipped.is_empty() {
        let _ = writeln!(out, "\nNot converted:");
        for p in &plan.skipped {
            let _ = writeln!(out, "  - {} {}: {}", p.slug, p.title, p.problem);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::{ListRepo, OutlineRepo};
    use crate::outline::types::OutlineEntry;

    struct Fx {
        _dir: tempfile::TempDir,
        conn: Connection,
        list: Uuid,
    }

    fn setup() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let conn = schema::open_writer_connection(&dir.path().join("tod.db")).unwrap();
        let list = ListRepo::new(&conn).create("t", "T").unwrap().id;
        Fx { _dir: dir, conn, list }
    }

    fn node(fx: &Fx, parent: Option<Uuid>, title: &str, caps: &[Capability]) -> Uuid {
        let id = Uuid::new_v4();
        let nodes = NodeRepo::new(&fx.conn);
        nodes.create_with_id(id, &format!("s-{}", &id.simple().to_string()[..6]), title).unwrap();
        for cap in caps {
            nodes.enable_capability(id, *cap).unwrap();
        }
        OutlineRepo::new(&fx.conn)
            .insert(&OutlineEntry { node_id: id, list_id: fx.list, parent_id: parent, ordinal: 0, collapsed: false })
            .unwrap();
        id
    }

    fn obligation(fx: &Fx, node: Uuid, kind: &str, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        fx.conn
            .execute(
                "INSERT INTO node_obligations (id, node_id, kind, body, ordinal, phase, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, (SELECT COUNT(*) FROM node_obligations WHERE node_id = ?2), 'unknown', 0, 0)",
                rusqlite::params![id.as_bytes().to_vec(), node.as_bytes().to_vec(), kind, body],
            )
            .unwrap();
        id
    }

    #[test]
    fn an_ancestor_becomes_a_tag_that_holds_its_constraints_and_reaches_what_inherited() {
        use Capability::*;
        let fx = setup();
        let root = node(&fx, None, "Billing", &[Spec]);
        let task = node(&fx, Some(root), "Refunds", &[Spec, Lifecycle]);
        let folder = node(&fx, Some(root), "Notes", &[]);
        let deep = node(&fx, Some(folder), "Invoice PDF", &[Lifecycle]);
        let rule = obligation(&fx, root, KIND_CONSTRAINT, "Amounts are integer cents");
        obligation(&fx, root, crate::outline::KIND_REQUIREMENT, "Refund within 30 days");

        let plan = plan(&fx.conn).unwrap();
        assert_eq!(plan.conversions.len(), 1, "{plan:?}");
        let c = &plan.conversions[0];
        assert_eq!(c.tag, "Billing");
        assert_eq!(c.constraints, vec![(rule, "Amounts are integer cents".to_string())]);
        assert_eq!(c.requirements_left, 1);
        let mut targets: Vec<Uuid> = c.targets.iter().map(|t| t.node).collect();
        targets.sort();
        let mut wanted = vec![task, deep];
        wanted.sort();
        assert_eq!(targets, wanted, "a node with neither Spec nor Lifecycle is not tagged");
        assert!(plan.warnings.iter().any(|w| w.node == root), "no summary is a warning");
        // The preview changed nothing.
        assert!(relationships::tags(&fx.conn).unwrap().is_empty());

        apply(&fx.conn, &plan, 1).unwrap();
        let held = relationships::node_tags(&fx.conn, deep, None).unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].obligations[0].effect.obligation_ref, Some(rule));
        // Live: a constraint added to the ancestor later is carried too.
        let later = obligation(&fx, root, KIND_CONSTRAINT, "Currencies are ISO codes");
        let held = relationships::node_tags(&fx.conn, task, None).unwrap();
        assert!(held[0].obligations.iter().any(|o| o.effect.obligation_ref == Some(later)));

        // A second run changes nothing.
        let again = super::plan(&fx.conn).unwrap();
        assert_eq!(again.conversions[0].targets.len(), 0);
        assert!(again.conversions[0].tag_exists);
        assert_eq!(apply(&fx.conn, &again, 2).unwrap(), Applied::default());
    }

    #[test]
    fn a_taken_name_is_made_unique_and_requirements_alone_are_reported() {
        use Capability::*;
        let fx = setup();
        let a = node(&fx, None, "Shared", &[Spec]);
        node(&fx, Some(a), "x", &[Lifecycle]);
        obligation(&fx, a, KIND_CONSTRAINT, "one");
        let b = node(&fx, None, "Shared", &[Spec]);
        node(&fx, Some(b), "y", &[Lifecycle]);
        obligation(&fx, b, KIND_CONSTRAINT, "two");
        let c = node(&fx, None, "Reqs", &[Spec]);
        node(&fx, Some(c), "z", &[Lifecycle]);
        obligation(&fx, c, crate::outline::KIND_REQUIREMENT, "only a requirement");

        let plan = plan(&fx.conn).unwrap();
        let names: Vec<&str> = plan.conversions.iter().map(|c| c.tag.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Shared"));
        assert!(names.iter().any(|n| n.starts_with("Shared (")), "{names:?}");
        assert!(plan.skipped.iter().any(|p| p.node == c), "{:?}", plan.skipped);
    }

    #[test]
    fn an_ancestor_nothing_below_works_on_is_reported_not_made_a_tag() {
        use Capability::*;
        let fx = setup();
        let a = node(&fx, None, "Notes only", &[Spec]);
        node(&fx, Some(a), "a note", &[]);
        obligation(&fx, a, KIND_CONSTRAINT, "kept here");
        let plan = plan(&fx.conn).unwrap();
        assert!(plan.conversions.is_empty(), "{plan:?}");
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let skipped = plan.skipped.iter().find(|p| p.node == a).expect("reported");
        assert!(skipped.problem.contains("1 constraint(s)"), "{}", skipped.problem);
    }
}
