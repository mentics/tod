//! Quota reset times and provider selection for TOD sessions.

use anyhow::{Context, Result, bail};
use chrono::{
    DateTime, Datelike, Duration as ChronoDuration, FixedOffset, Local, NaiveDate, NaiveDateTime,
    NaiveTime, TimeZone, Utc,
};
use fs2::FileExt;
use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;
use tod_agent::agent_launch::{ModelTier, default_effort_for, efforts_for};
use tod_agent::{AgentLaunchOptions, AgentPlatform};
/// When an unreadable reset is assumed to be.
pub const FALLBACK: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How near a usage limit's reset must be for the node to wait for it instead
/// of falling back to the other provider: 4 minutes 30 seconds. Claude's
/// prompt cache lives 5 minutes by default, so the wait must stay under that,
/// with room for the time to wake and send the first request. A wait that
/// short returns to the session with its cached context still warm; falling
/// back starts a whole new session on the other provider, which has to read
/// the context in again and costs more.
pub const WAIT_BEFORE_FALLBACK: std::time::Duration = std::time::Duration::from_secs(270);

/// How long past the reset the wait ends, so the retry never lands on the
/// limit's own edge.
pub const WAIT_PAST_RESET: std::time::Duration = std::time::Duration::from_secs(5);

/// When to retry instead of falling back, for a usage limit seen at `now_ms`:
/// `Some(reset + `[`WAIT_PAST_RESET`]`)` when the reset was read from the
/// message and is less than [`WAIT_BEFORE_FALLBACK`] away, else `None` (an
/// unread reset is only a guess, so it is never waited for).
pub fn wait_instead_of_fallback(limit: &UsageLimit, now_ms: i64) -> Option<i64> {
    let remaining = limit.reset_at_ms.checked_sub(now_ms)?;
    (limit.parsed && remaining < WAIT_BEFORE_FALLBACK.as_millis() as i64)
        .then(|| limit.reset_at_ms + WAIT_PAST_RESET.as_millis() as i64)
}

/// A usage limit found in an agent's message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UsageLimit {
    /// When it resets, ms since the epoch.
    pub reset_at_ms: i64,
    /// Whether that was read from the message (else it is [`FALLBACK`]).
    pub parsed: bool,
}

/// Whether `text` says a usage limit was reached, and when it resets.
pub fn detect(text: &str, now_ms: i64) -> Option<UsageLimit> {
    use tod_store::incident_class::{acp_rate_limit_reset_ms, acp_usage_window_without_reset};

    if let Some(reset_at_ms) = acp_rate_limit_reset_ms(text).filter(|at| *at > now_ms) {
        return Some(UsageLimit {
            reset_at_ms,
            parsed: true,
        });
    }
    if let Some(window) = acp_usage_window_without_reset(text) {
        // Claude's message still says when ("resets 8:10pm (UTC)") even when
        // its structured data has no `resetsAt`: read that before guessing an
        // hour (the live 2026-12-04 incident).
        if let Some(reset_at_ms) = clock_time(&text.to_lowercase(), now_ms).filter(|at| *at > now_ms) {
            return Some(UsageLimit {
                reset_at_ms,
                parsed: true,
            });
        }
        return Some(UsageLimit {
            reset_at_ms: check_after(window, now_ms),
            parsed: false,
        });
    }
    let lower = text.to_lowercase();
    let is_limit = lower.contains("usage limit reached")
        || lower.contains("usage_limit_reached")
        || lower.contains("hit your usage limit")
        || lower.contains("reached your usage limit")
        || lower.contains("hour limit reached")
        || lower.contains("weekly limit reached")
        || lower.contains("hit your 5-hour limit")
        || lower.contains("hit your weekly limit")
        || lower.contains("hit your limit");
    if !is_limit {
        return None;
    }
    let reset = epoch_suffix(text)
        .or_else(|| structured_reset(text))
        .or_else(|| {
            text.split_whitespace().find_map(|word| {
                DateTime::parse_from_rfc3339(word.trim_matches([',', '.', '(', ')', '"']))
                    .ok()
                    .map(|date| date.timestamp_millis())
            })
        })
        .or_else(|| codex_retry_time(&lower, now_ms))
        .or_else(|| clock_time(&lower, now_ms))
        .filter(|at| *at > now_ms);
    Some(match reset {
        Some(reset_at_ms) => UsageLimit {
            reset_at_ms,
            parsed: true,
        },
        None => UsageLimit {
            reset_at_ms: now_ms + FALLBACK.as_millis() as i64,
            parsed: false,
        },
    })
}

pub(crate) fn check_after(window: tod_store::incident_class::AcpUsageWindow, now_ms: i64) -> i64 {
    use tod_store::incident_class::AcpUsageWindow::{FiveHour, Weekly};
    let hours = match window {
        FiveHour => 1,
        Weekly => 24,
    };
    now_ms.saturating_add(hours * 60 * 60 * 1000)
}

/// Some adapters return the quota banner as an otherwise successful reply.
pub fn banner(text: &str, now_ms: i64) -> Option<UsageLimit> {
    let first = text.trim().to_ascii_lowercase();
    let first = first.trim_start_matches("error: ");
    let starts_like_banner = [
        "usage limit reached",
        "you've hit your",
        "you have hit your",
        "hit your limit",
        "weekly limit reached",
        "5-hour limit reached",
        "5 hour limit reached",
        "you've reached your usage limit",
        "you have reached your usage limit",
    ]
    .iter()
    .any(|prefix| first.starts_with(prefix));
    (text.len() < 400 && starts_like_banner)
        .then(|| detect(text, now_ms))
        .flatten()
}

