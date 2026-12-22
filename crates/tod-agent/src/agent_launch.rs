//! Launch options and static model/effort catalogs for Cursor and Claude agents.

use crate::platform::AgentPlatform;
use serde::{Deserialize, Serialize};

/// Per-launch platform / model / effort applied when starting a new ACP session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLaunchOptions {
    pub platform: AgentPlatform,
    pub model: String,
    pub effort: String,
}

impl AgentLaunchOptions {
    pub fn for_platform(platform: AgentPlatform) -> Self {
        Self {
            platform,
            model: default_model_for(platform).to_string(),
            effort: default_effort_for(platform).to_string(),
        }
    }

    pub fn from_settings(
        platform: AgentPlatform,
        model: impl Into<String>,
        effort: impl Into<String>,
    ) -> Self {
        Self {
            platform,
            model: model.into(),
            effort: effort.into(),
        }
    }

    /// Effort value to send over ACP, or `None` when unset (`auto` / empty).
    pub fn effort_for_acp(&self) -> Option<&str> {
        effort_for_acp(&self.effort)
    }
}

/// Claude's own default effort (`auto`: the CLI picks). OpenAI, Google and
/// Cursor are never launched on `auto`: see [`default_effort_for`].
pub const DEFAULT_EFFORT: &str = "auto";

/// Claude Code model aliases.
/// Source: <https://code.claude.com/docs/en/model-config>
pub const CLAUDE_MODELS: &[&str] = &[
    "default",
    "best",
    "fable",
    "sonnet",
    "opus",
    "haiku",
    "sonnet[1m]",
    "opus[1m]",
    "opusplan",
];

/// Claude Code effort levels (no `ultracode`).
/// Source: <https://code.claude.com/docs/en/model-config>
pub const CLAUDE_EFFORTS: &[&str] = &["auto", "low", "medium", "high", "xhigh", "max"];

/// A capability tier, chosen instead of a model id: the adapter's own
/// catalog (its `session/new` reply) decides which model that is, so no
/// provider's ids are written into tod and a new release is picked up
/// without a change here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelTier {
    /// The top tier, above [`ModelTier::Opus`].
    Fable,
    Opus,
    Sonnet,
    Haiku,
}

/// The prefix a launch's model carries when it is a tier, not a model id.
const TIER_PREFIX: &str = "tier:";

impl ModelTier {
    pub const ALL: [ModelTier; 4] = [Self::Fable, Self::Opus, Self::Sonnet, Self::Haiku];

    pub fn name(self) -> &'static str {
        match self {
            Self::Fable => "fable",
            Self::Opus => "opus",
            Self::Sonnet => "sonnet",
            Self::Haiku => "haiku",
        }
    }

    /// The model string a launch carries for this tier (`tier:sonnet`).
    pub fn token(self) -> &'static str {
        match self {
            Self::Fable => "tier:fable",
            Self::Opus => "tier:opus",
            Self::Sonnet => "tier:sonnet",
            Self::Haiku => "tier:haiku",
        }
    }

    /// The tier a launch's model string names, if it is one.
    pub fn from_token(model: &str) -> Option<Self> {
        let name = model.trim().strip_prefix(TIER_PREFIX)?;
        Self::ALL.into_iter().find(|tier| tier.name().eq_ignore_ascii_case(name))
    }

    /// The words a model id carries in this tier's family: the Claude name,
    /// and the OpenAI family that sits at the same size.
    fn family_words(self) -> &'static [&'static str] {
        match self {
            Self::Fable => &["fable", "astra"],
            Self::Opus => &["opus", "sol"],
            Self::Sonnet => &["sonnet", "terra"],
            Self::Haiku => &["haiku", "luna", "mini"],
        }
    }

    /// The tier a model id belongs to, by the family words among its
    /// `-`/`.`/`_`-separated parts.
    pub fn of_model(model: &str) -> Option<Self> {
        let lower = model.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        Self::ALL
            .into_iter()
            .find(|tier| tier.family_words().iter().any(|word| parts.contains(word)))
    }

    /// The newest model of this tier in `catalog`: the greatest version (the
    /// numbers in its id, compared as a list: `5.6` is newer than `5`, `6`
    /// newer than `5.6`), ties broken by the id so the choice never depends
    /// on the order the adapter listed them in.
    pub fn newest_in(self, catalog: &[String]) -> Option<&str> {
        catalog
            .iter()
            .filter(|id| Self::of_model(id) == Some(self))
            .max_by(|a, b| (version_of(a), a.as_str()).cmp(&(version_of(b), b.as_str())))
            .map(String::as_str)
    }
}

