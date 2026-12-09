//! Summarize usage in explicitly selected Claude session files.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tod_agent::{
    Session, SessionEventKind, TokenCounts, has_shepherd_manager_marker, read_claude_session,
};
use tod_store::measures::burn::equivalent_units;

#[derive(Clone, Copy, Default)]
pub struct Range {
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

#[derive(Default, Clone, Serialize)]
pub struct Usage {
    pub messages: usize,
    pub files: usize,
    pub units: u64,
    pub opus_units: u64,
    pub counts: TokenCounts,
}

impl Usage {
    fn samples(&mut self, model: &str, counts: &TokenCounts) {
        let units = equivalent_units(counts);
        self.messages += 1;
        self.units += units;
        if model.contains("opus") {
            self.opus_units += units;
        }
        self.counts.add(counts);
    }

    fn add(&mut self, other: &Self) {
        self.messages += other.messages;
        self.files += other.files;
        self.units += other.units;
        self.opus_units += other.opus_units;
        self.counts.add(&other.counts);
    }
}

#[derive(Serialize)]
pub struct SessionRow {
    pub group: String,
    pub label: String,
    pub usage: Usage,
}

#[derive(Default, Serialize)]
pub struct Report {
    pub total: Usage,
    pub by_group: BTreeMap<String, Usage>,
    pub by_model: BTreeMap<String, Usage>,
    pub by_hour: BTreeMap<String, BTreeMap<String, u64>>,
    pub sessions: Vec<SessionRow>,
    pub problems: Vec<String>,
}

pub fn project_session_files(root: &Path) -> Result<Vec<PathBuf>> {
    let entries =
        |path: &Path| fs::read_dir(path).with_context(|| format!("listing {}", path.display()));
    let mut files = Vec::new();
    for project in entries(root)? {
        let project = project?.path();
        if project.is_dir() {
            for file in entries(&project)? {
                let file = file?.path();
                if file
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                {
                    files.push(file);
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

pub fn compute(
    files: &[PathBuf],
    project_report: bool,
    range: Range,
    top: usize,
) -> Result<Report> {
    if let (Some(start), Some(end)) = (range.since, range.until) {
        ensure!(start <= end, "usage range ends before it starts");
    }
    let mut report = Report::default();
    for file in files {
        let id = file
            .file_stem()
            .and_then(|name| name.to_str())
            .with_context(|| format!("reading the session name from {}", file.display()))?;
        let read = read_claude_session(file, id)?;
        report.problems.extend(
            read.problems
                .into_iter()
                .map(|problem| format!("{}: {problem}", file.display())),
        );
        let manager = !project_report || has_shepherd_manager_marker(file)?;
        let root_group = match (project_report, manager) {
            (true, true) => "shepherd-manager run",
            (true, false) => "other: session",
            (false, _) => "manager",
        };
        let parent = SessionSource {
            file,
            manager,
            project_report,
        };
        report.add_session(
            &read.session,
            &parent,
            root_group,
            file.display().to_string(),
            range,
        )?;
    }
    report
        .sessions
        .sort_by_key(|row| std::cmp::Reverse(row.usage.units));
    report.sessions.truncate(top);
    Ok(report)
}

struct SessionSource<'a> {
    file: &'a Path,
    manager: bool,
    project_report: bool,
}

impl Report {
    fn add_session(
        &mut self,
        session: &Session,
        parent: &SessionSource<'_>,
        group: &str,
        label: String,
        range: Range,
    ) -> Result<()> {
        let mut usage = Usage::default();
        for event in &session.events {
            let SessionEventKind::Usage { model, counts } = &event.kind else {
                continue;
            };
            if let Some(time) = event.timestamp {
                if range.since.is_some_and(|start| time < start)
                    || range.until.is_some_and(|end| time > end)
                {
                    continue;
                }
                let hour = time.format("%Y-%m-%d %H:00 UTC").to_string();
                *self
                    .by_hour
                    .entry(hour)
                    .or_default()
                    .entry(group.into())
                    .or_default() += equivalent_units(counts);
            } else if range.since.is_some() || range.until.is_some() {
                self.problems.push(format!(
                    "{label}: a usage record has no timestamp for the requested range"
                ));
                continue;
            }
            let model = model.as_deref().unwrap_or("unknown");
            usage.samples(model, counts);
            self.by_model
                .entry(model.into())
                .or_default()
                .samples(model, counts);
        }
        if usage.messages > 0 {
            usage.files = 1;
            self.total.add(&usage);
            self.by_group.entry(group.into()).or_default().add(&usage);
            self.sessions.push(SessionRow {
                group: group.into(),
                label,
                usage,
            });
        }
        for child in session.unattached_subagents.iter().chain(
            session
                .events
                .iter()
                .filter_map(|event| match &event.kind {
                    SessionEventKind::ToolCall(call) => Some(&call.subagents),
                    _ => None,
                })
                .flatten(),
        ) {
            let Some(id) = child.id.as_deref() else {
                self.problems.push(format!(
                    "{}: an inline sidechain has no subagent ID",
                    parent.file.display()
                ));
                continue;
            };
            let meta = tod_agent::subagent_metadata(parent.file, id)?;
            let kind = meta.kind.as_deref().unwrap_or("general-purpose");
            let group = match (parent.project_report, parent.manager) {
                (true, true) => format!("shepherd run: {kind}"),
                (true, false) => "other: subagent".into(),
                (false, _) => kind.to_owned(),
            };
            let label = meta.description.unwrap_or_else(|| id.into());
            self.add_session(child, parent, &group, label, range)?;
        }
        Ok(())
    }
}
