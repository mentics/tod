//! What a golden sandbox says about the tod that made it, and what a tod
//! does about a golden it finds (`doc/runner-menu/design.md`, "Older build
//! meets newer golden").
//!
//! The golden carries tod's own files (relay, shim, Linux `tod-cli`,
//! supervisor, bundles), the toolchain and the checkout, which each node's
//! fork keeps, and the stamp that says whether this build can use it. A fork
//! that does not report this build's files gets them from the app, without
//! packages (`node::install_into_fork`): a cheap safety net, since a golden
//! made before Blaxel's 2026-11-11 fix still loses them in its forks' proxy
//! updates (`scripts/repro-blaxel-network-update-wipe.sh`). The install stamp is a
//! hash: it says "different", not "newer". The golden is therefore also
//! labelled with an order: the sync contract (`schema`, `wire`) and the
//! commit time of the build that made it. Making one is `tod_core`'s
//! `cloud_sync::golden` (it holds the files); this module is the part that
//! needs no network and no files.

use crate::blaxel::SandboxInfo;
use anyhow::{Result, bail};

/// `tod-install=<install stamp>`.
pub const LABEL_INSTALL: &str = "tod-install";
/// `tod-schema=<database schema of the build that made it>`.
pub const LABEL_SCHEMA: &str = "tod-schema";
/// `tod-wire=<sync wire version of the build that made it>`.
pub const LABEL_WIRE: &str = "tod-wire";
/// `tod-built=<commit time, unix seconds, of the build that made it>`.
pub const LABEL_BUILT: &str = "tod-built";
/// `tod-main=<true|false>`: whether the build that made it was on main (absent
/// on a golden made before this label, or by a build git could not place).
pub const LABEL_MAIN: &str = "tod-main";
/// `tod-kind=golden`: marks a sandbox tod made as a golden (and so one it may
/// delete when it makes a newer one).
pub const KIND_GOLDEN: &str = "golden";
/// `tod-repo=<owner>--<name>`: the repository the golden holds (see
/// [`repo_label`]), so the repository of a golden is read from its listing and
/// no sandbox has to be woken to ask.
pub const LABEL_REPO: &str = "tod-repo";
/// `tod-from=<sandbox>`: on a golden tod made by forking the workspace's
/// original golden (named here), with tod's files and no network update. Such a
/// golden holds no proxy routes, which `fork_golden` accepts because its
/// original had them (checked when it was made).
pub const LABEL_FROM: &str = "tod-from";
/// `tod-origin=true`: a golden tod built from an image (never updated), which a
/// refresh forks from instead of deleting.
pub const LABEL_ORIGIN: &str = "tod-origin";
/// `ready=true`: set last, once the golden passed its checks and has its files.
pub const LABEL_READY: &str = "ready";

/// What one tod build installs into a golden, or what a golden was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoldenStamp {
    /// `refresh::install_stamp()`: a hash of the files installed.
    pub install: String,
    /// The database schema of that build (`Contract::schema`).
    pub schema: u32,
    /// The sync wire version of that build (`Contract::wire`).
    pub wire: u32,
    /// The commit time of that build, unix seconds.
    pub built: u64,
    /// Whether that build's commit is on main: `None` when not known (a golden
    /// made before the label, or a build git could not place).
    pub on_main: Option<bool>,
}

impl GoldenStamp {
    /// Schema, then wire, then commit time: the order a build is newer in.
    fn order(&self) -> (u32, u32, u64) {
        (self.schema, self.wire, self.built)
    }

    /// `install ab12cd, schema 93, wire 1, built 2026-11-03 10:00 UTC` for messages.
    pub fn describe(&self) -> String {
        format!(
            "install {}, schema {}, wire {}, built {}",
            self.install.chars().take(12).collect::<String>(),
            self.schema,
            self.wire,
            time_text(self.built)
        )
    }

    /// The labels that say it (without `ready`, which is set last).
    pub fn labels(&self) -> Vec<(&'static str, String)> {
        let mut labels = vec![
            (LABEL_INSTALL, self.install.clone()),
            (LABEL_SCHEMA, self.schema.to_string()),
            (LABEL_WIRE, self.wire.to_string()),
            (LABEL_BUILT, self.built.to_string()),
        ];
        if let Some(on_main) = self.on_main {
            labels.push((LABEL_MAIN, on_main.to_string()));
        }
        labels
    }