const REGISTRY: &str = "provider-quota.json";
type Resets = HashMap<AgentPlatform, UsageLimit>;

#[derive(Default)]
struct Cached {
    modified: Option<SystemTime>,
    resets: Resets,
}

static CACHE: LazyLock<Mutex<HashMap<PathBuf, Cached>>> = LazyLock::new(Mutex::default);

fn read_registry(path: &Path) -> Result<Resets> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("read {}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Resets::new()),
        Err(err) => Err(err).with_context(|| format!("read {}", path.display())),
    }
}

fn modified(path: &Path) -> Result<Option<SystemTime>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata.modified()?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("inspect {}", path.display())),
    }
}

/// Save one observation without losing limits reported by another TOD process.
/// The registry stores providers, reset times, and whether a time was estimated.
pub fn remember(
    root: &Path,
    platform: AgentPlatform,
    limit: &UsageLimit,
    now_ms: i64,
) -> Result<()> {
    let path = root.join(REGISTRY);
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("provider-quota.lock"))?;
    lock.lock_exclusive()?;
    let mut resets = read_registry(&path)?;
    resets.retain(|_, limit| limit.reset_at_ms > now_ms);
    let replace = resets.get(&platform).is_none_or(|current| {
        limit.parsed && (!current.parsed || limit.reset_at_ms > current.reset_at_ms)
    });
    if replace {
        resets.insert(platform, limit.clone());
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&resets)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

const REFUSED: &str = "provider-models-refused.json";
/// The least time a refused model stays out of failover: long enough that no
/// node retries it, short enough that an account that later gains it is not
/// shut out for good. A refusal also lasts until the recorded reset of the
/// provider tod fell back from (a weekly limit outlasts this), whichever is
/// later.
pub const REFUSAL_TTL_MS: i64 = 24 * 60 * 60 * 1000;

/// `provider key -> model (or "effort:<value>") -> when the refusal expires`.
type Refused = HashMap<String, HashMap<String, i64>>;

fn refusal_provider_key(platform: AgentPlatform) -> String {
    // Keep the original on-disk key when the display name changes.
    match platform {
        AgentPlatform::OpenAi => "openai".into(),
        _ => platform.label().to_lowercase(),
    }
}

fn read_refused(root: &Path) -> Result<Refused> {
    match fs::read(root.join(REFUSED)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("reading {REFUSED}; delete the file to forget the refused models")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Refused::new()),
        Err(err) => Err(err).with_context(|| format!("reading {REFUSED}")),
    }
}

fn effort_key(effort: &str) -> String {
    format!("effort:{}", effort.to_lowercase())
}

fn remember_refusal(root: &Path, platform: AgentPlatform, key: String, now_ms: i64) -> Result<()> {
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("provider-quota.lock"))?;
    lock.lock_exclusive()?;
    let mut refused = read_refused(root)?;
    for models in refused.values_mut() {
        models.retain(|_, until| *until > now_ms);
    }
    // The provider tod fell back from is any other one that is at its limit.
    let back = read_registry(&root.join(REGISTRY))?
        .into_iter()
        .filter(|(other, _)| *other != platform)
        .map(|(_, limit)| limit.reset_at_ms)
        .max()
        .unwrap_or(0);
    let until = (now_ms + REFUSAL_TTL_MS).max(back);
    let slot = refused.entry(refusal_provider_key(platform)).or_default().entry(key).or_insert(0);
    *slot = (*slot).max(until);
    let path = root.join(REFUSED);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&refused)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Remember that `platform` refused `model` for this account, so failover
/// never picks it again (gap 167). Shared by every process on the data root.
pub fn refuse(root: &Path, platform: AgentPlatform, model: &str, now_ms: i64) -> Result<()> {
    remember_refusal(root, platform, model.to_lowercase(), now_ms)
}

/// [`refuse`] for an effort level the provider does not offer.
pub fn refuse_effort(root: &Path, platform: AgentPlatform, effort: &str, now_ms: i64) -> Result<()> {
    remember_refusal(root, platform, effort_key(effort), now_ms)
}

fn refused_key(root: &Path, platform: AgentPlatform, key: &str, now_ms: i64) -> Result<bool> {
    Ok(read_refused(root)?
        .get(&refusal_provider_key(platform))
        .and_then(|models| models.get(key))
        .is_some_and(|until| *until > now_ms))
}

/// Whether `platform` refused `model` and has not been forgiven yet.
pub fn is_refused(root: &Path, platform: AgentPlatform, model: &str, now_ms: i64) -> Result<bool> {
    refused_key(root, platform, &model.to_lowercase(), now_ms)
}

/// [`equivalent`], refused with the same error when what it picks (its model
/// or its effort) is one the provider already refused. Every launch that maps
/// a model across providers goes through here or [`route`], so none can send
/// a refused one (gap 167). `resume_at` is when the provider tod falls back
/// from is back, for the incident's probe.
pub fn equivalent_offered(
    root: &Path,
    desired: &AgentLaunchOptions,
    now_ms: i64,
    resume_at: Option<i64>,
) -> Result<Option<AgentLaunchOptions>> {
    let Some(found) = equivalent(desired) else { return Ok(None) };
    check_offered(root, desired, &found, now_ms, resume_at)?;
    Ok(Some(found))
}

