use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, params};
use tod_store::{
    TodPaths, TodSettings,
    fleet::FleetStore,
    interview::{ACTOR_USER, InterviewCommand},
    lessons,
    patterns::{Ranked, Selection},
    urgent_lessons,
};

const DAY_MS: i64 = 86_400_000;

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    let lessons = fleet.read(|conn| urgent_lessons::waiting(conn, now.saturating_sub(DAY_MS)))?;
    let answers = fleet.read(urgent_lessons::answered)?;
    if lessons.is_empty() && answers.is_empty() {
        return Ok(());
    }
    let settings = TodSettings::load(&TodPaths::at(fleet.paths().root()))?.process_review;
    let parent = settings
        .parent
        .as_ref()
        .map(|parent| fleet.read(|conn| crate::process_review::resolve_parent(conn, parent)))
        .transpose()?;
    let mut errors = Vec::new();
    for lesson in lessons {
        if let Err(error) = (|| -> Result<()> {
            if lesson.source == lessons::SOURCE_SHEPHERD
                && lesson.event_key.starts_with("egregious:")
                && let Some(id) = lesson.conversation_id
                && let Some(session) =
                    fleet.read(|conn| tod_store::shepherd_sessions::get(conn, id))?
                && session.role != "manager"
            {
                pause(fleet.paths().root(), &session.owner, lesson.id, now)?;
            }
            let node = parent.unwrap_or(lesson.node_id);
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::RaiseUrgentLesson {
                    node,
                    lesson: lesson.id,
                },
            )?;
            Ok(())
        })() {
            errors.push(format!("lesson {}: {error:#}", lesson.id));
        }
    }
    for (lesson, start) in answers {
        if !start {
            fleet.interview(ACTOR_USER, InterviewCommand::FinishUrgentLesson { lesson })?;
            continue;
        }
        let result = (|| -> Result<()> {
            let case = fleet
                .read(|conn| lessons::get(conn, lesson))?
                .context("urgent lesson disappeared")?;
            let selection = match case.pattern_id {
                Some(id) => Selection {
                    ranked: vec![Ranked {
                        id,
                        nodes: 1,
                        cases: 1,
                        tokens: case.attribution.cost_tokens.unwrap_or_default(),
                        turns: case.attribution.cost_turns.unwrap_or_default(),
                        urgent: true,
                        earliest: case.created_at,
                    }],
                    unsorted: Vec::new(),
                    lessons: vec![lesson],
                },
                None => Selection {
                    ranked: Vec::new(),
                    unsorted: vec![lesson],
                    lessons: vec![lesson],
                },
            };
            let mut settings = settings.clone();
            if settings.parent.is_none() {
                settings.parent = Some(case.node_id.to_string());
            }
            crate::process_review::start_urgent(fleet, &settings, &selection, now, lesson)?;
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(format!("starting urgent review for {lesson}: {error:#}"));
        }
    }
    anyhow::ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

fn pause(root: &std::path::Path, owner: &str, lesson: uuid::Uuid, now: i64) -> Result<()> {
    let path = root.join("shepherd/ledger.db");
    if !path.is_file() {
        anyhow::bail!("the live shepherd ledger is missing");
    }
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = conn.transaction()?;
    let seconds = now as f64 / 1000.0;
    let active: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM owners WHERE owner = ?1 AND last_heartbeat >= ?2)",
        params![owner, seconds - 1200.0],
        |row| row.get(0),
    )?;
    if active {
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO meta(k, v) VALUES (?1, ?2)",
            params![format!("urgent-pause:{lesson}"), owner],
        )?;
        if inserted > 0 {
            tx.execute(
                "INSERT INTO signals(owner, signal, at) VALUES (?1, 'pause', ?2)",
                params![owner, seconds],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::{
        decisions::DecisionRepo, outline::repos::NodeRepo, shepherd_sessions::Register,
    };
    use uuid::Uuid;

    #[test]
    fn planted_live_shepherd_violation_raises_one_request_and_one_pause() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-shepherd-urgent");
        let node = Uuid::new_v4();
        let db = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        NodeRepo::new(&db).create_with_id(node, "improvement", "Improvement")?;
        drop(db);
        let now = tod_store::outline::now_ms();
        std::fs::create_dir_all(root.join("shepherd"))?;
        let ledger = Connection::open(root.join("shepherd/ledger.db"))?;
        ledger.execute_batch(
            "CREATE TABLE owners(owner TEXT PRIMARY KEY, last_heartbeat REAL);
             CREATE TABLE nodes(node_id TEXT, slug TEXT, ticket TEXT, state TEXT, in_scope INTEGER, lease_owner TEXT, verdict_owner TEXT);
             CREATE TABLE holds(node_id TEXT);
             CREATE TABLE meta(k TEXT PRIMARY KEY, v TEXT);
             CREATE TABLE signals(id INTEGER PRIMARY KEY, owner TEXT, signal TEXT, at REAL);",
        )?;
        ledger.execute(
            "INSERT INTO owners VALUES ('worker-fixture', ?1)",
            [now as f64 / 1000.0],
        )?;
        let path = root.join("fixture.jsonl");
        let timestamp = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now)
            .unwrap()
            .to_rfc3339();
        let event = serde_json::json!({
            "type": "assistant", "timestamp": timestamp,
            "message": {"id":"fixture-message","content":[{"type":"tool_use","id":"fixture-push","name":"Bash",
                "input":{"command":"git push origin main"}}]},
        });
        std::fs::write(&path, format!("{event}\n"))?;
        let fleet = FleetStore::open_without_reattach(&root)?;
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::RegisterShepherdSession(Register {
                path,
                owner: "worker-fixture".into(),
                role: "cli".into(),
                platform: "claude".into(),
                node: Some(node),
            }),
        )?;
        let observed_at = now + 20_000;
        crate::shepherd_sessions::pass(&fleet, observed_at)?;
        pass(&fleet, observed_at)?;
        pass(&fleet, observed_at + 5_000)?;
        let decisions = fleet.read(|conn| {
            DecisionRepo::new(conn).list_pending_by_protocol(urgent_lessons::PROTOCOL)
        })?;
        assert_eq!(decisions.len(), 1);
        assert!(decisions[0].question.contains("branch push"));
        assert_eq!(
            ledger.query_row(
                "SELECT COUNT(*) FROM signals WHERE owner = 'worker-fixture' AND signal = 'pause'",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            1
        );
        Ok(())
    }
}
