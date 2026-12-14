//! brwsr's keyboard shortcuts: their defaults, and the keys the settings
//! give them instead (see `settings.rs`), changed at brwsr://settings.
//!
//! GPUI looks a key up in its keymap before the page gets it, the latest
//! binding first. So a change binds every shortcut's default keys, and the
//! keys bound before, to nothing (the page gets them), then every
//! shortcut's keys to it, after the bindings before: a key that's still a
//! shortcut's comes back.
//! Bindings are only added, a few dozen a change, never removed: clearing
//! the keymap would clear GPUI Kit's own, its fields' Ctrl+A among them.
//!
//! While the settings page takes a shortcut's new keys, they go to the page
//! alone, not to the shortcuts they'd run (`recording`).

use std::sync::atomic::{AtomicI32, Ordering};

/// A shortcut: its name in `settings.json`, what the settings page calls
/// it, and its default keys, in GPUI's notation.
pub struct Shortcut {
    pub name: &'static str,
    pub label: &'static str,
    pub defaults: &'static [&'static str],
}

const fn shortcut(name: &'static str, label: &'static str, defaults: &'static [&'static str]) -> Shortcut {
    Shortcut { name, label, defaults }
}

/// In the order the settings page lists them.
pub const SHORTCUTS: &[Shortcut] = &[
    shortcut("new-tab", "New tab", &["ctrl-t"]),
    shortcut("close-tab", "Close tab", &["ctrl-w"]),
    shortcut("reopen-tab", "Reopen closed tab", &["ctrl-shift-t"]),
    shortcut("focus-address", "Smart Search field", &["ctrl-l"]),
    shortcut("reload", "Reload", &["ctrl-r", "f5"]),
    // As in Chrome: reloads the page and all it uses from the network, not
    // the cache.
    shortcut("force-reload", "Reload without the cache", &["ctrl-shift-r", "shift-f5", "ctrl-f5"]),
    shortcut("go-back", "Back", &["alt-left"]),
    shortcut("go-forward", "Forward", &["alt-right"]),
    shortcut("next-tab", "Next tab", &["ctrl-tab"]),
    shortcut("previous-tab", "Previous tab", &["ctrl-shift-tab"]),
    shortcut("move-tab-left", "Move tab left", &["ctrl-shift-pageup"]),
    shortcut("move-tab-right", "Move tab right", &["ctrl-shift-pagedown"]),
    shortcut("toggle-bookmark", "Bookmark the page", &["ctrl-d"]),
    shortcut("toggle-fullscreen", "Fullscreen", &["f11"]),
    shortcut("reset-zoom", "Reset the page's zoom", &["ctrl-0"]),
    shortcut("new-incognito-window", "New incognito window", &["ctrl-shift-n"]),
    shortcut("toggle-dark-pages", "Force dark mode on or off for this site", &[]),
    // Chromium's name and keys.
    shortcut("dev-tools", "Developer tools", &["ctrl-shift-i", "f12"]),
];

pub fn find(name: &str) -> Option<&'static Shortcut> {
    SHORTCUTS.iter().find(|shortcut| shortcut.name == name)
}

/// Each shortcut's keys as the settings say, by its place in `SHORTCUTS`.
pub fn current(settings: &crate::settings::Settings) -> Vec<Vec<String>> {
    SHORTCUTS
        .iter()
        .map(|shortcut| match settings.keys().get(shortcut.name) {
            Some(keys) => keys.clone(),
            None => shortcut.defaults.iter().map(|key| key.to_string()).collect(),
        })
        .collect()
}

/// Gives shortcut `name` the one key `key` (none if empty), taking it from
/// any other shortcut that had it. Unknown names and keys GPUI can't read
/// are ignored.
pub fn assign(settings: &mut crate::settings::Settings, name: &str, key: &str) {
    let Some(shortcut) = find(name) else { return };
    let key = key.trim().to_ascii_lowercase();
    if !key.is_empty() && !valid(&key) {
        return;
    }
    settings.begin_batch();
    if !key.is_empty() {
        let keys = current(settings);
        for (other, had) in SHORTCUTS.iter().zip(keys) {
            if other.name != name && had.contains(&key) {
                let left = had.into_iter().filter(|other_key| *other_key != key).collect();
                settings.set_keys(other.name, left, other.defaults);
            }
        }
    }
    let keys = if key.is_empty() { Vec::new() } else { vec![key] };
    settings.set_keys(name, keys, shortcut.defaults);
    settings.end_batch();
}

