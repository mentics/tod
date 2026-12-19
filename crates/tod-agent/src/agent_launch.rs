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
    /// and the OpenAI family that sits at the same size. Cursor does not use
    /// these words; it maps the tier onto Composer or Grok
    /// ([`ModelTier::cursor_family`]).
    fn family_words(self) -> &'static [&'static str] {
        match self {
            Self::Fable => &["fable", "astra"],
            Self::Opus => &["opus", "sol"],
            Self::Sonnet => &["sonnet", "terra"],
            Self::Haiku => &["haiku", "luna", "mini"],
        }
    }

    /// The model family a Cursor catalog is searched for. The lowest tier is
    /// Composer; every higher tier is Grok.
    pub fn cursor_family(self) -> &'static str {
        match self {
            Self::Haiku => "composer",
            Self::Fable | Self::Opus | Self::Sonnet => "grok",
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

    /// [`newest_in`] for Claude, OpenAI and Google. On Cursor, Haiku is the
    /// newest Composer and every other tier is the newest Grok. Fast variants
    /// and the 500k context window are never chosen; a plain id is preferred
    /// to one that bakes an effort into its name.
    pub fn newest_for(self, platform: AgentPlatform, catalog: &[String]) -> Option<&str> {
        if platform != AgentPlatform::Cursor {
            return self.newest_in(catalog);
        }
        let family = self.cursor_family();
        catalog
            .iter()
            .filter(|id| id_parts(id).iter().any(|part| *part == family) && !cursor_model_excluded(id))
            .max_by(|a, b| cursor_rank(a).cmp(&cursor_rank(b)))
            .map(String::as_str)
    }
}

/// The alphanumeric pieces of a model id (`grok-4.7-fast` is `grok`, `4`, `7`, `fast`).
fn id_parts(model: &str) -> Vec<String> {
    model
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_lowercase())
        .collect()
}

/// A Cursor model tod will not launch: a fast variant, or the 500k context
/// window. `fast=false` is the standard variant and is kept.
pub fn cursor_model_excluded(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if lower.contains("500k") || lower.contains("500000") {
        return true;
    }
    if lower.contains("fast=false") {
        return false;
    }
    id_parts(&lower).iter().any(|part| part == "fast") || lower.contains("fast=true")
}

/// Sort key for a Cursor id: newer version, then a plain id over one that
/// names an effort, then the shorter id, then the id itself.
fn cursor_rank(id: &str) -> (Vec<u64>, std::cmp::Reverse<u8>, std::cmp::Reverse<usize>, String) {
    (version_of(id), std::cmp::Reverse(effort_penalty(id)), std::cmp::Reverse(id.len()), id.to_string())
}

/// How far an id is from a plain model name. Zero when it names no effort.
fn effort_penalty(id: &str) -> u8 {
    const PREFERRED: &[&str] = &["medium", "high", "low", "xhigh", "max", "minimal"];
    let parts = id_parts(id);
    let Some(word) = parts.iter().find(|part| PREFERRED.contains(&part.as_str())) else {
        return 0;
    };
    PREFERRED
        .iter()
        .position(|item| *item == word.as_str())
        .map_or(9, |index| (index + 1) as u8)
}

/// A Claude or Codex model name stored on a Cursor launch, as the tier that
/// name is. Composer and Grok ids are left alone so a concrete adapter id
/// still round-trips. `None` when `model` is already a tier or not one of
/// those names.
fn cursor_tier_for_alias(model: &str) -> Option<ModelTier> {
    if ModelTier::from_token(model).is_some() {
        return None;
    }
    let lower = model.to_ascii_lowercase();
    let parts = id_parts(&lower);
    if parts.iter().any(|part| part == "composer" || part == "grok") {
        return None;
    }
    if lower == "best" || lower.contains("opusplan") {
        return Some(ModelTier::Opus);
    }
    if lower == "default" {
        return Some(ModelTier::Sonnet);
    }
    ModelTier::of_model(&lower)
}

