//! Settings, kept in `<data>/settings.json` and changed at brwsr://settings
//! (see `pages.rs`): where the toolbar is, whether it's displayed on top of
//! the page and how it shows there, which of its buttons show, the pages'
//! zoom, whether Proton Pass is installed (see `extensions.rs`), what's
//! held back from Google and other trackers (see `privacy.rs`), the search
//! engine (see `engines.rs`), whether pages' tooltips show, tabs' sleep,
//! the new tab page, dark pages, the sites ad blocking leaves alone, and
//! the keys.
//!
//! What's saved is the buttons hidden, so a button added later shows until
//! hidden; one added hidden (`Button::shown_by_default`) is saved shown. The settings button itself always shows: it's the way back to
//! this page. CEF's IO thread changes them for the page; GPUI's thread reads
//! them as it draws the toolbar, and redraws when they change.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{
    LazyLock, Mutex, MutexGuard, RwLock,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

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
    /// Force dark mode on or off for the site (see `dark.rs`). Hidden
    /// until shown, and shown only under a dark theme.
    DarkPages,
    /// Ad blocking on or off for the site in front.
    AdBlockSite,
}

impl Button {
    /// In the order the settings page lists them: the toolbar's, left to
    /// right.
    pub const ALL: [Button; 11] = [
        Button::Back,
        Button::Forward,
        Button::Reload,
        Button::CloseTab,
        Button::BookmarkTab,
        Button::NewTab,
        Button::DarkPages,
        Button::AdBlockSite,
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
            Button::DarkPages => "dark-pages",
            Button::AdBlockSite => "ad-block-site",
        }
    }

    /// Whether it shows until hidden, else it's hidden until shown.
    fn shown_by_default(self) -> bool {
        self != Button::DarkPages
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
    // Chromium's own calls to Google, held back unless turned off. Chromium
    // reads them as brwsr starts (see `privacy::switches`).
    /// No check whether Google's AI Mode is available.
    NoAiModeCheck,
    /// No fingerprints of pages' forms sent to Google's autofill server.
    NoAutofillLookups,
    /// No asking Google the time.
    NoNetworkClock,
    /// No reports of failed connections to Google's sites.
    NoReliabilityReports,
    /// No `<a ping>` requests.
    NoLinkPings,
    /// No Privacy Sandbox ad APIs: Topics, Protected Audience, Attribution
    /// Reporting.
    NoAdApis,
    // Changed at once.
    /// Third-party ad and analytics requests go without cookies (see
    /// `privacy::strips_cookies`).
    StripAdCookies,
    /// Global Privacy Control: `Sec-GPC: 1` and
    /// `navigator.globalPrivacyControl`.
    Gpc,
    /// Ad and tracker blocking (see `adblock.rs`).
    AdBlock,
    /// The lists' generic hiding rules applied too, which name ads by their
    /// look on any site rather than on one (see `adblock.rs`). Off unless
    /// turned on.
    GenericHiding,
    /// A search engine's keyword before a search searches it once (see
    /// `engines.rs`).
    Keywords,
    /// Pages' tooltips show by the pointer.
    Tooltips,
    /// Pages without a dark look of their own are forced dark, per site,
    /// while the theme is dark (see `dark.rs`). Off unless turned on.
    DarkPages,
    /// Tabs not looked at for `SLEEP_AFTER` give up their page's process,
    /// and load it again when shown (see `browser.rs`).
    SleepTabs,
    /// Tabs opened again as brwsr starts load only when first shown.
    LoadWhenShown,
    /// The address field leaves tracking parameters out of the page's
    /// address, so it copies without them (see `privacy::clean_url`).
    CleanLinks,
    // Read as brwsr starts.
    /// Chromium's animated scrolling with a wheel.
    SmoothScrolling,
    /// No sound or video starts before the page is clicked.
    BlockAutoplay,
    /// `http://` addresses try `https://` first, and fall back.
    HttpsUpgrade,
}

