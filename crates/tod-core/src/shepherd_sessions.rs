//! Read the live transcript registrations and hand profiles to the store.

use std::path::Path;

use anyhow::{Context, Result};
use tod_agent::SessionRead;
use tod_store::{
    fleet::FleetStore,
    interview::{ACTOR_USER, InterviewCommand},
    session_profiles::Observation,
    shepherd_sessions::{self, Registered},
};

pub fn read(registration: &Registered) -> Result<SessionRead> {
    match registration.platform.as_str() {
        "claude" => {
            let id = registration
                .path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("the Claude session path has no UTF-8 file name")?;
            tod_agent::read_claude_session(
                &registration.path,
                id.strip_prefix("agent-").unwrap_or(id),
            )
        }
        "open_ai" => tod_agent::read_codex_session(&registration.path),
        other => anyhow::bail!("unsupported shepherd platform {other}"),
    }
}

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    for registration in fleet.read(|conn| shepherd_sessions::due(conn, now))? {
        let outcome = fingerprint(&registration.path).and_then(|fingerprint| {
            if registration.fingerprint.as_ref() == Some(&fingerprint) {
                return Ok((None, None));
            }
            let observed = read(&registration)?;
            crate::egregious::shepherd(fleet, &registration, &observed.session)?;
            let ended_at = observed
                .session
                .events
                .iter()
                .filter_map(|event| event.timestamp)
                .map(|time| time.timestamp_millis())
                .max()
                .unwrap_or(registration.registered_at);
            let observation = Observation {
                conversation: registration.conversation,
                session: observed
                    .session
                    .id
                    .clone()
                    .or_else(|| Some(registration.conversation.to_string())),
                ended_at,
                profiled_at: now,
                profile: Some(crate::efficiency::profile(&observed.session)),
                problems: observed.problems.iter().map(ToString::to_string).collect(),
                lookups: crate::efficiency::lookups(&observed.session),
            };
            Ok((Some(fingerprint), Some(observation)))
        });
        let (fingerprint, observation, problem) = match outcome {
            Ok((fingerprint, observation)) => (fingerprint, observation, None),
            Err(error) => (None, None, Some(format!("{error:#}"))),
        };
        if let Some(problem) = &problem {
            tracing::warn!(owner = registration.owner, %problem, "shepherd transcript could not be read");
        }
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::ObserveShepherdSession {
                conversation: registration.conversation,
                at: now,
                fingerprint,
                problem,
                observation,
            },
        )?;
    }
    Ok(())
}

fn fingerprint(path: &Path) -> Result<String> {
    let metadata = path
        .metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    let modified = metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    Ok(format!("{}:{}", metadata.len(), modified.as_nanos()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_a_registered_shepherd_once_per_transcript_revision() -> Result<()> {
        let root = tod_test_util::scratch_dir("shepherd-registration");
        let path = root.join("fixture.jsonl");
        let now = tod_store::outline::now_ms();
        let at = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now)
            .unwrap()
            .to_rfc3339();
        std::fs::write(
            &path,
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"{at}\",\"message\":{{\"content\":\"check the fixture\"}}}}\n"
            ),
        )?;
        let fleet = FleetStore::open_without_reattach(&root)?;
        let register = || {
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::RegisterShepherdSession(shepherd_sessions::Register {
                    path: path.clone(),
                    owner: "fixture".into(),
                    role: "cli".into(),
                    platform: "claude".into(),
                    node: None,
                }),
            )
        };
        let id = serde_json::from_value(register()?["conversation"].clone())?;
        assert_eq!(register()?["conversation"], serde_json::to_value(id)?);
        pass(&fleet, now + 20_000)?;
        let profile = fleet
            .read(|conn| tod_store::session_profiles::get(conn, id))?
            .unwrap();
        assert_eq!(profile.profile.unwrap().turns, 1);
        pass(&fleet, now + 40_000)?;
        let same = fleet
            .read(|conn| tod_store::session_profiles::get(conn, id))?
            .unwrap();
        assert_eq!(same.profiled_at, profile.profiled_at);
        Ok(())
    }
}
