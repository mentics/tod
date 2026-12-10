//! Measure a review branch against its merge base using the opening estimator.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use tod_store::fleet::{FleetStore, Workdir, changes::base_ref};
use tod_store::guidance::{Guidance, KIND_FILE, KIND_SKILL};
use uuid::Uuid;

use crate::context_manifest::{OpeningContext, PartKind};
use crate::context_recipes::{
    self, ContextRecipe, FIX_SESSION, IMPLEMENT_SESSION, PHASE, REVIEW_SESSION,
};
use crate::dynamic::DynamicContext;
use crate::interview::context::estimate_tokens;
use crate::media::MediaPaths;
use crate::skills_context::{self, Skill};

mod gate;
pub use gate::{CRITERION, gate_criterion, opening_allowance};

pub const PHASES: [(&str, &ContextRecipe); 5] = [
    ("design", &PHASE),
    ("active", &IMPLEMENT_SESSION),
    ("review", &REVIEW_SESSION),
    ("review_risk", &REVIEW_SESSION),
    ("fix", &FIX_SESSION),
];

const CODEBASE_PATH: &str = "crates/tod/media/context/workspace/codebase.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub tokens: i64,
    pub rules: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delta {
    pub before: Size,
    pub after: Size,
}

#[derive(Debug, Clone)]
pub struct Measurement {
    pub base: String,
    pub head: String,
    pub targets: BTreeMap<String, Delta>,
    pub phases: BTreeMap<&'static str, Delta>,
}

pub fn measure(fleet: &FleetStore, run: Uuid) -> Result<Measurement> {
    let dir = fleet
        .resolve_files_for_node(&run.to_string())?
        .and_then(|files| files.ready_directory())
        .context("the process review has no ready checkout")?;
    let (project, groups) = fleet.read(|conn| {
        let guidance = tod_store::guidance::live(conn, run)?;
        let groups = PHASES
            .iter()
            .map(|(phase, _)| Ok((*phase, skills_context::configured(conn, run, phase)?)))
            .collect::<Result<_>>()?;
        Ok((guidance, groups))
    })?;
    measure_branch(&dir, &MediaPaths::discover()?, &project, &groups)
}

pub(crate) fn measure_branch(
    dir: &Workdir,
    media: &MediaPaths,
    project: &[Guidance],
    groups: &BTreeMap<&str, Vec<Vec<String>>>,
) -> Result<Measurement> {
    let head = dir.git(&["rev-parse", "--verify", "HEAD"])?;
    let base = dir.git(&["merge-base", &base_ref(dir)?, &head])?;
    let paths = git_names(
        dir,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-relative",
            &base,
            &head,
            "--",
        ],
    )?;
    let before = Tree::read(dir, &base)?;
    let after = Tree::read(dir, &head)?;
    let mut targets = BTreeMap::new();
    for path in paths {
        let (old, new) = if guidance_target(&path, project) {
            (
                size(&before.text(&path)?.unwrap_or_default()),
                size(&after.text(&path)?.unwrap_or_default()),
            )
        } else {
            (Size::default(), Size::default())
        };
        targets.insert(
            path,
            Delta {
                before: old,
                after: new,
            },
        );
    }
    let phases = PHASES
        .into_iter()
        .map(|(phase, recipe)| {
            let skills = groups.get(phase).map(Vec::as_slice).unwrap_or_default();
            Ok((
                phase,
                Delta {
                    before: phase_size(media, phase, recipe, &before, &after, project, skills)?,
                    after: phase_size(media, phase, recipe, &after, &before, project, skills)?,
                },
            ))
        })
        .collect::<Result<_>>()?;
    Ok(Measurement {
        base,
        head,
        targets,
        phases,
    })
}

fn git_names(dir: &Workdir, args: &[&str]) -> Result<BTreeSet<String>> {
    let output = dir.git_output(args)?;
    ensure!(
        output.status.success(),
        "git {} failed in {dir}: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(std::str::from_utf8(&output.stdout)
        .context("a Git path is not UTF-8")?
        .split_terminator('\0')
        .map(str::to_owned)
        .filter(|name| !name.is_empty())
        .collect())
}

struct Tree<'a> {
    dir: &'a Workdir,
    revision: &'a str,
    files: BTreeSet<String>,
}

impl<'a> Tree<'a> {
    fn read(dir: &'a Workdir, revision: &'a str) -> Result<Self> {
        let files = git_names(
            dir,
            &[
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                "--full-tree",
                revision,
            ],
        )?;
        Ok(Self {
            dir,
            revision,
            files,
        })
    }

