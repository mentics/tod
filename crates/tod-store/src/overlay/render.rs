use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde_yaml::{Mapping, Value};
use tod_agent::AgentPlatform;

use super::{MANIFEST, Manifest, Overlay, PROJECT_ROOT, validate_path};
use crate::fleet::Workdir;

const SHARED: &str = "AGENT-DOCS.md";
const CLAUDE_SKILLS: &str = ".claude/skills/";
const CODEX_SKILLS: &str = ".agents/skills/";

#[derive(Debug, Clone)]
pub struct Rendered {
    pub commit: String,
    pub repositories: BTreeSet<String>,
    pub files: BTreeMap<String, Vec<u8>>,
    pub removed: BTreeSet<String>,
    /// One version of a file for every platform, for each path whose
    /// counterpart on another platform may be the same file in the project
    /// (`CLAUDE.md` a symlink to `AGENTS.md`, `.claude/skills` to
    /// `.agents/skills`). The installer writes it only where the project's
    /// links make two rendered paths one file.
    pub unified: BTreeMap<String, Vec<u8>>,
}

pub fn render(overlay: &Overlay, platform: AgentPlatform) -> Result<Rendered> {
    render_revision(overlay, platform, &overlay.head()?)
}

pub fn render_revision(overlay: &Overlay, platform: AgentPlatform, revision: &str) -> Result<Rendered> {
    ensure!(
        matches!(platform, AgentPlatform::Claude | AgentPlatform::OpenAi),
        "project guidance rendering is unavailable for {}",
        platform.label()
    );
    ensure!(crate::improvement_cases::full_commit(revision), "overlay rendering needs an exact commit");
    let commit = revision.to_owned();
    let repo = Workdir::host(overlay.path());
    let manifest: Manifest = toml::from_str(std::str::from_utf8(&object(
        &repo,
        &format!("{commit}:{MANIFEST}"),
    )?)?)?;
    manifest.validate(&overlay.project)?;
    let tree = repo.git_output(&["ls-tree", "-rz", &commit])?;
    ensure!(
        tree.status.success(),
        "read overlay tree: {}",
        String::from_utf8_lossy(&tree.stderr)
    );
    let mut files = BTreeMap::new();
    let mut fallbacks = BTreeMap::new();
    let mut shared = BTreeMap::new();
    let mut unified = BTreeMap::new();
    for line in std::str::from_utf8(&tree.stdout)?.split_terminator('\0') {
        let (mode, path) = line
            .split_once('\t')
            .context("invalid overlay tree entry")?;
        if path == MANIFEST {
            continue;
        }
        validate_path(path)?;
        let (settings, relative) = manifest.settings_for(path);
        if !settings.includes(relative) {
            bail!("overlay path {path} is outside the agent-doc globs");
        }
        ensure!(
            mode.starts_with("100644 blob ") || mode.starts_with("100755 blob "),
            "{path} must be a regular overlay document"
        );
        let prefix = &path[..path.len() - relative.len()];
        if relative == SHARED {
            let bytes = object(&repo, &format!("{commit}:{path}"))?;
            let text =
                std::str::from_utf8(&bytes).with_context(|| format!("read {path} as UTF-8"))?;
            let target = match platform {
                AgentPlatform::Claude => "CLAUDE.md",
                AgentPlatform::OpenAi => "AGENTS.md",
                _ => bail!(
                    "project guidance rendering is unavailable for {}",
                    platform.label()
                ),
            };
            shared.insert(
                format!("{prefix}{target}"),
                project_doc(text, Some(platform))?.into_bytes(),
            );
            let every = project_doc(text, None)?.into_bytes();
            for name in ["CLAUDE.md", "AGENTS.md"] {
                unified.insert(format!("{prefix}{name}"), every.clone());
            }
        } else if let Some((target, fallback)) = rendered_path(relative, platform) {
            let bytes = object(&repo, &format!("{commit}:{path}"))?;
            let map = if fallback { &mut fallbacks } else { &mut files };
            map.insert(format!("{prefix}{target}"), bytes);
        }
    }
    let native: BTreeSet<_> = files.keys().cloned().collect();
    for (path, bytes) in fallbacks {
        files.entry(path).or_insert(bytes);
    }
    files.extend(shared);
    let mut removed = BTreeSet::new();
    for (prefix, settings) in &manifest.repositories {
        for path in &settings.removed_paths {
            if let Some((relative, fallback)) = rendered_path(path, platform) {
                let target = if prefix == PROJECT_ROOT {
                    relative
                } else {
                    format!("{prefix}/{relative}")
                };
                if !(fallback && native.contains(&target)) {
                    files.remove(&target);
                    removed.insert(target);
                }
            }
        }
    }
    enable_manual_skills(&manifest, &mut files, platform)?;
    Ok(Rendered {
        commit,
        repositories: manifest.repositories.into_keys().collect(),
        files,
        removed,
        unified,
    })
}

