//! The registry of every agent-context recipe, the one assembler that renders
//! them, and the structural rules they must satisfy.
//!
//! A *recipe* names one surface's static fragments (from `media/context/`) and
//! its dynamic blocks. Everything else about assembling a first message —
//! ordering, separators, where the process-bundle role doc goes — is the same
//! for every surface and lives in [`build_message`].
//!
//! See `doc/agent-context-map.md` for what each block category is for and
//! which surfaces are still outside this registry.

use crate::context_manifest::{OpeningContext, PartKind};
use crate::dynamic::{DynamicBlock, DynamicContext};
use crate::media::{MediaPaths, load_fragment};
use anyhow::Result;

/// One surface's context: which static fragments, and which dynamic blocks.
#[derive(Debug, Clone, Copy)]
pub struct ContextRecipe {
    /// Human-readable surface name, for diagnostics and the guardrail tests.
    pub name: &'static str,
    /// Static fragments under `media/context/`, in order. Categories are
    /// assembled stance → domain → cli → surface.
    pub layers: &'static [&'static str],
    /// Dynamic blocks to render after them, in order.
    pub blocks: &'static [DynamicBlock],
    /// Whether the caller adds the `cli/` nouns the situation calls for
    /// ([`SITUATIONAL_CLI`]) to `layers`, rather than `layers` naming them all.
    pub situational: bool,
}

/// The `cli/` nouns a situational recipe may add, when its focus makes them
/// likely (`conversation::context::situational_cli` picks). Every other noun
/// is found through `tod-cli help`, which `cli/intro` always explains.
pub const SITUATIONAL_CLI: &[&str] = &["cli/obligations", "cli/content", "cli/plan"];

/// Assemble a first-turn message: static fragments, the process-bundle role
/// doc when the surface has one, the dynamic blocks, then any surface-specific
/// trailing instruction.
///
/// `role_doc` is passed in rather than read here (it needs the bundled process
/// root) so this module stays free of `TodInstallPaths`/`ProcessManifest`
/// concerns — the same split `gate::context` has always used.
pub fn build_message(
    paths: &MediaPaths,
    recipe: &ContextRecipe,
    role_doc: Option<&str>,
    ctx: &DynamicContext<'_>,
    tail: &str,
) -> Result<OpeningContext> {
    build_message_with(paths, recipe, &[], role_doc, ctx, tail)
}

/// [`build_message`] with `extra_cli` fragments added after the recipe's own
/// `cli/` ones, for a [`ContextRecipe::situational`] recipe.
pub fn build_message_with(
    paths: &MediaPaths,
    recipe: &ContextRecipe,
    extra_cli: &[&str],
    role_doc: Option<&str>,
    ctx: &DynamicContext<'_>,
    tail: &str,
) -> Result<OpeningContext> {
    let mut layers: Vec<&str> = recipe.layers.to_vec();
    let can_use_broker = ctx.can_use_broker();
    if let Some(intro) = layers.iter().position(|l| *l == "cli/intro") {
        layers.insert(intro + 1, if can_use_broker { "cli/cloud-access" } else { "cli/local-access" });
    }
    let at = layers
        .iter()
        .position(|l| l.starts_with("surface/"))
        .unwrap_or(layers.len());
    // `tod-cli db` is only worth an agent's attention where the user has set
    // up a database for it: the block says which, and this says how.
    if can_use_broker && recipe.blocks.contains(&DynamicBlock::Databases)
        && !crate::databases_context::declared(ctx.data_root).is_empty()
        && !layers.contains(&"cli/db")
    {
        layers.insert(at, "cli/db");
    }
    // The same for the read-only services of `tod-cli access`.
    if can_use_broker && recipe.blocks.contains(&DynamicBlock::Databases)
        && !crate::access_context::declared(ctx.data_root).is_empty()
        && !layers.contains(&"cli/access")
    {
        layers.insert(at, "cli/access");
    }
    let extra: Vec<&str> = extra_cli
        .iter()
        .copied()
        .filter(|e| !layers.contains(e))
        .collect();
    layers.splice(at..at, extra);
    let mut out = OpeningContext::default();
    for key in &layers {
        let text = load_fragment(paths, key)?;
        if !out.is_empty() {
            out.separator("\n\n---\n\n");
        }
        out.push(PartKind::Fragment, *key, text.trim_end());
    }
    anyhow::ensure!(!out.is_empty(), "no context documents found for {layers:?} under {}", paths.context_root().display());

    if let Some(doc) = role_doc.map(str::trim).filter(|d| !d.is_empty()) {
        let name = ctx.node.and_then(|node| node.lifecycle.as_deref()).unwrap_or(recipe.name);
        out.separator("\n\n---\n\n");
        out.push(PartKind::RoleDoc, name, doc);
    }

    out.separator("\n\n---\n\n");
    out.push(PartKind::Dynamic, "heading", "# Current context\n\n");
    for block in recipe.blocks {
        if *block == DynamicBlock::ConfiguredSkills && let Some(parts) = ctx.skill_parts {
            out.extend(parts.clone());
            continue;
        }
        let mut rendered = String::new();
        crate::dynamic::render_block(*block, ctx, &mut rendered);
        if *block == DynamicBlock::ProcessReviewLessons {
            // The lessons available to a run change with its node.
            out.push_dynamic_guidance(block.key(), &rendered);
        } else {
            out.push(PartKind::Dynamic, block.key(), &rendered);
        }
    }
    out.push(PartKind::Dynamic, "tail", tail);

    Ok(out)
}

