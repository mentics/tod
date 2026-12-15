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
}

impl Default for Appearance {
    fn default() -> Self {
        Appearance { theme: ThemeId::Dark, hover_ms: DEFAULT_HOVER_MS }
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
        let set = Appearance { theme: ThemeId::Mono, hover_ms: 120 };
        set.save(&path).unwrap();
        assert_eq!(Appearance::load(&path).unwrap(), set);
        std::fs::write(&path, "nope").unwrap();
        assert!(Appearance::load(&path).is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
