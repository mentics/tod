//! Where a task waits (`doc/redesign/supervision.md`, CON-SUPERVISE-01): with
//! the shepherd when it is **stalled**, with the user when only they can do the
//! next step (**ready for you**), or with neither. Every view reads this; no
//! panel works it out for itself.
//!
//! It is a reading of [`next_actor`](crate::next_actor), never a second
//! derivation, so the two cannot disagree:
//!
//! | Who is next | Here |
//! |---|---|
//! | `Working` (a live lease) | neither: something is on it |
//! | `Done` | neither |
//! | `You`: a request or a permission, even if the run also ended | for you |
//! | `You`: the run failed | stalled |
//! | `You`: the run stopped (budget, no progress, an agent stuck) | stalled |
//! | `You`: not started (work remains, nothing runs, asks or waits) | stalled |
//! | `You`: paused by the user | neither: the user is holding it |
//! | `Others`: a draft waiting to be marked ready or given a reviewer, every prerequisite met | for you: a ready draft |
//! | `Others`: anything else (a review, checks, a bot, a merge, a release, a prerequisite) | neither |
//!
//! A draft is ready (CON-DRAFT-READY-01) only when tod's `pr_draft` phase has
//! nothing left for an agent and nothing left to wait for: it then records the
//! one wait a person can end ([`WaitKind::ReadyForReview`]). Until then the
//! draft is agent work, and stalled when its run has ended. A user's deferral
//! changes neither answer: it only hides a task from the user's list.

use crate::next_actor::{NextActor, NodeStanding, WaitKind, YouReason};

/// Where a task waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Supervision {
    /// An agent could do the next step and nothing is working on it.
    Stalled(Stall),
    /// Only the user can do the next step.
    ForYou(ForYou),
    /// Something is working on it, it is someone else's turn, the user is
    /// holding it, or it is done.
    Neither,
}

/// Why a task is stalled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stall {
    Failed { error: String },
    Stopped { reason: String },
    NotStarted,
}

/// What only the user can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForYou {
    /// Open requests: decisions and handed-back steps.
    Requests { count: usize },
    /// A permission an agent asked for.
    Permission { title: String },
    /// A draft that is ready: mark it ready for review, with a reviewer.
    DraftReady { detail: Option<String> },
}

impl Supervision {
    /// Where `standing` waits.
    pub fn of(standing: &NodeStanding) -> Self {
        match &standing.actor {
            NextActor::Working { .. } | NextActor::Done => Self::Neither,
            NextActor::You { why, .. } => match why {
                YouReason::Request { count, .. } => Self::ForYou(ForYou::Requests { count: *count }),
                YouReason::Permission { title, .. } => Self::ForYou(ForYou::Permission { title: title.clone() }),
                YouReason::Failed { error } => Self::Stalled(Stall::Failed { error: error.clone() }),
                YouReason::Stopped { reason } => Self::Stalled(Stall::Stopped { reason: reason.clone() }),
                YouReason::NotStarted => Self::Stalled(Stall::NotStarted),
                YouReason::Paused => Self::Neither,
            },
            NextActor::Others { wait }
                if wait.kind == WaitKind::ReadyForReview && standing.dependency_detail.is_none() =>
            {
                Self::ForYou(ForYou::DraftReady { detail: wait.detail.clone() })
            }
            NextActor::Others { .. } => Self::Neither,
        }
    }

    pub fn is_stalled(&self) -> bool {
        matches!(self, Self::Stalled(_))
    }

    pub fn is_for_you(&self) -> bool {
        matches!(self, Self::ForYou(_))
    }

    /// The status a collection shows and filters on: `Stalled`, `Ready for you`
    /// (a ready draft), or `None` where the standing's own status stands.
    pub fn status(&self) -> Option<&'static str> {
        match self {
            Self::Stalled(_) => Some(STALLED),
            Self::ForYou(ForYou::DraftReady { .. }) => Some(READY_FOR_YOU),
            Self::ForYou(_) | Self::Neither => None,
        }
    }
}

/// The task status of a stalled task.
pub const STALLED: &str = "Stalled";
/// The task status of a draft that is ready for the user.
pub const READY_FOR_YOU: &str = "Ready for you";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::next_actor::{ExternalWait, Work};

    fn standing(actor: NextActor) -> NodeStanding {
        NodeStanding { node_id: uuid::Uuid::nil(), actor, deferred: None, dependency_detail: None }
    }

    fn you(why: YouReason) -> NodeStanding {
        standing(NextActor::You { why, since: 0 })
    }

    fn others(kind: WaitKind) -> NodeStanding {
        standing(NextActor::Others {
            wait: ExternalWait {
                kind,
                who: None,
                detail: Some("draft".into()),
                since: 0,
                next_check_ms: None,
                overdue: false,
                retry: None,
            },
        })
    }

    #[test]
    fn each_case_waits_in_one_place() {
        let working = standing(NextActor::Working { what: Work::Runner, since: 0 });
        assert_eq!(Supervision::of(&working), Supervision::Neither);
        assert_eq!(Supervision::of(&standing(NextActor::Done)), Supervision::Neither);
        assert!(Supervision::of(&you(YouReason::Failed { error: "x".into() })).is_stalled());
        assert!(Supervision::of(&you(YouReason::Stopped { reason: "x".into() })).is_stalled());
        assert!(Supervision::of(&you(YouReason::NotStarted)).is_stalled());
        assert_eq!(Supervision::of(&you(YouReason::Paused)), Supervision::Neither);
        assert!(Supervision::of(&you(YouReason::Request { count: 2, ended: None })).is_for_you());
        for kind in [WaitKind::HumanReview, WaitKind::BotReview, WaitKind::Checks, WaitKind::Merge, WaitKind::Release, WaitKind::Other] {
            assert_eq!(Supervision::of(&others(kind)), Supervision::Neither, "{kind:?}");
        }
    }

    #[test]
    fn a_request_on_an_ended_run_is_the_users_not_the_shepherds() {
        let ended = Some(Box::new(YouReason::Failed { error: "x".into() }));
        let s = Supervision::of(&you(YouReason::Request { count: 1, ended }));
        assert!(s.is_for_you() && !s.is_stalled());
    }

    #[test]
    fn a_ready_draft_is_for_you_only_with_its_prerequisites_met() {
        let ready = others(WaitKind::ReadyForReview);
        assert_eq!(Supervision::of(&ready).status(), Some(READY_FOR_YOU));
        let mut blocked = ready;
        blocked.dependency_detail = Some("waits on another task's release".into());
        assert_eq!(Supervision::of(&blocked), Supervision::Neither);
    }

    #[test]
    fn the_ready_wait_is_known_by_its_spec() {
        assert_eq!(WaitKind::from_spec("github:pr:12:ready_for_review"), WaitKind::ReadyForReview);
        assert_eq!(WaitKind::from_spec("github:pr:12:review_requested"), WaitKind::ReadyForReview);
        assert_eq!(WaitKind::from_spec("github:pr:12:review"), WaitKind::HumanReview);
    }
}