/// The numbers in a model id, in order (`x-5.6-y` is `[5, 6]`).
fn version_of(model: &str) -> Vec<u64> {
    model
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Cursor model IDs that are not tiers (static snapshot; account availability
/// varies). The OpenAI families come through a tier, not by id.
/// Sources: <https://cursor.com/docs/models>, <https://cursor.com/docs/subagents>
pub const CURSOR_MODELS: &[&str] = &[
    "tier:fable",
    "tier:opus",
    "tier:sonnet",
    "tier:haiku",
    "grok-4.7",
    "grok-4.6",
    "composer-2",
    "composer-2.5",
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-opus-4-8",
    "claude-fable-5",
];

/// What an OpenAI or Google adapter is offered by tier; the id each resolves
/// to is the adapter's own newest one.
const TIER_MODELS: &[&str] = &["tier:fable", "tier:opus", "tier:sonnet", "tier:haiku"];

/// Cursor effort / reasoning levels.
/// Source: Cursor subagents `effort=` parameter docs.
pub const CURSOR_EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

/// Efforts an OpenAI or Google adapter may be asked for.
const EXPLICIT_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Where Cursor, OpenAI and Google launches start: a tier and an effort,
/// never `auto`.
pub fn default_model_for(platform: AgentPlatform) -> &'static str {
    match platform {
        AgentPlatform::Claude => "default",
        AgentPlatform::Cursor | AgentPlatform::OpenAi | AgentPlatform::Google => {
            ModelTier::Sonnet.token()
        }
    }
}

pub fn default_effort_for(platform: AgentPlatform) -> &'static str {
    match platform {
        AgentPlatform::Claude => DEFAULT_EFFORT,
        AgentPlatform::Cursor | AgentPlatform::OpenAi | AgentPlatform::Google => "medium",
    }
}

pub fn models_for(platform: AgentPlatform) -> &'static [&'static str] {
    match platform {
        AgentPlatform::Claude => CLAUDE_MODELS,
        AgentPlatform::Cursor => CURSOR_MODELS,
        AgentPlatform::OpenAi | AgentPlatform::Google => TIER_MODELS,
    }
}

pub fn efforts_for(platform: AgentPlatform) -> &'static [&'static str] {
    match platform {
        AgentPlatform::Claude => CLAUDE_EFFORTS,
        AgentPlatform::Cursor => CURSOR_EFFORTS,
        AgentPlatform::OpenAi | AgentPlatform::Google => EXPLICIT_EFFORTS,
    }
}

pub fn effort_for_acp(effort: &str) -> Option<&str> {
    let trimmed = effort.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed)
    }
}

pub fn parse_platform(raw: &str) -> Option<AgentPlatform> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cursor" => Some(AgentPlatform::Cursor),
        "openai" | "open_ai" | "codex" => Some(AgentPlatform::OpenAi),
        "google" | "gemini" => Some(AgentPlatform::Google),
        "claude" | "anthropic" => Some(AgentPlatform::Claude),
        _ => None,
    }
}

pub fn platform_storage(platform: AgentPlatform) -> &'static str {
    match platform {
        AgentPlatform::Cursor => "cursor",
        AgentPlatform::OpenAi => "open_ai",
        AgentPlatform::Google => "google",
        AgentPlatform::Claude => "claude",
    }
}

/// Preserve dynamic adapter model IDs; static catalogs fall back to the default.
pub fn coerce_model(platform: AgentPlatform, model: &str) -> String {
    if matches!(platform, AgentPlatform::OpenAi | AgentPlatform::Google) {
        let model = model.trim();
        return if model.is_empty() { default_model_for(platform) } else { model }.to_string();
    }
    let models = models_for(platform);
    if models.iter().any(|m| *m == model) {
        model.to_string()
    } else {
        default_model_for(platform).to_string()
    }
}

