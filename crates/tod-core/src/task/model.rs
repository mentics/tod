//! The lifecycle states in order.

pub fn lifecycle_rank(lifecycle: &str) -> usize {
    match lifecycle {
        "proposed" => 0,
        "design" => 1,
        "planning" => 2,
        "ready" => 3,
        "active" => 4,
        "verifying" => 5,
        "review" => 6,
        "pr" => 7,
        "pr_draft" => 8,
        "pr_review" => 9,
        "approved" => 10,
        "merged" => 11,
        "released" => 12,
        "learn" => 13,
        "done" => 14,
        _ => 99,
    }
}

/// Ordered lifecycle states, indexed by `lifecycle_rank`.
pub const LIFECYCLE_STATES: [&str; 15] = [
    "proposed",
    "design",
    "planning",
    "ready",
    "active",
    "verifying",
    "review",
    "pr",
    "pr_draft",
    "pr_review",
    "approved",
    "merged",
    "released",
    "learn",
    "done",
];

/// The state one step ahead of `lifecycle` in `LIFECYCLE_STATES`, if any.
/// Returns `None` for the last state or an unrecognized one.
pub fn next_lifecycle(lifecycle: &str) -> Option<&'static str> {
    crate::lifecycle::flow::next_phase(lifecycle).map(|phase| phase.id)
}

/// The state one step behind `lifecycle` in `LIFECYCLE_STATES`, if any.
/// Returns `None` for the first state or an unrecognized one.
pub fn previous_lifecycle(lifecycle: &str) -> Option<&'static str> {
    let rank = lifecycle_rank(lifecycle);
    if rank == 0 || rank >= LIFECYCLE_STATES.len() {
        return None;
    }
    LIFECYCLE_STATES.get(rank - 1).copied()
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn next_lifecycle_advances_through_known_states() {
        assert_eq!(next_lifecycle("proposed"), Some("design"));
        assert_eq!(next_lifecycle("learn"), Some("done"));
    }

    #[test]
    fn store_settings_accept_every_lifecycle_state() {
        assert_eq!(tod_store::settings::VALID_LIFECYCLE_STATES, LIFECYCLE_STATES);
    }

    #[test]
    fn next_lifecycle_none_at_end_or_unknown() {
        assert_eq!(next_lifecycle("done"), None);
        assert_eq!(next_lifecycle("bogus"), None);
    }

    #[test]
    fn previous_lifecycle_steps_back_through_known_states() {
        assert_eq!(previous_lifecycle("planning"), Some("design"));
        assert_eq!(previous_lifecycle("done"), Some("learn"));
    }

    #[test]
    fn previous_lifecycle_none_at_start_or_unknown() {
        assert_eq!(previous_lifecycle("proposed"), None);
        assert_eq!(previous_lifecycle("bogus"), None);
    }
}
