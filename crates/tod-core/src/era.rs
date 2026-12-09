//! Find the commit on tod's first-parent main history at an observation time.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use tod_store::lessons::Attribution;
use uuid::Uuid;

const BUILD_MAIN: &str = include_str!(concat!(env!("OUT_DIR"), "/main-eras.txt"));
const BUNDLED_MAIN: &str = include_str!("../data/main-eras.txt");

#[derive(Debug)]
struct Entry {
    seconds: i64,
    commit: String,
}

#[derive(Debug)]
pub struct Eras(Vec<Entry>);

impl Eras {
    pub fn load() -> Result<Self> {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"));
        let current = checkout
            .is_dir()
            .then(|| checkout_main(checkout))
            .transpose()?
            .flatten();
        Self::parse([
            current.as_deref().unwrap_or_default(),
            BUILD_MAIN,
            BUNDLED_MAIN,
        ])
    }

    fn parse<const N: usize>(sources: [&str; N]) -> Result<Self> {
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for line in sources.into_iter().flat_map(str::lines) {
            let (seconds, commit) = line.split_once(' ').context("malformed tod era entry")?;
            ensure!(
                matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()),
                "malformed commit ID in tod era entry"
            );
            if seen.insert(commit) {
                rows.push(Entry {
                    seconds: seconds.parse().context("malformed tod era time")?,
                    commit: commit.into(),
                });
            }
        }
        // A newer entry from main wins over a fallback at the same second.
        rows.sort_by(|left, right| right.seconds.cmp(&left.seconds));
        Ok(Self(rows))
    }

    pub fn at(&self, timestamp_ms: i64) -> Option<&str> {
        let seconds = timestamp_ms.div_euclid(1_000);
        self.0
            .iter()
            .find(|entry| entry.seconds <= seconds)
            .map(|entry| entry.commit.as_str())
    }

    pub fn backfill(
        &self,
        run: Uuid,
        timestamp_ms: i64,
        mut attribution: Attribution,
    ) -> Result<Attribution> {
        let commit = self
            .at(timestamp_ms)
            .with_context(|| format!("no tod era covers timestamp {timestamp_ms}"))?;
        attribution.context_version = None;
        attribution.era = Some(commit.into());
        attribution.backfill = true;
        attribution.run_id = Some(run);
        Ok(attribution)
    }
}

pub fn for_time(timestamp_ms: i64) -> Result<Option<String>> {
    Ok(Eras::load()?.at(timestamp_ms).map(str::to_owned))
}

fn checkout_main(checkout: &Path) -> Result<Option<String>> {
    if !checkout
        .ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
    {
        return Ok(None);
    }
    for main in ["refs/remotes/origin/main", "refs/heads/main"] {
        let reference = Command::new("git")
            .current_dir(checkout)
            .args(["show-ref", "--verify", "--quiet", main])
            .status()
            .context("could not find main in the tod build checkout")?;
        match reference.code() {
            Some(0) => {}
            Some(1) => continue,
            _ => anyhow::bail!("checking {main} in the tod build checkout exited {reference}"),
        }
        let output = Command::new("git")
            .current_dir(checkout)
            .args(["log", "--first-parent", "--format=%ct %H", main])
            .output()
            .context("could not read main in the tod build checkout")?;
        ensure!(
            output.status.success(),
            "reading {main} in the tod build checkout failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Ok(Some(
            String::from_utf8(output.stdout).context("tod main's history is not UTF-8")?,
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_are_inclusive_and_replace_context_version_for_backfill() {
        let older = "a".repeat(40);
        let current = "b".repeat(40);
        let local = format!("30 {current}\n");
        let fallback = format!("30 {}\n10 {older}\n", "c".repeat(40));
        let eras = Eras::parse([&local, &fallback]).unwrap();
        assert_eq!(eras.at(9_999), None);
        assert_eq!(eras.at(10_000), Some(older.as_str()));
        assert_eq!(eras.at(29_999), Some(older.as_str()));
        assert_eq!(eras.at(30_000), Some(current.as_str()));
        let run = Uuid::new_v4();
        let previous = Attribution {
            context_version: Some("live_version".into()),
            cause: Some("wrong_rule".into()),
            ..Default::default()
        };
        let saved = eras.backfill(run, 30_001, previous).unwrap();
        assert_eq!(saved.era.as_deref(), Some(current.as_str()));
        assert_eq!(saved.cause.as_deref(), Some("wrong_rule"));
        assert!(saved.backfill && saved.context_version.is_none());
        assert_eq!(saved.run_id, Some(run));
    }

    #[test]
    fn packaged_eras_have_valid_commit_ids() {
        let eras = Eras::parse([BUILD_MAIN, BUNDLED_MAIN]).unwrap();
        assert!(!eras.0.is_empty());
        assert!(eras.at(eras.0[0].seconds * 1000).is_some());
    }
}
