//! Force dark mode: pages without a dark look of their own are forced
//! dark, as Chrome's "Auto Dark Mode for Web Contents" does, through
//! the DevTools
//! protocol in each tab (`Emulation.setAutoDarkModeOverride`, see
//! `client::emulate_auto_dark`). It changes at once, and lasts across the
//! tab's navigations (checked in Chrome 159, 2026-12-12); Chromium's own
//! switch (`WebContentsForceDark`) would take a restart.
//!
//! Forcing is available only while the theme is dark: the toolbar's
//! button is not shown under a light theme, and its shortcut does
//! nothing there. Off for a site until forced on for it: the button
//! and shortcut store the choice per site (see
//! `settings::Settings::set_dark_pages_for`), so it persists across
//! quits, and another tab's site is unaffected. A stored choice forces
//! dark only while the `DarkPages` setting is on and the theme is
//! dark; turning the setting off, or a light theme, stops the forcing
//! everywhere without forgetting the sites.

use crate::settings::{self, Toggle};
use std::sync::atomic::{AtomicU8, Ordering};

/// What the setting and the theme said when last followed: a bit each,
/// and a third once followed.
static BASIS: AtomicU8 = AtomicU8::new(0);

/// Whether forcing dark mode is available: only under a dark theme.
/// The toolbar's button shows only then, and its shortcut acts only
/// then (see `toggle_for_host`).
pub fn available() -> bool {
    crate::client::theme_is_dark()
}

/// Whether pages on `host`'s site are forced dark now: forced on for
/// the site, the setting on, and the theme dark. A site never forced
/// on (or no site, as a blank or brwsr:// page) is off.
pub fn on_for_host(host: Option<&str>) -> bool {
    host.is_some_and(|host| {
        !host.is_empty()
            && settings::live(Toggle::DarkPages)
            && crate::client::theme_is_dark()
            && settings::darkens_site(host)
    })
}

/// Forces or unforces dark mode in every tab as the setting and
/// theme now say,
/// if either changed since last followed. Called as they change.
pub fn follow_settings() {
    let setting = settings::live(Toggle::DarkPages);
    let theme = crate::client::theme_is_dark();
    let basis = 4 | (setting as u8) | ((theme as u8) << 1);
    if BASIS.swap(basis, Ordering::Relaxed) != basis {
        crate::client::apply_auto_dark();
    }
}

/// Forces dark mode on or off for `host`'s site, by hand: the toolbar's
/// button, or its shortcut. Does nothing under a light theme, where
/// forcing is not available. Forcing a site on also turns the
/// `DarkPages` setting on, so the choice takes effect. No site (a
/// blank or brwsr:// page) does nothing.
pub fn toggle_for_host(host: Option<&str>) {
    if !available() {
        return;
    }
    let Some(host) = host.filter(|host| !host.is_empty()) else {
        return;
    };
    // One save for the setting (if it turns on) and the site's choice.
    let mut settings = settings::lock();
    settings.begin_batch();
    let on = !settings.darkens_site(host);
    if on && !settings.is_on(Toggle::DarkPages) {
        settings.set(Toggle::DarkPages, true);
    }
    settings.set_dark_pages_for(host, on);
    settings.end_batch();
    drop(settings);
    crate::client::apply_auto_dark();
    crate::toolbar::changed();
}
