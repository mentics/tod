//! Where a Linear ticket id or a pull request named in the app leads. The window reads this
//! (held for the whole process) as it draws text; [`refresh`] fills it from
//! the data root, off the UI thread.
//!
//! An id is recognised when it is a ticket some task or collected issue has,
//! or when its team key is one of theirs (`ENG-99` written by an agent about a
//! ticket tod does not hold), so `UTF-8` and `SHA-256` stay plain.
//!
//! A pull request is its GitHub URL, `owner/repo#12`, or, where one task's
//! linked pull requests settle which is meant, `repo#12` or `#12`.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{RwLock, atomic::{AtomicBool, Ordering}},
};

use anyhow::Result;
use tod_store::{CredentialStore, fleet::FleetStore, resolve_linear_api_key};

#[derive(Clone, Debug, Default)]
pub struct RefLinks {
    /// The workspace's URL slug, once known.
    workspace: Option<String>,
    /// Why there is no slug, when tickets exist and none could be found.
    problem: Option<String>,
    /// Each collected issue's own URL, by upper-case id.
    urls: HashMap<String, String>,
    tickets: HashSet<String>,
    teams: HashSet<String>,
    /// The linked pull requests' URLs, by each shorter name (`repo#12`,
    /// `#12`); none where two share it.
    pulls: HashMap<String, Option<String>>,
}

impl RefLinks {
    /// Links for `tickets` in the workspace `slug`.
    pub fn new(slug: Option<&str>, tickets: impl IntoIterator<Item = String>) -> Self {
        let mut links = Self { workspace: slug.map(str::to_string), ..Self::default() };
        for ticket in tickets {
            links.add(&ticket);
        }
        links
    }

    fn add(&mut self, ticket: &str) {
        let ticket = ticket.to_ascii_uppercase();
        if let Some((team, number)) = ticket.rsplit_once('-')
            && !team.is_empty()
            && !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
        {
            self.teams.insert(team.to_string());
            self.tickets.insert(ticket);
        }
    }

    /// A pull request some task links, by its URL.
    pub fn add_pull(&mut self, url: &str) {
        let Some((_, repo, number)) = pull_of(url) else { return };
        let url = url.trim_end_matches('/').to_string();
        for name in [format!("{repo}#{number}"), format!("#{number}")] {
            let held = self.pulls.entry(name.to_ascii_lowercase()).or_insert_with(|| Some(url.clone()));
            if held.as_ref().is_some_and(|held| *held != url) {
                *held = None;
            }
        }
    }

    /// The URL of the pull request `name` (`owner/repo#12`, `repo#12`, `#12`).
    pub fn pull_url(&self, name: &str) -> Option<String> {
        let (repo, number) = name.split_once('#')?;
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        match repo.split_once('/') {
            Some((owner, repo)) if !owner.is_empty() && !repo.is_empty() && !repo.contains('/') => {
                Some(format!("https://github.com/{owner}/{repo}/pull/{number}"))
            }
            Some(_) => None,
            None => self.pulls.get(&name.to_ascii_lowercase()).cloned().flatten(),
        }
    }

    /// The URL of the ticket `id`, if it is one and the workspace is known.
    pub fn url(&self, id: &str) -> Option<String> {
        let upper = id.to_ascii_uppercase();
        if let Some(url) = self.urls.get(&upper) {
            return Some(url.clone());
        }
        let team = upper.rsplit_once('-')?.0;
        // Lower case is a ticket only where it is one tod holds: `eng-2` in a
        // branch name is not.
        if !self.tickets.contains(&upper) && !(id == upper && self.teams.contains(team)) {
            return None;
        }
        self.workspace.as_ref().map(|slug| format!("https://linear.app/{slug}/issue/{upper}"))
    }

    /// The ticket ids and pull requests in `text` that lead somewhere, in
    /// order, with their URLs.
    pub fn find(&self, text: &str) -> Vec<(Range<usize>, String)> {
        let pulls = self.find_pulls(text);
        let mut found = Vec::new();
        let in_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let mut from = 0;
        while from < text.len() {
            let Some(start) = text[from..].find(in_word).map(|at| from + at) else { break };
            let end = text[start..].find(|c| !in_word(c)).map_or(text.len(), |at| start + at);
            from = end;
            // Not a piece of a path, a URL or a slug (`task/ENG-1`, `/issue/ENG-1`).
            if text[..start].ends_with(['/', '.', '\\', '=', '#']) || text[end..].starts_with('/') {
                continue;
            }
            let word = text[start..end].trim_matches(['-', '_']);
            let start = start + text[start..end].find(word).unwrap_or_default();
            let at = start..start + word.len();
            if let Some(url) = self.url(word)
                && !pulls.iter().any(|(pull, _)| pull.start < at.end && at.start < pull.end)
            {
                found.push((at, url));
            }
        }
        found.extend(pulls);
        found.sort_by_key(|(at, _)| at.start);
        found
    }

    fn find_pulls(&self, text: &str) -> Vec<(Range<usize>, String)> {
        let mut found = Vec::new();
        let ends = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '`' | ',' | ';' | '*');
        let mut from = 0;
        while from < text.len() {
            let Some(start) = text[from..].find(|c| !ends(c)).map(|at| from + at) else { break };
            let end = text[start..].find(ends).map_or(text.len(), |at| start + at);
            from = end;
            let word = text[start..end].trim_end_matches(['.', ':', '!', '?']);
            let url = if word.starts_with("https://github.com/") {
                pull_of(word).map(|_| word.to_string())
            } else {
                self.pull_url(word)
            };
            if let Some(url) = url {
                found.push((start..start + word.len(), url));
            }
        }
        found
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }
}