/// Wording shared by the surfaces that inline a node's own obligations
/// alongside the tags' context, so the distinction is stated the
/// same way everywhere it matters.
const OWN_OBLIGATIONS_NOTE: &str = "This node's own. They define what is in scope here — not the tags' \
     context below, whose scope is settled and whose obligations still \
     bind.";

/// The visual-design conversation protocol's recipe. It records
/// its writes in the conversation's change set (`cli/changeset`) and may record
/// an obligation (`cli/obligations`) when page feedback justifies one; it has
/// no plan or lifecycle fragments. Accepting a mockup is the app's own button.
pub const VISUAL_DESIGN: ContextRecipe = ContextRecipe {
    name: "visual design",
    situational: false,
    layers: &[
        "stance/interactive-chat",
        "domain/outline",
        "domain/obligations",
        "cli/intro",
        "cli/visual-design",
        "cli/obligations",
        "cli/changeset",
        "surface/visual-design",
    ],
    blocks: &[
        DynamicBlock::DataRoot,
        DynamicBlock::Focus,
        DynamicBlock::TagContext,
        DynamicBlock::VisualDesign,
        DynamicBlock::PullRequests,
    ],
};

/// An implementation session, launched from the lifecycle panel's Active-phase
/// "Implement" button (see `crate::gate` for the transition gate that requires
/// Agent and Files before a node can reach `active` at all).
///
/// Stance is `autonomous-session`, not `interactive-chat`: nobody is waiting at
/// a prompt, so the agent must act without confirming. The surface narrows the
/// stance's reporting: the app shows plan steps and the recorded test run, so
/// the reply is a sentence or two at most.
pub const IMPLEMENT_SESSION: ContextRecipe = ContextRecipe {
    name: "implementation session",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/tests",
        "cli/secrets",
        "cli/environment",
        "cli/decisions",
        "cli/suggest",
        "cli/lifecycle",
        "cli/wait",
        "surface/implement",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::WorkingDirectory,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeObligations {
            note: OWN_OBLIGATIONS_NOTE,
        },
        DynamicBlock::TagContext,
        DynamicBlock::ConfiguredSkills,
        DynamicBlock::Plan,
        DynamicBlock::ObligationVerdicts,
        DynamicBlock::PullRequests,
    ],
};

/// A verification session: the same node, plan, and obligations as an
/// implementation session, checked instead of built. The `verifying` state
/// agent's role doc goes ahead of the dynamic blocks (see
/// `agent_context::build_verify_message`); `surface/verify` scopes it to the
/// verdicts and says how the reply works.
pub const VERIFY_SESSION: ContextRecipe = ContextRecipe {
    name: "verification session",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/verdicts",
        "cli/tests",
        "cli/secrets",
        "cli/environment",
        "cli/decisions",
        "cli/lifecycle",
        "cli/wait",
        "surface/verify",
    ],
    blocks: IMPLEMENT_SESSION.blocks,
};

/// A code review session: the node's change, reviewed by an agent that did
/// not build it. The `review` state agent's role doc goes ahead of the
/// dynamic blocks (see `agent_context::build_review_message`);
/// `surface/review` scopes it to recording findings through the `review`
/// noun — no fixes, no approval, no gate — and says how the reply works.
pub const REVIEW_SESSION: ContextRecipe = ContextRecipe {
    name: "code review session",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/review",
        "cli/decisions",
        "cli/suggest",
        "cli/lifecycle",
        "surface/review",
    ],
    // The implementation blocks without the plan: a reviewer judges the change
    // against the obligations, not against how it was broken into steps.
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::WorkingDirectory,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeObligations {
            note: OWN_OBLIGATIONS_NOTE,
        },
        DynamicBlock::TagContext,
        DynamicBlock::ConfiguredSkills,
        DynamicBlock::ObligationVerdicts,
        DynamicBlock::PullRequests,
    ],
};

/// A code review session on a node in `pr_draft` (`crate::pr_draft_review`):
/// the review session with `surface/review-on-pr`, which says it reviews the
/// branch's local head, usually not pushed yet, and keeps the reviewer off
/// GitHub.
pub const REVIEW_ON_PR_SESSION: ContextRecipe = ContextRecipe {
    name: "code review session on a pull request",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/review",
        "cli/decisions",
        "cli/suggest",
        "cli/lifecycle",
        "surface/review",
        "surface/review-on-pr",
    ],
    blocks: REVIEW_SESSION.blocks,
};

/// A pr session: an agent opening and driving a node's pull request. The `pr`
/// state agent's role doc goes ahead of the dynamic blocks; `surface/pr`
/// scopes it to opening the PR and driving it to mergeable — no approval, no
/// gate — through the `pr` noun, and `phase` for certifying the draft in `pr`.
pub const PR_SESSION: ContextRecipe = ContextRecipe {
    name: "pull request session",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/pr",
        "cli/phase",
        "cli/wait",
        "surface/pr",
    ],
    blocks: IMPLEMENT_SESSION.blocks,
};

/// A fix session: an agent resolving a node's open review findings in its
/// worktree — fixing each, or rejecting it with a note saying why it is not a
/// problem. It gets what an implementation session gets, plus the open
/// findings; `surface/fix` says which statuses are its to give and how the
/// reply works.
pub const FIX_SESSION: ContextRecipe = ContextRecipe {
    name: "review fix session",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/review",
        "cli/tests",
        "cli/secrets",
        "cli/environment",
        "cli/decisions",
        "cli/suggest",
        "cli/lifecycle",
        "cli/wait",
        "surface/fix",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::WorkingDirectory,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeObligations {
            note: OWN_OBLIGATIONS_NOTE,
        },
        DynamicBlock::TagContext,
        DynamicBlock::ConfiguredSkills,
        DynamicBlock::Plan,
        DynamicBlock::ReviewFindings,
        DynamicBlock::PullRequests,
    ],
};