impl Toggle {
    pub const ALL: [Toggle; 23] = [
        Toggle::OnTop,
        Toggle::Shrink,
        Toggle::ProtonPass,
        Toggle::RestoreTabs,
        Toggle::NoAiModeCheck,
        Toggle::NoAutofillLookups,
        Toggle::NoNetworkClock,
        Toggle::NoReliabilityReports,
        Toggle::NoLinkPings,
        Toggle::NoAdApis,
        Toggle::StripAdCookies,
        Toggle::Gpc,
        Toggle::AdBlock,
        Toggle::GenericHiding,
        Toggle::Keywords,
        Toggle::Tooltips,
        Toggle::DarkPages,
        Toggle::SleepTabs,
        Toggle::LoadWhenShown,
        Toggle::CleanLinks,
        Toggle::SmoothScrolling,
        Toggle::BlockAutoplay,
        Toggle::HttpsUpgrade,
    ];

    /// Chromium's own calls to Google, which take effect when brwsr starts.
    pub const GOOGLE_CALLS: [Toggle; 6] = [
        Toggle::NoAiModeCheck,
        Toggle::NoAutofillLookups,
        Toggle::NoNetworkClock,
        Toggle::NoReliabilityReports,
        Toggle::NoLinkPings,
        Toggle::NoAdApis,
    ];

    /// Whether it's a Chromium switch or loads an extension, which Chromium
    /// reads only as it starts (see `cef_app.rs`).
    pub fn on_restart(self) -> bool {
        Toggle::GOOGLE_CALLS.contains(&self)
            || matches!(self, Toggle::ProtonPass | Toggle::HttpsUpgrade | Toggle::SmoothScrolling | Toggle::BlockAutoplay)
    }

    /// Whether it's on until turned off: those saved in `Saved::off`. The
    /// rest but the first four are saved in `Saved::on`.
    fn on_by_default(self) -> bool {
        !matches!(
            self,
            Toggle::OnTop
                | Toggle::Shrink
                | Toggle::ProtonPass
                | Toggle::RestoreTabs
                | Toggle::DarkPages
                | Toggle::GenericHiding
        )
    }

    /// Its bit in `LIVE`.
    fn bit(self) -> u32 {
        1 << Toggle::ALL.iter().position(|&toggle| toggle == self).unwrap_or(0)
    }

    /// Its name in the settings page's requests.
    pub fn key(self) -> &'static str {
        match self {
            Toggle::OnTop => "on-top",
            Toggle::Shrink => "shrink",
            Toggle::ProtonPass => "proton-pass",
            Toggle::RestoreTabs => "restore-tabs",
            Toggle::NoAiModeCheck => "no-ai-mode-check",
            Toggle::NoAutofillLookups => "no-autofill-lookups",
            Toggle::NoNetworkClock => "no-network-clock",
            Toggle::NoReliabilityReports => "no-reliability-reports",
            Toggle::NoLinkPings => "no-link-pings",
            Toggle::NoAdApis => "no-ad-apis",
            Toggle::StripAdCookies => "strip-ad-cookies",
            Toggle::Gpc => "gpc",
            Toggle::AdBlock => "ad-block",
            Toggle::GenericHiding => "generic-hiding",
            Toggle::Keywords => "keywords",
            Toggle::Tooltips => "tooltips",
            Toggle::DarkPages => "dark-pages",
            Toggle::SleepTabs => "sleep-tabs",
            Toggle::LoadWhenShown => "load-when-shown",
            Toggle::CleanLinks => "clean-links",
            Toggle::SmoothScrolling => "smooth-scrolling",
            Toggle::BlockAutoplay => "block-autoplay",
            Toggle::HttpsUpgrade => "https-upgrade",
        }
    }

    pub fn from_key(key: &str) -> Option<Toggle> {
        Toggle::ALL.into_iter().find(|toggle| toggle.key() == key)
    }
}

