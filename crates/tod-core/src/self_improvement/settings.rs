//! Shared form and validation for the desktop settings screens.

use std::{path::Path, sync::Mutex};

use anyhow::{Context, Result, ensure};
use tod_store::{TodPaths, TodSettings};

pub struct Field {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: Option<&'static str>,
    read: fn(&TodSettings) -> String,
    write: fn(&mut TodSettings, &str) -> Result<()>,
}

pub struct Section {
    pub title: &'static str,
    pub description: Option<&'static str>,
    pub fields: &'static [Field],
}

macro_rules! number {
    ($label:literal, $($path:ident).+) => {
        Field {
            id: stringify!($($path).+),
            label: $label,
            hint: None,
            read: |settings| settings.process_review.$($path).+.to_string(),
            write: |settings, input| {
                settings.process_review.$($path).+ = input.parse().with_context(
                    || concat!("Enter a valid number for ", $label)
                )?;
                Ok(())
            },
        }
    };
}

macro_rules! optional_text {
    ($label:literal, $hint:literal, $key:ident) => {
        Field {
            id: stringify!($key),
            label: $label,
            hint: Some($hint),
            read: |settings| settings.process_review.$key.clone().unwrap_or_default(),
            write: |settings, input| {
                settings.process_review.$key = (!input.is_empty()).then(|| input.to_owned());
                Ok(())
            },
        }
    };
}

pub const SECTIONS: &[Section] = &[
    Section {
        title: "Process reviews",
        description: None,
        fields: &[
            optional_text!(
                "Review parent task",
                "Local task slug or UUID. Leave blank to turn off scheduled reviews.",
                parent
            ),
            optional_text!(
                "Project review parent task",
                "Optional local task slug or UUID for project guidance reviews.",
                project_parent
            ),
            number!("Review interval in hours", every_hours),
            number!("Minimum tasks per pattern", min_nodes),
            number!("Pattern window in days", pattern_window_days),
            number!("Pattern cost threshold in tokens", pattern_min_cost_tokens),
            number!("Maximum patterns per review", max_patterns),
            Field {
                id: "attribution.max_findings",
                label: "Maximum findings per attribution session",
                hint: Some("Leave blank to use the workspace attribution default."),
                read: |settings| {
                    settings
                        .process_review
                        .attribution
                        .as_ref()
                        .map(|attribution| attribution.max_findings.to_string())
                        .unwrap_or_default()
                },
                write: |settings, input| {
                    settings.process_review.attribution = if input.is_empty() {
                        None
                    } else {
                        Some(tod_store::settings::AttributionSettings {
                            max_findings: input
                                .parse()
                                .context("Enter a valid attribution limit")?,
                        })
                    };
                    Ok(())
                },
            },
        ],
    },
    Section {
        title: "Guidance budget",
        description: None,
        fields: &[
            number!("Maximum growth per change (%)", budget.step_percent),
            number!("Maximum rules", budget.max_rules),
            number!("Design tokens", budget.max_tokens.design),
            number!("Implementation tokens", budget.max_tokens.active),
            number!("Review tokens", budget.max_tokens.review),
            number!("Fix tokens", budget.max_tokens.fix),
        ],
    },
    Section {
        title: "Session efficiency",
        description: None,
        fields: &[
            Field {
                hint: Some(
                    "Caps spending on model calls that analyze selected transcripts each UTC day. \
                     Original agent sessions have their own costs. Set to 0 to skip paid analysis.",
                ),
                ..number!(
                    "Daily transcript budget in dollars",
                    efficiency.daily_budget
                )
            },
            number!("Ordinary sessions sampled (%)", efficiency.sample_percent),
            number!(
                "Distance above the median for outliers (%)",
                efficiency.outlier_percent
            ),
            number!(
                "Minimum tasks for a repeated lookup",
                efficiency.lookup_min_nodes
            ),
            number!(
                "Repeated lookup window in days",
                efficiency.lookup_window_days
            ),
        ],
    },
    Section {
        title: "Follow-up and project guidance",
        description: None,
        fields: &[
            number!("Comparable tasks required to judge a change", watch_nodes),
            number!("Minimum measured change (%)", watch_change_percent),
            number!(
                "Project guidance check interval in hours",
                overlay.follow_every_hours
            ),
            number!(
                "Upstream proposal interval in days",
                overlay.upstream_review_days
            ),
            number!(
                "Minimum effect for an upstream proposal (%)",
                overlay.upstream_min_effect_percent
            ),
        ],
    },
    Section {
        title: "Replay",
        description: Some(
            "Replay runs a saved case against its original code in an isolated checkout. \
             It compares what happened under the original guidance with what happens under a proposed change.",
        ),
        fields: &[
            optional_text!(
                "Replay container image",
                "Leave blank to use the default replay image.",
                replay_image
            ),
            Field {
                id: "replay_sources",
                label: "Replay repository checkouts",
                hint: Some(
                    r#"Local Git repositories that contain the case’s original commits. Leave blank to use the task’s checkout. To provide another source, use JSON such as {"owner/repository": "/local/checkout"}."#,
                ),
                read: |settings| {
                    let sources = &settings.process_review.replay_sources;
                    if sources.is_empty() {
                        String::new()
                    } else {
                        // The settings loader already requires all paths to be UTF-8.
                        serde_json::to_string(sources).expect("UTF-8 replay paths")
                    }
                },
                write: |settings, input| {
                    settings.process_review.replay_sources = if input.is_empty() {
                        Default::default()
                    } else {
                        serde_json::from_str(input)
                            .context("Enter the replay checkouts as a JSON object of repository names and paths")?
                    };
                    Ok(())
                },
            },
        ],
    },
];

