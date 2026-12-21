//! A task's obligations, plan steps and review findings as the inspector
//! shows and edits them: what is on the item, the order it reads in, and the
//! store command each edit is. The existing app's panels share the ordering
//! rules ([`move_target`], [`landing_index`]) and [`Score`].

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::Connection;
use tod_store::interview::{InterviewCommand, PHASE_DESIGN, PHASE_PLANNING, PHASE_REQUIREMENTS, short_id};
use tod_store::outline::DisplayTitle as _;
use tod_store::outline::repos::obligations::{AUTHORITY_AGENT, AUTHORITY_APPROVED, NodeObligation};
use tod_store::outline::repos::plan_steps::needs_user;
use tod_store::outline::repos::{GeneratorRepo, NodeRepo};
use tod_store::outline::types::Capability;
use tod_store::outline::{KIND_CONSTRAINT, KIND_REQUIREMENT, OutlineMutation, PLAN_STEP_STATUSES, PlanStep, PlanStepRepo};
use tod_store::review::coverage::{self, LatestCoverage};
use tod_store::review::{
    COMPLEXITIES, FINDING_LEFT, FINDING_OPEN, IMPACTS, IMPORTANCES, ReviewFinding, ReviewRepo, USER_FINDING_STATUSES,
};
use tod_store::verification::VerdictRepo;
use uuid::Uuid;

/// What an obligation in no section is grouped under.
pub const NO_SECTION: &str = "<no section>";

pub fn obligation_section(obligation: &NodeObligation) -> &str {
    obligation.section.as_deref().unwrap_or(NO_SECTION)
}

/// One obligation the task owes, and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObligationLine {
    pub obligation: NodeObligation,
    /// `verified`, `failed`, `reopened`, `planned` or `not planned`.
    pub status: String,
    /// How its latest verdict was reached (`live`, `static`, ...).
    pub method: Option<String>,
    /// What its latest verdict cites.
    pub evidence: Option<String>,
    /// Verified, but by a method the gate does not accept.
    pub unaccepted: bool,
    /// What the user must supply before it can be checked.
    pub blocked_on: Option<String>,
    /// The product definition it was chosen from; `None` for the task's own.
    pub product: Option<String>,
}

impl ObligationLine {
    /// Its standing in words: `verified · static (not accepted: needs a live check)`.
    pub fn standing(&self) -> String {
        match self.method.as_deref() {
            Some(method) if self.unaccepted => format!("{} · {method} (not accepted: needs a live check)", self.status),
            Some(method) => format!("{} · {method}", self.status),
            None => self.status.clone(),
        }
    }

    /// Whether its standing needs a look: it failed, or its verdict does not count.
    pub fn alarming(&self) -> bool {
        self.unaccepted || self.blocked_on.is_some() || self.status == tod_store::verification::VERDICT_FAILED
    }

    /// Who stands behind it, when someone does: `yours` or `approved`.
    pub fn authority(&self) -> Option<&'static str> {
        match self.obligation.authority.as_str() {
            AUTHORITY_AGENT => None,
            AUTHORITY_APPROVED => Some("approved"),
            _ => Some("yours"),
        }
    }

    /// Approve is on offer only for one nobody stands behind yet.
    pub fn can_approve(&self) -> bool {
        self.product.is_none() && !self.obligation.user_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepLine {
    pub step: PlanStep,
    pub depends_on: Vec<Uuid>,
    pub satisfies: Vec<Uuid>,
}

/// Everything the inspector shows of an item's work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Work {
    /// The item can hold obligations and a plan (it has Spec, and no
    /// generator owns it).
    pub editable: bool,
    /// Its lifecycle state, when it has one.
    pub state: Option<String>,
    /// Its own obligations, in the order they read.
    pub obligations: Vec<ObligationLine>,
    /// Product obligations it chose to implement: shown, never edited here.
    pub chosen: Vec<ObligationLine>,
    pub steps: Vec<StepLine>,
    pub findings: Vec<ReviewFinding>,
    /// The latest review's coverage record; `None` when it was never reviewed.
    pub coverage: Option<LatestCoverage>,
}