    /// Reads a sandbox's labels. `None` when it carries no `tod-install`
    /// (a golden made by hand, or by a tod before this): the caller treats it
    /// as older than any build. A label that is there but not a number is an
    /// error, not an absent one.
    pub fn from_info(info: &SandboxInfo) -> Result<Option<Self>> {
        let Some(install) = info.label(LABEL_INSTALL).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        let number = |key: &str| -> Result<u64> {
            let text = info.label(key).ok_or_else(|| anyhow::anyhow!("{} has {LABEL_INSTALL} but no {key} label", info.name))?;
            text.parse::<u64>().map_err(|_| anyhow::anyhow!("{}'s {key} label is {text:?}, not a number", info.name))
        };
        let on_main = match info.label(LABEL_MAIN) {
            None | Some("") => None,
            Some("true") => Some(true),
            Some("false") => Some(false),
            Some(other) => bail!("{}'s {LABEL_MAIN} label is {other:?}, not true or false", info.name),
        };
        Ok(Some(Self {
            install: install.to_string(),
            schema: u32::try_from(number(LABEL_SCHEMA)?)?,
            wire: u32::try_from(number(LABEL_WIRE)?)?,
            built: number(LABEL_BUILT)?,
            on_main,
        }))
    }
}

/// `owner/name` as a label value: `owner--name`. A label value cannot hold a
/// `/`, and a GitHub owner never has two hyphens in a row, so the first `--`
/// is the separator and [`repo_from_label`] gives the repository back exactly.
/// A value over Blaxel's 63 characters is an error, never cut short.
pub fn repo_label(repo: &str) -> Result<String> {
    check_repo_slug(repo)?;
    let value = repo.replacen('/', "--", 1);
    if value.len() > 63 {
        bail!("{repo} is too long to record on its golden sandbox (a label value holds 63 characters, this needs {})", value.len());
    }
    Ok(value)
}

/// The repository a [`repo_label`] value stands for.
pub fn repo_from_label(value: &str) -> Result<String> {
    match value.split_once("--") {
        Some((owner, name)) if !owner.is_empty() && !name.is_empty() => Ok(format!("{owner}/{name}")),
        _ => bail!("the {LABEL_REPO} label {value:?} is not an owner--name repository"),
    }
}

/// The repository a sandbox's `tod-repo` label says it holds; `None` when it
/// has no such label (a golden made before the label, or by hand).
pub fn info_repo(info: &SandboxInfo) -> Result<Option<String>> {
    info.label(LABEL_REPO).filter(|v| !v.is_empty()).map(repo_from_label).transpose()
}

pub fn time_text(secs: u64) -> String {
    use std::time::{Duration, UNIX_EPOCH};
    let t = UNIX_EPOCH + Duration::from_secs(secs);
    // No date library here: seconds since the epoch, civil from days.
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, (rem % 3600) / 60)
}

/// Howard Hinnant's days-to-civil conversion.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// What to do about the golden found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Same stamp: fork it as it is.
    Use,
    /// Make a new golden from it and use that; `why` is said to the user.
    Refresh { why: String },
    /// The golden is newer than this build: refuse ([`refusal`]).
    Refuse,
}

/// Compares `mine` (this build's) with the golden's. `golden` is `None` when
/// it carries no stamp.
pub fn plan(mine: &GoldenStamp, golden: Option<&GoldenStamp>) -> Plan {
    let Some(theirs) = golden else {
        return Plan::Refresh { why: "it carries no tod-install label (it was not made by a tod that stamps its goldens)".to_string() };
    };
    if theirs.install == mine.install {
        return Plan::Use;
    }
    match theirs.order().cmp(&mine.order()) {
        std::cmp::Ordering::Less => Plan::Refresh {
            why: format!("it was made by an older tod ({}); this tod is {}", theirs.describe(), mine.describe()),
        },
        std::cmp::Ordering::Equal => Plan::Refresh {
            why: format!(
                "it holds different files from this tod's, of the same schema, wire, and commit ({} against {}): a build with local changes",
                theirs.describe(),
                mine.describe()
            ),
        },
        // Newer by order only means "built later", not "built from main": a
        // build nobody merged (another session's) can be the newest. It must
        // not block a build that is on main, the line every node's start
        // follows, so a golden an unmerged build made is refreshed forward.
        // An unknown line (an older golden) is still refused: nothing says it
        // is not main's.
        std::cmp::Ordering::Greater if mine.on_main == Some(true) && theirs.on_main == Some(false) => Plan::Refresh {
            why: format!(
                "it was made by a build that is not on main ({}); this tod is on main ({})",
                theirs.describe(),
                mine.describe()
            ),
        },
        std::cmp::Ordering::Greater => Plan::Refuse,
    }
}

