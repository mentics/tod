//! Colour, type and size tokens of the redesign (`doc/redesign/visual-language.md`),
//! taken from the design system's `tokens.json` (Zeron). Colours are `0xRRGGBBAA`
//! for `zgx::compose::prelude::rgba`. Views read `theme()`; nothing else holds a raw colour.

use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use zgx::widgets::{Ui, WeakUi};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ThemeId {
    Dark,
    Light,
    Mono,
}

impl ThemeId {
    pub const ALL: [ThemeId; 3] = [ThemeId::Dark, ThemeId::Light, ThemeId::Mono];

    pub fn label(self) -> &'static str {
        match self {
            ThemeId::Dark => "Dark",
            ThemeId::Light => "Light",
            ThemeId::Mono => "Monochrome",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ThemeId::Dark => "dark",
            ThemeId::Light => "light",
            ThemeId::Mono => "mono",
        }
    }

    #[cfg(test)]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|id| id.key() == key)
    }

    pub fn tokens(self) -> &'static Tokens {
        match self {
            ThemeId::Dark => &DARK,
            ThemeId::Light => &LIGHT,
            ThemeId::Mono => &MONO,
        }
    }
}

/// One theme's colours. Field names are the token names in `tokens.json`.
pub struct Tokens {
    pub window: u32,
    pub surface_sunken: u32,
    pub surface_base: u32,
    pub surface_raised: u32,
    pub surface_overlay: u32,
    pub menu: u32,
    pub popover: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_tertiary: u32,
    pub text_disabled: u32,
    pub border: u32,
    pub border_subtle: u32,
    pub border_strong: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub accent_wash: u32,
    pub focus_edge: u32,
    pub focus_ring: u32,
    pub hover: u32,
    pub pressed: u32,
    pub selected: u32,
    pub primary: u32,
    pub primary_text: u32,
    pub secondary: u32,
    pub secondary_hover: u32,
    pub field: u32,
    pub field_edge: u32,
    pub backdrop: u32,
    pub success: u32,
    pub warning: u32,
    pub danger: u32,
    pub info: u32,
    pub status_working: u32,
    pub status_input: u32,
    pub status_approval: u32,
    pub status_plan: u32,
    pub status_waiting: u32,
    pub status_done: u32,
    pub status_failed: u32,
    pub status_limited: u32,
}

macro_rules! c {
    ($rgb:literal) => {
        ($rgb << 8) | 0xff
    };
    ($rgb:literal, $a:literal) => {
        ($rgb << 8) | $a
    };
}

pub static DARK: Tokens = Tokens {
    window: c!(0x0e0e10),
    surface_sunken: c!(0x000000, 0xc2),
    surface_base: c!(0xffffff, 0x08),
    surface_raised: c!(0xffffff, 0x0f),
    surface_overlay: c!(0x1b1b1e, 0xe0),
    menu: c!(0x1c1c1f),
    popover: c!(0x2a2a2f),
    text_primary: c!(0xededef),
    text_secondary: c!(0xededef, 0x99),
    text_tertiary: c!(0xededef, 0x6b),
    text_disabled: c!(0xededef, 0x47),
    border: c!(0xffffff, 0x12),
    border_subtle: c!(0xffffff, 0x0a),
    border_strong: c!(0xffffff, 0x2e),
    accent: c!(0x9277b0),
    accent_text: c!(0xffffff),
    accent_wash: c!(0x9277b0, 0x33),
    focus_edge: c!(0x8c92ff, 0xd9),
    focus_ring: c!(0x9277b0, 0x99),
    hover: c!(0xffffff, 0x0d),
    pressed: c!(0xffffff, 0x17),
    selected: c!(0xffffff, 0x1c),
    primary: c!(0xececee),
    primary_text: c!(0x0b0b0c),
    secondary: c!(0xffffff, 0x14),
    secondary_hover: c!(0xffffff, 0x1f),
    field: c!(0x000000, 0x38),
    field_edge: c!(0xffffff, 0x14),
    backdrop: c!(0x000000, 0x59),
    success: c!(0x91dab5),
    warning: c!(0xf5c283),
    danger: c!(0xffada6),
    info: c!(0xa3c8fe),
    status_working: c!(0xededef, 0x99),
    status_input: c!(0x93a3fe),
    status_approval: c!(0xe9a64b),
    status_plan: c!(0xad98fe),
    status_waiting: c!(0xaaaab0),
    status_done: c!(0x5dc496),
    status_failed: c!(0xf9837b),
    status_limited: c!(0xf4925e),
};