pub fn load(conn: &Connection, node: Uuid) -> Result<Work> {
    let nodes = NodeRepo::new(conn);
    let steps_repo = PlanStepRepo::new(conn);
    let mut out = Work {
        editable: nodes.list_capabilities(node)?.contains(&Capability::Spec) && !GeneratorRepo::new(conn).is_managed(node)?,
        state: nodes.get_lifecycle(node)?,
        ..Work::default()
    };
    let mut products: BTreeMap<Uuid, String> = BTreeMap::new();
    for standing in VerdictRepo::new(conn).standings(node)? {
        let owner = standing.obligation.node_id;
        let product = if owner == node {
            None
        } else {
            if !products.contains_key(&owner) {
                let title = nodes.get(owner)?.map(|n| n.display_title()).unwrap_or_else(|| owner.to_string());
                products.insert(owner, title);
            }
            products.get(&owner).cloned()
        };
        let planned = !steps_repo.list_steps_for_obligation(standing.obligation.id)?.is_empty();
        let line = ObligationLine {
            status: standing.listing_status(planned).to_string(),
            unaccepted: standing.is_unproven_live(),
            method: standing.verdict.as_ref().and_then(|v| v.method.clone()),
            evidence: standing.verdict.as_ref().map(|v| v.evidence.clone()).filter(|e| !e.trim().is_empty()),
            blocked_on: standing.blocked_on.clone(),
            product,
            obligation: standing.obligation,
        };
        if line.product.is_some() { out.chosen.push(line) } else { out.obligations.push(line) }
    }
    out.obligations = in_reading_order(out.obligations);
    for step in steps_repo.list_for_node(node)? {
        let depends_on = steps_repo.list_dependencies(step.id)?;
        let satisfies = steps_repo.list_obligations(step.id)?;
        out.steps.push(StepLine { step, depends_on, satisfies });
    }
    out.findings = ReviewRepo::new(conn).list_for_node(node)?;
    out.coverage = coverage::latest_for_node(conn, node)?;
    Ok(out)
}

/// Phase, then requirements before constraints, then sections in the order
/// they first appear, then the user's own order.
fn in_reading_order(mut lines: Vec<ObligationLine>) -> Vec<ObligationLine> {
    let phase = |o: &NodeObligation| match o.phase.as_str() {
        PHASE_REQUIREMENTS => 0,
        PHASE_DESIGN => 1,
        PHASE_PLANNING => 2,
        _ => 3,
    };
    let kind = |o: &NodeObligation| usize::from(o.kind != KIND_REQUIREMENT);
    lines.sort_by_key(|l| (phase(&l.obligation), kind(&l.obligation), l.obligation.ordinal));
    let mut sections: Vec<(String, String, String)> = Vec::new();
    let key = |o: &NodeObligation| (o.phase.clone(), o.kind.clone(), obligation_section(o).to_string());
    for line in &lines {
        let key = key(&line.obligation);
        if !sections.contains(&key) {
            sections.push(key);
        }
    }
    // Stable, so within a section the order above stays.
    lines.sort_by_key(|l| sections.iter().position(|s| *s == key(&l.obligation)));
    lines
}

/// The heading over a run of obligations: `Requirements`, `Design · Constraints`.
pub fn group_label(obligation: &NodeObligation) -> String {
    let kind = if obligation.kind == KIND_CONSTRAINT { "Constraints" } else { "Requirements" };
    match obligation.phase.as_str() {
        PHASE_REQUIREMENTS => kind.to_string(),
        PHASE_DESIGN => format!("Design · {kind}"),
        PHASE_PLANNING => format!("Planning (legacy) · {kind}"),
        _ => format!("Unknown phase · {kind}"),
    }
}

/// Where an obligation lands in its kind's order, counting from 0 with the
/// obligation itself already taken out: what
/// [`OutlineMutation::PlaceObligation`] counts in, one higher.
///
/// The order runs across the whole kind while the rows are grouped by section
/// inside it, so the place is told by the obligation it goes ahead of.
/// `before` of `None` is the end of the *target section*, just past its last
/// obligation, not the end of the kind.
pub fn landing_index(items: &[NodeObligation], moved: &NodeObligation, kind: &str, section: &str, before: Option<&str>) -> usize {
    let order: Vec<&NodeObligation> = items.iter().filter(|item| item.kind == kind && item.id != moved.id).collect();
    if let Some(before) = before.and_then(|key| Uuid::parse_str(key).ok())
        && let Some(at) = order.iter().position(|item| item.id == before)
    {
        return at;
    }
    // A section with none left, or one that never had any, puts the row at the
    // end of the kind: there is nothing to measure against.
    order.iter().rposition(|item| obligation_section(item) == section).map_or(order.len(), |at| at + 1)
}