fn check_offered(
    root: &Path,
    desired: &AgentLaunchOptions,
    found: &AgentLaunchOptions,
    now_ms: i64,
    resume_at: Option<i64>,
) -> Result<()> {
    let (what, value) = if is_refused(root, found.platform, &found.model, now_ms)? {
        ("model", found.model.as_str())
    } else if refused_key(root, found.platform, &effort_key(&found.effort), now_ms)? {
        ("effort", found.effort.as_str())
    } else {
        return Ok(());
    };
    bail!(
        "{} does not offer {what} `{value}` for this session (it refused it before); no failover to it until {}",
        found.platform.label(),
        tod_store::incidents::back_clause(desired.platform.label(), resume_at),
    )
}

/// The time a refusal error says the previous provider is back (`…|epoch`).
pub(crate) fn refusal_resume_at(message: &str) -> Option<i64> {
    tod_store::incident_class::not_offered(message)?;
    epoch_suffix(message)
}

/// The reset a failover's original error carried.
pub(crate) fn retry_reset(retry: &str) -> Option<i64> {
    tod_store::incident_class::acp_rate_limit_reset_ms(retry).or_else(|| scheduled_reset(retry))
}

/// Resolve quota eligibility from a shared memory cache. The file metadata
/// check lets the desktop see updates from its resident daemon and vice versa.
pub fn route(root: &Path, desired: AgentLaunchOptions, now_ms: i64) -> Result<AgentLaunchOptions> {
    route_with_order(root, desired, None, now_ms)
}

pub fn route_with_order(
    root: &Path,
    desired: AgentLaunchOptions,
    order: Option<&[AgentPlatform]>,
    now_ms: i64,
) -> Result<AgentLaunchOptions> {
    let path = root.join(REGISTRY);
    let mut cache = CACHE.lock().unwrap_or_else(|err| err.into_inner());
    let stamp = modified(&path)?;
    let cached = cache.entry(root.to_owned()).or_default();
    if stamp != cached.modified {
        cached.resets = read_registry(&path)?;
        cached.modified = stamp;
    }
    let until = |platform| {
        cached
            .resets
            .get(&platform)
            .map(|limit| limit.reset_at_ms)
            .filter(|reset| *reset > now_ms)
    };
    if let Some(order) = order {
        let &first = order.first().context("No providers enabled in Settings → Agents")?;
        let mut retry_at = None;
        let mut refusal = None;
        for &platform in order {
            if let Some(reset) = until(platform) {
                retry_at = Some(retry_at.map_or(reset, |earliest: i64| earliest.min(reset)));
                continue;
            }
            let launch = for_provider(&desired, platform);
            if platform != first
                && let Err(err) = check_offered(root, &for_provider(&desired, first), &launch, now_ms, retry_at)
            {
                refusal = Some(err);
                continue;
            }
            return Ok(launch);
        }
        if let Some(err) = refusal {
            return Err(err);
        }
        let reason = if order.iter().all(|platform| *platform == first) {
            usage_limit_reason(first)
        } else {
            ALL_ENABLED_EXHAUSTED.to_string()
        };
        bail!("{reason}|{}", retry_at.expect("all providers are exhausted"));
    }
    let Some(reset) = until(desired.platform) else {
        return Ok(desired);
    };
    if equivalent(&desired).is_some() {
        // A model the provider already refused is never the fallback: every
        // node would launch it, be refused, and stop for the user. The error
        // names it, so the nodes park on the one incident, and says when the
        // provider tod fell back from is back (gap 167).
        let equivalent = equivalent_offered(root, &desired, now_ms, Some(reset))?
            .expect("checked above");
        if let Some(other_reset) = until(equivalent.platform) {
            bail!("{BOTH_EXHAUSTED}|{}", reset.min(other_reset));
        }
        return Ok(equivalent);
    }
    bail!("{}|{reset}", usage_limit_reason(desired.platform));
}

/// `Claude usage limit reached`: the reason half of a failure that carries
/// its retry time after a `|` ([`scheduled_reset`]).
pub(crate) fn usage_limit_reason(platform: AgentPlatform) -> String {
    format!("{} usage limit reached", platform.label())
}

const BOTH_EXHAUSTED: &str = "Claude and Codex usage limit reached";
const ALL_ENABLED_EXHAUSTED: &str = "All enabled providers reached their usage limit";

/// The registry's retry deadline carried in a conversation failure.
pub(crate) fn scheduled_reset(message: &str) -> Option<i64> {
    let (reason, _) = message.rsplit_once('|')?;
    if [
        BOTH_EXHAUSTED,
        ALL_ENABLED_EXHAUSTED,
        "Claude and OpenAI usage limit reached",
        "Claude usage limit reached",
        "OpenAI usage limit reached",
        "Codex usage limit reached",
        "Cursor usage limit reached",
        "Google usage limit reached",
    ]
    .iter()
    .any(|suffix| reason.trim().ends_with(suffix))
    {
        return epoch_suffix(message);
    }
    None
}

pub(crate) fn retry_error(message: &str, platform: AgentPlatform, reset_at_ms: i64) -> String {
    use tod_store::incident_class::{acp_rate_limit_reset_ms, acp_usage_window_without_reset};
    if acp_rate_limit_reset_ms(message).is_some_and(|at| at == reset_at_ms)
        || acp_usage_window_without_reset(message).is_some()
    {
        return message.to_string();
    }
    format!("{}|{reset_at_ms}", usage_limit_reason(platform))
}

