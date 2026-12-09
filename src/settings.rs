//! Settings, kept in `<data>/settings.json` and changed at brwsr://settings
//! (see `pages.rs`): whether the toolbar is above the page (the default) or
//! under it, how it keeps out of the page's way there, and which of its
//! buttons show.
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

/// How the toolbar at the bottom keeps out of the page's way, one way at a
/// time (see `bottom.rs`). It doesn't matter with the toolbar at the top.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Bottom {
    /// Floats over the page, always in sight.
    #[default]
    Over,
    /// Spans the window below the page, as at the top: the page ends above
    /// it.
    Below,
    /// Floats, and slides away while the page is read down or typed in.
    Hide,
    /// Floats, and tells pages how much of them it covers, as phones tell
    /// them of their home bar.
    Tell,
    /// Floats, and rises above what the page keeps at its bottom under it.
    Dodge,
    /// Floats, as just the page's site until pointed at or used.
    Small,
}

impl Bottom {
    /// In the order the settings page lists them.
    pub const ALL: [Bottom; 6] = [
        Bottom::Over,
        Bottom::Below,
        Bottom::Hide,
        Bottom::Tell,
        Bottom::Dodge,
        Bottom::Small,
    ];

    /// Its name in `settings.json`, the settings page's requests and the
    /// performance log.
    pub fn key(self) -> &'static str {
        match self {
            Bottom::Over => "over",
            Bottom::Below => "below",
            Bottom::Hide => "hide",
            Bottom::Tell => "tell",
            Bottom::Dodge => "dodge",
            Bottom::Small => "small",
        }
    }

    pub fn from_key(key: &str) -> Option<Bottom> {
        Bottom::ALL.into_iter().find(|bottom| bottom.key() == key)
    }

    /// Whether the toolbar floats over the page.
    pub fn floats(self) -> bool {
        self != Bottom::Below
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    toolbar_at_bottom: bool,
    /// A `Bottom`'s key; kept as text, so one from a later version doesn't
    /// lose the rest of the file. Unknown or empty is `Over`.
    bottom: String,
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

    /// How the toolbar at the bottom keeps out of the page's way.
    pub fn bottom(&self) -> Bottom {
        Bottom::from_key(&self.saved.bottom).unwrap_or_default()
    }

    /// The toolbar's place for the performance log: `top`, or at the bottom,
    /// how it keeps out of the way.
    pub fn toolbar_key(&self) -> &'static str {
        if self.is_on(Toggle::ToolbarAtBottom) {
            self.bottom().key()
        } else {
            "top"
        }
    }

    /// Chooses how the toolbar at the bottom keeps out of the page's way;
    /// the windows follow.
    pub fn set_bottom(&mut self, bottom: Bottom) {
        if bottom == self.bottom() && !self.saved.bottom.is_empty() {
            return;
        }
        self.saved.bottom = bottom.key().to_string();
        self.save();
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
    fn floats_over_the_page_until_chosen_otherwise() {
        let mut settings = Settings::in_memory();
        assert_eq!(settings.bottom(), Bottom::Over);
        assert_eq!(settings.toolbar_key(), "top");
        settings.set(Toggle::ToolbarAtBottom, true);
        assert_eq!(settings.toolbar_key(), "over");
        settings.set_bottom(Bottom::Dodge);
        assert_eq!(settings.bottom(), Bottom::Dodge);
        assert_eq!(settings.saved.bottom, "dodge");
        assert_eq!(settings.toolbar_key(), "dodge");
        assert!(!Bottom::Below.floats() && Bottom::Small.floats());
        assert_eq!(Bottom::from_key("small"), Some(Bottom::Small));
        // A choice from a later version.
        let saved: Saved = serde_json::from_str(r#"{"bottom": "later", "hidden": ["back"]}"#).unwrap();
        let settings = Settings { saved, persist: false };
        assert_eq!(settings.bottom(), Bottom::Over);
        assert!(!settings.shown(Button::Back));
    }

    #[test]
    fn keeps_unknown_keys() {
        let saved: Saved = serde_json::from_str(r#"{"hidden": ["later", "back"]}"#).unwrap();
        let settings = Settings { saved, persist: false };
        assert!(!settings.shown(Button::Back));
        assert!(settings.shown(Button::Forward));
    }
}