/// Where one step up or down lands `moved`, in the order the rows show: the
/// section it ends in and the obligation it goes ahead of (`None` = the end of
/// that section). `None` when it is already at the very top or bottom of its
/// phase and kind.
pub fn move_target(items: &[NodeObligation], moved: &NodeObligation, up: bool) -> Option<(String, Option<Uuid>)> {
    let mut scope: Vec<&NodeObligation> = items.iter().filter(|o| o.phase == moved.phase && o.kind == moved.kind).collect();
    scope.sort_by_key(|o| o.ordinal);
    // Sections in the order the rows show them: by first appearance.
    let mut sections: Vec<&str> = Vec::new();
    for o in &scope {
        let s = obligation_section(o);
        if !sections.contains(&s) {
            sections.push(s);
        }
    }
    let own = obligation_section(moved);
    let in_section: Vec<&NodeObligation> = scope.iter().copied().filter(|o| obligation_section(o) == own).collect();
    let pos = in_section.iter().position(|o| o.id == moved.id)?;
    let section_pos = sections.iter().position(|s| *s == own)?;
    if up {
        if pos > 0 {
            return Some((own.to_string(), Some(in_section[pos - 1].id)));
        }
        let prev = sections.get(section_pos.checked_sub(1)?)?;
        Some((prev.to_string(), None))
    } else {
        if in_section.get(pos + 1).is_some() {
            let before = in_section.get(pos + 2).map(|o| o.id);
            return Some((own.to_string(), before));
        }
        let next = sections.get(section_pos + 1)?;
        let first = scope.iter().find(|o| obligation_section(o) == *next)?;
        Some((next.to_string(), Some(first.id)))
    }
}

/// One of a finding's three scores (`doc/lifecycle/review-scoring.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Score {
    Importance,
    Impact,
    Complexity,
}

impl Score {
    pub const ALL: [Score; 3] = [Score::Importance, Score::Impact, Score::Complexity];

    pub fn values(self) -> &'static [&'static str] {
        match self {
            Self::Importance => &IMPORTANCES,
            Self::Impact => &IMPACTS,
            Self::Complexity => &COMPLEXITIES,
        }
    }

    /// The value after `current`, wrapping round.
    pub fn next(self, current: &str) -> &'static str {
        let values = self.values();
        let at = values.iter().position(|v| *v == current).map_or(0, |i| i + 1);
        values[at % values.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Importance => "importance",
            Self::Impact => "impact",
            Self::Complexity => "complexity",
        }
    }

    pub fn of(self, finding: &ReviewFinding) -> &str {
        match self {
            Self::Importance => &finding.importance,
            Self::Impact => &finding.impact,
            Self::Complexity => &finding.complexity,
        }
    }
}

/// `Out of scope` for `out_of_scope`, `In progress` for `in_progress`.
pub fn status_words(status: &str) -> String {
    let text = status.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// The answers a finding can be given from its menu: the user's, without the
/// one it has. Putting back what tod left is said as what it does.
pub fn finding_choices(status: &str) -> Vec<(&'static str, String)> {
    USER_FINDING_STATUSES
        .iter()
        .filter(|s| **s != status)
        .map(|s| {
            let label = if *s == FINDING_OPEN {
                if status == FINDING_LEFT { "Reopen (it will block)".to_string() } else { "Reopen".to_string() }
            } else {
                status_words(s)
            };
            (*s, label)
        })
        .collect()
}

/// A new obligation as the user typed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewObligation {
    pub kind: String,
    pub phase: String,
    pub section: Option<String>,
    /// Goes right below this one; `None` is the end of its kind.
    pub after: Option<Uuid>,
}

fn outline(mutation: OutlineMutation) -> InterviewCommand {
    InterviewCommand::Outline { mutation }
}

/// One mutation as itself, several as one step to undo.
fn steps(label: &str, mut mutations: Vec<OutlineMutation>) -> Option<InterviewCommand> {
    match mutations.len() {
        0 => None,
        1 => mutations.pop().map(outline),
        _ => Some(InterviewCommand::OutlineSteps { label: label.to_string(), mutations }),
    }
}

fn section_of(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text != NO_SECTION).then(|| text.to_string())
}

/// Every edit is planned here from what is shown and applied by the store,
/// which has the last word.
impl Work {
    pub fn obligation(&self, id: Uuid) -> Option<&ObligationLine> {
        self.obligations.iter().chain(&self.chosen).find(|l| l.obligation.id == id)
    }

