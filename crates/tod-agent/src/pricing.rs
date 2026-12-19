//! What a turn's tokens cost at list prices (US dollars): Anthropic, OpenAI,
//! Google Gemini (which Antigravity's turns report) and TypeSafe Jev.
//!
//! The agents report tokens, not money (Claude Code's own running cost, where
//! it writes one, covers a whole process, not a turn), so a turn's cost is its
//! recorded counts times the rate of the model that served it. It is the cost
//! at the API's list price, which is what "Claude usage" measures whatever
//! plan the agent runs under, and it is worked out when it is read, never
//! stored: a corrected rate corrects every past turn.
//!
//! Known gaps, each leaving the figure a little low or high, never silent:
//! cache writes are priced at the five-minute rate (the store keeps one
//! cache-write count, not the five-minute/one-hour split); a model the table
//! does not know is *unpriced* (`price` returns `None`) and the readers say so.

use crate::usage::{Cost, TokenCounts};

/// One model's list prices, in dollars per million tokens (which is micro-dollars per token).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// Writing the prompt cache for five minutes (1.25 × input).
    pub cache_write: f64,
}

const fn rates(input: f64, output: f64, cache_read: f64) -> Rates {
    Rates { input, output, cache_read, cache_write: input * 1.25 }
}

/// The rates for a model as the agent names it: a full id
/// (`claude-sonnet-5-5`), or the alias Claude Code shows (`opus (For complex
/// work…)`, `sonnet`), which means the current model of that family. `None`
/// for a model the table does not know.
pub fn rates_for(model: &str) -> Option<Rates> {
    let lower = model.to_ascii_lowercase();
    // `opus (Opus 4.8)`: the word before the bracket is the alias.
    let head = lower.split(" (").next().unwrap_or(&lower).trim();
    let id = head.strip_prefix("claude-").unwrap_or(head);
    let is_alias = !id.chars().any(|c| c.is_ascii_digit());
    if let Some(r) = openai_rates(head) {
        return Some(r);
    }
    let has = |needles: &[&str]| needles.iter().any(|n| id.contains(n));
    if id.contains("fable") || id.contains("mythos") {
        return Some(if has(&["5-1", "5.1"]) {
            rates(10.0, 50.0, 1.0)
        } else if is_alias || has(&["5-2", "5.2"]) {
            rates(8.0, 40.0, 0.20)
        } else {
            rates(10.0, 50.0, 1.0)
        });
    }
    if id.contains("opus") {
        return Some(if is_alias || has(&["5-5", "5.5"]) {
            rates(4.0, 20.0, 0.20)
        } else if has(&["opus-5", "4-5", "4-6", "4-7", "4-8", "4.5", "4.6", "4.7", "4.8"]) {
            rates(5.0, 25.0, 0.50)
        } else {
            // Opus 4 and 4.1.
            rates(15.0, 75.0, 1.50)
        });
    }
    if id.contains("sonnet") {
        return Some(if is_alias || has(&["5-5", "5.5"]) {
            rates(2.0, 10.0, 0.10)
        } else if has(&["sonnet-5"]) {
            rates(2.0, 10.0, 0.20)
        } else {
            rates(3.0, 15.0, 0.30)
        });
    }
    if let Some(r) = other_provider(id) {
        return Some(r);
    }
    if id.contains("haiku") {
        return Some(if is_alias || has(&["5-5", "5.5"]) {
            rates(0.10, 0.50, 0.01)
        } else if has(&["4-5", "4.5"]) {
            rates(1.0, 5.0, 0.10)
        } else {
            rates(0.80, 4.0, 0.08)
        });
    }
    None
}

/// OpenAI's GPT models (what Codex runs), by exact id: `rates(input, output,
/// cached input)` per million tokens, Standard tier, short context (up to 272K
/// input tokens in a request).
///
/// Source: https://developers.openai.com/api/docs/pricing (Standard table),
/// cross-checked against https://help-lb.openai.com/en/articles/20001415,
/// both read 2026-12-18. The cache-write rate stays 1.25 x input (OpenAI's
/// 30-minute cache write on gpt-6.2-astra is $10 on $8 input); Codex records
/// none today. Known gap: a request over 272K input tokens is billed at the
/// higher Long rates (2x input, 1.5x output on gpt-6.x), and tod stores per
/// turn totals, not per request, so such turns come out low.
/// An id not listed here (gpt-6-terra, gpt-6.2-luna, the specialized
/// variants) stays unpriced.
fn openai_rates(id: &str) -> Option<Rates> {
    Some(match id {
        "gpt-6.3-astra" | "gpt-6.2-astra" => rates(8.0, 40.0, 0.40),
        "gpt-6.2-sol" | "gpt-6.1-sol" => rates(2.0, 10.0, 0.10),
        "gpt-6-sol" => rates(2.0, 10.0, 0.20),
        "gpt-6.1-terra" => rates(1.0, 5.0, 0.05),
        "gpt-6-luna" => rates(0.10, 0.50, 0.01),
        "gpt-6-astra" => rates(10.0, 50.0, 1.0),
        "gpt-5.6-sol" => rates(5.0, 30.0, 0.50),
        "gpt-5.6-terra" => rates(2.0, 12.0, 0.20),
        "gpt-5.6-luna" => rates(0.20, 1.20, 0.02),
        _ => return None,
    })
}

