//! Settings, kept in `<data>/settings.json` and changed at brwsr://settings
//! (see `pages.rs`): whether the toolbar is above the page (the default) or
//! under it, and which of its buttons show.
//!
//! What's saved is the buttons hidden, so a button added later shows until
//! hidden. The settings button itself always shows: it's the way back to
//! this page. CEF's IO thread changes them for the page; GPUI's thread reads
//! them as it draws the toolbar, and redraws when they change.

use serde::{Deserialize, Serialize};
use std::sync::{LazyLock, Mutex, MutexGuard};

const FILE: &str = "settings.json";

/// A toolbar button that can be hidden.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Back,
    Forward,
    /// Reload, and stop while a page loads.
    Reload,
    NewTab,
    /// Shown only while the downloads list has something in it.
    Downloads,
    Bookmarks,
    History,
    /// The close buttons that show on hovered tabs.
    CloseTab,
    /// The bookmark toggle that shows on the hovered active tab.
    BookmarkTab,
}

impl Button {
    /// In the order the settings page lists them: the toolbar's, left to
    /// right.
    pub const ALL: [Button; 9] = [
        Button::Back,
        Button::Forward,
        Button::Reload,
        Button::CloseTab,
        Button::BookmarkTab,
        Button::NewTab,
        Button::Downloads,
        Button::Bookmarks,
        Button::History,
    ];

    /// Its name in `settings.json` and the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Button::Back => "back",
            Button::Forward => "forward",
            Button::Reload => "reload",
            Button::NewTab => "new-tab",
            Button::Downloads => "downloads",
            Button::Bookmarks => "bookmarks",
            Button::History => "history",
            Button::CloseTab => "close-tab",
            Button::BookmarkTab => "bookmark-tab",
        }
    }

    pub fn from_key(key: &str) -> Option<Button> {
        Button::ALL.into_iter().find(|button| button.key() == key)
    }
}

/// An on-or-off setting other than a button's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Toggle {
    /// The toolbar under the page instead of above it.
    ToolbarAtBottom,
}

impl Toggle {
    pub const ALL: [Toggle; 1] = [Toggle::ToolbarAtBottom];

    /// Its name in the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Toggle::ToolbarAtBottom => "toolbar-at-bottom",
        }
    }

    pub fn from_key(key: &str) -> Option<Toggle> {
        Toggle::ALL.into_iter().find(|toggle| toggle.key() == key)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    toolbar_at_bottom: bool,
    /// The hidden buttons' keys. Unknown ones (from a later version) are
    /// kept.
    hidden: Vec<String>,
}

pub struct Settings {
    saved: Saved,
    /// Whether changes are saved (not in tests).
    persist: bool,
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| {
    Mutex::new(Settings {
        saved: crate::library::read(FILE),
        persist: true,
    })
});

/// The settings, loaded on first use.
pub fn lock() -> MutexGuard<'static, Settings> {
    SETTINGS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Settings {
    pub fn shown(&self, button: Button) -> bool {
        !self.saved.hidden.iter().any(|key| key == button.key())
    }

    pub fn is_on(&self, toggle: Toggle) -> bool {
        match toggle {
            Toggle::ToolbarAtBottom => self.saved.toolbar_at_bottom,
        }
    }

    /// Turns `toggle` on or off; the windows follow.
    pub fn set(&mut self, toggle: Toggle, on: bool) {
        if on == self.is_on(toggle) {
            return;
        }
        match toggle {
            Toggle::ToolbarAtBottom => self.saved.toolbar_at_bottom = on,
        }
        self.save();
    }

    /// Shows or hides `button`; the toolbar follows.
    pub fn set_shown(&mut self, button: Button, shown: bool) {
        if shown == self.shown(button) {
            return;
        }
        if shown {
            self.saved.hidden.retain(|key| key != button.key());
        } else {
            self.saved.hidden.push(button.key().to_string());
        }
        self.save();
    }

    fn save(&self) {
        if self.persist {
            crate::library::write(FILE, &self.saved);
            crate::toolbar::changed();
        }
    }
}

#[cfg(test)]
impl Settings {
    pub fn in_memory() -> Self {
        Self {
            saved: Saved::default(),
            persist: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_buttons_until_hidden() {
        let mut settings = Settings::in_memory();
        assert!(Button::ALL.iter().all(|&button| settings.shown(button)));
        settings.set_shown(Button::CloseTab, false);
        settings.set_shown(Button::CloseTab, false);
        assert!(!settings.shown(Button::CloseTab));
        assert_eq!(settings.saved.hidden, ["close-tab"]);
        settings.set_shown(Button::CloseTab, true);
        assert!(settings.shown(Button::CloseTab));
        assert_eq!(Button::from_key("new-tab"), Some(Button::NewTab));
        assert_eq!(Button::from_key("settings"), None);
    }

    #[test]
    fn keeps_the_toolbar_on_top_until_moved() {
        let mut settings = Settings::in_memory();
        assert!(!settings.is_on(Toggle::ToolbarAtBottom));
        settings.set(Toggle::ToolbarAtBottom, true);
        assert!(settings.is_on(Toggle::ToolbarAtBottom));
        assert_eq!(Toggle::from_key("toolbar-at-bottom"), Some(Toggle::ToolbarAtBottom));
        let saved: Saved = serde_json::from_str(r#"{"hidden": []}"#).unwrap();
        assert!(!saved.toolbar_at_bottom);
    }

    #[test]
    fn keeps_unknown_keys() {
        let saved: Saved = serde_json::from_str(r#"{"hidden": ["later", "back"]}"#).unwrap();
        let settings = Settings { saved, persist: false };
        assert!(!settings.shown(Button::Back));
        assert!(settings.shown(Button::Forward));
    }
}
