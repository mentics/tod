//! `tod-cli skills` — tod and project overlay skills, read on demand.
//! They are deliberately not in any agent's context
//! (`tod_core::skills`, `assets/skills/`).

use crate::Invocation;
use tod_core::skills::SkillsPaths;

pub(crate) const USAGE: &str = "\
tod-cli skills — skills for working with tod itself, read only when needed

COMMANDS:
    list
    show      <NAME> [--node <NODE>]

`list` prints the README: each skill and when to use it. `show` prints one.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    // `tod-cli skills` alone is `list`.
    let command = if rest.is_empty() {
        "list".to_string()
    } else {
        rest.remove(0)
    };
    let paths = SkillsPaths::discover()?;
    match command.as_str() {
        "list" => Ok(paths.readme()?.trim_end().to_string()),
        "show" => {
            let args = crate::args::Args::parse(&rest)?;
            let name = args
                .positional
                .first()
                .ok_or_else(|| anyhow::anyhow!("show needs a skill name"))?;
            let explicit = args.get("--node");
            if paths.names()?.contains(name) {
                return Ok(paths.skill(name)?.trim_end().to_string());
            }
            let node = match explicit {
                Some(raw) => Some(crate::node::resolve(&inv, raw)?),
                None => crate::environment::node_from_environment(&inv)?,
            };
            let node = node.ok_or_else(|| {
                anyhow::anyhow!(
                    "no tod skill named {name}; use --node to look in a project's overlay"
                )
            })?;
            let location = inv.client().read(|conn| {
                tod_store::fleet::node_actions::resolve_files_for_node(conn, &node.to_string())
            })?;
            let files = location
                .filter(|files| files.per_node() && files.agent_docs == tod_store::fleet::AgentDocs::Overlay)
                .ok_or_else(|| anyhow::anyhow!("this node has no overlay location"))?;
            let documents = match files.directory() {
                tod_store::fleet::FilesDirectory::Ready(cwd) => {
                    match tod_store::overlay::cached_skills(&cwd)? {
                        Some(files) => files,
                        None => tod_store::overlay::project_skills(&inv.data_root, &cwd)?,
                    }
                }
                _ => files
                    .repo_dir()
                    .map(|repo| tod_store::overlay::project_skills(&inv.data_root, &repo))
                    .transpose()?
                    .unwrap_or_default(),
            };
            let found = documents
                .iter()
                .find(|document| document.name() == name)
                .ok_or_else(|| anyhow::anyhow!("no overlay skill named {name} for this node"))?;
            Ok(tod_core::skills_context::project_skill_text(found))
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
    }
}