fn fields() -> impl Iterator<Item = &'static Field> {
    SECTIONS.iter().flat_map(|section| section.fields)
}

pub type Values = Vec<String>;

static WRITE: Mutex<()> = Mutex::new(());

pub fn load(root: &Path) -> Result<Values> {
    let settings = TodSettings::load_from_path(&TodPaths::at(root).settings_path())?;
    Ok(fields().map(|field| (field.read)(&settings)).collect())
}

/// Apply changed controls to the current settings file. Other settings and
/// controls changed by a different editor are kept.
pub fn save(root: &Path, original: &[String], values: &[String]) -> Result<Values> {
    let _write = WRITE
        .lock()
        .map_err(|_| anyhow::anyhow!("Settings write lock is unavailable"))?;
    let path = TodPaths::at(root).settings_path();
    let mut settings = TodSettings::load_from_path(&path)?;
    let count = fields().count();
    ensure!(
        original.len() == count && values.len() == count,
        "The settings form is incomplete"
    );
    for ((field, original), value) in fields().zip(original).zip(values) {
        if original != value {
            (field.write)(&mut settings, value.trim())?;
        }
    }
    settings.save_to_path(&path)?;
    Ok(fields().map(|field| (field.read)(&settings)).collect())
}

/// The desktop settings view caches its draft for other sections. Retain the
/// self-improvement settings last saved by either editor.
pub fn save_other_settings(paths: &TodPaths, settings: &mut TodSettings) -> Result<()> {
    let _write = WRITE
        .lock()
        .map_err(|_| anyhow::anyhow!("Settings write lock is unavailable"))?;
    settings.process_review = TodSettings::load_from_path(&paths.settings_path())?.process_review;
    settings.save(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_efficiency_preserves_newer_settings_and_rejects_invalid_values() -> Result<()> {
        let root = tod_test_util::scratch_dir("self-improvement-settings");
        let original = load(&root)?;
        let mut values = original.clone();
        let daily = fields()
            .position(|field| field.label == "Daily transcript budget in dollars")
            .unwrap();
        let mut settings = TodSettings::default();
        settings.process_review.every_hours = 48;
        settings.attribution.max_findings = 12;
        settings.save(&TodPaths::at(&root))?;
        values[daily] = "0".into();
        save(&root, &original, &values)?;
        let saved = TodSettings::load(&TodPaths::at(&root))?;
        assert_eq!(saved.process_review.efficiency.daily_budget, 0.);
        assert_eq!(saved.process_review.every_hours, 48);
        assert!(saved.process_review.attribution.is_none());
        assert_eq!(saved.attribution.max_findings, 12);
        let mut cached_editor = TodSettings::default();
        save_other_settings(&TodPaths::at(&root), &mut cached_editor)?;
        assert_eq!(
            TodSettings::load(&TodPaths::at(&root))?.process_review,
            saved.process_review
        );

        values[daily] = "-1".into();
        assert!(save(&root, &original, &values).is_err());
        assert_eq!(TodSettings::load(&TodPaths::at(&root))?, cached_editor);
        Ok(())
    }
}
