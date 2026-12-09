use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use tod_agent::AgentPlatform;

use super::apply::{STATE, overlay_root};
use super::{Overlay, render, validate_path};
use crate::fleet::Workdir;
use crate::github::parse_remote_url;

#[derive(Debug, Clone)]
pub struct SkillDocument {
    pub path: String,
    pub text: String,
}

impl SkillDocument {
    pub fn name(&self) -> &str {
        self.path
            .trim_end_matches("/SKILL.md")
            .rsplit('/')
            .next()
            .unwrap_or_default()
    }
}

fn skill_path(path: &str) -> bool {
    path.ends_with("/SKILL.md")
        && (path.starts_with(".claude/skills/")
            || path.starts_with(".agents/skills/")
            || path.contains("/.claude/skills/")
            || path.contains("/.agents/skills/"))
}

fn documents(files: BTreeMap<String, Vec<u8>>) -> Result<Vec<SkillDocument>> {
    let mut docs: Vec<_> = files
        .into_iter()
        .filter(|(path, _)| skill_path(path))
        .map(|(path, bytes)| {
            let text = String::from_utf8(bytes)
                .with_context(|| format!("overlay skill {path} is not UTF-8"))?;
            Ok(SkillDocument { path, text })
        })
        .collect::<Result<_>>()?;
    docs.sort_by(|a, b| {
        let weight = |path: &str| (path.matches('/').count(), !path.contains(".claude/skills/"));
        weight(&a.path)
            .cmp(&weight(&b.path))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(docs)
}

pub fn project_skills(data_root: &Path, workdir: &Workdir) -> Result<Vec<SkillDocument>> {
    let remote = workdir.git_output(&["remote", "get-url", "origin"])?;
    if remote.status.code() == Some(2) {
        return Ok(Vec::new());
    }
    ensure!(
        remote.status.success(),
        "resolve project guidance: {}",
        String::from_utf8_lossy(&remote.stderr)
    );
    let Some(project) = parse_remote_url(std::str::from_utf8(&remote.stdout)?) else {
        return Ok(Vec::new());
    };
    let Some(overlay) = Overlay::open(data_root, &project)? else {
        return Ok(Vec::new());
    };
    let mut files = render(&overlay, AgentPlatform::Claude)?.files;
    files.extend(render(&overlay, AgentPlatform::OpenAi)?.files);
    documents(files)
}

const READ_SKILLS: &str = r#"set -eu
base=$1
[ -f "$base/applied" ] || exit 0
printf 'applied\0'
[ -d "$base/files" ] || exit 0
cd "$base/files"
find . -type f -name SKILL.md -exec sh -c '
    set -e
    for file do
        printf "%s\0" "${file#./}"
        cat "$file"
        printf "\0"
    done
' sh {} +
"#;

/// Read the same saved render that the session's stamp names, including on
/// a machine that has a copy beside Git but no local overlay repository.
pub fn cached_skills(workdir: &Workdir) -> Result<Option<Vec<SkillDocument>>> {
    let Some(root) = overlay_root(workdir)? else {
        return Ok(None);
    };
    let metadata = root.git(&["rev-parse", "--absolute-git-dir"])?;
    let state = format!("{metadata}/{STATE}");
    if let Workdir::Host(_) = &root
        && !Path::new(&state).join("applied").try_exists()?
    {
        return Ok(None);
    }
    let out = root.output("sh", &["-c", READ_SKILLS, "tod-overlay", &state])?;
    ensure!(
        out.status.success(),
        "read overlay skills: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if out.stdout.is_empty() {
        return Ok(None);
    }
    let contents = out
        .stdout
        .strip_suffix(&[0])
        .context("truncated overlay skill listing")?;
    let mut records = contents.split(|&byte| byte == 0);
    ensure!(
        records.next() == Some(b"applied"),
        "invalid overlay skill listing header"
    );
    let mut files = BTreeMap::new();
    while let Some(relative) = records.next() {
        let path = std::str::from_utf8(relative)?;
        let text = records.next().context("overlay skill body is missing")?;
        validate_path(path)?;
        files.insert(path.to_string(), text.to_vec());
    }
    documents(files).map(Some)
}