/// Preserve dynamic adapter effort IDs; static catalogs fall back to `auto`.
pub fn coerce_effort(platform: AgentPlatform, effort: &str) -> String {
    if matches!(platform, AgentPlatform::OpenAi | AgentPlatform::Google) {
        let effort = effort.trim();
        return if effort.is_empty() { default_effort_for(platform) } else { effort }.to_string();
    }
    let efforts = efforts_for(platform);
    if efforts.iter().any(|e| *e == effort) {
        effort.to_string()
    } else {
        default_effort_for(platform).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn defaults_differ_by_platform() {
        assert_eq!(default_model_for(AgentPlatform::Claude), "default");
        assert_eq!(default_model_for(AgentPlatform::Cursor), "tier:sonnet");
        assert_eq!(default_effort_for(AgentPlatform::OpenAi), "medium");
        assert_eq!(
            AgentLaunchOptions::for_platform(AgentPlatform::Claude).model,
            "default"
        );
    }

    #[test]
    fn effort_auto_skips_acp() {
        assert_eq!(effort_for_acp("auto"), None);
        assert_eq!(effort_for_acp(""), None);
        assert_eq!(effort_for_acp("high"), Some("high"));
    }

    #[test]
    fn coerce_resets_invalid() {
        assert_eq!(
            coerce_model(AgentPlatform::Claude, "not-a-model"),
            "default"
        );
        assert_eq!(coerce_effort(AgentPlatform::Cursor, "bogus"), "medium");
        assert_eq!(coerce_effort(AgentPlatform::OpenAi, " "), "medium");
        assert_eq!(coerce_model(AgentPlatform::Google, ""), "tier:sonnet");
        assert_eq!(
            coerce_model(AgentPlatform::Cursor, "composer-2.5"),
            "composer-2.5"
        );
    }

    #[test]
    fn only_claude_catalogs_offer_auto() {
        assert!(CLAUDE_MODELS.contains(&"default"));
        assert!(CLAUDE_EFFORTS.contains(&"auto"));
        for platform in [AgentPlatform::Cursor, AgentPlatform::OpenAi, AgentPlatform::Google] {
            assert!(!models_for(platform).contains(&"auto"), "{platform:?}");
            assert!(!efforts_for(platform).contains(&"auto"), "{platform:?}");
            assert!(models_for(platform).contains(&default_model_for(platform)));
            assert!(efforts_for(platform).contains(&default_effort_for(platform)));
        }
    }

    #[test]
    fn tier_tokens_round_trip() {
        for tier in ModelTier::ALL {
            assert_eq!(ModelTier::from_token(tier.token()), Some(tier));
        }
        assert_eq!(ModelTier::from_token("sonnet"), None);
        assert_eq!(ModelTier::from_token("tier:nope"), None);
    }

    #[test]
    fn a_tier_picks_the_newest_model_of_its_family_whatever_the_order() {
        let ids = ["x-5-sol", "x-5.10-sol", "x-5.9-sol", "x-7-terra", "x-4-luna", "x-6-astra", "other"];
        let mut offered = catalog(&ids);
        for _ in 0..2 {
            assert_eq!(ModelTier::Opus.newest_in(&offered), Some("x-5.10-sol"));
            assert_eq!(ModelTier::Sonnet.newest_in(&offered), Some("x-7-terra"));
            assert_eq!(ModelTier::Haiku.newest_in(&offered), Some("x-4-luna"));
            assert_eq!(ModelTier::Fable.newest_in(&offered), Some("x-6-astra"));
            offered.reverse();
        }
        assert_eq!(ModelTier::Fable.newest_in(&catalog(&["x-5-sol"])), None);
        assert_eq!(ModelTier::Opus.newest_in(&catalog(&["x-5-solar"])), None);
    }

    #[test]
    fn equal_versions_are_broken_by_the_id() {
        let offered = catalog(&["a-2-sol", "b-2-sol"]);
        assert_eq!(ModelTier::Opus.newest_in(&offered), Some("b-2-sol"));
    }
}