/// Gives shortcut `name` its default keys again, taking them from any other
/// shortcut given them since.
pub fn reset(settings: &mut crate::settings::Settings, name: &str) {
    let Some(shortcut) = find(name) else { return };
    settings.begin_batch();
    let keys = current(settings);
    for (other, had) in SHORTCUTS.iter().zip(keys) {
        if other.name != name && had.iter().any(|key| shortcut.defaults.contains(&key.as_str())) {
            let left = had.into_iter().filter(|key| !shortcut.defaults.contains(&key.as_str())).collect();
            settings.set_keys(other.name, left, other.defaults);
        }
    }
    let defaults = shortcut.defaults.iter().map(|key| key.to_string()).collect();
    settings.set_keys(name, defaults, shortcut.defaults);
    settings.end_batch();
}

/// Whether GPUI reads `key` as one keystroke with a key that isn't only a
/// modifier.
fn valid(key: &str) -> bool {
    let parts: Vec<&str> = key.split('-').collect();
    let Some((last, modifiers)) = parts.split_last() else { return false };
    !last.is_empty()
        && !matches!(*last, "ctrl" | "alt" | "shift" | "super" | "fn")
        && modifiers.iter().all(|part| matches!(*part, "ctrl" | "alt" | "shift" | "super"))
        && !key.contains(' ')
}

/// How a key shows on the settings page: `ctrl-shift-t` as Ctrl+Shift+T.
pub fn label(key: &str) -> String {
    key.split('-')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            "super" => "Super".to_string(),
            "pageup" => "Page Up".to_string(),
            "pagedown" => "Page Down".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            part => {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The browser whose settings page takes a shortcut's new keys, by CEF's id
/// (from 1), or 0. Kept by browser, so a tab closed while it took them, which
/// can't say it stopped, holds no other settings page's keys back; and its
/// page, loading anew, says it isn't taking them.
static RECORDING: AtomicI32 = AtomicI32::new(0);

/// `browser`'s settings page starts or stops taking a shortcut's keys.
pub fn set_recording(browser: i32, on: bool) {
    if on {
        RECORDING.store(browser, Ordering::Relaxed);
    } else {
        let _ = RECORDING.compare_exchange(browser, 0, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// The browser whose settings page keys go to alone, not to the shortcuts.
pub fn recording() -> Option<i32> {
    Some(RECORDING.load(Ordering::Relaxed)).filter(|&browser| browser != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn moves_a_key_to_the_shortcut_given_it() {
        let mut settings = Settings::in_memory();
        assign(&mut settings, "toggle-dark-pages", "ctrl-shift-r");
        let keys = current(&settings);
        let of = |name: &str| &keys[SHORTCUTS.iter().position(|shortcut| shortcut.name == name).unwrap()];
        assert_eq!(of("toggle-dark-pages"), &["ctrl-shift-r"]);
        assert_eq!(of("force-reload"), &["shift-f5", "ctrl-f5"]);
        reset(&mut settings, "force-reload");
        let keys = current(&settings);
        let of = |name: &str| &keys[SHORTCUTS.iter().position(|shortcut| shortcut.name == name).unwrap()];
        assert!(of("toggle-dark-pages").is_empty());
        assert_eq!(of("force-reload"), &["ctrl-shift-r", "shift-f5", "ctrl-f5"]);
        // Not a key.
        assign(&mut settings, "new-tab", "ctrl-");
        assign(&mut settings, "new-tab", "ctrl-shift");
        assert_eq!(current(&settings)[0], ["ctrl-t"]);
        assert_eq!(label("ctrl-shift-pageup"), "Ctrl+Shift+Page Up");
    }
}
