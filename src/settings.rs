//! Settings, kept in `<data>/settings.json` and changed at brwsr://settings
//! (see `pages.rs`): where the toolbar is, whether it's displayed on top of
//! the page and how it shows there, which of its buttons show, the pages'
//! zoom, and whether Proton Pass is installed (see `extensions.rs`).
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
    /// The toolbar displayed on top of the page, floating over it, rather
    /// than spanning the window above or below it (see `floating.rs`).
    OnTop,
    /// Displayed on top at the bottom, the toolbar turns small, as small
    /// until used, where the page keeps something under it, rather than
    /// rising above it (see `floating.rs`).
    Shrink,
    /// Proton Pass installed, kept up to date and loaded (see
    /// `extensions.rs`). Off unless turned on.
    ProtonPass,
    /// The tabs open when brwsr last closed opened again as it starts (see
    /// `session.rs`). Off, as in Chrome, where Ctrl+Shift+T reopens them.
    RestoreTabs,
}

impl Toggle {
    pub const ALL: [Toggle; 4] = [Toggle::OnTop, Toggle::Shrink, Toggle::ProtonPass, Toggle::RestoreTabs];

    /// Its name in the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Toggle::OnTop => "on-top",
            Toggle::Shrink => "shrink",
            Toggle::ProtonPass => "proton-pass",
            Toggle::RestoreTabs => "restore-tabs",
        }
    }

    pub fn from_key(key: &str) -> Option<Toggle> {
        Toggle::ALL.into_iter().find(|toggle| toggle.key() == key)
    }
}

/// The zooms pages can open at, in percent, in the order the settings page
/// lists them (see `webview::page_zoom`).
pub const ZOOMS: [u32; 5] = [100, 110, 125, 150, 200];

/// Pages' zoom unless set: as in Chrome with its default zoom at 150%, which
/// suits a 4K display at Hyprland's scale 1.
pub const DEFAULT_ZOOM: u32 = 150;

/// Where the toolbar is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Position {
    #[default]
    Top,
    Bottom,
}

impl Position {
    /// In the order the settings page lists them.
    pub const ALL: [Position; 2] = [Position::Top, Position::Bottom];

    /// Its name in the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Position::Top => "top",
            Position::Bottom => "bottom",
        }
    }

    pub fn from_key(key: &str) -> Option<Position> {
        Position::ALL.into_iter().find(|position| position.key() == key)
    }
}

/// How the toolbar shows while it's displayed on top of the page, one way
/// at a time (see `floating.rs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Show {
    /// Always in sight.
    #[default]
    Always,
    /// Slides away while the page is read down or typed in.
    Hide,
    /// Just the page's site until pointed at or used.
    Small,
}

impl Show {
    /// In the order the settings page lists them.
    pub const ALL: [Show; 3] = [Show::Always, Show::Hide, Show::Small];