/// The error for [`Plan::Refuse`]. Never refreshed back: that would break the
/// newer tod's users' sandboxes.
pub fn refusal(repo: &str, mine: &GoldenStamp, theirs: &GoldenStamp) -> String {
    format!(
        "The golden sandbox for {repo} was refreshed by a newer tod (install {}, schema {}); this tod is older \
         (install {}, schema {}). Update tod to make sandboxes for this project.",
        theirs.install, theirs.schema, mine.install, mine.schema
    )
}

/// [`plan`], with a refusal as the error.
pub fn decide(repo: &str, mine: &GoldenStamp, golden: Option<&GoldenStamp>) -> Result<Plan> {
    match (plan(mine, golden), golden) {
        (Plan::Refuse, Some(theirs)) => bail!("{}", refusal(repo, mine, theirs)),
        (plan, _) => Ok(plan),
    }
}

/// A name for a new golden of `repo` made at `now` (unix seconds):
/// `tod-golden-<owner>-<name>-<8 hex>`, at most 48 characters, of what a
/// sandbox name may hold.
pub fn new_name(repo: &str, now: u64) -> String {
    let slug: String = repo
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let suffix = format!("{:08x}", now & 0xffff_ffff);
    let room = 48 - "tod-golden-".len() - 1 - suffix.len();
    let slug: String = slug.chars().take(room).collect();
    format!("tod-golden-{}-{suffix}", slug.trim_end_matches('-'))
}

/// How a step of making a golden is retried when Blaxel says the sandbox is
/// still waking (a proxy update redeploys it, and for a while its calls answer
/// `WORKLOAD_UNAVAILABLE` or "currently not available").
#[derive(Debug, Clone, Copy)]
pub struct StepRetry {
    /// Tries in all, the first included.
    pub attempts: u32,
    pub initial: std::time::Duration,
    pub max: std::time::Duration,
}

impl Default for StepRetry {
    fn default() -> Self {
        Self { attempts: 6, initial: std::time::Duration::from_secs(3), max: std::time::Duration::from_secs(30) }
    }
}

/// Runs `step` (named `step_name`, on `sandbox`) and retries it while it fails
/// with a not-ready answer ([`crate::blaxel::error_is_not_ready`]), waiting
/// with doubled backoff by `sleep` (injected, so tests need no clock). Any
/// other failure comes back at once, unchanged. Running out of attempts is an
/// error naming the sandbox, the step, the attempts and Blaxel's last answer.
/// The step must be safe to run again.
pub fn retry_step<T>(
    sandbox: &str,
    step_name: &str,
    policy: &StepRetry,
    sleep: &mut dyn FnMut(std::time::Duration),
    progress: &mut dyn FnMut(&str),
    mut step: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut delay = policy.initial;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let err = match step() {
            Ok(value) => return Ok(value),
            Err(err) if crate::blaxel::error_is_not_ready(&err) => err,
            Err(err) => return Err(err),
        };
        if attempt >= policy.attempts {
            return Err(err.context(format!(
                "sandbox {sandbox} was still not available for the step \"{step_name}\" after {attempt} attempts (Blaxel's last answer is the cause)"
            )));
        }
        progress(&format!("{sandbox} is not ready yet for \"{step_name}\" (attempt {attempt} of {}); trying again in {}s…", policy.attempts, delay.as_secs()));
        sleep(delay);
        delay = (delay * 2).min(policy.max);
    }
}

/// What a failed refresh does about the golden it half made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HalfMade {
    /// Delete it: tod made it just now, and nothing uses it.
    Delete,
    /// Leave it, for this reason.
    Keep(String),
}

/// Decides [`HalfMade`] for `new`, the sandbox a failed refresh made from
/// `old`. `found` is Blaxel's record of `new` (`None`: it is gone or was never
/// made). Only a sandbox this refresh named itself ([`new_name`]'s
/// `tod-golden-` prefix) and different from the golden it started from is
/// deleted: never the previous good golden, never one the user made by hand
/// (`wsx-golden`).
pub fn half_made_action(new: &str, old: &str, found: Option<&SandboxInfo>) -> HalfMade {
    if new == old {
        return HalfMade::Keep(format!("{new} is the golden the refresh started from"));
    }
    if found.is_none() {
        return HalfMade::Keep(format!("{new} does not exist"));
    }
    if !new.starts_with("tod-golden-") {
        return HalfMade::Keep(format!("{new} was not named by tod's refresh"));
    }
    // Not judged by its `ready` label: a golden is labelled `ready` before
    // its files go in (see `label_golden`), and a fork inherits `ready` from
    // its original. A finished golden is the one `sandboxes.toml` points at,
    // and the callers run this before that.
    HalfMade::Delete
}