/// What `counts` cost on `model`; `None` when the model is unknown.
pub fn price(counts: &TokenCounts, model: Option<&str>) -> Option<Cost> {
    let r = rates_for(model?)?;
    let micros = counts.input as f64 * r.input
        + counts.output as f64 * r.output
        + counts.cache_read as f64 * r.cache_read
        + counts.cache_write as f64 * r.cache_write;
    Some(Cost { micros: micros.round() as u64, currency: "USD".to_string() })
}

/// Micro-dollars as money: `$1.23`, and `<$0.01` for a spend under a cent.
pub fn format_usd(micros: u64) -> String {
    if micros == 0 {
        "$0.00".to_string()
    } else if micros < 10_000 {
        "<$0.01".to_string()
    } else {
        format!("${:.2}", micros as f64 / 1_000_000.0)
    }
}

/// Rates with explicit cache prices: providers other than Anthropic charge
/// no premium to write a cache, so a write costs what input costs.
const fn flat(input: f64, output: f64, cache_read: f64) -> Rates {
    Rates { input, output, cache_read, cache_write: input }
}

/// Google Gemini (also what Antigravity's turns report: its plans are
/// subscriptions, so the API list price is the measure, as for Claude) and
/// TypeSafe. Gemini rates are https://aistudio.google.com/docs/pricing as read
/// 2026-12-18: paid Standard tier, text, prompts under 200k tokens; output
/// includes thinking. A Gemini id not on that page (gemini-4-argon) stays
/// unpriced. Known gaps: 3.8/3.6 Flash double on 2027-01-01 and Gemini 4 cache
/// writes cost 1.25x input from 2027-01-12; update the rates then.
fn other_provider(id: &str) -> Option<Rates> {
    // Ids may carry a version or date suffix (`gemini-3.1-pro-preview-06-05`).
    let gemini = [
        ("gemini-4-carbon", flat(4.0, 20.0, 0.20)),
        ("gemini-4-neon", flat(3.0, 15.0, 0.15)),
        ("gemini-4-hydrogen", flat(1.50, 7.50, 0.075)),
        ("gemini-helium", flat(1.50, 7.50, 0.075)),
        ("gemini-3.8-flash", flat(0.75, 3.75, 0.075)),
        ("gemini-3.6-flash", flat(0.75, 3.75, 0.075)),
        ("gemini-3.5-flash-lite", flat(0.30, 2.50, 0.03)),
        ("gemini-3.1-flash-lite", flat(0.25, 1.50, 0.025)),
        ("gemini-3.1-pro", flat(2.0, 12.0, 0.20)),
        ("gemini-3-flash", flat(0.50, 3.0, 0.05)),
        ("gemini-2.5-flash-lite", flat(0.10, 0.40, 0.01)),
        // Decision 1 and 2: input only, no output tokens, no caching.
        ("gemini-decision-2", flat(0.10, 0.0, 0.10)),
        ("gemini-decision-1", flat(0.10, 0.0, 0.10)),
    ];
    if id.starts_with("gemini-") {
        // Longest prefix first, so `gemini-3.8-flash-tts` never reads as Flash.
        return gemini
            .iter()
            .filter(|(name, _)| id == *name || id.strip_prefix(name).is_some_and(|rest| rest.starts_with(['-', '@']) && !rest.contains("tts") && !rest.contains("image") && !rest.contains("live")))
            .max_by_key(|(name, _)| name.len())
            .map(|(_, r)| *r);
    }
    if id.starts_with("jev") || id.starts_with("typesafe/jev") {
        // TypeSafe Jev: input only, output free.
        return Some(flat(0.042, 0.0, 0.042));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_mean_the_current_model_of_the_family() {
        assert_eq!(rates_for("opus (For complex work and everyday tasks)").unwrap().input, 4.0);
        assert_eq!(rates_for("sonnet (Most efficient for simpler tasks)").unwrap().output, 10.0);
        assert_eq!(rates_for("haiku (Fastest for quick answers)").unwrap().input, 0.10);
        assert_eq!(rates_for("sonnet (Sonnet 5)").unwrap().input, 2.0);
    }

    #[test]
    fn ids_pick_their_own_generation() {
        assert_eq!(rates_for("claude-opus-5-5").unwrap().output, 20.0);
        assert_eq!(rates_for("claude-opus-4-8").unwrap().output, 25.0);
        assert_eq!(rates_for("claude-opus-4-1").unwrap().output, 75.0);
        assert_eq!(rates_for("claude-fable-5-2").unwrap().input, 8.0);
        assert_eq!(rates_for("claude-fable-5-1").unwrap().input, 10.0);
        assert_eq!(rates_for("claude-sonnet-4-6").unwrap().input, 3.0);
        assert_eq!(rates_for("claude-haiku-4-5").unwrap().output, 5.0);
        assert_eq!(rates_for("claude-sonnet-5-5").unwrap().cache_read, 0.10);
    }

    #[test]
    fn openai_models_price_by_exact_id_as_the_agent_names_them() {
        let r = rates_for("gpt-6.2-sol (6.2 Sol)").unwrap();
        assert_eq!((r.input, r.output, r.cache_read), (2.0, 10.0, 0.10));
        let r = rates_for("gpt-6-astra (6 Astra)").unwrap();
        assert_eq!((r.input, r.output, r.cache_read), (10.0, 50.0, 1.0));
        let r = rates_for("gpt-6.2-astra (6.2 Astra)").unwrap();
        assert_eq!((r.input, r.output, r.cache_read), (8.0, 40.0, 0.40));
        assert_eq!(rates_for("gpt-6.1-terra (6.1 Terra)").unwrap().output, 5.0);
        assert_eq!(rates_for("gpt-6-luna (6 Luna)").unwrap().cache_read, 0.01);
        assert_eq!(rates_for("gpt-5.6-sol (5.6 Sol)").unwrap().output, 30.0);
        assert_eq!(rates_for("gpt-5.6-terra (5.6 Terra)").unwrap().input, 2.0);
        assert_eq!(rates_for("gpt-5.6-luna (Legacy fast model for simpler tasks.)").unwrap().output, 1.2);
        // Not on the price page: stays unpriced, never zero.
        assert_eq!(rates_for("gpt-6-terra (6 Terra)"), None);
        assert_eq!(rates_for("gpt-6.2-luna"), None);
        let counts = TokenCounts { input: 1_000_000, output: 1_000_000, cache_read: 1_000_000, ..Default::default() };
        assert_eq!(price(&counts, Some("gpt-6.2-sol (6.2 Sol)")).unwrap().micros, 2_000_000 + 10_000_000 + 100_000);
    }

    #[test]
    fn money_reads_in_dollars_and_cents() {
        assert_eq!(format_usd(0), "$0.00");
        assert_eq!(format_usd(4_000), "<$0.01");
        assert_eq!(format_usd(1_234_567), "$1.23");
    }

    #[test]
    fn an_unknown_model_is_unpriced() {
        assert_eq!(rates_for("gpt-5"), None);
        assert_eq!(rates_for("gemini-1.5-pro"), None);
        assert_eq!(rates_for("cursor-auto"), None);
        assert_eq!(price(&TokenCounts { input: 5, ..Default::default() }, None), None);
        assert_eq!(price(&TokenCounts { input: 5, ..Default::default() }, Some("auto")), None);
    }

    #[test]
    fn gemini_and_jev_are_priced() {
        let r = |m| rates_for(m).map(|r| (r.input, r.output, r.cache_read));
        assert_eq!(r("gemini-decision-2"), Some((0.10, 0.0, 0.10)));
        assert_eq!(r("gemini-4-neon"), Some((3.0, 15.0, 0.15)));
        assert_eq!(r("gemini-4-carbon"), Some((4.0, 20.0, 0.20)));
        assert_eq!(r("gemini-3.1-pro-preview"), Some((2.0, 12.0, 0.20)));
        assert_eq!(r("gemini-3.5-flash-lite"), Some((0.30, 2.50, 0.03)));
        assert_eq!(r("gemini-3.8-flash"), Some((0.75, 3.75, 0.075)));
        // Not on Google's page, or not a text model: unpriced, never guessed.
        assert_eq!(r("gemini-4-argon"), None);
        assert_eq!(r("gemini-3.8-flash-tts"), None);
        assert_eq!(r("jev-1.16"), Some((0.042, 0.0, 0.042)));
    }

    #[test]
    fn a_turn_costs_its_tokens_at_the_models_rates() {
        // Opus 5.5: $4 in, $20 out, $0.20 cache read, $5 cache write per million.
        let counts = TokenCounts {
            input: 1_000_000,
            output: 100_000,
            cache_read: 10_000_000,
            cache_write: 1_000_000,
            ..Default::default()
        };
        let cost = price(&counts, Some("opus")).unwrap();
        assert_eq!(cost.micros, 4_000_000 + 2_000_000 + 2_000_000 + 5_000_000);
        assert_eq!(cost.currency, "USD");
    }
}