/// The effort a launch on a provider that is never launched on `auto` gets
/// when the Claude one it stands in for has none.
const EXPLICIT_DEFAULT_EFFORT: &str = "medium";

/// Keep the model tier and reasoning effort when applying an explicit order.
/// Claude accepts model aliases, while Codex resolves the tier from its catalog.
pub(crate) fn for_provider(
    desired: &AgentLaunchOptions,
    platform: AgentPlatform,
) -> AgentLaunchOptions {
    if desired.platform == platform {
        return desired.clone();
    }
    let tier = ModelTier::from_token(&desired.model)
        .or_else(|| ModelTier::of_model(&desired.model))
        .unwrap_or(if desired.model == "best" { ModelTier::Opus } else { ModelTier::Sonnet });
    let model = if platform == AgentPlatform::Claude { tier.name() } else { tier.token() };
    let effort = match desired.effort.as_str() {
        "none" | "minimal" => "low",
        "ultra" => "max",
        effort if efforts_for(platform).contains(&effort) => effort,
        _ => default_effort_for(platform),
    };
    AgentLaunchOptions::from_settings(platform, model, effort)
}

/// Approximate capability tiers shared by Claude Code and Codex. The other
/// provider is asked for a tier and an effort, never a model id: the agent's
/// own catalog says which model the tier is, when the session opens
/// ([`ModelTier::newest_for`]), and ACP validates the effort against the
/// destination account.
pub fn equivalent(desired: &AgentLaunchOptions) -> Option<AgentLaunchOptions> {
    let model = desired.model.to_ascii_lowercase();
    let effort = desired.effort.as_str();
    let (platform, model, effort) = match desired.platform {
        AgentPlatform::Claude => {
            // `auto` is Claude's own choice; the destination needs a value.
            let plain = if effort == "auto" { EXPLICIT_DEFAULT_EFFORT } else { effort };
            let (tier, effort) = if model.contains("haiku") {
                (ModelTier::Haiku, plain)
            } else if model.contains("fable") {
                (
                    ModelTier::Fable,
                    match effort {
                        "low" => "medium",
                        "medium" => "high",
                        "max" => "max",
                        _ => "xhigh",
                    },
                )
            } else if model.contains("opus") || model == "best" {
                match effort {
                    "low" | "medium" | "auto" => (ModelTier::Opus, "medium"),
                    _ => (ModelTier::Fable, effort),
                }
            } else {
                match effort {
                    "high" => (ModelTier::Opus, "medium"),
                    "xhigh" => (ModelTier::Opus, "high"),
                    "max" => (ModelTier::Opus, "max"),
                    _ => (ModelTier::Sonnet, plain),
                }
            };
            (AgentPlatform::OpenAi, tier.token().to_string(), effort.to_string())
        }
        AgentPlatform::OpenAi => {
            let tier = ModelTier::from_token(&model).or_else(|| ModelTier::of_model(&model));
            let model = tier.map_or("sonnet", ModelTier::name);
            let effort = match effort {
                "none" | "minimal" => "low",
                "ultra" => "max",
                _ => tod_agent::agent_launch::CLAUDE_EFFORTS
                    .iter()
                    .copied()
                    .find(|value| *value == effort)
                    .unwrap_or("auto"),
            };
            (AgentPlatform::Claude, model.to_string(), effort.to_string())
        }
        _ => return None,
    };
    Some(AgentLaunchOptions::from_settings(platform, model, effort))
}

/// `…|1760000000` (seconds) or `…|1760000000000` (ms).
fn epoch_suffix(text: &str) -> Option<i64> {
    let (_, tail) = text.trim().rsplit_once('|')?;
    let digits: String = tail
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let n: i64 = digits.parse().ok()?;
    match digits.len() {
        10 => Some(n * 1000),
        13 => Some(n),
        _ => None,
    }
}

fn structured_reset(text: &str) -> Option<i64> {
    fn reset(value: &serde_json::Value) -> Option<i64> {
        let object = value.as_object()?;
        for key in [
            "resets_at",
            "reset_at",
            "resetsAt",
            "resetAt",
            "reset_at_ms",
            "resetAtMs",
        ] {
            if let Some(value) = object.get(key) {
                if let Some(n) = value.as_i64() {
                    return Some(if (1_000_000_000..10_000_000_000).contains(&n) {
                        n * 1000
                    } else {
                        n
                    });
                }
                if let Some(at) = value
                    .as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                {
                    return Some(at.timestamp_millis());
                }
            }
        }
        object.values().find_map(reset)
    }
    let json = &text[text.find('{')?..=text.rfind('}')?];
    let value = serde_json::from_str(json).ok()?;
    reset(&value)
}

/// Codex formats its retry time in the local timezone of its process.
fn codex_retry_time(lower: &str, now_ms: i64) -> Option<i64> {
    let (_, retry) = lower.split_once("try again ")?;
    let retry = retry.trim().trim_end_matches('.');
    let date = retry.trim_start_matches("on ").replace(" at ", " ");
    for format in ["%b %d, %Y %I:%M %p", "%b %d, %Y %I:%M%p", "%Y-%m-%d %H:%M"] {
        if let Ok(date) = NaiveDateTime::parse_from_str(&date, format) {
            return Local
                .from_local_datetime(&date)
                .latest()
                .map(|at| at.timestamp_millis());
        }
    }
    let time = parse_clock(&retry.strip_prefix("at ")?.replace(' ', ""))?;
    let now = Local.timestamp_millis_opt(now_ms).single()?;
    let today = now.date_naive();
    [today, today.succ_opt()?].into_iter().find_map(|day| {
        let at = Local.from_local_datetime(&day.and_time(time)).latest()?;
        (at > now).then(|| at.timestamp_millis())
    })
}