    pub fn step(&self, id: Uuid) -> Option<&StepLine> {
        self.steps.iter().find(|l| l.step.id == id)
    }

    pub fn finding(&self, id: Uuid) -> Option<&ReviewFinding> {
        self.findings.iter().find(|f| f.id == id)
    }

    fn own(&self, id: Uuid) -> Result<&NodeObligation, String> {
        let line = self.obligation(id).ok_or("That obligation is gone.")?;
        match &line.product {
            None => Ok(&line.obligation),
            Some(product) => Err(format!("This obligation belongs to {product}. Edit it there.")),
        }
    }

    fn own_step(&self, id: Uuid) -> Result<&PlanStep, String> {
        self.step(id).map(|l| &l.step).ok_or_else(|| "That plan step is gone.".to_string())
    }

    fn found(&self, id: Uuid) -> Result<&ReviewFinding, String> {
        self.finding(id).ok_or_else(|| "That finding is gone.".to_string())
    }

    /// Where a new obligation goes: right below `near` when it is one of the
    /// item's own of the same kind, in its phase and section; else at the end
    /// of `kind`, in the phase the item is in.
    pub fn new_obligation(&self, kind: Option<&str>, near: Option<Uuid>) -> NewObligation {
        let near = near.and_then(|id| self.own(id).ok()).filter(|o| kind.is_none_or(|kind| kind == o.kind));
        match near {
            // `unknown` and `planning` are not phases a new one can have.
            Some(o) => NewObligation {
                kind: o.kind.clone(),
                phase: if o.phase == PHASE_DESIGN { PHASE_DESIGN } else { PHASE_REQUIREMENTS }.to_string(),
                section: o.section.clone(),
                after: Some(o.id),
            },
            None => NewObligation {
                kind: kind.unwrap_or(KIND_REQUIREMENT).to_string(),
                phase: if self.state.as_deref() == Some("design") { PHASE_DESIGN } else { PHASE_REQUIREMENTS }.to_string(),
                section: None,
                after: None,
            },
        }
    }