    fn text(&self, path: &str) -> Result<Option<String>> {
        if !self.files.contains(path) {
            return Ok(None);
        }
        let object = format!("{}:{path}", self.revision);
        let output = self.dir.git_output(&["cat-file", "blob", &object])?;
        ensure!(
            output.status.success(),
            "could not read {object}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let text = String::from_utf8(output.stdout)
            .with_context(|| format!("{object} is not UTF-8 guidance"))?;
        Ok(Some(text))
    }

    fn skill_path(&self, name: &str) -> Option<(String, bool)> {
        let own = format!("assets/skills/{name}.md");
        if self.files.contains(&own) {
            return Some((own, true));
        }
        // A `.claude/skills` committed as a symlink is one blob here, so the
        // skill is found under `.agents/skills`, where its files are.
        let files: Vec<&str> = self.files.iter().map(String::as_str).collect();
        skills_context::skill_in_listing(&files, name).map(|path| (path, false))
    }
}

fn snapshot_skill(tree: &Tree<'_>, other: &Tree<'_>, name: &str) -> Result<Option<Skill>> {
    if let Some((path, own)) = tree.skill_path(name) {
        let text = tree.text(&path)?.context("the tracked skill has no text")?;
        return Ok(Some(Skill::Text {
            name: name.into(),
            path: (!own).then(|| format!("{}/{path}", tree.dir.storage())),
            body: if own {
                text
            } else {
                skills_context::strip_frontmatter(&text).trim().to_string()
            },
        }));
    }
    if other.skill_path(name).is_some() {
        // No contents from the opposite revision enter this opening.
        return Ok(None);
    }
    let own = crate::skills::SkillsPaths::discover()?;
    Ok(Some(skills_context::resolve(&own, tree.dir, name)?))
}

fn phase_size(
    media: &MediaPaths,
    phase: &str,
    recipe: &ContextRecipe,
    tree: &Tree<'_>,
    other: &Tree<'_>,
    project: &[Guidance],
    groups: &[Vec<String>],
) -> Result<Size> {
    let mut selected = OpeningContext::default();
    let mut inlined = Vec::new();
    if phase != "design" {
        for item in project.iter().filter(|item| item.is_reading()) {
            if item.kind == KIND_SKILL {
                if let Some(skill) = snapshot_skill(tree, other, &item.item)? {
                    skills_context::append_skill(&mut selected, &skill);
                    inlined.push(item.item.clone());
                }
            } else if let Some(body) = tree.text(&item.item)? {
                crate::guidance::append_selection_file(&mut selected, &item.item, &body);
            } else if !other.files.contains(&item.item) {
                let body = crate::guidance::read_file(tree.dir, &item.item)?;
                crate::guidance::append_selection_file(&mut selected, &item.item, &body);
            }
        }
    }
    let codebase = tree.text(CODEBASE_PATH)?;
    let rules = codebase.as_deref().unwrap_or_else(|| {
        if other.files.contains(CODEBASE_PATH) {
            ""
        } else {
            crate::codebase_rules::CODEBASE_RULES
        }
    });

    let empty = Vec::new();
    let mut largest = Size::default();
    for names in groups.iter().chain(groups.is_empty().then_some(&empty)) {
        let skills = names
            .iter()
            .map(|name| snapshot_skill(tree, other, name))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let skills = skills_context::render_skills_besides(phase, &skills, &inlined);
        let ctx = DynamicContext {
            skill_parts: Some(&skills),
            ..Default::default()
        };
        let mut opening = context_recipes::build_message(media, recipe, None, &ctx, "")?;
        opening.extend(selected.clone());
        opening.push(PartKind::CodebaseRules, "workspace/codebase", rules.trim());
        let tokens = opening
            .parts()
            .iter()
            .filter(|part| part.grown_guidance)
            .map(|part| part.tokens)
            .sum();
        let distinct = opening
            .grown_text()
            .flat_map(rule_text)
            .collect::<BTreeSet<_>>()
            .len();
        largest.tokens = largest.tokens.max(tokens);
        largest.rules = largest.rules.max(distinct);
    }
    Ok(largest)
}

fn guidance_target(path: &str, selected: &[Guidance]) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(name, "CLAUDE.md" | "AGENTS.md" | "SKILL.md")
        || path.starts_with("assets/skills/")
        || path.starts_with("assets/process/agents/")
        || path.starts_with("crates/tod/media/context/")
        || (path.starts_with(".claude/") || path.starts_with(".agents/")) && path.ends_with(".md")
        || selected
            .iter()
            .any(|item| item.kind == KIND_FILE && item.is_reading() && item.item == path)
}

pub(crate) fn size(text: &str) -> Size {
    let text = text.trim();
    Size {
        tokens: estimate_tokens(text),
        rules: rule_text(text).len(),
    }
}

