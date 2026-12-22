//! The browser half of visual design: shows a mockup in a separate Chrome
//! window docked beside tod, and takes the feedback picked on the page.
//! Design: `doc/ui/visual-design-browser.md`.
//!
//! A leaf crate: it knows no tod data and no UI framework. The app gives it a
//! file to show and tod's window bounds, and hears back through
//! [`launcher::LauncherEvent`] and the feedback handler. The conversation half
//! is `tod_core::visual_design`.

pub mod browser;
pub mod cdp;
pub mod chrome;
pub mod feedback;
pub mod launcher;
pub mod mover;
pub mod placement;
pub mod server;