/// Whether a failed golden step left nothing at Blaxel: Blaxel has no sandbox
/// of the new name, or it was deleted. A kept one (`HalfMade::Keep`) or a
/// failed delete leaves a sandbox behind.
pub fn cleanup_left_nothing(exists: bool, action: &HalfMade, deleted: bool) -> bool {
    !exists || (matches!(action, HalfMade::Delete) && deleted)
}

/// Whether a failed fork is made again, once, from the repository's current
/// original: only when a look at Blaxel found the **source gone**
/// (`source_exists == Some(false)`; a failed look is `None` and never retries),
/// it has not been retried yet, and the cleanup after the failure found the
/// target name not at Blaxel (`target_left_nothing`). Anything else keeps the
/// "never make a second golden" rule.
pub fn retry_from_new_source(source_exists: Option<bool>, already_retried: bool, target_left_nothing: bool) -> bool {
    source_exists == Some(false) && !already_retried && target_left_nothing
}

/// Carried in the error chain (`err.downcast_ref::<LeftBehind>()`) of a failed
/// golden step that left a half-made sandbox at Blaxel. Whoever would try the
/// step again must not: another attempt makes another golden, with another
/// name, and this one stays.
/// Its text is the whole message for the user (the original error first,
/// then the sandbox's name and what to do about it).
#[derive(Debug)]
pub struct LeftBehind(pub String, pub Option<String>);

impl LeftBehind {
    /// A failure that names no one sandbox (several joined, or a record that
    /// could not be written).
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into(), None)
    }

    /// A failure of the call that makes `target`: the name the record keeps,
    /// never parsed back out of the text (the text names the source first).
    pub fn with_target(text: impl Into<String>, target: &str) -> Self {
        Self(text.into(), Some(target.to_string()))
    }

    /// The sandbox this failure may have left, when it is known.
    pub fn target(&self) -> Option<&str> {
        self.1.as_deref()
    }
}

impl std::fmt::Display for LeftBehind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LeftBehind {}

/// Where the golden of a repository comes from (gap 15 of
/// `doc/runner-menu/live-check-2026-11.md`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The repository's golden exists: make the next one from it.
    Refresh { from: String },
    /// There is no golden holding this repository: make one from a fresh
    /// image sandbox, with tod's files installed and the repository cloned.
    /// `why` is said to the user.
    Build { why: String },
}

/// Chooses the [`Source`] for `repo` (normalized `owner/name`, lower case)
/// from its golden entry `own` (its name, and whether Blaxel still has it):
/// refreshed from it when there is one, else built. Never a fork of another repository's golden.
pub fn decide_source(repo: &str, own: Option<(&str, bool)>) -> Source {
    match own {
        Some((own, true)) => Source::Refresh { from: own.to_string() },
        Some((own, false)) => Source::Build {
            why: format!("the golden sandbox {own} for {repo} no longer exists (it was deleted outside tod)"),
        },
        None => Source::Build { why: format!("{repo} has no golden sandbox") },
    }
}