/// The numbers in a model id, in order (`x-5.6-y` is `[5, 6]`).
fn version_of(model: &str) -> Vec<u64> {
    model
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// What an OpenAI, Google or Cursor launch is offered by tier. The id each
/// resolves to is the adapter's own newest one: for Cursor, Haiku is Composer
/// and every other tier is Grok ([`ModelTier::newest_for`]).
const TIER_MODELS: &[&str] = &["tier:fable", "tier:opus", "tier:sonnet", "tier:haiku"];

/// Cursor's picker is the same tier list. Concrete Composer and Grok ids are
/// not pinned here; the session catalog supplies the latest one.
pub const CURSOR_MODELS: &[&str] = TIER_MODELS;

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
    if matches!(platform, AgentPlatform::OpenAi | AgentPlatform::Google | AgentPlatform::Cursor) {
        let model = model.trim();
        if model.is_empty() {
            return default_model_for(platform).to_string();
        }
        if platform == AgentPlatform::Cursor
            && let Some(tier) = cursor_tier_for_alias(model)
        {
            return tier.token().to_string();
        }
        return model.to_string();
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
        assert_eq!(coerce_model(AgentPlatform::Cursor, "haiku"), "tier:haiku");
        assert_eq!(coerce_model(AgentPlatform::Cursor, "luna"), "tier:haiku");
        assert_eq!(coerce_model(AgentPlatform::Cursor, "sonnet"), "tier:sonnet");
        assert_eq!(coerce_model(AgentPlatform::Cursor, "opus"), "tier:opus");
        assert_eq!(coerce_model(AgentPlatform::Cursor, "claude-opus-5-5"), "tier:opus");
        assert_eq!(coerce_model(AgentPlatform::Cursor, "grok-4.7"), "grok-4.7");
    }

    #[test]
    fn cursor_maps_the_lowest_tier_to_composer_and_the_rest_to_the_newest_grok() {
        let offered = catalog(&[
            "composer-2",
            "composer-2.5-fast",
            "composer-2.5",
            "grok-4.6",
            "grok-4.7-fast",
            "grok-4.7-500k",
            "grok-4.7-500k-fast",
            "grok-4.7-high",
            "grok-4.7",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-opus-5-5",
        ]);
        for _ in 0..2 {
            assert_eq!(
                ModelTier::Haiku.newest_for(AgentPlatform::Cursor, &offered),
                Some("composer-2.5")
            );
            for tier in [ModelTier::Sonnet, ModelTier::Opus, ModelTier::Fable] {
                assert_eq!(tier.newest_for(AgentPlatform::Cursor, &offered), Some("grok-4.7"));
            }
            // Codex still matches its own family words, not Composer or Grok.
            assert_eq!(
                ModelTier::Haiku.newest_for(AgentPlatform::OpenAi, &offered),
                Some("claude-haiku-5-5")
            );
            assert_eq!(
                ModelTier::Sonnet.newest_for(AgentPlatform::OpenAi, &offered),
                Some("claude-sonnet-5-5")
            );
        }
        let mut reversed = offered.clone();
        reversed.reverse();
        assert_eq!(
            ModelTier::Sonnet.newest_for(AgentPlatform::Cursor, &reversed),
            Some("grok-4.7")
        );
    }

    #[test]
    fn cursor_keeps_a_non_fast_id_and_skips_a_catalog_that_is_only_fast_or_500k() {
        let marked = catalog(&["grok-4.7[fast=false]", "grok-4.7-fast"]);
        assert_eq!(
            ModelTier::Opus.newest_for(AgentPlatform::Cursor, &marked),
            Some("grok-4.7[fast=false]")
        );
        assert!(cursor_model_excluded("composer-2.5-fast"));
        assert!(cursor_model_excluded("grok-4.7-500k"));
        assert!(!cursor_model_excluded("grok-4.7[fast=false]"));
        assert_eq!(
            ModelTier::Sonnet.newest_for(AgentPlatform::Cursor, &catalog(&["grok-4.7-fast", "grok-4.7-500k"])),
            None
        );
        let efforts = catalog(&["grok-4.7-low", "grok-4.7-xhigh", "grok-4.7-medium"]);
        assert_eq!(
            ModelTier::Fable.newest_for(AgentPlatform::Cursor, &efforts),
            Some("grok-4.7-medium")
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
