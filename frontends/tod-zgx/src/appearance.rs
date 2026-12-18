//! Settings › Appearance: the theme and the hover delay
//! (`doc/redesign/visual-language.md`, CON-VISUAL-03), and the one integer field
//! every whole-number setting uses.

use crate::theme::ThemeId;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

pub const DEFAULT_HOVER_MS: u32 = 500;
pub const HOVER: IntegerSpec = IntegerSpec { min: 0, max: 5000, unit: "ms" };

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Appearance {
    pub theme: ThemeId,
    pub hover_ms: u32,
    /// Settings › Keyboard shortcuts: what a panel follows (REQ-FOLLOW-01).
    #[serde(default = "Shortcut::follow")]
    pub follow_key: Shortcut,
}

/// A key combination: a letter or digit with modifiers. `primary` is ⌘ on
/// macOS and Ctrl elsewhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Shortcut {
    pub key: char,
    pub primary: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Shortcut {
    pub fn follow() -> Self {
        Shortcut { key: 'p', primary: true, alt: true, shift: false }
    }

    /// The combination as the user reads it, as "⌘⌥P".
    pub fn label(&self) -> String {
        let mut out = String::new();
        if self.primary {
            out.push_str(if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" });
        }
        if self.alt {
            out.push_str(if cfg!(target_os = "macos") { "⌥" } else { "Alt+" });
        }
        if self.shift {
            out.push_str(if cfg!(target_os = "macos") { "⇧" } else { "Shift+" });
        }
        out.push(self.key.to_ascii_uppercase());
        out
    }

    /// Whether `key` with these modifiers is this combination.
    pub fn matches(&self, key: &str, primary: bool, alt: bool, shift: bool) -> bool {
        let mut chars = key.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.eq_ignore_ascii_case(&self.key))
            && (primary, alt, shift) == (self.primary, self.alt, self.shift)
    }

    /// A combination for `key`, refused when it would shadow typing or a fixed
    /// shortcut of the window.
    pub fn record(key: &str, primary: bool, alt: bool, shift: bool) -> Result<Self, String> {
        let mut chars = key.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return Err("Use a letter or a digit with modifiers.".into());
        };
        if !c.is_ascii_alphanumeric() {
            return Err("Use a letter or a digit with modifiers.".into());
        }
        if !primary && !alt {
            return Err("A shortcut needs ⌘ or ⌥, so it never takes typing.".into());
        }
        let shortcut = Shortcut { key: c.to_ascii_lowercase(), primary, alt, shift };
        let taken = [
            ('k', true, false, false),
            ('p', true, false, false),
            ('z', true, false, false),
            ('z', true, false, true),
            ('l', true, true, false),
            ('v', true, true, false),
        ];
        if taken.contains(&(shortcut.key, primary, alt, shift)) {
            return Err(format!("{} is already a shortcut of the window.", shortcut.label()));
        }
        Ok(shortcut)
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance { theme: ThemeId::Dark, hover_ms: DEFAULT_HOVER_MS, follow_key: Shortcut::follow() }
    }
}

impl Appearance {
    /// Load `path`, or the defaults when it does not exist. A file that exists and
    /// cannot be read is an error, never replaced.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_string_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(&temporary, path)
    }
}

/// An integer setting's bounds and unit.
#[derive(Clone, Copy)]
pub struct IntegerSpec {
    pub min: u32,
    pub max: u32,
    pub unit: &'static str,
}

impl IntegerSpec {
    /// The typed digits (an optional unit suffix allowed) as a value in range, or a
    /// short message for the field to show beside it.
    pub fn parse(&self, text: &str) -> Result<u32, String> {
        let digits = text.trim().trim_end_matches(self.unit).trim();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Enter a whole number.".into());
        }
        let value: u32 = digits.parse().map_err(|_| format!("Enter {} to {} {}.", self.min, self.max, self.unit))?;
        if value < self.min || value > self.max {
            return Err(format!("Enter {} to {} {}.", self.min, self.max, self.unit));
        }
        Ok(value)
    }

    /// ↑/↓ step by 1, Shift by 10, kept in range.
    pub fn step(&self, value: u32, up: bool, shift: bool) -> u32 {
        let by = if shift { 10 } else { 1 };
        if up { value.saturating_add(by).min(self.max) } else { value.saturating_sub(by).max(self.min) }
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::Shortcut;

    #[test]
    fn a_shortcut_needs_a_modifier_and_a_free_combination() {
        assert!(Shortcut::record("p", false, false, false).is_err(), "typing stays typing");
        assert!(Shortcut::record("l", true, true, false).is_err(), "⌘⌥L is the Layout menu");
        let set = Shortcut::record("F", true, true, false).unwrap();
        assert!(set.matches("f", true, true, false));
        assert!(!set.matches("f", true, false, false));
    }

    #[test]
    fn an_older_file_gets_the_default() {
        let read: super::Appearance = serde_json::from_str(r#"{"theme":"Dark","hover_ms":500}"#).unwrap();
        assert_eq!(read.follow_key, Shortcut::follow());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_digits_with_or_without_the_unit() {
        assert_eq!(HOVER.parse("500"), Ok(500));
        assert_eq!(HOVER.parse(" 250 ms "), Ok(250));
        assert_eq!(HOVER.parse("0"), Ok(0));
    }

    #[test]
    fn refuses_bad_input_with_a_message() {
        assert!(HOVER.parse("").is_err());
        assert!(HOVER.parse("1.5").is_err());
        assert!(HOVER.parse("-3").is_err());
        assert!(HOVER.parse("abc").is_err());
        assert!(HOVER.parse("5001").unwrap_err().contains("0 to 5000"));
    }

    #[test]
    fn steps_by_one_or_ten_within_range() {
        assert_eq!(HOVER.step(500, true, false), 501);
        assert_eq!(HOVER.step(500, false, true), 490);
        assert_eq!(HOVER.step(0, false, false), 0);
        assert_eq!(HOVER.step(4995, true, true), 5000);
    }

    #[test]
    fn saves_and_reloads_and_defaults_when_absent() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-appearance-{}", uuid::Uuid::new_v4()));
        let path = dir.join("appearance.json");
        assert_eq!(Appearance::load(&path).unwrap(), Appearance::default());
        let set = Appearance { theme: ThemeId::Mono, hover_ms: 120, follow_key: Shortcut::follow() };
        set.save(&path).unwrap();
        assert_eq!(Appearance::load(&path).unwrap(), set);
        std::fs::write(&path, "nope").unwrap();
        assert!(Appearance::load(&path).is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