/// `owner/name` as GitHub spells it, safe to put in a clone command: letters,
/// digits, `-`, `_` and `.` only, neither part empty, `.` or `..`.
pub fn check_repo_slug(repo: &str) -> Result<()> {
    let ok = |part: &str| {
        !part.is_empty() && part != "." && part != ".." && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    match repo.split_once('/') {
        Some((owner, name)) if ok(owner) && ok(name) => Ok(()),
        _ => bail!("{repo:?} is not a GitHub repository (owner/name, with letters, digits, - _ . only)"),
    }
}

/// The HTTPS clone URL of `repo` (no credentials: the sandbox's proxy adds
/// the user's GitHub token to what is sent to `github.com`).
pub fn clone_url(repo: &str) -> Result<String> {
    check_repo_slug(repo)?;
    Ok(format!("https://github.com/{repo}.git"))
}

/// Run in a fresh sandbox to put `repo`'s checkout where a node's fork finds
/// it ([`crate::node::WORKSPACE_DIR`], which the relay and supervisor probe
/// first): clones through the proxy (git's CA is the proxy's), then
/// initializes every submodule recursively. Fails with a message naming the
/// repository when the clone cannot be made. GitHub SSH URLs (a
/// submodule's `git@github.com:owner/name`) are rewritten to HTTPS in the
/// system git config, kept in the golden and its forks: the sandbox reaches
/// GitHub only over HTTPS, where its proxy adds the token.
pub fn clone_script(repo: &str) -> Result<String> {
    let url = crate::relay::shell_quote(&clone_url(repo)?);
    let dir = crate::relay::shell_quote(crate::node::WORKSPACE_DIR);
    Ok(format!(
        "set -e\n\
         {retry}\n\
         if [ -n \"$SSL_CERT_FILE\" ]; then git config --system http.sslCAInfo \"$SSL_CERT_FILE\"; fi\n\
         git config --system --replace-all url.https://github.com/.insteadOf git@github.com:\n\
         git config --system --add url.https://github.com/.insteadOf ssh://git@github.com/\n\
         if [ -d {dir}/.git ]; then echo \"{dir} already holds a checkout\" >&2; exit 1; fi\n\
         mkdir -p \"$(dirname {dir})\"\n\
         if ! tod_fetch_retry git clone --quiet {url} {dir}; then echo \"$out\" >&2; echo \"cloning {repo} failed (git's message is above): a private repository needs the GitHub token stored in tod, with access to it\" >&2; exit 1; fi\n\
         cd {dir}\n\
         if [ -f .gitmodules ]; then \
         if ! tod_fetch_retry git submodule update --init --recursive --quiet; then echo \"$out\" >&2; echo \"{repo} cloned, but its submodules did not initialize: the token needs access to them too\" >&2; exit 1; fi; fi\n",
        retry = crate::git_retry::FETCH_RETRY_SH,
    ))
}

/// The `POST /sandboxes` body of the sandbox a golden is built in: from
/// `image`, with the given proxy (holding the user's GitHub token, so the
/// clone can read a private repository), labelled `tod-kind=golden` and
/// `keep-when-idle=true` from the start (not `ready`: that is set last).
pub fn build_body(name: &str, image: &str, region: &str, memory_mb: u32, proxy: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "metadata": {
            "name": name,
            "labels": { "tod-kind": KIND_GOLDEN, (crate::blaxel::LABEL_KEEP_WHEN_IDLE): crate::blaxel::KEEP_WHEN_IDLE_YES },
        },
        "spec": {
            "region": region,
            "runtime": {
                "image": image,
                "memory": memory_mb,
                "ports": [{ "name": "tod-relay", "target": crate::blaxel::RELAY_PORT, "protocol": "HTTP" }],
                "envs": [
                    { "name": "GH_TOKEN", "value": crate::node::GH_TOKEN_PLACEHOLDER },
                    { "name": "NODE_USE_ENV_PROXY", "value": "1" },
                ],
            },
            "network": { "proxy": proxy },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seen live: the workspace golden was replaced during the fork and the fork
    /// timed out. Only a source verified gone, a target verified not there and
    /// no earlier retry make tod fork again; everything else keeps "never make
    /// a second golden".
    #[test]
    fn a_fork_is_made_again_only_from_a_gone_source_with_no_target_and_once() {
        assert!(retry_from_new_source(Some(false), false, true));
        assert!(!retry_from_new_source(Some(true), false, true), "the source is still there");
        assert!(!retry_from_new_source(None, false, true), "the look at the source failed");
        assert!(!retry_from_new_source(Some(false), false, false), "the target may exist");
        assert!(!retry_from_new_source(Some(false), true, true), "only once");
    }

    fn line_stamp(schema: u32, built: u64, on_main: Option<bool>) -> GoldenStamp {
        GoldenStamp { install: format!("i{schema}-{built}"), schema, wire: 1, built, on_main }
    }

    /// Seen live (2026-11-11): another session's build, not on main, refreshed the
    /// golden every root shares, and main's build then refused it as "newer",
    /// blocking Start for every node.
    #[test]
    fn a_golden_an_unmerged_build_made_never_blocks_a_build_on_main() {
        let main = line_stamp(93, 100, Some(true));
        let unmerged_newer = line_stamp(94, 200, Some(false));
        assert!(matches!(plan(&main, Some(&unmerged_newer)), Plan::Refresh { .. }));
        assert!(decide("a/b", &main, Some(&unmerged_newer)).is_ok());
        // A newer golden from main (or of unknown line) is still never refreshed back.
        assert_eq!(plan(&main, Some(&line_stamp(94, 200, Some(true)))), Plan::Refuse);
        assert_eq!(plan(&main, Some(&line_stamp(94, 200, None))), Plan::Refuse);
        // An unmerged build does not get this: it is refused by a newer golden as before.
        assert_eq!(plan(&line_stamp(93, 100, Some(false)), Some(&line_stamp(94, 200, Some(false)))), Plan::Refuse);
        assert_eq!(plan(&line_stamp(93, 100, None), Some(&unmerged_newer)), Plan::Refuse);
    }

    #[test]
    fn the_line_a_golden_was_built_on_round_trips_through_its_labels() {
        for on_main in [Some(true), Some(false), None] {
            let s = line_stamp(93, 100, on_main);
            let owned = s.labels();
            let labels: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let info = info_named("g", &labels);
            assert_eq!(GoldenStamp::from_info(&info).unwrap(), Some(s));
        }
        let mut bad = line_stamp(93, 100, None).labels().into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Vec<_>>();
        bad.push((LABEL_MAIN.to_string(), "maybe".to_string()));
        let bad: Vec<(&str, &str)> = bad.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert!(GoldenStamp::from_info(&info_named("g", &bad)).is_err());
    }

    fn info_named(name: &str, labels: &[(&str, &str)]) -> SandboxInfo {
        SandboxInfo {
            name: name.into(),
            status: "DEPLOYED".into(),
            state: None,
            url: None,
            image: String::new(),
            labels: labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            volumes: vec![],
            node_env: vec![],
        }
    }

    #[test]
    fn a_repository_round_trips_through_its_label() {
        for repo in ["joel-cofactr/build-test", "Cofactr/workspace", "a/b--c", "o/x.y_z"] {
            let label = repo_label(repo).unwrap();
            assert!(!label.contains('/'));
            assert_eq!(repo_from_label(&label).unwrap(), repo);
        }
        assert!(repo_label("not-a-repo").is_err());
        let long = format!("owner/{}", "n".repeat(60));
        assert!(repo_label(&long).unwrap_err().to_string().contains("too long"));
        assert!(repo_from_label("nodashes").is_err());
    }

    #[test]
    fn a_golden_says_its_repository_or_nothing() {
        assert_eq!(info_repo(&info_named("g", &[])).unwrap(), None);
        assert_eq!(info_repo(&info_named("g", &[(LABEL_REPO, "a--b")])).unwrap().as_deref(), Some("a/b"));
        assert!(info_repo(&info_named("g", &[(LABEL_REPO, "garbled")])).is_err());
    }

    fn fast() -> StepRetry {
        StepRetry { attempts: 4, initial: std::time::Duration::from_secs(1), max: std::time::Duration::from_secs(3) }
    }

    #[test]
    fn a_step_that_is_not_ready_is_retried_with_doubling_backoff_until_it_works() {
        let mut calls = 0;
        let mut slept = Vec::new();
        let mut said = Vec::new();
        let out = retry_step(
            "tod-golden-a-b-1",
            "install",
            &fast(),
            &mut |d| slept.push(d.as_secs()),
            &mut |m| said.push(m.to_string()),
            || {
                calls += 1;
                if calls < 4 { Err(anyhow::anyhow!("Resource 'sbx-x' is currently not available")) } else { Ok(calls) }
            },
        );
        assert_eq!(out.unwrap(), 4);
        assert_eq!(slept, vec![1, 2, 3], "doubling, capped at max");
        assert_eq!(said.len(), 3);
    }

    #[test]
    fn running_out_of_attempts_names_the_sandbox_step_attempts_and_last_answer() {
        let mut calls = 0;
        let err = retry_step("tod-golden-a-b-1", "set labels", &fast(), &mut |_| {}, &mut |_| {}, || -> Result<()> {
            calls += 1;
            Err(anyhow::anyhow!("404 (WORKLOAD_UNAVAILABLE) The workload is not ready yet"))
        })
        .unwrap_err();
        assert_eq!(calls, 4);
        let text = format!("{err:#}");
        for want in ["tod-golden-a-b-1", "set labels", "4 attempts", "WORKLOAD_UNAVAILABLE"] {
            assert!(text.contains(want), "{want} missing from {text}");
        }
    }

    #[test]
    fn any_other_failure_is_not_retried() {
        let mut calls = 0;
        let mut slept = 0;
        let err = retry_step("g", "install", &fast(), &mut |_| slept += 1, &mut |_| {}, || -> Result<()> {
            calls += 1;
            Err(anyhow::anyhow!("making /opt/tod failed: no space left"))
        })
        .unwrap_err();
        assert_eq!((calls, slept), (1, 0));
        assert!(err.to_string().contains("no space left"));
    }

    #[test]
    fn a_retry_is_only_safe_when_the_cleanup_left_nothing() {
        assert!(cleanup_left_nothing(false, &HalfMade::Keep("does not exist".into()), false));
        assert!(cleanup_left_nothing(true, &HalfMade::Delete, true));
        // Kept, or the delete failed: a sandbox is still there.
        assert!(!cleanup_left_nothing(true, &HalfMade::Keep("not tod's".into()), false));
        assert!(!cleanup_left_nothing(true, &HalfMade::Delete, false));
        let err = anyhow::Error::new(LeftBehind::new("fork x: 502 Bad Gateway; tod-golden-x may exist"));
        assert!(err.downcast_ref::<LeftBehind>().is_some());
    }

    #[test]
    fn only_an_unfinished_golden_tod_just_named_is_deleted() {
        let half = info_named("tod-golden-a-b-1", &[("tod-kind", "golden")]);
        assert_eq!(half_made_action("tod-golden-a-b-1", "wsx-golden", Some(&half)), HalfMade::Delete);
        // Nothing made: nothing to delete.
        assert!(matches!(half_made_action("tod-golden-a-b-1", "wsx-golden", None), HalfMade::Keep(_)));
        // The golden it started from, even when it is the user's or the only good one.
        let old = info_named("tod-golden-a-b-0", &[]);
        assert!(matches!(half_made_action("tod-golden-a-b-0", "tod-golden-a-b-0", Some(&old)), HalfMade::Keep(_)));
        // A name tod's refresh did not give.
        let mine = info_named("wsx-golden", &[]);
        assert!(matches!(half_made_action("wsx-golden", "tod-golden-a-b-0", Some(&mine)), HalfMade::Keep(_)));
        // Labelled ready before its files went in: still half made.
        let ready = info_named("tod-golden-a-b-1", &[(LABEL_READY, "true")]);
        assert_eq!(half_made_action("tod-golden-a-b-1", "wsx-golden", Some(&ready)), HalfMade::Delete);
    }

    fn stamp(install: &str, schema: u32, wire: u32, built: u64) -> GoldenStamp {
        GoldenStamp { install: install.into(), schema, wire, built, on_main: None }
    }

    #[test]
    fn the_same_stamp_is_used_as_it_is() {
        let s = stamp("aaa", 93, 1, 100);
        assert_eq!(plan(&s, Some(&s.clone())), Plan::Use);
        // Whatever the order says: the same files are the same.
        assert_eq!(plan(&s, Some(&stamp("aaa", 1, 1, 1))), Plan::Use);
    }

    #[test]
    fn an_older_golden_is_refreshed_forward_by_schema_then_wire_then_time() {
        let mine = stamp("bbb", 93, 1, 100);
        for older in [stamp("aaa", 92, 1, 999), stamp("aaa", 93, 0, 999), stamp("aaa", 93, 1, 99)] {
            match plan(&mine, Some(&older)) {
                Plan::Refresh { why } => assert!(why.contains("older tod"), "{why}"),
                other => panic!("{older:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_newer_golden_is_refused_naming_the_repository_and_both_stamps() {
        let mine = stamp("bbb", 93, 1, 100);
        for newer in [stamp("ccc", 94, 1, 1), stamp("ccc", 93, 2, 1), stamp("ccc", 93, 1, 101)] {
            assert_eq!(plan(&mine, Some(&newer)), Plan::Refuse);
            let err = decide("acme/widget", &mine, Some(&newer)).unwrap_err().to_string();
            assert!(err.contains("acme/widget"), "{err}");
            assert!(err.contains("install ccc") && err.contains(&format!("schema {}", newer.schema)), "{err}");
            assert!(err.contains("install bbb, schema 93"), "{err}");
            assert!(err.contains("Update tod"), "{err}");
        }
    }

    #[test]
    fn the_same_order_with_a_different_stamp_is_refreshed_and_says_so() {
        let mine = stamp("bbb", 93, 1, 100);
        match plan(&mine, Some(&stamp("aaa", 93, 1, 100))) {
            Plan::Refresh { why } => assert!(why.contains("local changes"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_golden_with_no_stamp_is_refreshed() {
        let mine = stamp("bbb", 93, 1, 100);
        assert!(matches!(plan(&mine, None), Plan::Refresh { .. }));
    }

    #[test]
    fn labels_round_trip_and_a_bad_one_is_an_error() {
        let s = stamp("abc123", 93, 1, 1_762_000_000);
        let mut info = SandboxInfo {
            name: "g".into(),
            status: "DEPLOYED".into(),
            state: None,
            url: None,
            image: String::new(),
            labels: vec![],
            volumes: vec![],
            node_env: vec![],
        };
        assert_eq!(GoldenStamp::from_info(&info).unwrap(), None);
        for (k, v) in s.labels() {
            info.labels.push((k.to_string(), v));
        }
        assert_eq!(GoldenStamp::from_info(&info).unwrap(), Some(s));
        info.labels.retain(|(k, _)| k != LABEL_SCHEMA);
        info.labels.push((LABEL_SCHEMA.into(), "x".into()));
        assert!(GoldenStamp::from_info(&info).is_err());
        info.labels.retain(|(k, _)| k != LABEL_SCHEMA);
        assert!(GoldenStamp::from_info(&info).is_err());
    }

    #[test]
    fn a_new_golden_name_fits_a_sandbox_name() {
        let n = new_name("Acme/A-Very-Long-Repository-Name-Indeed-Yes", 1_762_000_000);
        assert!(n.len() <= 48, "{n} is {}", n.len());
        assert!(n.starts_with("tod-golden-acme-a-very"), "{n}");
        assert!(n.ends_with("-6905fc80"), "{n}");
        assert_eq!(new_name("a/b", 1), "tod-golden-a-b-00000001");
    }

    #[test]
    fn built_is_shown_as_a_date() {
        assert_eq!(time_text(0), "1970-01-01 00:00 UTC");
        assert_eq!(time_text(1_762_000_000), "2025-11-01 12:26 UTC");
    }

    #[test]
    fn a_repository_with_no_golden_is_built_never_forked_from_anothers() {
        assert_eq!(decide_source("o/r", Some(("tod-golden-o-r-1", true))), Source::Refresh { from: "tod-golden-o-r-1".into() });
        // Deleted outside tod (the idle prune): built again, saying so.
        match decide_source("o/r", Some(("tod-golden-o-r-1", false))) {
            Source::Build { why } => assert!(why.contains("tod-golden-o-r-1") && why.contains("no longer exists"), "{why}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(decide_source("o/r", None), Source::Build { .. }));
    }

    #[test]
    fn a_repository_name_must_be_safe_to_clone() {
        for good in ["joel-cofactr/build-test", "a/b.c", "A_b/c-d"] {
            check_repo_slug(good).unwrap();
        }
        for bad in ["build-test", "a/", "/b", "a/b/c", "a/..", "a b/c", "a/b;rm", "a/$(x)", "a/b'c"] {
            assert!(check_repo_slug(bad).is_err(), "{bad}");
        }
        assert_eq!(clone_url("o/r").unwrap(), "https://github.com/o/r.git");
        assert!(clone_url("o/r;x").is_err());
    }

    #[test]
    fn the_clone_goes_to_the_directory_a_fork_looks_in_and_takes_submodules() {
        let s = clone_script("joel-cofactr/build-test").unwrap();
        assert!(s.contains("tod_fetch_retry git clone --quiet https://github.com/joel-cofactr/build-test.git /workspace/repo"), "{s}");
        assert!(s.contains("tod_fetch_retry git submodule update --init --recursive"), "{s}");
        assert!(s.contains(crate::git_retry::FETCH_RETRY_SH), "{s}");
        assert!(s.contains("submodule update --init --recursive"), "{s}");
        // Submodules named by SSH URL come over HTTPS, through the proxy.
        assert!(s.contains("--replace-all url.https://github.com/.insteadOf git@github.com:"), "{s}");
        assert!(s.contains("cloning joel-cofactr/build-test failed") && s.contains("token"), "{s}");
        // The same directory the checkout probe puts first.
        assert!(crate::node::WORKSPACE_PROBE.contains(crate::node::WORKSPACE_DIR));
        assert!(clone_script("bad").is_err());
    }

    #[test]
    fn the_build_body_is_a_golden_with_the_given_proxy_and_not_ready() {
        let body = build_body("tod-golden-o-r-1", "sandbox/x:latest", "us-pdx-1", 4096, serde_json::json!({"enabled": true}));
        assert_eq!(body["metadata"]["labels"]["tod-kind"], "golden");
        assert_eq!(body["metadata"]["labels"]["keep-when-idle"], "true");
        assert!(body["metadata"]["labels"].get("ready").is_none());
        assert_eq!(body["spec"]["runtime"]["image"], "sandbox/x:latest");
        assert_eq!(body["spec"]["network"]["proxy"]["enabled"], true);
    }
}
