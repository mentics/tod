//! Driven mode vs user mode for the GPUI app. The state machine is shared
//! with the ZGX app and lives in `tod_core::driver_mode`; this file only
//! classifies this app's socket commands.

use super::commands::Command;
pub use tod_core::driver_mode::*;

/// A new `Command` variant is an [`Kind::Input`] until someone says otherwise:
/// the safe mistake is a command that waits, not one that runs on the
/// user's view.
pub fn classify(command: &Command) -> Kind {
    match command {
        Command::Shot { .. } | Command::Shot2 { .. } => Kind::Shot,
        Command::Sync | Command::Mode | Command::Size => Kind::Read,
        Command::TestUser(_) => Kind::Seam,
        Command::Quit
        | Command::Close
        | Command::Transcripts(_)
        | Command::AgentPlatform(_) => Kind::Other,
        Command::Tree(_) | Command::WaitFor { .. } | Command::Coverage { .. } => Kind::Observe,
        Command::Act { .. } => Kind::Input,
        _ => Kind::Input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_classified() {
        use super::super::commands::parse_line;
        let kind = |line: &str| classify(&parse_line(line).unwrap());
        for line in [
            "key a", "text hi", "click 1 2", "rclick 1 2", "scroll 1 2 3 4", "drag 1 2 3 4",
            "press 1 2", "moveto 1 2", "release 1 2", "resize 800 600",
        ] {
            assert_eq!(kind(line), Kind::Input, "{line}");
        }
        assert_eq!(kind("shot /tmp/x.png"), Kind::Shot);
        assert_eq!(kind("shot2 /tmp/x.png"), Kind::Shot);
        for line in ["sync", "mode", "size"] {
            assert_eq!(kind(line), Kind::Read, "{line}");
        }
        for line in ["quit", "close", "transcripts status", "agent-platform get"] {
            assert_eq!(kind(line), Kind::Other, "{line}");
        }
    }

    #[test]
    fn the_test_user_seam_is_neither_agent_input_nor_a_read() {
        use super::super::commands::parse_line;
        for line in ["test-user move 1 2", "test-user click 1 2", "test-user key a", "test-user resize 900 600", "test-user leave", "test-user blur", "test-user focus", "test-user peek"] {
            assert_eq!(classify(&parse_line(line).unwrap()), Kind::Seam, "{line}");
        }
    }

    #[test]
    fn polling_mode_does_not_keep_the_agent_driving() {
        use super::super::commands::parse_line;
        fn driven() -> Machine {
            let mut m = Machine::new(Config::default());
            let t = m.begin_input(0);
            assert_eq!(m.poll(t, 0), Poll::Run);
            m
        }
        let mut m = driven();
        // The client reads `mode` every 10s, as the shepherd does; the gate
        // notes a command only when its kind counts as activity.
        let mut effect = None;
        let mut t = 10_000;
        while t <= 300_000 && effect.is_none() {
            let kind = classify(&parse_line("mode").unwrap());
            if counts_as_activity(kind) {
                m.note_command(t);
            }
            effect = m.tick(t);
            t += 10_000;
        }
        assert_eq!(effect, Some(Effect::EnterIdle));
        assert_eq!(m.mode(), Mode::Idle);
        for line in ["sync", "size", "shot /x.png"] {
            assert!(!counts_as_activity(classify(&parse_line(line).unwrap())), "{line}");
        }
        for line in ["quit", "key a", "act button:Go"] {
            assert!(counts_as_activity(classify(&parse_line(line).unwrap())), "{line}");
        }
        for line in ["tree", "wait-for button:Go", "coverage"] {
            assert_eq!(classify(&parse_line(line).unwrap()), Kind::Observe, "{line}");
            assert!(!counts_as_activity(Kind::Observe), "{line}");
        }
        assert_eq!(classify(&parse_line("act button:Go").unwrap()), Kind::Input);
    }
}