/// `resets 2am`, `reset at 3:30pm (Europe/Berlin)`, `resets 15:00 (UTC)`:
/// the next such time after `now_ms`.
fn clock_time(lower: &str, now_ms: i64) -> Option<i64> {
    let rest = &lower[lower.find("reset")?..];
    let (_, when) = rest.split_once(char::is_whitespace)?;
    let (when, offset) = match when.split_once('(') {
        Some((when, zone)) => (when, zone_offset(zone.split_once(')')?.0.trim())?),
        None => (when, FixedOffset::east_opt(0)?),
    };
    let now: DateTime<FixedOffset> = Utc
        .timestamp_millis_opt(now_ms)
        .single()?
        .with_timezone(&offset);
    let when = when
        .trim()
        .trim_start_matches("at ")
        .trim_start_matches("on ");
    if let Some((date, clock)) = when.split_once(" at ") {
        let time = parse_clock(&clock.trim().trim_end_matches(['.', ',']).replace(' ', ""))?;
        let date = date.trim();
        let date = NaiveDate::parse_from_str(date, "%b %d, %Y")
            .ok()
            .or_else(|| {
                let current =
                    NaiveDate::parse_from_str(&format!("{date} {}", now.year()), "%b %d %Y")
                        .ok()?;
                if current < now.date_naive() {
                    current.with_year(now.year() + 1)
                } else {
                    Some(current)
                }
            })?;
        return offset
            .from_local_datetime(&date.and_time(time))
            .single()
            .map(|at| at.timestamp_millis());
    }
    let mut words = when.split_whitespace();
    let mut token = words.next()?.trim_end_matches(['.', ',', ')']).to_string();
    // `8:10 pm`: the meridiem is a word of its own.
    if let Some(next) = words.next().map(|w| w.trim_end_matches(['.', ',', ')']))
        && matches!(next, "am" | "pm")
    {
        token.push_str(next);
    }
    let time = parse_clock(&token)?;
    let mut candidate = offset
        .from_local_datetime(&now.date_naive().and_time(time))
        .single()?;
    if candidate <= now {
        candidate += ChronoDuration::days(1);
    }
    Some(candidate.timestamp_millis())
}

/// `3pm`, `3:30pm`, `11 am`-less forms, `15:00`.
fn parse_clock(token: &str) -> Option<NaiveTime> {
    let (body, meridiem) = if let Some(b) = token.strip_suffix("am") {
        (b, Some(false))
    } else if let Some(b) = token.strip_suffix("pm") {
        (b, Some(true))
    } else {
        (token, None)
    };
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None => (body.parse::<u32>().ok()?, 0),
    };
    let h = match meridiem {
        Some(pm) => {
            if h == 0 || h > 12 {
                return None;
            }
            (h % 12) + if pm { 12 } else { 0 }
        }
        None if body.contains(':') => h,
        // A bare number with no am/pm is not a time.
        None => return None,
    };
    NaiveTime::from_hms_opt(h, m, 0)
}

