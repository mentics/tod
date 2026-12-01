use super::*;
use crate::fleet::schema;
use crate::outline::repos::NodeRepo;
use crate::run_state::{Draft, Phase, set};

const H: i64 = HOUR_MS;

fn setup() -> (std::path::PathBuf, Connection, Uuid) {
    let dir = tod_test_util::scratch_dir(format!("tod-quota-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
    let id = Uuid::new_v4();
    NodeRepo::new(&conn).create_with_id(id, "n", "n").unwrap();
    (dir, conn, id)
}

fn draft(phase: Phase, text: &str) -> Draft {
    Draft { phase, reason_kind: "failed".into(), reason_text: text.into(), resumable_by: "you".into() }
}

#[test]
fn classify_keeps_only_normalised_fields() {
    let s = classify("Claude usage limit reached|5000000000000", 0).unwrap();
    assert_eq!((s.provider, s.window, s.reset_at_ms, s.estimated), ("claude", "unknown", 5_000_000_000_000, false));
    let w = classify("You've hit your weekly limit for OpenAI Codex", 10 * H).unwrap();
    assert_eq!((w.provider, w.window, w.estimated), ("openai", "weekly", true));
    assert_eq!(w.reset_at_ms, 10 * H + 7 * 24 * H);
    assert!(classify("tests failed", 0).is_none());
}

#[test]
fn a_run_left_stopped_past_its_reset_is_counted_and_a_resume_records_how_long() {
    let (_d, conn, node) = setup();
    // The reset is a real epoch time, so use it as the clock's base.
    let base = 2_000_000_000_000i64;
    let reset = base + 10 * H;
    let text = format!("Claude usage limit reached|{reset}");
    set(&conn, node, &draft(Phase::Stopped, &text), "local", base).unwrap();
    // Before the reset: open, not yet overdue.
    let s = stats(&conn, 0, base + 5 * H).unwrap();
    assert_eq!((s.open_before_reset, s.open_past_reset.len()), (1, 0));
    // Two hours past the reset and still stopped: it shows, normalised.
    let s = stats(&conn, 0, reset + 2 * H).unwrap();
    assert_eq!(s.open_past_reset.len(), 1);
    assert_eq!(s.open_past_reset[0].past_reset_ms, 2 * H);
    assert_eq!(s.open_past_reset[0].provider, "claude");
    // The same stop written again is still one row.
    set(&conn, node, &draft(Phase::Stopped, &format!("{text} ")), "local", reset + 3 * H).unwrap();
    assert_eq!(stats(&conn, 0, reset + 3 * H).unwrap().by_window["claude/unknown"], 1);
    // Resumed five hours past the reset.
    set(&conn, node, &draft(Phase::Working, "working"), "local", reset + 5 * H).unwrap();
    let s = stats(&conn, 0, reset + 6 * H).unwrap();
    assert!(s.open_past_reset.is_empty());
    assert_eq!((s.closed_past_reset, s.closed_past_reset_max_ms), (1, 5 * H));
}

#[test]
fn the_sweep_finds_a_stop_that_arrived_by_sync_and_closes_it_on_resume() {
    let (_d, conn, node) = setup();
    // As a synced row: written to the table without passing through `set`.
    conn.execute(
        "INSERT INTO run_state (node_id, phase, reason_kind, reason_text, since, resumable_by, updated_at, writer)
         VALUES (?1, 'stopped', 'failed', 'hit your weekly limit (Claude)', ?2, 'you', ?2, 'supervisor')",
        params![uuid_to_blob(node), 10 * H],
    )
    .unwrap();
    sweep(&conn, 11 * H).unwrap();
    let s = stats(&conn, 0, 8 * 24 * H).unwrap();
    assert_eq!(s.open_past_reset.len(), 1);
    assert!(s.open_past_reset[0].estimated);
    conn.execute("UPDATE run_state SET phase = 'working', reason_text = 'x'", []).unwrap();
    sweep(&conn, 9 * 24 * H).unwrap();
    assert_eq!(stats(&conn, 0, 9 * 24 * H).unwrap().closed_past_reset, 1);
}

#[test]
fn lessons_stats_render_over_a_read_only_connection_with_and_without_rows() {
    let (dir, conn, node) = setup();
    let reader = schema::open_read_connection(&dir.join("tod.db")).unwrap();
    // A migrated database with no quota stops: the read-only command works.
    let text = crate::lesson_stats::compute(&reader, Some(0)).unwrap().render();
    assert!(text.contains("Provider usage-limit stops in the window: none"), "{text}");
    // With a stop still open past its reset.
    // A real past time: `compute` reads the actual clock.
    let base = 1_700_000_000_000i64;
    let reason = format!("Claude usage limit reached|{}", base + H);
    set(&conn, node, &draft(Phase::Stopped, &reason), "local", base).unwrap();
    let rendered = crate::lesson_stats::compute(&reader, Some(0)).unwrap().render();
    assert!(rendered.contains("claude/unknown 1"), "{rendered}");
    assert!(rendered.contains("past its reset"), "{rendered}");
}

#[test]
fn a_bare_acp_error_does_not_guess_a_provider() {
    let s = classify("ACP error: you've hit your weekly limit", 0).unwrap();
    assert_eq!(s.provider, "unknown");
}