/// A lifecycle phase agent (`doc/lifecycle/phase-agents.md`): does the work of
/// the state its node is in until the phase is certified, asking the user
/// through `decisions` only for what no agent can supply. Replaces the gate
/// check and on-entry turns that came before it. Its role doc is the state's, and the tail says
/// what the gate checks and what, if anything, was sent back.
pub const PHASE: ContextRecipe = ContextRecipe {
    name: "lifecycle phase",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "domain/capabilities",
        "domain/plan",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/content",
        "cli/decisions",
        "cli/suggest",
        "cli/learn",
        "cli/phase",
        "cli/lifecycle",
        "surface/phase",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeProcessFields,
        DynamicBlock::NodeObligations {
            note: "This node's own — do and judge the phase's work against these, \
                   not against the tags' context below.",
        },
        DynamicBlock::TagContext,
        DynamicBlock::ConfiguredSkills,
        DynamicBlock::Plan,
        DynamicBlock::WorkHistory,
        DynamicBlock::PullRequests,
    ],
};

/// An independent phase evaluation: a fresh session that judges whether a
/// phase agent's work is done, and certifies it or sends fixes back. It
/// cannot edit (`tod-cli` refuses its writes), so it loads only the nouns it
/// reads through and the ones it finishes with (`lifecycle` to send the work
/// back further than its own phase).
pub const EVALUATE: ContextRecipe = ContextRecipe {
    name: "phase evaluation",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "domain/capabilities",
        "domain/plan",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/decisions",
        "cli/phase",
        "cli/lifecycle",
        "surface/evaluate",
    ],
    blocks: PHASE.blocks,
};

/// The independent audit of verification's evidence (`verifying`): the
/// evaluator, given every verdict with its method, what ran, and its
/// evidence, plus the nouns that read them.
pub const EVALUATE_VERIFYING: ContextRecipe = ContextRecipe {
    name: "verification evidence evaluation",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "domain/plan",
        "cli/intro",
        "cli/obligations",
        "cli/plan",
        "cli/verdicts",
        "cli/tests",
        "cli/decisions",
        "cli/phase",
        "surface/evaluate",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeProcessFields,
        DynamicBlock::NodeObligations {
            note: "This node's own — judge the evidence for each against it.",
        },
        DynamicBlock::TagContext,
        DynamicBlock::ConfiguredSkills,
        DynamicBlock::Plan,
        DynamicBlock::PullRequests,
        DynamicBlock::ObligationVerdicts,
    ],
};

/// An autonomous fleet run: a state agent launched into a worktree to work a
/// node on its own. Until now this got the state role doc and nothing else —
/// no domain model and no `tod-cli` reference, despite its role docs telling
/// it to use `tod-cli`.
///
pub const FLEET_AUTONOMOUS: ContextRecipe = ContextRecipe {
    name: "fleet autonomous run",
    situational: false,
    layers: &[
        "stance/autonomous-session",
        "domain/outline",
        "domain/obligations",
        "domain/lifecycle",
        "cli/intro",
        "cli/node",
        "cli/obligations",
        "cli/plan",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::Workspace,
        DynamicBlock::PullRequests,
    ],
};

/// The conversation view's agent. Interactive, with the whole project in
/// scope: `surface/conversation` states its exception to "confirm first"
/// (every action is recorded and reversible) and its reply rule. The focus is
/// only where the conversation starts.
pub const CONVERSATION: ContextRecipe = ContextRecipe {
    name: "conversation",
    situational: true,
    layers: &[
        "stance/interactive-chat",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "domain/capabilities",
        "cli/intro",
        "cli/node",
        "cli/changeset",
        "cli/secrets",
        "cli/environment",
        "surface/conversation",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::DataRoot,
        DynamicBlock::Focus,
        DynamicBlock::Environment,
        DynamicBlock::PullRequests,
    ],
};

/// A general conversation: whatever the user asks, on any focus. It has the
/// outline conversation's nouns, change set included — its outline writes are
/// recorded and reversible the same way — and `surface/chat` says what makes
/// it different: the user sets the job, not the surface.
pub const CHAT: ContextRecipe = ContextRecipe {
    name: "chat",
    situational: true,
    layers: &[
        "stance/interactive-chat",
        "domain/outline",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "domain/capabilities",
        "cli/intro",
        "cli/node",
        "cli/changeset",
        "cli/secrets",
        "cli/environment",
        "surface/chat",
    ],
    blocks: &[
        DynamicBlock::Databases,
        DynamicBlock::DataRoot,
        DynamicBlock::Focus,
        DynamicBlock::Environment,
        DynamicBlock::PullRequests,
    ],
};

/// An incoming-changes check (`crate::incoming`): one short-lived session
/// judging whether changes reaching a node through its tags touch its own obligations or
/// plan. Narrower than every other surface: the node's own work and the
/// changes, and deliberately no tag context, siblings, or other
/// candidates. One-shot, with one scoped exception `surface/incoming-changes`
/// states: the verdict is recorded through the `incoming` noun.
pub const INCOMING_CHANGES: ContextRecipe = ContextRecipe {
    name: "incoming-changes check",
    situational: false,
    layers: &[
        "stance/one-shot",
        "domain/obligations",
        "domain/plan",
        "domain/lifecycle",
        "cli/intro",
        "cli/incoming",
        "surface/incoming-changes",
    ],
    blocks: &[
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeObligations {
            note: "This node's own, in full. Judge the incoming changes against these.",
        },
        DynamicBlock::Plan,
        DynamicBlock::IncomingChanges,
        DynamicBlock::PullRequests,
    ],
};

