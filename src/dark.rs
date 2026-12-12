//! Dark pages: pages without a dark look of their own are darkened, as
//! Chrome's "Auto Dark Mode for Web Contents" does, through the DevTools
//! protocol in each tab (`Emulation.setAutoDarkModeOverride`, see
//! `client::set_auto_dark`). It changes at once, and lasts across the tab's
//! navigations (checked in Chrome 159, 2026-12-12); Chromium's own switch
//! (`WebContentsForceDark`) would take a restart.
//!
//! The setting darkens them while the theme is dark. The toolbar's button
//! and its shortcut turn it on or off by hand, until the setting or the
//! theme changes.

use crate::settings::{self, Toggle};
use std::sync::atomic::{AtomicU8, Ordering};

/// What the setting and the theme said when last followed: a bit each, and
/// a third once followed.
static BASIS: AtomicU8 = AtomicU8::new(0);

/// Whether pages are darkened.
pub fn on() -> bool {
    crate::client::auto_dark()
}

/// Darkens pages as the setting says for the theme, if either changed since
/// last followed. Called as the settings or the theme change.
pub fn follow_settings() {
    let setting = settings::live(Toggle::DarkPages);
    let theme = crate::client::theme_is_dark();
    let basis = 4 | (setting as u8) | ((theme as u8) << 1);
    if BASIS.swap(basis, Ordering::Relaxed) != basis {
        crate::client::set_auto_dark(setting && theme);
    }
}

/// Darkens pages, or stops, by hand: the toolbar's button, or its shortcut.
pub fn toggle() {
    crate::client::set_auto_dark(!on());
    crate::toolbar::changed();
}