/// Count distinct Markdown list items and sentences beginning with a common
/// directive. Skip headings and fenced examples, normalize case and spacing.
fn rule_text(text: &str) -> BTreeSet<String> {
    let mut rules = BTreeSet::new();
    let mut fenced = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || line.starts_with('#') {
            continue;
        }
        let bullet = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
            .or_else(|| {
                line.split_once(". ")
                    .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                    .map(|(_, text)| text)
            });
        if let Some(bullet) = bullet {
            put_rule(&mut rules, bullet);
            continue;
        }
        for sentence in line.split_inclusive(['.', '!', '?']) {
            let first = sentence
                .trim()
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if matches!(
                first.as_str(),
                "always"
                    | "avoid"
                    | "check"
                    | "choose"
                    | "do"
                    | "ensure"
                    | "include"
                    | "keep"
                    | "leave"
                    | "never"
                    | "prefer"
                    | "read"
                    | "record"
                    | "require"
                    | "run"
                    | "use"
                    | "verify"
                    | "write"
            ) {
                put_rule(&mut rules, sentence);
            }
        }
    }
    rules
}

fn put_rule(rules: &mut BTreeSet<String>, text: &str) {
    let normalized = text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if !normalized.is_empty() {
        rules.insert(normalized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_counter_deduplicates_items_and_skips_fenced_examples() {
        assert_eq!(size("# Overview\n- Use one config.\n- use  one config\n1. Read the file.\n\nThis is background. Verify edges.\n\n```text\n- Ignore this example\n```\n").rules, 3);
    }

    /// A repository that commits `.claude/skills` as a symlink to
    /// `.agents/skills` lists the symlink as one blob; the skill is read from
    /// `.agents/skills`, and tod's own skills still come first.
    #[cfg(unix)]
    #[test]
    fn a_skill_is_measured_from_agents_skills_through_a_committed_symlink() {
        let root = tod_test_util::scratch_dir("tod-budget-agents");
        let checkout = Workdir::Host(root.clone());
        let git = |args: &[&str]| checkout.git(args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        let skill = root.join(".agents/skills/team/quick-check/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "- Check the first file.\n").unwrap();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::os::unix::fs::symlink("../.agents/skills", root.join(".claude/skills")).unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=Tod Test", "-c", "user.email=tod@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "Skills"]);
        let tree = Tree::read(&checkout, "HEAD").unwrap();
        assert!(tree.files.contains(".claude/skills"), "{:?}", tree.files);
        let (path, own) = tree.skill_path("quick-check").unwrap();
        assert_eq!((path.as_str(), own), (".agents/skills/team/quick-check/SKILL.md", false));
        assert_eq!(tree.text(&path).unwrap().as_deref(), Some("- Check the first file.\n"));
        assert!(tree.skill_path("skills").is_none());
        assert!(guidance_target(".agents/skills/team/quick-check/SKILL.md", &[]));
    }

    #[test]
    fn measurement_reads_both_git_versions_and_the_grown_opening_parts() {
        let root = tod_test_util::scratch_dir("tod-budget");
        let checkout = Workdir::Host(root.clone());
        let git = |args: &[&str]| checkout.git(args).unwrap();
        git(&["init", "-q", "-b", "main"]);
        let path = root.join(CODEBASE_PATH);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "- Read the task.\n").unwrap();
        let skill = root.join(".claude/skills/quick-check/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "- Check the first file.\n").unwrap();
        git(&["add", "."]);
        let commit = |message| {
            git(&[
                "-c",
                "user.name=Tod Test",
                "-c",
                "user.email=tod@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                message,
            ])
        };
        commit("Base guidance");
        git(&["switch", "-qc", "review"]);
        std::fs::write(&path, "- Read the task.\n- Check the result.\n").unwrap();
        std::fs::write(
            &skill,
            "- Check the first file.\n- Verify the second file.\n",
        )
        .unwrap();
        git(&["add", "."]);
        commit("Review guidance");
        let media = MediaPaths::from_media_root(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tod/media"),
        )
        .unwrap();
        let groups = BTreeMap::from([("review", vec![vec!["quick-check".into()]])]);
        let measured = measure_branch(&checkout, &media, &[], &groups).unwrap();
        assert_eq!(
            (
                measured.targets[CODEBASE_PATH].before.rules,
                measured.targets[CODEBASE_PATH].after.rules
            ),
            (1, 2)
        );
        assert_eq!(
            (
                measured.phases["design"].before.rules,
                measured.phases["design"].after.rules
            ),
            (1, 2)
        );
        assert_eq!(
            (
                measured.phases["review"].before.rules,
                measured.phases["review"].after.rules
            ),
            (2, 4)
        );
        assert!(measured.phases["review"].after.tokens > measured.phases["design"].after.tokens);
        assert_eq!(git(&["branch", "--show-current"]), "review");
    }
}