/// The guidance selector (`crate::guidance`, `ProtocolKind::Guidance`): the
/// task, its obligations, and what to select from. One-shot, with one scoped
/// exception `surface/guidance` states: each choice is recorded through the
/// `guidance` noun.
pub const GUIDANCE: ContextRecipe = ContextRecipe {
    name: "guidance selection",
    situational: false,
    layers: &["stance/one-shot", "cli/intro", "cli/guidance", "surface/guidance"],
    blocks: &[
        DynamicBlock::DataRoot,
        DynamicBlock::Node,
        DynamicBlock::NodeObligations {
            note: "This task's own: what the change is meant to do.",
        },
        DynamicBlock::GuidanceSelection,
        DynamicBlock::PullRequests,
    ],
};

/// The quick fix (`crate::conversation::quick_fix`, `ProtocolKind::QuickFix`,
/// `doc/requests/design.md` section 5): one failing check and the part of the
/// diff that touches the files its output names, for a cheap session that
/// edits files and runs that check. No obligations, plan or design, and no
/// `tod-cli` noun: it has nothing to record.
pub const QUICK_FIX: ContextRecipe = ContextRecipe {
    name: "quick fix",
    situational: false,
    layers: &["stance/bounded-session", "surface/quick-fix"],
    blocks: &[DynamicBlock::WorkingDirectory, DynamicBlock::QuickFixTarget],
};

/// The small-change review (`crate::conversation::small_review`): one cheap
/// reviewer reading a quick fix's diff and nothing else. Findings go through
/// the `review` noun, as a review's do.
pub const SMALL_REVIEW: ContextRecipe = ContextRecipe {
    name: "small review",
    situational: false,
    layers: &["stance/bounded-session", "cli/intro", "cli/review", "surface/small-review"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::WorkingDirectory, DynamicBlock::SmallReviewDiff],
};
/// The incident investigation (`crate::incident`, `ProtocolKind::Incident`):
/// one failure many nodes share, with samples. One-shot, with one scoped
/// exception `surface/incident` states: fix what can be fixed, or file one
/// request through the `decisions` noun.
pub const INCIDENT: ContextRecipe = ContextRecipe {
    name: "incident investigation",
    situational: false,
    layers: &["stance/one-shot", "cli/intro", "cli/decisions", "surface/incident"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::IncidentSamples],
};

/// The tag-change check (`crate::conversation::tag_change`): what a task's
/// tag changed and the task's state, answered with one `tagcheck` verb.
pub const TAG_CHANGE: ContextRecipe = ContextRecipe {
    name: "tag change check",
    situational: false,
    layers: &["stance/one-shot", "cli/intro", "cli/tagcheck", "surface/tag-change"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::TagChange],
};

/// The Shepherd's diagnosis (`crate::conversation::diagnose`,
/// `ProtocolKind::Diagnose`): why one task stalled again, recorded through the
/// `shepherd` noun before the task is handed to the user. One-shot.
pub const DIAGNOSIS: ContextRecipe = ContextRecipe {
    name: "shepherd diagnosis",
    situational: false,
    layers: &["stance/one-shot", "cli/intro", "cli/shepherd", "surface/shepherd-diagnosis"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::ShepherdStall],
};

/// Triage (`crate::conversation::triage`, `ProtocolKind::Triage`,
/// `doc/lifecycle/triage.md`): one agent request, read by a fresh session that
/// answers it, escalates it with a brief, or converts it. Its own stance: it
/// decides alone on its first turn and talks with the user afterwards.
pub const TRIAGE: ContextRecipe = ContextRecipe {
    name: "triage",
    situational: false,
    layers: &["stance/triage-session", "cli/intro", "cli/triage", "surface/triage"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::WorkingDirectory, DynamicBlock::TriageRequest],
};

/// The process review (`crate::conversation::process_review`,
/// `ProtocolKind::ProcessReview`, `doc/lifecycle/self-improvement.md`): one
/// session per run, drafting changes to the process from the lessons the run
/// took in, in the run task's own checkout.
pub const PROCESS_REVIEW: ContextRecipe = ContextRecipe {
    name: "process review",
    situational: false,
    layers: &["stance/autonomous-session", "cli/intro", "cli/lessons", "cli/improve", "surface/process-review"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::WorkingDirectory, DynamicBlock::ProcessReviewLessons],
};

pub const ATTRIBUTION: ContextRecipe = ContextRecipe {
    name: "attribution",
    situational: false,
    layers: &["stance/bounded-session", "cli/intro", "cli/lessons", "surface/attribution"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::AttributionEvidence],
};

pub const EFFICIENCY: ContextRecipe = ContextRecipe {
    name: "efficiency",
    situational: false,
    layers: &["stance/bounded-session", "cli/intro", "cli/lessons", "surface/efficiency"],
    blocks: &[DynamicBlock::DataRoot, DynamicBlock::EfficiencyTranscript],
};