/// How long a tab goes unlooked at before it sleeps (`Toggle::SleepTabs`).
pub const SLEEP_AFTER: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// What a new tab opens.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum NewTabPage {
    /// Nothing: the field, to type in.
    #[default]
    Blank,
    /// The search engine's front page.
    Engine,
    /// The sites visited most (brwsr://newtab).
    MostVisited,
    /// An address given in the settings.
    Address(String),
}

impl NewTabPage {
    /// Its name in `settings.json` and the settings page's requests.
    pub fn key(&self) -> &'static str {
        match self {
            NewTabPage::Blank => "blank",
            NewTabPage::Engine => "engine",
            NewTabPage::MostVisited => "most-visited",
            NewTabPage::Address(_) => "address",
        }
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
    /// The keys of the toggles on until turned off (`Toggle::on_by_default`)
    /// that are turned off. Unknown ones (from a later version) are kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    off: Vec<String>,
    /// The search engine: Google, `custom:<keyword>`, or DuckDuckGo by default.
    #[serde(skip_serializing_if = "String::is_empty")]
    search_engine: String,
    /// Search engines added in the settings, in the order added.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    custom_engines: Vec<CustomEngine>,
    /// The keys of the buttons hidden until shown that are shown, and of the
    /// toggles off until turned on that are on (but the first four, which
    /// have their own).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    shown: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    on: Vec<String>,
    /// A `NewTabPage`'s key, and the address for `address`. Unknown is
    /// `Blank`.
    #[serde(skip_serializing_if = "String::is_empty")]
    new_tab: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    new_tab_address: String,
    /// The sites (registrable domains) ad blocking leaves alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    no_ad_block: Vec<String>,
    /// The sites (registrable domains) dark pages were turned on for, by
    /// hand (see `dark.rs`). A site not listed is off: dark pages are never
    /// on for a site until asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dark_pages_sites: Vec<String>,
    /// Keys changed from their defaults: a shortcut's name, and its keys in
    /// GPUI's notation (`ctrl-shift-t`), none to have none (see `keys.rs`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    keys: BTreeMap<String, Vec<String>>,
}

/// A search engine added in the settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEngine {
    pub name: String,
    /// Typed before a search, searches it once (see `engines.rs`).
    pub keyword: String,
    /// The search's address, with `%s` where the search goes.
    pub url: String,
}

/// The search engine chosen unless one added here is.
pub const DEFAULT_ENGINE: &str = "duckduckgo";
pub const GOOGLE_ENGINE: &str = "google";

/// The prefix of an added engine's key in `Saved::search_engine`.
const CUSTOM: &str = "custom:";

/// What the toggles are, for CEF's threads, which check some for every
/// request: a bit each (`Toggle::bit`), as last saved or read.
static LIVE: AtomicU32 = AtomicU32::new(0);

/// Bumped on every publish: caches built from the settings (the search
/// engines, see `engines::Searcher::current_arc`) rebuild when it moves.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// The settings' generation: bumped as they are saved or read.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Whether `toggle` is on, without taking the settings' lock: for CEF's IO
/// thread, as it checks each request.
pub fn live(toggle: Toggle) -> bool {
    LazyLock::force(&SETTINGS);
    LIVE.load(Ordering::Relaxed) & toggle.bit() != 0
}

/// The sites ad blocking leaves alone, as last saved or read, for CEF's IO
/// thread.
static NO_AD_BLOCK: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Whether ad blocking leaves the site of `host` alone, without taking the
/// settings' lock.
pub fn ad_block_skips(host: &str) -> bool {
    LazyLock::force(&SETTINGS);
    let site = site_of(host);
    NO_AD_BLOCK.read().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&site)
}

/// The sites dark pages were turned on for, as last saved or read, for
/// CEF's UI thread (`client::emulate_auto_dark`).
static DARK_PAGES_SITES: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Whether dark pages were turned on for `host`'s site, without taking the
/// settings' lock.
pub fn darkens_site(host: &str) -> bool {
    LazyLock::force(&SETTINGS);
    let site = site_of(host);
    DARK_PAGES_SITES.read().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&site)
}