pub static LIGHT: Tokens = Tokens {
    window: c!(0xf6f6f7),
    surface_sunken: c!(0x000000, 0x0d),
    surface_base: c!(0xffffff, 0x66),
    surface_raised: c!(0xffffff, 0xc7),
    surface_overlay: c!(0xfcfcfd, 0xe6),
    menu: c!(0xfbfbfc),
    popover: c!(0xffffff),
    text_primary: c!(0x1b1b1d),
    text_secondary: c!(0x1b1b1d, 0xa3),
    text_tertiary: c!(0x1b1b1d, 0x73),
    text_disabled: c!(0x1b1b1d, 0x47),
    border: c!(0x000000, 0x24),
    border_subtle: c!(0x000000, 0x17),
    border_strong: c!(0x000000, 0x2e),
    accent: c!(0x7a55c4),
    accent_text: c!(0xffffff),
    accent_wash: c!(0x7a55c4, 0x1a),
    focus_edge: c!(0x545ce0, 0xb3),
    focus_ring: c!(0x7a55c4, 0x99),
    hover: c!(0x000000, 0x0a),
    pressed: c!(0x000000, 0x12),
    selected: c!(0x1a1a1a, 0x1a),
    primary: c!(0x1b1b1d),
    primary_text: c!(0xffffff),
    secondary: c!(0x000000, 0x0d),
    secondary_hover: c!(0x000000, 0x14),
    field: c!(0xffffff, 0x99),
    field_edge: c!(0x000000, 0x1f),
    backdrop: c!(0x000000, 0x2e),
    success: c!(0x03754f),
    warning: c!(0x905d02),
    danger: c!(0xc54744),
    info: c!(0x265eaf),
    status_working: c!(0x1b1b1d, 0xa3),
    status_input: c!(0x5e6ad5),
    status_approval: c!(0xb47501),
    status_plan: c!(0x7c5fd0),
    status_waiting: c!(0x77777d),
    status_done: c!(0x039062),
    status_failed: c!(0xc54744),
    status_limited: c!(0xc25a14),
};

/// The dark theme with no hue: every coloured token is light grey, so shape and
/// words carry all information (CON-VISUAL-01).
pub static MONO: Tokens = Tokens {
    accent: c!(0xd6d6d8),
    accent_text: c!(0x0b0b0c),
    accent_wash: c!(0xffffff, 0x1a),
    focus_edge: c!(0xffffff, 0xbf),
    focus_ring: c!(0xffffff, 0x99),
    success: c!(0xd6d6d8),
    warning: c!(0xd6d6d8),
    danger: c!(0xd6d6d8),
    info: c!(0xd6d6d8),
    status_input: c!(0xd6d6d8),
    status_approval: c!(0xd6d6d8),
    status_plan: c!(0xd6d6d8),
    status_done: c!(0xd6d6d8),
    status_failed: c!(0xd6d6d8),
    status_limited: c!(0xd6d6d8),
    ..DARK
};

thread_local! {
    static ACTIVE: Cell<ThemeId> = const { Cell::new(ThemeId::Dark) };
    /// The windows with no appearance of their own, which show the active theme.
    static FOLLOWERS: RefCell<Vec<WeakUi>> = const { RefCell::new(Vec::new()) };
}

/// Show the active theme in a window that has no shell, now and as it changes.
pub fn follow(ui: &Ui) {
    register(&ui.theme(), theme_id());
    FOLLOWERS.with_borrow_mut(|followers| {
        followers.retain(|ui| ui.upgrade().is_some());
        followers.push(ui.downgrade());
    });
}