/// Every registered surface.
pub const ALL_RECIPES: &[ContextRecipe] = &[
    INCOMING_CHANGES,
    GUIDANCE,
    QUICK_FIX,
    SMALL_REVIEW,
    INCIDENT,
    TAG_CHANGE,
    DIAGNOSIS,
    TRIAGE,
    PROCESS_REVIEW,
    ATTRIBUTION,
    EFFICIENCY,
    CONVERSATION,
    CHAT,
    VISUAL_DESIGN,
    IMPLEMENT_SESSION,
    VERIFY_SESSION,
    REVIEW_SESSION,
    REVIEW_ON_PR_SESSION,
    PR_SESSION,
    FIX_SESSION,
    PHASE,
    EVALUATE,
    EVALUATE_VERIFYING,
    FLEET_AUTONOMOUS,
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// The in-repo `media/context/` directory, or `None` when the tests are
    /// running somewhere the source tree isn't available.
    fn context_root() -> Option<PathBuf> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tod")
            .join("media")
            .join("context");
        root.is_dir().then_some(root)
    }

    /// Every `.md` under `context/`, as `/`-separated fragment keys.
    fn all_fragments(root: &PathBuf) -> BTreeSet<String> {
        fn walk(dir: &PathBuf, prefix: &str, out: &mut BTreeSet<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if path.is_dir() {
                    walk(&path, &format!("{prefix}{name}/"), out);
                } else if let Some(stem) = name.strip_suffix(".md") {
                    out.insert(format!("{prefix}{stem}"));
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(root, "", &mut out);
        out
    }

    /// A typo in a recipe fails `load_static_context` at launch; this
    /// test catches it before it ships.
    #[test]
    fn every_referenced_fragment_exists() {
        let Some(root) = context_root() else { return };
        let existing = all_fragments(&root);
        for recipe in ALL_RECIPES {
            for key in recipe.layers {
                assert!(
                    existing.contains(*key),
                    "{} references missing fragment {key:?}; have: {existing:?}",
                    recipe.name
                );
            }
        }
    }

    /// Catches fragments orphaned by a split or rename. A `cli/` fragment
    /// need not be in any prompt: it is also a noun's reference, which
    /// `tod_cli::doc_sync` pins to the binary and agents reach through help.
    /// `workspace/codebase` is compiled in by `codebase_rules` and attached
    /// by working directory, not by recipe.
    #[test]
    fn every_fragment_is_used_by_some_recipe() {
        let Some(root) = context_root() else { return };
        let used: BTreeSet<&str> = ALL_RECIPES
            .iter()
            .flat_map(|r| r.layers.iter().copied())
            .chain(SITUATIONAL_CLI.iter().copied())
            .chain(["workspace/codebase"])
            .collect();
        for key in all_fragments(&root)
            .into_iter()
            .filter(|k| !k.starts_with("cli/"))
        {
            assert!(
                used.contains(key.as_str()),
                "fragment {key:?} is not used by any recipe"
            );
        }
    }

    /// Behavioural policy lives in exactly one place per prompt. Loading two
    /// stances is how the (since removed) obligations chat ended up telling
    /// the agent both to confirm before editing and to edit without
    /// confirming.
    #[test]
    fn every_recipe_has_exactly_one_stance() {
        for recipe in ALL_RECIPES {
            let stances: Vec<_> = recipe
                .layers
                .iter()
                .filter(|k| k.starts_with("stance/"))
                .collect();
            assert_eq!(
                stances.len(),
                1,
                "{} must load exactly one stance fragment, got {stances:?}",
                recipe.name
            );
        }
    }

    /// A missing tool is the agent's to install, not the user's to hear
    /// about: the autonomous stance says so and names how, and does not list
    /// "a tool is missing" among the faults to report.
    #[test]
    fn autonomous_stance_has_agent_install_missing_tools() {
        let Some(root) = context_root() else { return };
        let text =
            std::fs::read_to_string(root.join("stance/autonomous-session.md")).unwrap();
        assert!(text.contains("A tool you lack, you install"));
        assert!(text.contains("install it
yourself"));
        assert!(text.contains("`apt-get`"));
        assert!(
            !text.contains("a tool is
missing"),
            "a missing tool must not be listed as a fault to report"
        );
    }

    /// `cli/intro` explains `--data-root` and the no-raw-SQL rule that every
    /// noun section assumes, so a noun without it is a fragment out of context.
    #[test]
    fn cli_nouns_are_never_loaded_without_the_intro() {
        for recipe in ALL_RECIPES {
            let has_noun = recipe
                .layers
                .iter()
                .any(|k| k.starts_with("cli/") && *k != "cli/intro");
            if has_noun {
                assert!(
                    recipe.layers.contains(&"cli/intro"),
                    "{} loads a cli/ noun without cli/intro",
                    recipe.name
                );
            }
        }
    }

    /// `tod-cli` syntax is documented once, under `cli/`. A surface doc that
    /// spells out a command drifts from the reference the moment the command
    /// changes.
    /// The review surface sweeps exactly tod's lenses (`tod_store::review::LENSES`,
    /// the list the coverage check reads), in order and by the slug the
    /// coverage record names, and the `review` noun's fragment lists them all.
    #[test]
    fn the_review_surface_sweeps_exactly_the_lenses_coverage_checks() {
        let Some(root) = context_root() else { return };
        let surface = std::fs::read_to_string(root.join("surface/review.md")).unwrap();
        let cli = std::fs::read_to_string(root.join("cli/review.md")).unwrap();
        let lenses = tod_store::review::LENSES;
        for (i, lens) in lenses.iter().enumerate() {
            let entry = format!("{}. **{}** (`{}`)", i + 1, lens.title, lens.slug);
            assert!(surface.contains(&entry), "surface/review.md lacks `{entry}`");
            assert!(cli.contains(&format!("`{}`", lens.slug)), "cli/review.md does not list `{}`", lens.slug);
        }
        let next = format!("\n{}. **", lenses.len() + 1);
        assert!(!surface.contains(&next), "surface/review.md lists a lens the coverage check does not know");
    }

    #[test]
    fn tod_cli_syntax_appears_only_under_cli() {
        let Some(root) = context_root() else { return };
        for key in all_fragments(&root) {
            if key.starts_with("cli/") {
                continue;
            }
            let text = std::fs::read_to_string(root.join(format!("{key}.md"))).unwrap();
            assert!(
                !text.contains("tod-cli --data-root"),
                "{key}.md spells out a tod-cli invocation; \
                 document it under cli/ and reference it by name instead"
            );
            // `<noun> <verb> --flag` is syntax too, with or without the binary.
            for line in text.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                for w in words.windows(3) {
                    let clean = |s: &str| s.trim_matches(|c: char| c == '`' || c == ',' || c == '.').to_string();
                    let (n, v, f) = (clean(w[0]), clean(w[1]), clean(w[2]));
                    let noun = matches!(
                        n.as_str(),
                        "plan" | "node" | "obligations" | "verdicts" | "decisions" | "tests" | "review" | "phase"
                            | "capabilities" | "lifecycle" | "content" | "pr" | "secrets"
                    );
                    assert!(
                        !(noun && v.chars().all(|c| c.is_ascii_lowercase()) && f.starts_with("--")),
                        "{key}.md spells out `{n} {v} {f}`; syntax lives under cli/, say it in prose"
                    );
                }
            }
        }
    }

    /// What an agent reads, it tends to write: a review that says "node" or
    /// "tod" in a pull request comment means nothing to the people reading it.
    /// Outside backticked commands and identifiers, the fragments call a
    /// unit of work a "task" and never name the app. `cli/` documents the
    /// literal `node` noun, `domain/outline.md` is where the two words are
    /// introduced, and `workspace/codebase.md` lists what not to write, so
    /// each is exempt from its half of this rule; anything else that really
    /// needs a word belongs in backticks.
    #[test]
    fn prose_says_task_and_never_names_the_app() {
        let Some(root) = context_root() else { return };
        let mut found = Vec::new();
        for key in all_fragments(&root) {
            let text = std::fs::read_to_string(root.join(format!("{key}.md"))).unwrap();
            let prose: String = text
                .split('`')
                .enumerate()
                .filter(|(i, _)| i % 2 == 0)
                .map(|(_, s)| s)
                .collect::<Vec<_>>()
                .join(" ");
            let allows_node = key.starts_with("cli/")
                || key == "domain/outline"
                || key == "workspace/codebase";
            for word in prose.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')) {
                let lower = word.to_lowercase();
                let bad = match lower.as_str() {
                    "node" | "nodes" => !allows_node,
                    "tod" => key != "domain/outline",
                    _ => false,
                };
                if bad {
                    found.push(format!("{key}.md: \"{word}\""));
                }
            }
        }
        assert!(
            found.is_empty(),
            "say \"task\" (or \"the app\") in prose, or put a command in backticks: {found:#?}"
        );
    }

    /// Seen live (ENG-3095, gap 128): verification asked the user whether two
    /// agent obligations ("recorded in the task details", "function X not
    /// changed") may be code-only, and triage escalated it, a rubber stamp.
    /// An agent's own obligation is disputed to the phase that wrote it.
    #[test]
    fn code_only_questions_about_agent_obligations_are_disputes_not_requests() {
        let verify = include_str!("../../tod/media/context/surface/verify.md");
        assert!(verify.contains("disputed, not asked about"));
        assert!(verify.contains("Never `decisions ask`"));
        let triage = include_str!("../../tod/media/context/surface/triage.md");
        assert!(triage.contains("marked code-only"), "triage must route code-only questions to a dispute");
        let proposed = include_str!("../../../assets/process/agents/state/proposed.md");
        assert!(proposed.contains("Code-only is set when you write it"));
        let cli = include_str!("../../tod/media/context/cli/obligations.md");
        assert!(cli.contains("phase agent that wrote it"));
    }

    /// Seen live (ENG-2552, ENG-3129, ENG-2594): steps handed back as `access`
    /// that only a later phase or CI could take, and a released agent that
    /// ended its turn "to resume when the deploy reports", which nothing wakes.
    #[test]
    fn prompts_place_post_merge_steps_in_later_phases_and_wait_inside_the_turn() {
        let implement = include_str!("../../tod/media/context/surface/implement.md");
        assert!(implement.contains("is in the wrong phase"), "implement.md must tell the agent to move a post-merge step");
        assert!(implement.contains("to the `merged` (or `released`) phase"));
        assert!(implement.contains("mark it `implemented`"), "a CI-only step must end as implemented so the plan can finish");
        assert!(implement.contains("`pr_draft`"));
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("assets").join("process");
        if root.is_dir() {
            let released = std::fs::read_to_string(root.join("agents/state/released.md")).unwrap();
            assert!(released.contains("is never a question for the user: wait for it yourself, inside this turn"));
            for named in ["the pull request's or `main`'s CI", "the release's deploy", "gh run watch", "background watcher"] {
                assert!(released.contains(named), "released.md must name {named}");
            }
            assert!(released.contains("no_progress"));
        }
    }

    /// The same rule over `assets/process/`. The interview role docs (and the
    /// since-removed ones for the old spec-writing agent) carried their own command table, abbreviated and already
    /// drifted from the binary (the interview one omitted `obligations add
    /// --phase`, which is required). They now point at the `cli/` fragments
    /// their recipes load.
    ///
    /// A fenced block is the tell: prose may still say "change them with
    /// `tod-cli plan`".
    #[test]
    fn process_docs_do_not_carry_their_own_command_tables() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets")
            .join("process");
        if !root.is_dir() {
            return;
        }
        let nouns = [
            "node ",
            "obligations ",
            "plan ",
            "content ",
            "questions ",
            "memory ",
            "interview ",
            "visual-design ",
            "changeset ",
            "review ",
            "verdicts ",
            "incoming ",
        ];
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let mut fenced = false;
                for line in text.lines() {
                    if line.trim_start().starts_with("```") {
                        fenced = !fenced;
                        continue;
                    }
                    if !fenced {
                        continue;
                    }
                    assert!(
                        !nouns.iter().any(|n| line.starts_with(n)),
                        "{} has a tod-cli command table ({line:?}); \
                         the cli/ fragments are the one reference — point at them",
                        path.display()
                    );
                }
            }
        }
    }

    /// A recipe whose obligations note points at the tags' context must
    /// render it right after, or it would claim "not the tags' context
    /// below" with nothing below it. (The incoming-changes check renders a
    /// node's own obligations with no tag context on purpose, and its
    /// note says nothing about one.)
    #[test]
    fn own_obligations_are_always_followed_by_tag_context() {
        for recipe in ALL_RECIPES {
            let obligations = recipe.blocks.iter().position(|b| {
                matches!(b, DynamicBlock::NodeObligations { note } if note.contains("tags' context"))
            });
            let Some(idx) = obligations else { continue };
            let tags = recipe
                .blocks
                .iter()
                .position(|b| *b == DynamicBlock::TagContext);
            assert_eq!(
                tags,
                Some(idx + 1),
                "{} must render TagContext directly after NodeObligations",
                recipe.name
            );
        }
    }

    /// How long a block's text stays the same for sessions on a node, as a
    /// rank: a lower one is identical for more sessions. Exhaustive on purpose,
    /// so a new block must be placed.
    fn stability(block: &DynamicBlock) -> u8 {
        match block {
            // The same for every session on this machine and node.
            DynamicBlock::Databases | DynamicBlock::WorkingDirectory | DynamicBlock::DataRoot => 0,
            // The same until the node is moved or retitled.
            DynamicBlock::Node
            | DynamicBlock::NodeProcessFields
            | DynamicBlock::Focus
            | DynamicBlock::Environment
            | DynamicBlock::Workspace => 1,
            // The same until the user edits them.
            DynamicBlock::SelectedObligation { .. }
            | DynamicBlock::NodeObligations { .. }
            | DynamicBlock::TagContext => 2,
            // The same for a phase until the configuration changes.
            DynamicBlock::ConfiguredSkills => 3,
            // Changes as the work goes on.
            DynamicBlock::Plan => 4,
            // Changes every round.
            DynamicBlock::PullRequests
            | DynamicBlock::ObligationVerdicts
            | DynamicBlock::ReviewFindings
            | DynamicBlock::WorkHistory
            | DynamicBlock::IncomingChanges
            | DynamicBlock::GuidanceSelection
            | DynamicBlock::QuickFixTarget
            | DynamicBlock::SmallReviewDiff
            | DynamicBlock::IncidentSamples
            | DynamicBlock::TagChange
            | DynamicBlock::ShepherdStall
            | DynamicBlock::TriageRequest
            | DynamicBlock::ProcessReviewLessons
            | DynamicBlock::AttributionEvidence
            | DynamicBlock::EfficiencyTranscript
            | DynamicBlock::VisualDesign => 5,
        }
    }

    /// The prompt cache holds a prefix only while it is byte-identical, so
    /// every recipe orders its blocks from what is the same for every session
    /// on a node to what changes each round (`doc/lifecycle/cache-measurement.md`).
    #[test]
    fn blocks_run_from_stable_to_volatile() {
        for recipe in ALL_RECIPES {
            let ranks: Vec<u8> = recipe.blocks.iter().map(stability).collect();
            assert!(
                ranks.windows(2).all(|w| w[0] <= w[1]),
                "{}: blocks must run stable to volatile, got ranks {ranks:?}",
                recipe.name
            );
        }
    }

    /// A surface that tells the agent to pass `--data-root` to `tod-cli` but
    /// never says what it is sends it looking for the value.
    ///
    /// Recipes with no blocks render their dynamic half elsewhere (the
    /// interview snapshots, which emit their own `Data root:` line) and are out of scope here.
    #[test]
    fn recipes_that_load_cli_fragments_render_the_data_root() {
        for recipe in ALL_RECIPES {
            if recipe.blocks.is_empty() || !recipe.layers.iter().any(|k| k.starts_with("cli/")) {
                continue;
            }
            assert!(
                recipe.blocks.contains(&DynamicBlock::DataRoot),
                "{} documents tod-cli but never renders the data root",
                recipe.name
            );
        }
    }

    /// A node sent back after its pull request was opened is still about it,
    /// so every surface that works on a node or a focus is shown its links.
    #[test]
    fn every_node_surface_renders_the_linked_pull_requests() {
        for recipe in ALL_RECIPES {
            let on_a_node = recipe.blocks.contains(&DynamicBlock::Node)
                || recipe.blocks.contains(&DynamicBlock::Focus);
            if !on_a_node {
                continue;
            }
            assert!(
                recipe.blocks.contains(&DynamicBlock::PullRequests),
                "{} works on a node but never renders its pull requests",
                recipe.name
            );
        }
    }

    /// The visual-design protocol's recipe: its own mockup command, the
    /// obligation and change-set nouns, and nothing about plans or lifecycle.
    #[test]
    fn the_visual_design_recipe_has_its_cli_nouns_and_no_plan_or_lifecycle() {
        for layer in ["cli/visual-design", "cli/obligations", "cli/changeset"] {
            assert!(VISUAL_DESIGN.layers.contains(&layer), "{layer}");
        }
        for layer in VISUAL_DESIGN.layers {
            assert!(
                !layer.contains("plan") && !layer.contains("lifecycle"),
                "{layer}"
            );
        }
        assert!(VISUAL_DESIGN.blocks.contains(&DynamicBlock::VisualDesign));
        assert!(ALL_RECIPES.iter().any(|r| r.name == VISUAL_DESIGN.name));
    }

    /// `tod-cli db` is described to an agent only where the user has set up a
    /// database for it, and the block names which.
    #[test]
    fn db_is_mentioned_only_when_databases_are_declared() {
        let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("tod").join("media");
        let paths = MediaPaths::from_media_root(media).unwrap();
        let dir = tod_test_util::scratch_dir(format!("tod-recipe-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let build = |root: &std::path::Path| {
            let ctx = DynamicContext { data_root: Some(root), cloud_sandbox: true, ..Default::default() };
            build_message(&paths, &IMPLEMENT_SESSION, None, &ctx, "").unwrap()
        };
        let without = build(&dir);
        assert!(!without.contains("db psql <NAME>") && !without.contains("## Databases"));
        std::fs::write(
            dir.join(crate::databases_context::FILE),
            r#"[{"name":"prod","dbname":"monolith","user":"u@x"}]"#,
        )
        .unwrap();
        let with = build(&dir);
        assert!(with.contains("## Databases") && with.contains("`prod`: database `monolith`"));
        assert!(with.contains("db psql <NAME>"), "the how-to comes with it");
    }

    /// Cloud prompts show the discovery command and configured services.
    /// Local prompts show project tooling even when services are configured.
    #[test]
    fn access_is_described_only_when_services_are_declared() {
        let media = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("tod").join("media");
        let paths = MediaPaths::from_media_root(media).unwrap();
        let dir = tod_test_util::scratch_dir(format!("tod-recipe-access-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let build = |recipe, cloud_sandbox| {
            let ctx = DynamicContext { data_root: Some(&dir), cloud_sandbox, ..Default::default() };
            build_message(&paths, recipe, None, &ctx, "").unwrap()
        };
        let without = build(&IMPLEMENT_SESSION, true);
        assert!(!without.contains("## Brokered access"), "no services, no block");
        assert!(without.contains("tod-cli access list"), "the intro still points at it");
        std::fs::write(
            dir.join(crate::access_context::FILE),
            r#"[{"name":"hatchet-prod","kind":"hatchet","actions":["runs-list","run-get"]}]"#,
        )
        .unwrap();
        let with = build(&IMPLEMENT_SESSION, true);
        assert!(with.contains("## Brokered access") && with.contains("`hatchet-prod` (hatchet): runs-list, run-get"));
        assert!(with.contains("access call <SERVICE> <ACTION>"), "the how-to comes with it");
        for recipe in [&PHASE, &VERIFY_SESSION] {
            let local = build(recipe, false);
            assert!(local.contains("db-query"));
            assert!(!local.contains("tod-cli access list") && !local.contains("hatchet-prod"));
        }
    }

    #[test]
    fn opening_parts_distinguish_portable_guidance_from_live_data() {
        let dir = tod_test_util::scratch_dir("context-manifest");
        let media = dir.join("media");
        std::fs::create_dir_all(media.join("context")).unwrap();
        let fragment = media.join("context/prompt.md");
        std::fs::write(&fragment, "Find the requirement.\n").unwrap();
        let media = MediaPaths::from_media_root(media).unwrap();
        let recipe = ContextRecipe {
            name: "test recipe",
            layers: &["prompt"],
            blocks: &[DynamicBlock::ConfiguredSkills, DynamicBlock::WorkingDirectory],
            situational: false,
        };
        let mut skills = OpeningContext::default();
        skills.push(PartKind::Skill, "test skill", "\nRead the checklist.\n");
        let first = build_message(
            &media,
            &recipe,
            Some("  Do the work.  "),
            &DynamicContext {
                working_dir: Some(std::path::Path::new("/repo")),
                skill_parts: Some(&skills),
                ..Default::default()
            },
            "",
        ).unwrap();
        assert_eq!(
            &*first,
            "Find the requirement.\n\n---\n\nDo the work.\n\n---\n\n# Current context\n\n\nRead the checklist.\n**Working directory:** `/repo`\n\nAll code work happens here.\n\n",
        );
        let parts = first.parts();
        assert_eq!(parts.iter().map(|part| (part.kind, part.name.as_str())).collect::<Vec<_>>(), [
            (PartKind::Fragment, "prompt"),
            (PartKind::RoleDoc, "test recipe"),
            (PartKind::Dynamic, "heading"),
            (PartKind::Skill, "test skill"),
            (PartKind::Dynamic, "working_directory"),
        ]);
        assert!(parts[0].hash.is_some());
        assert!(parts[3].grown_guidance);
        assert!(parts[4].hash.is_none());
        assert!(parts[4].tokens > 0);
    }
}