/// The site of `host`: its registrable domain (`news.example.co.uk` is
/// `example.co.uk`), or the host itself where it has none (an IP address,
/// `localhost`).
pub fn site_of(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    // An address's last parts aren't a domain.
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    psl::domain_str(&host).unwrap_or(&host).to_string()
}

pub struct Settings {
    saved: Saved,
    /// Whether changes are saved (not in tests, nor incognito).
    persist: bool,
    /// Batching depth (see `begin_batch`), and whether a save was
    /// deferred while batching.
    batch_depth: u32,
    save_deferred: bool,
}

static SETTINGS: LazyLock<Mutex<Settings>> = LazyLock::new(|| {
    let settings = Settings {
        saved: crate::library::read(FILE),
        // Incognito reads them as they were when it started, and has no
        // settings page; what its site's ad block button changes lasts
        // until it quits (see `save`).
        persist: !crate::incognito::on(),
        batch_depth: 0,
        save_deferred: false,
    };
    settings.publish();
    Mutex::new(settings)
});

/// The settings, loaded on first use.
pub fn lock() -> MutexGuard<'static, Settings> {
    SETTINGS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Settings {
    pub fn shown(&self, button: Button) -> bool {
        if button.shown_by_default() {
            !self.saved.hidden.iter().any(|key| key == button.key())
        } else {
            self.saved.shown.iter().any(|key| key == button.key())
        }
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
            toggle if toggle.on_by_default() => !self.saved.off.iter().any(|key| key == toggle.key()),
            toggle => self.saved.on.iter().any(|key| key == toggle.key()),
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
            toggle => {
                // The list of those that differ from their default.
                let list = if toggle.on_by_default() { &mut self.saved.off } else { &mut self.saved.on };
                if on == toggle.on_by_default() {
                    list.retain(|key| key != toggle.key());
                } else {
                    list.push(toggle.key().to_string());
                }
            }
        }
        self.save();
    }

    /// What a new tab opens.
    pub fn new_tab(&self) -> NewTabPage {
        match self.saved.new_tab.as_str() {
            "engine" => NewTabPage::Engine,
            "most-visited" => NewTabPage::MostVisited,
            "address" if !self.saved.new_tab_address.is_empty() => {
                NewTabPage::Address(self.saved.new_tab_address.clone())
            }
            _ => NewTabPage::Blank,
        }
    }

    /// Chooses what a new tab opens: a `NewTabPage`'s key, and for
    /// `address` the address (made one from what's typed by `to_url`), or
    /// says why it can't be.
    pub fn set_new_tab(&mut self, key: &str, address: &str, to_url: impl Fn(&str) -> String) -> Result<(), &'static str> {
        match key {
            "blank" | "engine" | "most-visited" => self.saved.new_tab = key.to_string(),
            "address" => {
                let address = address.trim();
                if address.is_empty() {
                    return Err("Type the address a new tab opens.");
                }
                self.saved.new_tab = key.to_string();
                self.saved.new_tab_address = to_url(address);
            }
            _ => return Ok(()),
        }
        self.save();
        Ok(())
    }

    /// Whether ad blocking leaves `host`'s site alone.
    pub fn skips_ad_block(&self, host: &str) -> bool {
        let site = site_of(host);
        self.saved.no_ad_block.contains(&site)
    }

    /// Turns ad blocking on or off for `host`'s site.
    pub fn set_ad_block_for(&mut self, host: &str, on: bool) {
        let site = site_of(host);
        if site.is_empty() || on != self.skips_ad_block(&site) {
            return;
        }
        if on {
            self.saved.no_ad_block.retain(|skipped| *skipped != site);
        } else {
            self.saved.no_ad_block.push(site);
        }
        self.save();
    }

    /// Whether dark pages were turned on for `host`'s site (see `dark.rs`).
    pub fn darkens_site(&self, host: &str) -> bool {
        let site = site_of(host);
        self.saved.dark_pages_sites.contains(&site)
    }

    /// Turns dark pages on or off for `host`'s site, and saves it: the
    /// choice lasts across quits, and only for that site.
    pub fn set_dark_pages_for(&mut self, host: &str, on: bool) {
        let site = site_of(host);
        if site.is_empty() || on == self.darkens_site(&site) {
            return;
        }
        if on {
            self.saved.dark_pages_sites.push(site);
        } else {
            self.saved.dark_pages_sites.retain(|darkened| *darkened != site);
        }
        self.save();
    }

    /// The keys changed from their defaults (see `keys.rs`).
    pub fn keys(&self) -> &BTreeMap<String, Vec<String>> {
        &self.saved.keys
    }

    /// Gives shortcut `name` the keys `keys`, its defaults being `defaults`:
    /// they're forgotten when they're its defaults again.
    pub fn set_keys(&mut self, name: &str, keys: Vec<String>, defaults: &[&str]) {
        let same = keys.len() == defaults.len() && keys.iter().zip(defaults).all(|(key, default)| key == default);
        let changed = if same {
            self.saved.keys.remove(name).is_some()
        } else {
            self.saved.keys.insert(name.to_string(), keys.clone()) != Some(keys)
        };
        if changed {
            self.save();
        }
    }

    /// The search engine's key: a built-in key or `custom:<keyword>`
    /// for an added one that's still there.
    pub fn search_engine(&self) -> &str {
        let chosen = &self.saved.search_engine;
        if chosen == GOOGLE_ENGINE {
            return GOOGLE_ENGINE;
        }
        match chosen.strip_prefix(CUSTOM) {
            Some(keyword) if self.saved.custom_engines.iter().any(|engine| engine.keyword == keyword) => chosen,
            _ => DEFAULT_ENGINE,
        }
    }

    /// Chooses the search engine by its key (see `search_engine`); another
    /// key is ignored.
    pub fn set_search_engine(&mut self, key: &str) {
        let known = matches!(key, DEFAULT_ENGINE | GOOGLE_ENGINE)
            || key
                .strip_prefix(CUSTOM)
                .is_some_and(|keyword| self.saved.custom_engines.iter().any(|engine| engine.keyword == keyword));
        if !known || key == self.search_engine() {
            return;
        }
        self.saved.search_engine = if key == DEFAULT_ENGINE { String::new() } else { key.to_string() };
        self.save();
    }

    /// The engines added here, in the order added.
    pub fn custom_engines(&self) -> &[CustomEngine] {
        &self.saved.custom_engines
    }

    /// Adds a search engine, or says why it can't be: `taken` is whether a
    /// keyword is another engine's already (see `engines::taken`).
    pub fn add_engine(&mut self, engine: CustomEngine, taken: impl Fn(&str) -> bool) -> Result<(), &'static str> {
        let engine = CustomEngine {
            name: engine.name.trim().to_string(),
            keyword: engine.keyword.trim().trim_start_matches('!').to_lowercase(),
            url: engine.url.trim().to_string(),
        };
        if engine.name.is_empty() {
            return Err("Give it a name.");
        }
        if engine.keyword.is_empty() || engine.keyword.contains(char::is_whitespace) {
            return Err("Give it a keyword, without spaces.");
        }
        if taken(&engine.keyword) || self.saved.custom_engines.iter().any(|other| other.keyword == engine.keyword) {
            return Err("Another engine has that keyword.");
        }
        let web = engine.url.starts_with("https://") || engine.url.starts_with("http://");
        if !web || !engine.url.contains("%s") || url::Url::parse(&engine.url.replace("%s", "x")).is_err() {
            return Err("The address must start with https:// and have %s where the search goes.");
        }
        self.saved.custom_engines.push(engine);
        self.save();
        Ok(())
    }

    /// Removes an added engine; if it was chosen, DuckDuckGo is again.
    pub fn remove_engine(&mut self, keyword: &str) {
        let before = self.saved.custom_engines.len();
        self.saved.custom_engines.retain(|engine| engine.keyword != keyword);
        if self.saved.custom_engines.len() != before {
            if self.saved.search_engine.strip_prefix(CUSTOM) == Some(keyword) {
                self.saved.search_engine.clear();
            }
            self.save();
        }
    }

    /// Makes the toggles known to CEF's threads (`live`), and the sites ad
    /// blocking leaves alone (`ad_block_skips`).
    fn publish(&self) {
        let bits = Toggle::ALL
            .into_iter()
            .filter(|&toggle| self.is_on(toggle))
            .fold(0, |bits, toggle| bits | toggle.bit());
        LIVE.store(bits, Ordering::Relaxed);
        *NO_AD_BLOCK.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = self.saved.no_ad_block.clone();
        *DARK_PAGES_SITES.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = self.saved.dark_pages_sites.clone();
        // Last, and released: a cache that sees the new generation also
        // sees what it publishes, rather than marking old values as new.
        GENERATION.fetch_add(1, Ordering::Release);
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
        // The list of those that differ from their default.
        let list = if button.shown_by_default() { &mut self.saved.hidden } else { &mut self.saved.shown };
        if shown == button.shown_by_default() {
            list.retain(|key| key != button.key());
        } else {
            list.push(button.key().to_string());
        }
        self.save();
    }

    /// Saves changes once for several setters (see `end_batch`):
    /// each setter otherwise rewrites the whole file and republishes.
    pub fn begin_batch(&mut self) {
        self.batch_depth += 1;
    }

    /// Ends a batch (see `begin_batch`): saves, if a setter deferred
    /// its save while batching.
    pub fn end_batch(&mut self) {
        self.batch_depth = self.batch_depth.saturating_sub(1);
        if self.batch_depth == 0 && std::mem::take(&mut self.save_deferred) {
            self.save();
        }
    }

    /// Saves a change, and has it take effect. Incognito's takes effect
    /// without being saved; tests' does neither. While batching, only
    /// notes that a save is owed (see `begin_batch`).
    fn save(&mut self) {
        if self.batch_depth > 0 {
            self.save_deferred = true;
            return;
        }
        self.save_now();
    }

    fn save_now(&self) {
        if self.persist || crate::incognito::on() {
            self.publish();
            if self.persist {
                crate::library::write(FILE, &self.saved);
            }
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
            batch_depth: 0,
            save_deferred: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_buttons_until_hidden() {
        let mut settings = Settings::in_memory();
        assert!(Button::ALL.iter().all(|&button| settings.shown(button) == button.shown_by_default()));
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
        let read = |json: &str| Settings { saved: serde_json::from_str(json).unwrap(), persist: false, batch_depth: 0, save_deferred: false };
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
        let settings = Settings { saved, persist: false, batch_depth: 0, save_deferred: false };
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
        assert_eq!(Settings { saved, persist: false, batch_depth: 0, save_deferred: false }.zoom(), DEFAULT_ZOOM);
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
    fn holds_back_and_blocks_until_turned_off() {
        let mut settings = Settings::in_memory();
        for toggle in Toggle::GOOGLE_CALLS.into_iter().chain([Toggle::StripAdCookies, Toggle::Gpc, Toggle::AdBlock]) {
            assert!(settings.is_on(toggle), "{toggle:?}");
        }
        assert!(settings.is_on(Toggle::Tooltips) && settings.is_on(Toggle::Keywords));
        assert!(!settings.is_on(Toggle::GenericHiding));
        settings.set(Toggle::Gpc, false);
        settings.set(Toggle::Gpc, false);
        assert!(!settings.is_on(Toggle::Gpc));
        assert_eq!(settings.saved.off, ["gpc"]);
        settings.set(Toggle::Gpc, true);
        assert!(settings.is_on(Toggle::Gpc) && settings.saved.off.is_empty());
        // Files without the list, and keys from a later version.
        let saved: Saved = serde_json::from_str(r#"{"off": ["later", "tooltips"]}"#).unwrap();
        let settings = Settings { saved, persist: false, batch_depth: 0, save_deferred: false };
        assert!(!settings.is_on(Toggle::Tooltips) && settings.is_on(Toggle::AdBlock));
        assert_eq!(Toggle::from_key("no-link-pings"), Some(Toggle::NoLinkPings));
        // Each its own bit.
        let bits: Vec<_> = Toggle::ALL.iter().map(|toggle| toggle.bit()).collect();
        assert!(bits.iter().enumerate().all(|(i, bit)| !bits[..i].contains(bit)));
    }

    #[test]
    fn darkens_pages_and_shows_its_button_only_once_asked() {
        let mut settings = Settings::in_memory();
        assert!(!settings.is_on(Toggle::DarkPages) && !settings.shown(Button::DarkPages));
        assert!(settings.is_on(Toggle::SleepTabs) && settings.is_on(Toggle::CleanLinks));
        settings.set(Toggle::DarkPages, true);
        settings.set_shown(Button::DarkPages, true);
        assert!(settings.is_on(Toggle::DarkPages) && settings.shown(Button::DarkPages));
        assert_eq!((settings.saved.on.as_slice(), settings.saved.shown.as_slice()), (&["dark-pages".to_string()][..], &["dark-pages".to_string()][..]));
        settings.set(Toggle::DarkPages, false);
        settings.set_shown(Button::DarkPages, false);
        assert!(settings.saved.on.is_empty() && settings.saved.shown.is_empty() && settings.saved.hidden.is_empty());
    }

    #[test]
    fn skips_ad_blocking_by_site() {
        let mut settings = Settings::in_memory();
        settings.set_ad_block_for("news.example.co.uk", false);
        assert!(settings.skips_ad_block("www.example.co.uk") && !settings.skips_ad_block("other.co.uk"));
        assert_eq!(settings.saved.no_ad_block, ["example.co.uk"]);
        settings.set_ad_block_for("example.co.uk", true);
        assert!(settings.saved.no_ad_block.is_empty());
        assert_eq!(site_of("localhost"), "localhost");
        assert_eq!(site_of("192.168.1.2"), "192.168.1.2");
    }

    #[test]
    fn batches_saves_into_one_at_the_end() {
        let mut settings = Settings::in_memory();
        settings.begin_batch();
        settings.set(Toggle::DarkPages, true);
        settings.begin_batch();
        settings.set_shown(Button::DarkPages, true);
        assert!(settings.save_deferred);
        settings.end_batch();
        assert!(settings.save_deferred, "an outer batch still defers");
        settings.end_batch();
        assert!(!settings.save_deferred && settings.batch_depth == 0);
        assert!(settings.is_on(Toggle::DarkPages) && settings.shown(Button::DarkPages));
    }

    #[test]
    fn darkens_only_sites_turned_on_by_hand() {
        let mut settings = Settings::in_memory();
        // Off for every site until asked, whatever the setting says.
        assert!(!settings.darkens_site("example.com"));
        settings.set_dark_pages_for("news.example.co.uk", true);
        assert!(settings.darkens_site("www.example.co.uk") && !settings.darkens_site("other.co.uk"));
        assert_eq!(settings.saved.dark_pages_sites, ["example.co.uk"]);
        settings.set_dark_pages_for("example.co.uk", true);
        assert_eq!(settings.saved.dark_pages_sites, ["example.co.uk"]);
        settings.set_dark_pages_for("example.co.uk", false);
        assert!(!settings.darkens_site("example.co.uk") && settings.saved.dark_pages_sites.is_empty());
        settings.set_dark_pages_for("", true);
        assert!(settings.saved.dark_pages_sites.is_empty());
    }

    #[test]
    fn opens_new_tabs_blank_until_chosen() {
        let mut settings = Settings::in_memory();
        assert_eq!(settings.new_tab(), NewTabPage::Blank);
        assert!(settings.set_new_tab("address", " ", |text| text.into()).is_err());
        assert_eq!(settings.new_tab(), NewTabPage::Blank);
        settings.set_new_tab("address", "example.com", |text| format!("https://{text}/")).unwrap();
        assert_eq!(settings.new_tab(), NewTabPage::Address("https://example.com/".into()));
        settings.set_new_tab("most-visited", "", |text| text.into()).unwrap();
        assert_eq!(settings.new_tab(), NewTabPage::MostVisited);
    }

    #[test]
    fn forgets_keys_set_back_to_their_defaults() {
        let mut settings = Settings::in_memory();
        settings.set_keys("new-tab", vec!["ctrl-n".into()], &["ctrl-t"]);
        assert_eq!(settings.keys()["new-tab"], ["ctrl-n"]);
        settings.set_keys("new-tab", vec!["ctrl-t".into()], &["ctrl-t"]);
        assert!(settings.keys().is_empty());
    }

    #[test]
    fn searches_duckduckgo_until_another_is_chosen() {
        let mut settings = Settings::in_memory();
        assert_eq!(settings.search_engine(), DEFAULT_ENGINE);
        let engine = |name: &str, keyword: &str, url: &str| CustomEngine {
            name: name.into(),
            keyword: keyword.into(),
            url: url.into(),
        };
        let taken = |keyword: &str| keyword == "w";
        assert!(settings.add_engine(engine("", "s", "https://s.example/?q=%s"), taken).is_err());
        assert!(settings.add_engine(engine("S", "w", "https://s.example/?q=%s"), taken).is_err());
        assert!(settings.add_engine(engine("S", "s", "https://s.example/"), taken).is_err());
        assert!(settings.add_engine(engine("S", "s", "javascript:%s"), taken).is_err());
        assert!(settings.add_engine(engine(" Searx ", "!SX", "https://searx.example/search?q=%s"), taken).is_ok());
        assert_eq!(settings.custom_engines()[0], engine("Searx", "sx", "https://searx.example/search?q=%s"));
        assert!(settings.add_engine(engine("Again", "sx", "https://a.example/?q=%s"), taken).is_err());
        settings.set_search_engine("custom:nope");
        assert_eq!(settings.search_engine(), DEFAULT_ENGINE);
        settings.set_search_engine("custom:sx");
        assert_eq!(settings.search_engine(), "custom:sx");
        settings.remove_engine("sx");
        assert_eq!(settings.search_engine(), DEFAULT_ENGINE);
        assert!(settings.custom_engines().is_empty());
    }

    #[test]
    fn chooses_google_without_adding_a_custom_engine() {
        let mut settings = Settings::in_memory();
        settings.set_search_engine(GOOGLE_ENGINE);
        assert_eq!(settings.search_engine(), GOOGLE_ENGINE);
        let searcher = crate::engines::Searcher::from_settings(&settings);
        assert_eq!(searcher.engine().keyword, "g");
        assert!(searcher.search("rust").starts_with("https://www.google.com/search?q=rust"));
        assert_eq!(searcher.keyword("g rust"), Some((searcher.engine(), "rust")));
        settings.set_search_engine(DEFAULT_ENGINE);
        assert_eq!(settings.search_engine(), DEFAULT_ENGINE);
    }

    #[test]
    fn has_no_proton_pass_until_turned_on() {
        assert!(!Settings::in_memory().is_on(Toggle::ProtonPass));
        // Files from 0.15 and before don't say either, though it was
        // installed always then.
        let saved: Saved = serde_json::from_str(r#"{"toolbar_at_bottom": true}"#).unwrap();
        let mut settings = Settings { saved, persist: false, batch_depth: 0, save_deferred: false };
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