static CURRENT: RwLock<Option<RefLinks>> = RwLock::new(None);

/// What [`refresh`] or [`set`] last found.
pub fn current() -> RefLinks {
    CURRENT.read().unwrap_or_else(|held| held.into_inner()).clone().unwrap_or_default()
}

pub fn set(links: RefLinks) {
    *CURRENT.write().unwrap_or_else(|held| held.into_inner()) = Some(links);
}

/// Read the tickets and the workspace from the data root and [`set`] them.
/// Where nothing on disk names the workspace, Linear is asked once a run with
/// the app's API key, on a thread of its own.
pub fn refresh(fleet: &FleetStore) -> Result<()> {
    let (tickets, urls, linked) = fleet.read(|conn| {
        let linked = conn
            .prepare("SELECT linked_prs FROM node_fields WHERE linked_prs != '[]'")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let tickets = conn
            .prepare("SELECT ticket FROM node_fields WHERE ticket IS NOT NULL")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let urls = conn
            .prepare("SELECT identifier, url FROM linear_collection_issues WHERE url != ''")?
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok((tickets, urls, linked))
    })?;
    let root = fleet.paths().root().to_path_buf();
    let slug = tod_integration::linear_issue_url(None, &root, "")
        .as_deref()
        .and_then(slug_of)
        .or_else(|| urls.iter().find_map(|(_, url)| slug_of(url)));
    let mut links = RefLinks::new(slug.as_deref(), tickets);
    for (id, url) in urls {
        links.add(&id);
        links.urls.insert(id.to_ascii_uppercase(), url);
    }
    for raw in linked {
        for url in serde_json::from_str::<Vec<String>>(&raw)? {
            links.add_pull(&url);
        }
    }
    let unknown = links.workspace.is_none() && !links.tickets.is_empty();
    links.problem = current().problem.filter(|_| unknown);
    set(links);
    static ASKED: AtomicBool = AtomicBool::new(false);
    if unknown && !ASKED.swap(true, Ordering::SeqCst) {
        std::thread::Builder::new().name("tod-linear-workspace".into()).spawn(move || {
            let asked = resolve_linear_api_key(&CredentialStore::from_data_root(&root))
                .ok_or_else(|| "no Linear API key is set in Settings".to_string())
                .and_then(|key| {
                    tod_integration::LinearDataSource::with_data_root(root.clone())
                        .fetch_and_cache_introspection(&key)
                        .map_err(|error| error.to_string())
                });
            let mut links = current();
            match asked {
                Ok(found) => links.workspace = Some(found.workspace_slug),
                Err(error) => {
                    tracing::error!("Ticket ids are not links: the Linear workspace is unknown: {error}");
                    links.problem = Some(format!("No Linear link: the workspace is unknown ({error})."));
                }
            }
            set(links);
        })?;
    }
    Ok(())
}

/// `owner`, `repo` and number of `https://github.com/owner/repo/pull/12...`.
fn pull_of(url: &str) -> Option<(&str, &str, u64)> {
    let mut parts = url.strip_prefix("https://github.com/")?.split(['/', '?', '#']);
    let (owner, repo, pull) = (parts.next()?, parts.next()?, parts.next()?);
    let number = parts.next()?.parse().ok()?;
    (pull == "pull" && !owner.is_empty() && !repo.is_empty()).then_some((owner, repo, number))
}

/// The workspace in `https://linear.app/<workspace>/issue/...`.
fn slug_of(url: &str) -> Option<String> {
    let slug = url.strip_prefix("https://linear.app/")?.split_once("/issue/")?.0;
    (!slug.is_empty()).then(|| slug.to_string())
}

#[cfg(test)]
mod tests {
    use super::RefLinks;

    #[test]
    fn finds_pull_requests() {
        let mut links = RefLinks::default();
        links.add_pull("https://github.com/o/app/pull/12");
        links.add_pull("https://github.com/o/app/pull/3");
        links.add_pull("https://github.com/o/lib/pull/3");
        let found = |text: &str| links.find(text).into_iter().map(|(_, url)| url).collect::<Vec<_>>();
        let app = "https://github.com/o/app/pull/12";
        assert_eq!(found("#12, app#12 and (PR #12)."), [app, app, app]);
        assert_eq!(found("see https://github.com/x/y/pull/9."), ["https://github.com/x/y/pull/9"]);
        assert_eq!(found("x/y#4"), ["https://github.com/x/y/pull/4"]);
        assert!(found("#3 #99 step#1 a/b/c#2").is_empty());
    }

    #[test]
    fn finds_tickets_and_nothing_that_only_looks_like_one() {
        let links = RefLinks::new(Some("acme"), ["ENG-1".to_string(), "ab2-7".to_string()]);
        let found = |text: &str| links.find(text).into_iter().map(|(at, _)| text[at].to_string()).collect::<Vec<_>>();
        assert_eq!(found("ENG-1: fix (ENG-99), AB2-7 and ab2-7."), ["ENG-1", "ENG-99", "AB2-7", "ab2-7"]);
        assert!(found("UTF-8 task/ENG-1 eng-99 ENG-1-fix XENG-1 https://x.test/issue/ENG-1").is_empty());
        assert_eq!(links.url("eng-1").as_deref(), Some("https://linear.app/acme/issue/ENG-1"));
        assert_eq!(RefLinks::new(None, ["ENG-1".to_string()]).url("ENG-1"), None);
    }
}