    /// Its name in `settings.json` and the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Show::Always => "always",
            Show::Hide => "hide",
            Show::Small => "small",
        }
    }

    pub fn from_key(key: &str) -> Option<Show> {
        Show::ALL.into_iter().find(|show| show.key() == key)
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The toolbar's position: at the bottom, else the top.
    toolbar_at_bottom: bool,
    /// Whether it's displayed on top of the page. Files from 0.12 and before
    /// don't have it: `bottom` says.
    #[serde(skip_serializing_if = "Option::is_none")]
    on_top: Option<bool>,
    /// A `Show`'s key; kept as text, so one from a later version doesn't
    /// lose the rest of the file. Empty in files from 0.12 and before:
    /// `bottom` says. Unknown is `Always`.
    show: String,
    /// Up to 0.12, how the toolbar at the bottom kept out of the page's
    /// way: floating over it (`over`, `tell`, `dodge`, which floating at the
    /// bottom does now, and `hide` and `small`, which are `show`s now), or
    /// not (`below`). Read until `on_top` and `show` are saved.
    #[serde(skip_serializing_if = "String::is_empty")]
    bottom: String,
    /// The hidden buttons' keys. Unknown ones (from a later version) are
    /// kept.
    hidden: Vec<String>,
    /// Whether Proton Pass is installed: off unless turned on, files from
    /// 0.15 and before included, which don't have it (it was installed
    /// always then).
    #[serde(skip_serializing_if = "Option::is_none")]
    proton_pass: Option<bool>,
    /// Whether the toolbar turns small rather than rising (`Toggle::Shrink`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    shrink: bool,
    /// Pages' zoom in percent, one of `ZOOMS`; another (from a later
    /// version, or none) is `DEFAULT_ZOOM`.
    #[serde(skip_serializing_if = "Option::is_none")]
    zoom: Option<u32>,
    /// Whether last time's tabs open as brwsr starts (`Toggle::RestoreTabs`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    restore_tabs: bool,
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

/// How often `watch` looks for changes another brwsr saved.
const WATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// Follows changes to the settings that another brwsr saves: an ordinary
/// brwsr and an incognito one run side by side and share them (see
/// incognito.rs), and either's settings page may change them. The file's
/// time is looked at each `WATCH_EVERY`; read anew when it changed, what
/// differs replaces these settings, and the windows follow. A change saved
/// here changes the time too, and reads the same.
pub fn watch() {
    let path = crate::cef_app::data_dir().join(FILE);
    let modified = move || std::fs::metadata(&path).and_then(|file| file.modified()).ok();
    let spawned = std::thread::Builder::new().name("brwsr-settings".into()).spawn(move || {
        let mut seen = modified();
        loop {
            std::thread::sleep(WATCH_EVERY);
            let now = modified();
            if now == seen {
                continue;
            }
            seen = now;
            let saved: Saved = crate::library::read(FILE);
            let mut settings = lock();
            if serde_json::to_vec(&saved).ok() != serde_json::to_vec(&settings.saved).ok() {
                settings.saved = saved;
                drop(settings);
                crate::toolbar::changed();
            }
        }
    });
    if let Err(error) = spawned {
        eprintln!("brwsr: won't follow settings changed elsewhere: {error}");
    }
}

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
            Toggle::OnTop => self.saved.on_top.unwrap_or_else(|| {
                // Up to 0.12, the toolbar floated at the bottom unless it
                // was below the page, and never at the top.
                self.saved.toolbar_at_bottom && self.saved.bottom != "below"
            }),
            Toggle::Shrink => self.saved.shrink,
            Toggle::ProtonPass => self.saved.proton_pass.unwrap_or(false),
            Toggle::RestoreTabs => self.saved.restore_tabs,
        }
    }

    pub fn position(&self) -> Position {
        if self.saved.toolbar_at_bottom { Position::Bottom } else { Position::Top }
    }

    /// How the toolbar shows while displayed on top of the page.
    pub fn show(&self) -> Show {
        Show::from_key(&self.saved.show)
            .or_else(|| {
                let legacy = self.saved.show.is_empty() && self.saved.toolbar_at_bottom;
                legacy.then(|| Show::from_key(&self.saved.bottom)).flatten()
            })
            .unwrap_or_default()
    }

    /// Pages' zoom, in percent: one of `ZOOMS`.
    pub fn zoom(&self) -> u32 {
        self.saved.zoom.filter(|zoom| ZOOMS.contains(zoom)).unwrap_or(DEFAULT_ZOOM)
    }

    /// Sets pages' zoom, from the next start (see `webview::page_zoom`).
    pub fn set_zoom(&mut self, zoom: u32) {
        if !ZOOMS.contains(&zoom) || zoom == self.zoom() && self.saved.zoom.is_some() {
            return;
        }
        self.saved.zoom = Some(zoom);
        self.save();
    }

    /// Whether the toolbar floats over the page.
    pub fn floats(&self) -> bool {
        self.is_on(Toggle::OnTop)
    }

    /// Whether the toolbar, floating at the bottom, turns small rather than
    /// rising above what the page keeps under it.
    pub fn shrinks(&self) -> bool {
        self.floats() && self.position() == Position::Bottom && self.is_on(Toggle::Shrink)
    }

    /// The toolbar's place for the performance log: `top` and `below` while
    /// it spans the window; displayed on top, `top-over`, `top-hide` and
    /// `top-small` at the top, and `over`, `hide` and `small` at the bottom,
    /// as up to 0.12.
    pub fn toolbar_key(&self) -> &'static str {
        match (self.position(), self.floats(), self.show()) {
            (Position::Top, false, _) => "top",
            (Position::Bottom, false, _) => "below",
            (Position::Top, true, Show::Always) => "top-over",
            (Position::Top, true, Show::Hide) => "top-hide",
            (Position::Top, true, Show::Small) => "top-small",
            (Position::Bottom, true, Show::Always) => "over",
            (Position::Bottom, true, Show::Hide) => "hide",
            (Position::Bottom, true, Show::Small) => "small",
        }
    }

    /// Turns `toggle` on or off; the windows follow.
    pub fn set(&mut self, toggle: Toggle, on: bool) {
        if on == self.is_on(toggle) {
            return;
        }
        match toggle {
            Toggle::OnTop => {
                self.settle();
                self.saved.on_top = Some(on);
            }
            Toggle::Shrink => self.saved.shrink = on,
            Toggle::ProtonPass => self.saved.proton_pass = Some(on),
            Toggle::RestoreTabs => self.saved.restore_tabs = on,
        }
        self.save();
    }

    /// Moves the toolbar; the windows follow.
    pub fn set_position(&mut self, position: Position) {
        if position == self.position() {
            return;
        }
        self.settle();
        self.saved.toolbar_at_bottom = position == Position::Bottom;
        self.save();
    }

    /// Chooses how the toolbar shows on top of the page; the windows follow.
    pub fn set_show(&mut self, show: Show) {
        if show == self.show() && !self.saved.show.is_empty() {
            return;
        }
        self.settle();
        self.saved.show = show.key().to_string();
        self.save();
    }

    /// Saves what a file from 0.12 or before said in today's terms, before
    /// a change, which would change what it means.
    fn settle(&mut self) {
        self.saved.on_top = Some(self.is_on(Toggle::OnTop));
        self.saved.show = self.show().key().to_string();
        self.saved.bottom.clear();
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
    fn spans_the_window_at_the_top_until_changed() {
        let mut settings = Settings::in_memory();
        assert_eq!(settings.position(), Position::Top);
        assert!(!settings.floats());
        assert_eq!(settings.toolbar_key(), "top");
        settings.set(Toggle::OnTop, true);
        assert_eq!(settings.saved.on_top, Some(true));
        assert_eq!(settings.toolbar_key(), "top-over");
        settings.set_position(Position::Bottom);
        assert!(settings.saved.toolbar_at_bottom && settings.floats());
        assert_eq!(settings.toolbar_key(), "over");
        settings.set_show(Show::Small);
        assert_eq!(settings.saved.show, "small");
        assert_eq!(settings.toolbar_key(), "small");
        settings.set(Toggle::OnTop, false);
        assert_eq!(settings.toolbar_key(), "below");
        assert_eq!(Toggle::from_key("on-top"), Some(Toggle::OnTop));
        assert_eq!(Position::from_key("bottom"), Some(Position::Bottom));
        assert_eq!(Show::from_key("hide"), Some(Show::Hide));
    }

    #[test]
    fn reads_the_toolbar_as_0_12_left_it() {
        let read = |json: &str| Settings { saved: serde_json::from_str(json).unwrap(), persist: false };
        // Floating at the bottom, out of the way, as most chose there.
        let settings = read(r#"{"toolbar_at_bottom": true, "bottom": "dodge"}"#);
        assert_eq!((settings.position(), settings.floats(), settings.show()), (Position::Bottom, true, Show::Always));
        let settings = read(r#"{"toolbar_at_bottom": true}"#);
        assert!(settings.floats());
        let settings = read(r#"{"toolbar_at_bottom": true, "bottom": "below"}"#);
        assert!(!settings.floats());
        let settings = read(r#"{"toolbar_at_bottom": true, "bottom": "small"}"#);
        assert_eq!(settings.show(), Show::Small);
        // At the top, it spanned the window.
        let settings = read(r#"{"bottom": "hide"}"#);
        assert_eq!((settings.floats(), settings.show()), (false, Show::Always));
        // A change saves it in today's terms.
        let mut settings = read(r#"{"toolbar_at_bottom": true, "bottom": "hide"}"#);
        settings.set_position(Position::Top);
        assert_eq!((settings.saved.on_top, settings.saved.show.as_str()), (Some(true), "hide"));
        assert!(settings.saved.bottom.is_empty() && settings.floats());
        // A choice from a later version.
        let settings = read(r#"{"on_top": true, "show": "later", "hidden": ["back"]}"#);
        assert_eq!(settings.show(), Show::Always);
        assert!(!settings.shown(Button::Back));
    }

    #[test]
    fn keeps_unknown_keys() {
        let saved: Saved = serde_json::from_str(r#"{"hidden": ["later", "back"]}"#).unwrap();
        let settings = Settings { saved, persist: false };
        assert!(!settings.shown(Button::Back));
        assert!(settings.shown(Button::Forward));
    }

    #[test]
    fn zooms_to_150_until_set() {
        let mut settings = Settings::in_memory();
        assert_eq!(settings.zoom(), DEFAULT_ZOOM);
        settings.set_zoom(125);
        assert_eq!(settings.zoom(), 125);
        // Only the zooms offered.
        settings.set_zoom(130);
        assert_eq!(settings.zoom(), 125);
        // One from a later version isn't kept as is.
        let saved: Saved = serde_json::from_str(r#"{"zoom": 175}"#).unwrap();
        assert_eq!(Settings { saved, persist: false }.zoom(), DEFAULT_ZOOM);
    }

    #[test]
    fn shrinks_only_floating_at_the_bottom() {
        let mut settings = Settings::in_memory();
        settings.set(Toggle::Shrink, true);
        assert!(settings.is_on(Toggle::Shrink) && !settings.shrinks());
        settings.set(Toggle::OnTop, true);
        assert!(!settings.shrinks());
        settings.set_position(Position::Bottom);
        assert!(settings.shrinks());
        let json = serde_json::to_string(&settings.saved).unwrap();
        assert!(json.contains(r#""shrink":true"#), "{json}");
    }

    #[test]
    fn has_no_proton_pass_until_turned_on() {
        assert!(!Settings::in_memory().is_on(Toggle::ProtonPass));
        // Files from 0.15 and before don't say either, though it was
        // installed always then.
        let saved: Saved = serde_json::from_str(r#"{"toolbar_at_bottom": true}"#).unwrap();
        let mut settings = Settings { saved, persist: false };
        assert!(!settings.is_on(Toggle::ProtonPass));
        settings.set(Toggle::ProtonPass, true);
        assert!(settings.is_on(Toggle::ProtonPass));
        // Unlike the toolbar's toggle, it leaves the toolbar's settings be.
        assert!(settings.saved.on_top.is_none());
        let json = serde_json::to_string(&settings.saved).unwrap();
        assert!(json.contains(r#""proton_pass":true"#), "{json}");
        assert_eq!(Toggle::from_key("proton-pass"), Some(Toggle::ProtonPass));
    }
}