/// Standard-time offsets of the zones Claude reports most. Daylight saving
/// is ignored: in summer that reads the reset an hour late (never early),
/// which only costs an hour of sleep.
fn zone_offset(zone: &str) -> Option<FixedOffset> {
    let minutes = match zone.to_ascii_lowercase().as_str() {
        "pst" => -8 * 60,
        "pdt" | "mst" => -7 * 60,
        "est" | "cdt" => -5 * 60,
        "edt" => -4 * 60,
        "cst" => -6 * 60,
        "utc" | "etc/utc" | "gmt" | "europe/london" | "europe/dublin" | "europe/lisbon" => 0,
        "america/new_york" | "america/toronto" | "america/detroit" | "us/eastern" => -5 * 60,
        "america/chicago" | "us/central" | "america/mexico_city" => -6 * 60,
        "america/denver" | "america/phoenix" | "us/mountain" => -7 * 60,
        "america/los_angeles" | "america/vancouver" | "us/pacific" => -8 * 60,
        "america/sao_paulo" => -3 * 60,
        "europe/berlin" | "europe/paris" | "europe/amsterdam" | "europe/madrid" | "europe/rome"
        | "europe/stockholm" | "europe/warsaw" | "europe/zurich" => 60,
        "europe/helsinki" | "europe/kiev" | "europe/kyiv" | "europe/athens" => 2 * 60,
        "asia/kolkata" | "asia/calcutta" => 5 * 60 + 30,
        "asia/singapore" | "asia/shanghai" | "asia/hong_kong" => 8 * 60,
        "asia/tokyo" | "asia/seoul" => 9 * 60,
        "australia/sydney" | "australia/melbourne" => 10 * 60,
        _ => return None,
    };
    FixedOffset::east_opt(minutes * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-09-26 12:00:00 UTC.
    const NOON: i64 = 1_790_424_000_000;

    fn utc(h: u32, m: u32, day_offset: i64) -> i64 {
        NOON - 12 * 3_600_000 + day_offset * 86_400_000 + (h as i64 * 60 + m as i64) * 60_000
    }

    #[test]
    fn noon_is_noon() {
        assert_eq!(
            Utc.timestamp_millis_opt(NOON).unwrap().to_rfc3339(),
            "2026-09-26T12:00:00+00:00"
        );
    }

    #[test]
    fn reads_the_named_zone() {
        let text = "Claude usage limit reached. Your limit will reset at 3pm (America/New_York).";
        // 3pm at -5 is 20:00 UTC, later today.
        assert_eq!(
            detect(text, NOON),
            Some(UsageLimit {
                reset_at_ms: utc(20, 0, 0),
                parsed: true
            })
        );
    }

    /// The live errors (2026-11-20, 2026-12-03): an ACP `rate_limit` error
    /// with no `resetsAt` still says when, in words. It was read as an
    /// unparsed one-hour guess, which a person was then asked to confirm.
    #[test]
    fn the_reset_in_an_acp_five_hour_message_without_resets_at_is_read() {
        let utc_text = r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 8:10pm (UTC) ({"errorKind":"rate_limit"})"#;
        assert_eq!(
            detect(utc_text, NOON),
            Some(UsageLimit { reset_at_ms: utc(20, 10, 0), parsed: true })
        );
        let early = r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 2:10am (UTC) ({"errorKind":"rate_limit"})"#;
        assert_eq!(detect(early, NOON), Some(UsageLimit { reset_at_ms: utc(2, 10, 1), parsed: true }));
        let la = r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 12:10pm (America/Los_Angeles) ({"errorKind":"rate_limit"})"#;
        // 12:10pm at -8 is 20:10 UTC.
        assert_eq!(detect(la, NOON), Some(UsageLimit { reset_at_ms: utc(20, 10, 0), parsed: true }));
        let weekly = r#"ACP error -32603: Internal error: You've hit your weekly limit · resets 10am (UTC) ({"errorKind":"rate_limit"})"#;
        assert_eq!(detect(weekly, NOON), Some(UsageLimit { reset_at_ms: utc(10, 0, 1), parsed: true }));
        let pt = r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 8:30pm (PST) ({"errorKind":"rate_limit"})"#;
        // 8:30pm at -8 is 04:30 UTC the next day.
        assert_eq!(detect(pt, NOON), Some(UsageLimit { reset_at_ms: utc(4, 30, 1), parsed: true }));
    }

    #[test]
    fn a_window_message_with_no_readable_time_is_still_the_fallback() {
        let text = r#"ACP error -32603: Internal error: You've hit your 5-hour limit ({"errorKind":"rate_limit"})"#;
        assert_eq!(
            detect(text, NOON),
            Some(UsageLimit { reset_at_ms: NOON + FALLBACK.as_millis() as i64, parsed: false })
        );
    }

    #[test]
    fn a_time_already_past_is_tomorrow() {
        let text = "5-hour limit reached ∙ resets 2am";
        assert_eq!(
            detect(text, NOON),
            Some(UsageLimit {
                reset_at_ms: utc(2, 0, 1),
                parsed: true
            })
        );
    }

    #[test]
    fn minutes_and_24_hour_clocks() {
        let text = "Claude usage limit reached. Your limit will reset at 3:30pm (Asia/Tokyo).";
        // 15:30 at +9 is 06:30 UTC: past today, so tomorrow.
        assert_eq!(detect(text, NOON).unwrap().reset_at_ms, utc(6, 30, 1));
        let text = "Weekly limit reached, resets 18:45 (UTC)";
        assert_eq!(detect(text, NOON).unwrap().reset_at_ms, utc(18, 45, 0));
    }

    #[test]
    fn reads_the_epoch_suffix() {
        let reset = NOON / 1000 + 7200;
        let text = format!("Claude AI usage limit reached|{reset}");
        assert_eq!(
            detect(&text, NOON),
            Some(UsageLimit {
                reset_at_ms: reset * 1000,
                parsed: true
            })
        );
    }

    #[test]
    fn reads_a_claude_weekly_reset_with_a_calendar_date() {
        let text = "Weekly limit reached · resets Sep 29 at 3pm (UTC).";
        assert_eq!(detect(text, NOON).unwrap().reset_at_ms, utc(15, 0, 3));
    }

    #[test]
    fn a_clock_time_with_a_spaced_meridiem_is_read_in_the_right_half_of_the_day() {
        let at = |text: &str| clock_time(&text.to_lowercase(), NOON).unwrap();
        assert_eq!(at("resets 8:10 pm (UTC)"), at("resets 8:10pm (UTC)"));
        assert_eq!(at("resets 8:10 PM (UTC)"), utc(20, 10, 0));
        assert_eq!(at("resets 3 pm (UTC)"), at("resets 3pm (UTC)"));
    }

    #[test]
    fn the_refusal_the_producer_writes_is_one_the_incident_waits_on() {
        let root = tempfile::tempdir().unwrap();
        let claude = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
        refuse(root.path(), AgentPlatform::OpenAi, "tier:opus", NOON).unwrap();
        let error = equivalent_offered(root.path(), &claude, NOON + 1, Some(NOON + 5)).unwrap_err().to_string();
        assert_eq!(refusal_resume_at(&error), Some(NOON + 5));
        assert!(error.contains(&tod_store::incidents::back_clause("Claude", Some(NOON + 5))), "{error}");
    }

    #[test]
    fn an_unreadable_reset_is_an_hour() {
        for text in [
            "Claude usage limit reached. Your limit will reset soon.",
            "Claude usage limit reached. Your limit will reset at 3pm (Mars/Olympus_Mons).",
            "API Error: You've hit your limit",
        ] {
            assert_eq!(
                detect(text, NOON),
                Some(UsageLimit {
                    reset_at_ms: NOON + 3_600_000,
                    parsed: false
                }),
                "{text}"
            );
        }
    }

    #[test]
    fn other_failures_are_not_limits() {
        for text in [
            "connection reset by peer",
            "rate limit exceeded",
            "agent hung: no activity",
            "",
        ] {
            assert_eq!(detect(text, NOON), None, "{text}");
        }
    }

    #[test]
    fn reads_codex_reset_time_from_acp_error_data() {
        let reset = (NOON / 1000) + 2 * 3600;
        let text = format!(
            "ACP error -32603: Internal error ({{\"error\":{{\"type\":\"usage_limit_reached\",\"resets_at\":{reset}}}}})"
        );
        assert_eq!(
            detect(&text, NOON),
            Some(UsageLimit {
                reset_at_ms: reset * 1000,
                parsed: true
            })
        );
        assert!(
            banner(
                "The tests confirmed that the usage limit reached message is handled.",
                NOON
            )
            .is_none()
        );
    }

    #[test]
    fn recognizes_claude_windows_from_acp_even_without_a_quota_banner() {
        let reset = (NOON / 1000) + 2 * 3600;
        let exact = format!(
            r#"ACP error -32603: Internal error ({{"errorKind":"rate_limit","rateLimit":{{"resetsAt":{reset}}}}})"#
        );
        assert_eq!(
            detect(&exact, NOON),
            Some(UsageLimit {
                reset_at_ms: reset * 1000,
                parsed: true
            })
        );
        let weekly = r#"ACP error -32603: Internal error ({"errorKind":"rate_limit","rateLimitType":"seven_day"})"#;
        assert_eq!(
            detect(weekly, NOON),
            Some(UsageLimit {
                reset_at_ms: NOON + 86_400_000,
                parsed: false
            })
        );
        assert_eq!(
            detect(
                r#"ACP error -32603: Too many requests ({"errorKind":"rate_limit"})"#,
                NOON
            ),
            None
        );
    }

    #[test]
    fn cached_limits_survive_a_restart_and_expire_individually() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let claude = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
        let codex =
            AgentLaunchOptions::from_settings(AgentPlatform::OpenAi, "tier:opus", "medium");
        assert_eq!(route(root, claude.clone(), NOON).unwrap(), claude);
        remember(
            root,
            claude.platform,
            &UsageLimit {
                reset_at_ms: NOON + 100,
                parsed: false,
            },
            NOON,
        )
        .unwrap();
        remember(
            root,
            claude.platform,
            &UsageLimit {
                reset_at_ms: NOON + 50,
                parsed: true,
            },
            NOON,
        )
        .unwrap();
        // Discard the process's cache before the next launch, as after restart.
        CACHE.lock().unwrap().remove(root);
        assert_eq!(route(root, claude.clone(), NOON).unwrap(), codex);
        remember(
            root,
            codex.platform,
            &UsageLimit {
                reset_at_ms: NOON + 200,
                parsed: true,
            },
            NOON,
        )
        .unwrap();
        let error = route(root, claude.clone(), NOON).unwrap_err().to_string();
        assert_eq!(detect(&error, NOON).unwrap().reset_at_ms, NOON + 50);
        assert_eq!(route(root, claude.clone(), NOON + 50).unwrap(), claude);
        assert_eq!(
            route(root, codex.clone(), NOON + 50).unwrap().platform,
            AgentPlatform::Claude
        );
        assert_eq!(route(root, codex.clone(), NOON + 200).unwrap(), codex);
    }

    #[test]
    fn an_order_can_skip_multiple_exhausted_providers() {
        use AgentPlatform::{Claude, Cursor, OpenAi};

        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let desired = AgentLaunchOptions::from_settings(Claude, "sonnet", "high");
        let order = [OpenAi, Claude, Cursor];
        let route = || route_with_order(root, desired.clone(), Some(&order), NOON);
        assert_eq!(route().unwrap().platform, OpenAi);

        for (platform, delay) in [(OpenAi, 300), (Claude, 100)] {
            remember(root, platform, &UsageLimit { reset_at_ms: NOON + delay, parsed: true }, NOON).unwrap();
        }
        assert_eq!(route().unwrap(), AgentLaunchOptions::from_settings(Cursor, "tier:sonnet", "high"));

        remember(root, Cursor, &UsageLimit { reset_at_ms: NOON + 200, parsed: true }, NOON).unwrap();
        assert_eq!(scheduled_reset(&route().unwrap_err().to_string()), Some(NOON + 100));
    }

    #[test]
    fn a_model_refused_once_is_not_chosen_again_until_the_refusal_expires() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let claude = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
        remember(root, AgentPlatform::Claude, &UsageLimit { reset_at_ms: NOON + 1_000, parsed: true }, NOON).unwrap();
        assert_eq!(route(root, claude.clone(), NOON).unwrap().model, "tier:opus");
        refuse(root, AgentPlatform::OpenAi, "tier:opus", NOON).unwrap();
        // Another process reads the same file: the cache is no help.
        CACHE.lock().unwrap().remove(root);
        let error = route(root, claude.clone(), NOON + 1).unwrap_err().to_string();
        assert!(error.contains("Codex does not offer model `tier:opus`"), "{error}");
        assert_eq!(refusal_resume_at(&error), Some(NOON + 1_000));
        // Claude back: no fallback needed. Another tier is not refused.
        assert_eq!(route(root, claude.clone(), NOON + 1_000).unwrap(), claude);
        let haiku = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "haiku", "low");
        assert_eq!(route(root, haiku, NOON + 1).unwrap().model, "tier:haiku");
        // Forgiven after the time to live, so an account that gains the model recovers.
        assert!(!is_refused(root, AgentPlatform::OpenAi, "tier:opus", NOON + REFUSAL_TTL_MS).unwrap());
    }

    #[test]
    fn a_refusal_lasts_until_the_exhausted_providers_reset_even_a_weekly_one() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let week = 7 * REFUSAL_TTL_MS;
        remember(root, AgentPlatform::Claude, &UsageLimit { reset_at_ms: NOON + week, parsed: true }, NOON).unwrap();
        refuse(root, AgentPlatform::OpenAi, "tier:opus", NOON).unwrap();
        assert!(is_refused(root, AgentPlatform::OpenAi, "tier:opus", NOON + REFUSAL_TTL_MS + 1).unwrap());
        assert!(is_refused(root, AgentPlatform::OpenAi, "tier:opus", NOON + week - 1).unwrap());
        assert!(!is_refused(root, AgentPlatform::OpenAi, "tier:opus", NOON + week).unwrap());
    }

    #[test]
    fn a_config_mapped_launch_never_maps_onto_a_refused_model_or_effort() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let claude = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
        assert_eq!(equivalent_offered(root, &claude, NOON, None).unwrap().unwrap().model, "tier:opus");
        refuse(root, AgentPlatform::OpenAi, "tier:opus", NOON).unwrap();
        let error = equivalent_offered(root, &claude, NOON + 1, None).unwrap_err().to_string();
        assert!(error.contains("Codex does not offer model `tier:opus`"), "{error}");
        assert!(tod_store::incident_class::not_offered(&error).is_some());
        // An effort refused the same way is not chosen either.
        let haiku = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "haiku", "low");
        refuse_effort(root, AgentPlatform::OpenAi, "low", NOON).unwrap();
        let error = equivalent_offered(root, &haiku, NOON + 1, None).unwrap_err().to_string();
        assert!(error.contains("does not offer effort `low`"), "{error}");
        // A platform with no equivalent is no error.
        let cursor = AgentLaunchOptions::for_platform(AgentPlatform::Cursor);
        assert_eq!(equivalent_offered(root, &cursor, NOON, None).unwrap(), None);
    }

    #[test]
    fn a_launch_is_never_mapped_onto_auto_or_a_model_id() {
        use AgentPlatform::{Claude, OpenAi};
        let auto = equivalent(&AgentLaunchOptions::from_settings(Claude, "sonnet", "auto")).unwrap();
        assert_eq!(auto, AgentLaunchOptions::from_settings(OpenAi, "tier:sonnet", "medium"));
        let back = equivalent(&AgentLaunchOptions::from_settings(OpenAi, "tier:fable", "high")).unwrap();
        assert_eq!(back, AgentLaunchOptions::from_settings(Claude, "fable", "high"));
        let by_family = equivalent(&AgentLaunchOptions::from_settings(OpenAi, "some-3-luna", "none")).unwrap();
        assert_eq!(by_family, AgentLaunchOptions::from_settings(Claude, "haiku", "low"));
    }

    #[test]
    fn a_reset_under_the_threshold_waits_until_five_seconds_past_it() {
        let limit = |reset_at_ms, parsed| UsageLimit { reset_at_ms, parsed };
        assert_eq!(WAIT_BEFORE_FALLBACK, std::time::Duration::from_secs(270));
        let under = NOON + WAIT_BEFORE_FALLBACK.as_millis() as i64 - 1;
        assert_eq!(wait_instead_of_fallback(&limit(under, true), NOON), Some(under + 5_000));
        assert_eq!(wait_instead_of_fallback(&limit(NOON + 60_000, true), NOON), Some(NOON + 65_000));
    }

    #[test]
    fn a_reset_at_or_over_the_threshold_falls_back() {
        let at = NOON + WAIT_BEFORE_FALLBACK.as_millis() as i64;
        assert_eq!(wait_instead_of_fallback(&UsageLimit { reset_at_ms: at, parsed: true }, NOON), None);
        assert_eq!(wait_instead_of_fallback(&UsageLimit { reset_at_ms: NOON + 3_600_000, parsed: true }, NOON), None);
    }

    #[test]
    fn a_guessed_reset_never_waits_even_when_near() {
        let guess = UsageLimit { reset_at_ms: NOON + 60_000, parsed: false };
        assert_eq!(wait_instead_of_fallback(&guess, NOON), None);
    }

    #[test]
    fn claude_model_tiers_translate_to_the_codex_mapping() {
        use AgentPlatform::{Claude, OpenAi};
        for (source, effort, model, mapped_effort) in [
            ("haiku", "low", "tier:haiku", "low"),
            ("sonnet[1m]", "low", "tier:sonnet", "low"),
            ("sonnet", "high", "tier:opus", "medium"),
            ("sonnet", "xhigh", "tier:opus", "high"),
            ("sonnet", "max", "tier:opus", "max"),
            ("opusplan", "medium", "tier:opus", "medium"),
            ("opus", "high", "tier:fable", "high"),
            ("fable", "medium", "tier:fable", "high"),
            ("fable", "max", "tier:fable", "max"),
        ] {
            let desired = AgentLaunchOptions::from_settings(Claude, source, effort);
            assert_eq!(
                equivalent(&desired),
                Some(AgentLaunchOptions::from_settings(
                    OpenAi,
                    model,
                    mapped_effort
                ))
            );
        }
    }
}