    pub fn add_obligation(&self, node: Uuid, id: Uuid, at: &NewObligation, section: &str, body: &str) -> Result<InterviewCommand, String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("An obligation cannot be empty.".into());
        }
        Ok(outline(OutlineMutation::CreateObligation {
            obligation_id: Some(id),
            node_id: node,
            kind: at.kind.clone(),
            after_id: at.after,
            before: false,
            section: section_of(section),
            body: body.to_string(),
            phase: at.phase.clone(),
        }))
    }

    /// Reword it, put it in another section, or both; `None` when nothing changed.
    pub fn edit_obligation(&self, id: Uuid, section: &str, body: &str) -> Result<Option<InterviewCommand>, String> {
        let now = self.own(id)?;
        let (body, section) = (body.trim(), section_of(section));
        if body.is_empty() {
            return Err("An obligation cannot be empty.".into());
        }
        let mut mutations = Vec::new();
        if section != now.section {
            mutations.push(OutlineMutation::UpdateObligationSection { obligation_id: id, section });
        }
        if body != now.body {
            mutations.push(OutlineMutation::UpdateObligationBody { obligation_id: id, body: body.to_string() });
        }
        Ok(steps("Updated obligation", mutations))
    }

    /// One place up or down in the order shown, into the next section at a
    /// section's edge; `None` at the top or bottom of its group.
    pub fn move_obligation(&self, id: Uuid, up: bool) -> Result<Option<InterviewCommand>, String> {
        let moved = self.own(id)?;
        let mut items: Vec<NodeObligation> = self.obligations.iter().map(|l| l.obligation.clone()).collect();
        items.sort_by_key(|o| o.ordinal);
        let Some((section, before)) = move_target(&items, moved, up) else { return Ok(None) };
        let index = landing_index(&items, moved, &moved.kind, &section, before.map(|id| id.to_string()).as_deref());
        let mut mutations = Vec::new();
        if obligation_section(moved) != section {
            mutations.push(OutlineMutation::UpdateObligationSection { obligation_id: id, section: section_of(&section) });
        }
        mutations.push(OutlineMutation::PlaceObligation { id, node_id: moved.node_id, ordinal: index as i32 + 1 });
        Ok(steps("Moved obligation", mutations))
    }

    pub fn delete_obligation(&self, id: Uuid) -> Result<InterviewCommand, String> {
        self.own(id)?;
        Ok(outline(OutlineMutation::DeleteObligation { obligation_id: id }))
    }

    /// `None` when the user already stands behind it.
    pub fn approve_obligation(&self, id: Uuid) -> Result<Option<InterviewCommand>, String> {
        Ok((!self.own(id)?.user_owned())
            .then(|| outline(OutlineMutation::SetObligationAuthority { obligation_id: id, authority: AUTHORITY_APPROVED.into() })))
    }

    pub fn add_step(&self, node: Uuid, id: Uuid, after: Option<Uuid>, body: &str) -> Result<InterviewCommand, String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("A plan step cannot be empty.".into());
        }
        Ok(outline(OutlineMutation::CreatePlanStep {
            step_id: Some(id),
            node_id: node,
            after_id: after,
            before: false,
            body: body.to_string(),
        }))
    }

    pub fn edit_step(&self, id: Uuid, body: &str) -> Result<Option<InterviewCommand>, String> {
        let body = body.trim();
        if body.is_empty() {
            return Err("A plan step cannot be empty.".into());
        }
        Ok((self.own_step(id)?.body != body)
            .then(|| outline(OutlineMutation::UpdatePlanStepBody { step_id: id, body: body.to_string() })))
    }

    pub fn move_step(&self, id: Uuid, up: bool) -> Result<Option<InterviewCommand>, String> {
        self.own_step(id)?;
        let at = self.steps.iter().position(|l| l.step.id == id).ok_or("That plan step is gone.")?;
        let to = if up { at.checked_sub(1) } else { Some(at + 1).filter(|to| *to < self.steps.len()) };
        Ok(to.map(|to| outline(OutlineMutation::PlacePlanStep { id, ordinal: to as i32 + 1 })))
    }

    pub fn delete_step(&self, id: Uuid) -> Result<InterviewCommand, String> {
        self.own_step(id)?;
        Ok(outline(OutlineMutation::DeletePlanStep { step_id: id }))
    }

    /// Every status a step can have but the one it has.
    pub fn step_choices(status: &str) -> Vec<(&'static str, String)> {
        PLAN_STEP_STATUSES.iter().filter(|s| **s != status).map(|s| (*s, status_words(s))).collect()
    }

    pub fn set_step_status(&self, id: Uuid, status: &str) -> Result<Option<InterviewCommand>, String> {
        let step = self.own_step(id)?;
        // A step left for the user keeps the note and reason saying why; any
        // other status has none.
        let kept = needs_user(status);
        Ok((step.status != status).then(|| {
            outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: id,
                status: status.to_string(),
                note: step.note.clone().filter(|_| kept),
                reason: step.reason.clone().filter(|_| kept),
            })
        }))
    }

    /// Answer a finding; the note it carries stays with it.
    pub fn answer_finding(&self, id: Uuid, status: &str) -> Result<Option<InterviewCommand>, String> {
        let finding = self.found(id)?;
        Ok((finding.status != status).then(|| InterviewCommand::RespondReviewFinding {
            finding_id: id,
            status: status.to_string(),
            response: finding.response.clone(),
        }))
    }

    /// Give a finding the next value of one of its scores.
    pub fn next_score(&self, id: Uuid, score: Score) -> Result<InterviewCommand, String> {
        let next = Some(score.next(score.of(self.found(id)?)).to_string());
        let (importance, impact, complexity) = match score {
            Score::Importance => (next, None, None),
            Score::Impact => (None, next, None),
            Score::Complexity => (None, None, next),
        };
        Ok(InterviewCommand::RescoreReviewFinding { finding_id: id, importance, impact, complexity })
    }

    /// The step numbers and obligation ids a step names, in words.
    pub fn step_links(&self, line: &StepLine) -> Vec<String> {
        let steps: Vec<String> = line
            .depends_on
            .iter()
            .map(|id| self.step(*id).map(|l| l.step.ordinal.to_string()).unwrap_or_else(|| short_id(*id)))
            .collect();
        let satisfies: Vec<String> = line.satisfies.iter().map(|id| short_id(*id)).collect();
        let mut out = Vec::new();
        if !steps.is_empty() {
            out.push(format!("After step {}", steps.join(", ")));
        }
        if !satisfies.is_empty() {
            out.push(format!("Satisfies {}", satisfies.join(", ")));
        }
        out
    }
}

#[cfg(test)]
mod tests;