fn object(repo: &Workdir, reference: &str) -> Result<Vec<u8>> {
    let out = repo.git_output(&["cat-file", "blob", reference])?;
    ensure!(
        out.status.success(),
        "read overlay object {reference}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

fn rendered_path(path: &str, platform: AgentPlatform) -> Option<(String, bool)> {
    match platform {
        AgentPlatform::Claude => {
            if path == "AGENTS.md" || path.starts_with(".agents/") || path.starts_with(".codex/") {
                if let Some(suffix) = path.strip_prefix(CODEX_SKILLS) {
                    if suffix.ends_with("/agents/openai.yaml") {
                        return None;
                    }
                    return Some((format!("{CLAUDE_SKILLS}{suffix}"), true));
                }
                return None;
            }
        }
        AgentPlatform::OpenAi => {
            if path == "CLAUDE.md" || path.starts_with(".claude/") {
                return path
                    .strip_prefix(CLAUDE_SKILLS)
                    .map(|name| (format!("{CODEX_SKILLS}{name}"), true));
            }
        }
        _ => return None,
    }
    Some((path.to_string(), false))
}

/// The shared doc for one platform, or with every platform's sections when
/// `platform` is `None` (a file every platform reads).
fn project_doc(source: &str, platform: Option<AgentPlatform>) -> Result<String> {
    let mut layer = None;
    let mut output = String::new();
    for line in source.split_inclusive('\n') {
        match line.trim() {
            "<!-- tod:claude -->" | "<!-- tod:codex -->" => {
                ensure!(layer.is_none(), "nested overlay platform section");
                layer = Some(if line.trim() == "<!-- tod:claude -->" {
                    AgentPlatform::Claude
                } else {
                    AgentPlatform::OpenAi
                });
            }
            "<!-- tod:end -->" => ensure!(
                layer.take().is_some(),
                "unmatched overlay platform section end"
            ),
            _ if layer.is_none_or(|selected| platform.is_none_or(|wanted| selected == wanted)) => {
                output.push_str(line)
            }
            _ => {}
        }
    }
    ensure!(layer.is_none(), "unterminated overlay platform section");
    Ok(output)
}

fn enable_manual_skills(
    manifest: &Manifest,
    files: &mut BTreeMap<String, Vec<u8>>,
    platform: AgentPlatform,
) -> Result<()> {
    let directory = match platform {
        AgentPlatform::Claude => CLAUDE_SKILLS,
        AgentPlatform::OpenAi => CODEX_SKILLS,
        _ => return Ok(()),
    };
    let skills: Vec<_> = files
        .keys()
        .filter(|path| {
            let (_, relative) = manifest.settings_for(path);
            relative.starts_with(directory) && relative.ends_with("/SKILL.md")
        })
        .cloned()
        .collect();
    for path in skills {
        match platform {
            AgentPlatform::Claude => {
                let old = std::str::from_utf8(&files[&path])
                    .with_context(|| format!("read {path} as UTF-8"))?;
                let (mut yaml, body) =
                    skill_front_matter(old).with_context(|| format!("read skill {path}"))?;
                yaml.insert(Value::from("disable-model-invocation"), Value::from(true));
                let output = format!("---\n{}---\n{body}", serde_yaml::to_string(&yaml)?);
                files.insert(path, output.into_bytes());
            }
            AgentPlatform::OpenAi => {
                let parent = path
                    .strip_suffix("SKILL.md")
                    .context("invalid overlay skill path")?;
                let detail = format!("{parent}agents/openai.yaml");
                let mut yaml: Mapping = files
                    .get(&detail)
                    .map(|data| serde_yaml::from_slice(data))
                    .transpose()
                    .with_context(|| format!("read {detail}"))?
                    .unwrap_or_default();
                let policy = yaml
                    .entry(Value::from("policy"))
                    .or_insert_with(|| Value::Mapping(Mapping::new()));
                let policy = policy
                    .as_mapping_mut()
                    .with_context(|| format!("{detail} policy must be a mapping"))?;
                policy.insert(Value::from("allow_implicit_invocation"), Value::from(false));
                files.insert(detail, serde_yaml::to_string(&yaml)?.into_bytes());
            }
            _ => {}
        }
    }
    Ok(())
}

/// The path Codex reads for a path Claude reads, where a project may make the
/// two one file: `CLAUDE.md` and `AGENTS.md` in one directory, and the same
/// file under `.claude/skills/` and `.agents/skills/`.
pub(super) fn codex_counterpart(path: &str) -> Option<String> {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    if name == "CLAUDE.md" {
        return Some(if dir.is_empty() { "AGENTS.md".into() } else { format!("{dir}/AGENTS.md") });
    }
    if let Some(rest) = path.strip_prefix(CLAUDE_SKILLS) {
        return Some(format!("{CODEX_SKILLS}{rest}"));
    }
    let at = path.find(&format!("/{CLAUDE_SKILLS}"))?;
    Some(format!("{}/{CODEX_SKILLS}{}", &path[..at], &path[at + 1 + CLAUDE_SKILLS.len()..]))
}

/// One file both platforms can read, from Claude's and Codex's versions of
/// it: the same bytes, or a skill whose bodies match and whose front matter
/// keys agree, merged. `None` when they cannot be one file.
pub(super) fn unify(path: &str, claude: &[u8], codex: &[u8]) -> Result<Option<Vec<u8>>> {
    if claude == codex {
        return Ok(Some(claude.to_vec()));
    }
    if !path.ends_with("/SKILL.md") {
        return Ok(None);
    }
    let (Ok(claude), Ok(codex)) = (std::str::from_utf8(claude), std::str::from_utf8(codex)) else {
        return Ok(None);
    };
    let (mut yaml, body) = skill_front_matter(claude).with_context(|| format!("read skill {path}"))?;
    let (other, other_body) = skill_front_matter(codex).with_context(|| format!("read skill {path}"))?;
    if body != other_body {
        return Ok(None);
    }
    for (key, value) in other {
        match yaml.get(&key) {
            Some(existing) if *existing != value => return Ok(None),
            Some(_) => {}
            None => {
                yaml.insert(key, value);
            }
        }
    }
    Ok(Some(format!("---\n{}---\n{body}", serde_yaml::to_string(&yaml)?).into_bytes()))
}

fn skill_front_matter(source: &str) -> Result<(Mapping, &str)> {
    let mut lines = source.split_inclusive('\n');
    let Some(open) = lines.next().filter(|line| line.trim_end() == "---") else {
        return Ok((Mapping::new(), source));
    };
    let mut at = open.len();
    for line in lines {
        if line.trim_end() == "---" {
            let yaml = &source[open.len()..at];
            let mapping = if yaml.trim().is_empty() {
                Mapping::new()
            } else {
                serde_yaml::from_str(yaml)?
            };
            return Ok((mapping, &source[at + line.len()..]));
        }
        at += line.len();
    }
    bail!("unterminated skill front matter")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::GithubRepo;
    use std::fs;

    #[test]
    fn renders_committed_shared_sections_and_provider_skill_policies() -> Result<()> {
        let data = tod_test_util::scratch_dir("tod-overlay-render");
        let project = GithubRepo {
            owner: "acme".into(),
            repo: "project".into(),
        };
        let overlay = Overlay::create(&data, &project)?;
        let skill = overlay.path().join(".claude/skills/dev");
        fs::create_dir_all(&skill)?;
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: dev\ndescription: local checks\n---\nRun the checks.\n",
        )?;
        fs::write(
            overlay.path().join(SHARED),
            "Shared\n<!-- tod:claude -->\nClaude\n<!-- tod:end -->\n<!-- tod:codex -->\nCodex\n<!-- tod:end -->\n",
        )?;
        let commit = overlay.commit("Add shared guidance")?;
        fs::write(overlay.path().join(SHARED), "Uncommitted")?;
        let claude = render(&overlay, AgentPlatform::Claude)?;
        let codex = render(&overlay, AgentPlatform::OpenAi)?;
        assert_eq!(claude.commit, commit);
        assert_eq!(codex.commit, commit);
        assert_eq!(claude.files["CLAUDE.md"], b"Shared\nClaude\n");
        assert_eq!(codex.files["AGENTS.md"], b"Shared\nCodex\n");
        assert!(!claude.files.contains_key("AGENTS.md"));
        assert!(!codex.files.contains_key("CLAUDE.md"));
        assert!(
            std::str::from_utf8(&claude.files[".claude/skills/dev/SKILL.md"])?
                .contains("disable-model-invocation: true")
        );
        assert!(
            std::str::from_utf8(&codex.files[".agents/skills/dev/agents/openai.yaml"])?
                .contains("allow_implicit_invocation: false")
        );
        Ok(())
    }
}