/// Give the windows that [`follow`] the theme `id`.
pub fn tell_followers(id: ThemeId) -> Result<(), String> {
    let open: Vec<Ui> = FOLLOWERS.with_borrow(|followers| followers.iter().filter_map(WeakUi::upgrade).collect());
    for ui in open {
        ui.theme().set(zgx_name(id)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

pub fn set_theme(id: ThemeId) {
    ACTIVE.with(|active| active.set(id));
}

pub fn theme_id() -> ThemeId {
    ACTIVE.with(Cell::get)
}

/// The active theme's tokens.
pub fn theme() -> &'static Tokens {
    theme_id().tokens()
}

// Sizes (4px grid), from `tokens.json`.
pub const CONTROL_HEIGHT: f32 = 32.;
pub const CONTROL_HEIGHT_SM: f32 = 24.;
pub const TITLEBAR_HEIGHT: f32 = 40.;
pub const SLOT_TITLE_HEIGHT: f32 = 36.;
pub const RADIUS_SM: f32 = 4.;
pub const RADIUS_MD: f32 = 6.;
pub const RADIUS_LG: f32 = 8.;
pub const RADIUS_XL: f32 = 12.;
pub const TEXT_MD: f32 = 13.;
pub const TEXT_SM: f32 = 12.;
pub const TEXT_XS: f32 = 11.;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_pack_rgba() {
        assert_eq!(DARK.window, 0x0e0e10ff);
        assert_eq!(DARK.border, 0xffffff12);
    }

    #[test]
    fn mono_has_no_hue() {
        for token in [
            MONO.accent,
            MONO.success,
            MONO.warning,
            MONO.danger,
            MONO.info,
            MONO.status_input,
            MONO.status_approval,
            MONO.status_plan,
            MONO.status_done,
            MONO.status_failed,
            MONO.status_limited,
            MONO.focus_edge,
            MONO.accent_wash,
        ] {
            let (r, g, b) = ((token >> 24) & 0xff, (token >> 16) & 0xff, (token >> 8) & 0xff);
            assert!(r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2, "{token:08x} has a hue");
        }
    }

    #[test]
    fn keys_round_trip() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::from_key(id.key()), Some(id));
        }
    }
}

/// Register the three themes with zgx and select `id`, so every view styled with
/// zgx tokens (and the vendored chat) follows Settings › Appearance.
pub fn register(themes: &zgx::theme::Themes, id: ThemeId) {
    use zgx::theme::{Theme, ThemeKind, tok};
    for each in [ThemeId::Dark, ThemeId::Light, ThemeId::Mono] {
        let t = each.tokens();
        let kind = if each == ThemeId::Light { ThemeKind::Light } else { ThemeKind::Dark };
        let c = |value: u32| zgx::compose::prelude::rgba(value);
        let theme = Theme::new(zgx_name(each), kind)
            .extending(if each == ThemeId::Light { "zgx-light" } else { "zgx-dark" })
            .with(tok::BACKGROUND, c(t.window))
            .with(tok::SURFACE_SUNKEN, c(t.surface_sunken))
            .with(tok::SURFACE_BASE, c(t.surface_base))
            .with(tok::SURFACE_RAISED, c(t.surface_raised))
            .with(tok::SURFACE_OVERLAY, c(t.surface_overlay))
            .with(tok::TEXT_PRIMARY, c(t.text_primary))
            .with(tok::TEXT_SECONDARY, c(t.text_secondary))
            .with(tok::TEXT_TERTIARY, c(t.text_tertiary))
            .with(tok::TEXT_DISABLED, c(t.text_disabled))
            .with(tok::BORDER, c(t.border))
            .with(tok::BORDER_SUBTLE, c(t.border_subtle))
            .with(tok::BORDER_STRONG, c(t.border_strong))
            .with(tok::ACCENT, c(t.accent))
            .with(tok::ACCENT_TEXT, c(t.accent_text))
            .with(tok::DANGER, c(t.danger))
            .with(tok::WARNING, c(t.warning))
            .with(tok::SUCCESS, c(t.success))
            .with(tok::INFO, c(t.info))
            .with(tok::SELECTION_ITEM, c(t.selected))
            .with(tok::FOCUS_RING, c(t.focus_ring))
            .with(tok::HOVER, c(t.hover))
            .with(tok::PRESSED, c(t.pressed))
            .with(tok::INPUT_BG, c(t.field))
            .with(tok::MENU_BG, c(t.menu))
            .with(tok::POPOVER_BG, c(t.popover))
            .with(tok::BACKDROP, c(t.backdrop))
            // The one scrollbar, in every panel and the chat: a neutral thumb,
            // no track of its own.
            .with(tok::SCROLLBAR_TRACK, c(0))
            .with(tok::SCROLLBAR_THUMB, c(t.text_tertiary))
            .with(tok::SCROLLBAR_THUMB_ACTIVE, c(t.text_secondary));
        themes.register(theme);
    }
    if let Err(error) = themes.set(zgx_name(id)) {
        panic!("a registered theme is missing: {error}");
    }
}

pub fn zgx_name(id: ThemeId) -> &'static str {
    match id {
        ThemeId::Dark => "tod-dark",
        ThemeId::Light => "tod-light",
        ThemeId::Mono => "tod-mono",
    }
}
