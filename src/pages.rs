//! The browser's own pages: brwsr://history and brwsr://bookmarks, tables
//! of what `library.rs` keeps; brwsr://downloads (`downloads.rs`); and
//! brwsr://settings (`settings.rs`). Rows can be selected, several at once,
//! and acted on.
//!
//! Buttons are pills in the theme's colors: green for the main action, red
//! for one that removes or stops something, gray for the rest, each with
//! its text a darker shade of its own color.
//!
//! A page acts by posting to its own addresses (`delete`, `set`, ...), with
//! the rows' keys as parameters; only the page itself may (the request must
//! come from a frame showing it). Rows open with `window.open`, which the
//! browser turns into tabs.

use crate::{
    downloads::{self, Download, Downloads, Status},
    engines,
    library::{self, Library},
    settings::{self, Button, CustomEngine, Position, Settings, Show, Toggle},
};
use cef::{wrapper::stream_resource_handler::StreamResourceHandler, *};
use std::{borrow::Cow, fmt::Write as _, sync::Mutex};

pub const SCHEME: &str = "brwsr";
pub const HISTORY_URL: &str = "brwsr://history/";
pub const BOOKMARKS_URL: &str = "brwsr://bookmarks/";
pub const DOWNLOADS_URL: &str = "brwsr://downloads/";
pub const SETTINGS_URL: &str = "brwsr://settings/";
/// The sites visited most, as a new tab may open (see `settings::NewTabPage`).
pub const NEW_TAB_URL: &str = "brwsr://newtab/";

/// The pages' font: the toolbar's family and text size.
static FONT: Mutex<Option<(String, f32)>> = Mutex::new(None);

/// Sets the pages' font to the toolbar's: the system's UI font, at the tabs'
/// text size. Like every page, they're zoomed to the settings' zoom from there.
pub fn set_font(family: &str, size: gpui_kit::Pixels) {
    // A family name goes in quotes in the page's CSS.
    let family = family.chars().filter(|c| !"\\\"'<>{};".contains(*c)).collect();
    *FONT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((family, size / gpui_kit::px(1.)));
}

/// The pages' colors from the theme, as CSS: the accent (the toolbar's, for
/// the selected rows) and the buttons' green, red and gray.
static COLORS: Mutex<Option<Colors>> = Mutex::new(None);

#[derive(Clone)]
struct Colors {
    accent: String,
    green: String,
    red: String,
    gray: String,
}

/// `color` as CSS.
fn css(color: gpui_kit::Hsla) -> String {
    let rgba = gpui_kit::Rgba::from(color);
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    format!("rgb({} {} {})", channel(rgba.r), channel(rgba.g), channel(rgba.b))
}

/// Sets the pages' colors: the toolbar's accent, and the theme's green, red
/// and gray (its `dark_foreground`, a middle gray under light and dark
/// themes alike, which its darker text reads on) for the buttons.
pub fn set_colors(accent: gpui_kit::Hsla, green: Option<gpui_kit::Hsla>, red: Option<gpui_kit::Hsla>, gray: Option<gpui_kit::Hsla>) {
    let defaults = default_colors();
    *COLORS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Colors {
        accent: css(accent),
        green: green.map_or(defaults.green, css),
        red: red.map_or(defaults.red, css),
        gray: gray.map_or(defaults.gray, css),
    });
}

/// Without a theme: the blue the pages had before, and macOS's green and
/// red, as the Omarchy theme brwsr was made under has them.
fn default_colors() -> Colors {
    Colors {
        accent: "#3d7eff".into(),
        green: "#34c759".into(),
        red: "#ff383c".into(),
        gray: "#8e8e93".into(),
    }
}

fn colors() -> Colors {
    COLORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .unwrap_or_else(default_colors)
}

/// The pages' root font: the toolbar's, or else the system's UI font.
fn font_css() -> String {
    match &*FONT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) {
        Some((family, size)) => format!(r#"{size}px "{family}", system-ui, sans-serif"#),
        None => "14px system-ui, sans-serif".into(),
    }
}

/// Registers the scheme, in every process (see `App::on_register_custom_schemes`).
pub fn register_scheme(registrar: &mut SchemeRegistrar) {
    // Standard, so each page (host) is its own origin; secure, like https;
    // fetch-enabled, so a page can post its deletions.
    let options = sys::cef_scheme_options_t::CEF_SCHEME_OPTION_STANDARD as i32
        | sys::cef_scheme_options_t::CEF_SCHEME_OPTION_SECURE as i32
        | sys::cef_scheme_options_t::CEF_SCHEME_OPTION_FETCH_ENABLED as i32;
    registrar.add_custom_scheme(Some(&SCHEME.into()), options);
}

/// Serves the pages. Call once CEF is initialized.
pub fn register_handlers() {
    let mut factory = PageFactory::new();
    register_scheme_handler_factory(Some(&SCHEME.into()), None, Some(&mut factory));
}

wrap_scheme_handler_factory! {
    struct PageFactory;

    impl SchemeHandlerFactory {
        // Called on CEF's IO thread.
        fn create(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _scheme_name: Option<&CefString>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let request = request?;
            let url = url::Url::parse(&CefString::from(&request.url()).to_string()).ok()?;
            let method = CefString::from(&request.method()).to_string();
            let from = frame.map(|frame| CefString::from(&frame.url()).to_string());
            let page = url.host_str().unwrap_or_default().to_string();
            // Opened in a tab, or asked for by one of these pages: not by a
            // site's page, which could read history and bookmarks with a
            // no-cors fetch (the scheme isn't CORS-enabled, and such a
            // fetch still got the page whole), nor show them in a frame to
            // have their buttons clicked.
            let opened = request.resource_type() == ResourceType::MAIN_FRAME;
            if !opened && !from.as_ref().is_some_and(|from| from.starts_with(&format!("{SCHEME}://"))) {
                return None;
            }
            // Only the page itself may act, or read the downloads' progress.
            let own = from.is_some_and(|from| from.starts_with(&format!("{SCHEME}://{page}/")));
            let post = method == "POST" && own;
            let values = |name: &str| -> Vec<String> {
                url.query_pairs()
                    .filter(|(key, _)| key == name)
                    .map(|(_, value)| value.into_owned())
                    .collect()
            };
            let ids = || -> Vec<u64> { values("id").iter().filter_map(|id| id.parse().ok()).collect() };
            let value = |name: &str| values(name).into_iter().next().unwrap_or_default();
            // A site's favicon, for the new tab page alone: whether one
            // loads tells whether history or bookmarks have the site, so
            // another site's page mustn't ask.
            if own && (page.as_str(), url.path()) == ("newtab", "/favicon") {
                let mut bytes = crate::favicons::png(&value("host"))?;
                let stream = stream_reader_create_for_data(bytes.as_mut_ptr(), bytes.len())?;
                return Some(StreamResourceHandler::new_with_stream("image/png".into(), stream));
            }
            let (mime, body) = match (page.as_str(), url.path()) {
                ("newtab", "/") => {
                    let searcher = engines::Searcher::current();
                    ("text/html", new_tab_page(&library::lock(), &searcher))
                }
                // Incognito has none: nothing to show, and nothing to set.
                ("settings", _) if crate::incognito::on() => (
                    "text/html",
                    page_html("Settings", r#"<p class="empty">Settings aren't available in incognito.</p>"#, None),
                ),
                ("history", "/") => ("text/html", history_page(&library::lock())),
                ("bookmarks", "/") => ("text/html", bookmarks_page(&library::lock())),
                ("downloads", "/") => {
                    let mut list = downloads::lock();
                    list.mark_seen();
                    ("text/html", downloads_page(&list))
                }
                ("settings", "/") => ("text/html", settings_page(&settings::lock())),
                ("history", "/delete") if post => {
                    library::lock().remove_history(&values("url"));
                    ("text/plain", "ok".into())
                }
                ("bookmarks", "/delete") if post => {
                    library::lock().remove_bookmarks(&values("url"));
                    ("text/plain", "ok".into())
                }
                ("downloads", "/progress") if own => ("application/json", progress(&downloads::lock())),
                ("downloads", "/open" | "/show" | "/cancel" | "/remove" | "/clear") if post => {
                    let mut list = downloads::lock();
                    let ids = ids();
                    let files = || {
                        ids.iter()
                            .filter_map(|&id| list.get(id))
                            .filter(|download| download.status == Status::Done)
                            .map(|download| download.path.clone())
                            .collect::<Vec<_>>()
                    };
                    match url.path() {
                        "/open" => files().iter().for_each(|path| downloads::open(path)),
                        "/show" => downloads::show(&files()),
                        "/cancel" => list.cancel(&ids),
                        "/remove" => list.remove(&ids),
                        _ => list.clear(),
                    }
                    ("text/plain", "ok".into())
                }
                ("settings", "/set") if post => {
                    let install = values("on").iter().any(|key| key == Toggle::ProtonPass.key());
                    let mut settings = settings::lock();
                    // One save for the whole request, not one per setter.
                    settings.begin_batch();
                    for (shown, name) in [(true, "show"), (false, "hide")] {
                        for button in values(name).iter().filter_map(|key| Button::from_key(key)) {
                            settings.set_shown(button, shown);
                        }
                    }
                    for (on, name) in [(true, "on"), (false, "off")] {
                        for toggle in values(name).iter().filter_map(|key| Toggle::from_key(key)) {
                            settings.set(toggle, on);
                        }
                    }
                    if let Some(position) = values("position").iter().find_map(|key| Position::from_key(key)) {
                        settings.set_position(position);
                    }
                    if let Some(show) = values("show").iter().find_map(|key| Show::from_key(key)) {
                        settings.set_show(show);
                    }
                    if let Some(zoom) = values("zoom").iter().find_map(|key| key.parse().ok()) {
                        settings.set_zoom(zoom);
                    }
                    if let Some(engine) = values("engine").first() {
                        settings.set_search_engine(engine);
                    }
                    settings.end_batch();
                    // Turned on: installed at once. It reads the settings.
                    drop(settings);
                    if install {
                        crate::extensions::start();
                    }
                    ("text/plain", "ok".into())
                }
                // Answers "ok", or why the engine can't be added.
                ("settings", "/add-engine") if post => {
                    let value = |name: &str| values(name).into_iter().next().unwrap_or_default();
                    let engine = CustomEngine {
                        name: value("name"),
                        keyword: value("keyword"),
                        url: value("url"),
                    };
                    let added = settings::lock().add_engine(engine, engines::taken);
                    ("text/plain", added.map_or_else(str::to_string, |()| "ok".into()))
                }
                // Answers "ok", or why it can't be.
                ("settings", "/new-tab") if post => {
                    let address = value("address");
                    // Read as the field reads it; before the settings' lock,
                    // which it takes.
                    let url = if address.trim().is_empty() { String::new() } else { crate::suggest::to_url(&address) };
                    let set = settings::lock().set_new_tab(&value("page"), &url, str::to_string);
                    ("text/plain", set.map_or_else(str::to_string, |()| "ok".into()))
                }
                ("settings", "/keys") if post => {
                    match value("do").as_str() {
                        "set" => crate::keys::assign(&mut settings::lock(), &value("name"), &value("key")),
                        "reset" => crate::keys::reset(&mut settings::lock(), &value("name")),
                        "record" => {
                            if let Some(browser) = browser {
                                crate::keys::set_recording(browser.identifier(), value("on") == "1");
                            }
                        }
                        _ => {}
                    }
                    ("text/plain", "ok".into())
                }
                ("settings", "/remove-engine") if post => {
                    let mut settings = settings::lock();
                    settings.begin_batch();
                    for keyword in values("keyword") {
                        settings.remove_engine(&keyword);
                    }
                    settings.end_batch();
                    ("text/plain", "ok".into())
                }
                _ => ("text/html", page_html("Not found", r#"<p class="empty">There's no such page.</p>"#, None)),
            };
            let mut bytes = body.into_bytes();
            let stream = stream_reader_create_for_data(bytes.as_mut_ptr(), bytes.len())?;
            Some(StreamResourceHandler::new_with_stream(mime.into(), stream))
        }
    }
}

/// A column: its heading, and whether it holds numbers (aligned right).
type Column = (&'static str, bool);

const HISTORY_COLUMNS: &[Column] = &[
    ("Title", false),
    ("Address", false),
    ("Site", false),
    ("Visits", true),
    ("First visited", false),
    ("Last visited", false),
];

const BOOKMARK_COLUMNS: &[Column] = &[
    ("Title", false),
    ("Address", false),
    ("Site", false),
    ("Added", false),
    ("Last visited", false),
    ("Visits", true),
];

const DOWNLOAD_COLUMNS: &[Column] = &[
    ("Name", false),
    ("Status", false),
    ("Size", true),
    ("Address", false),
    ("Started", false),
];

const SETTINGS_COLUMNS: &[Column] = &[("Button", false), ("Where", false), ("Description", false)];

/// A row: its key (what the page posts for it), its checkbox, and cells.
struct Row<'a> {
    key: Cow<'a, str>,
    /// Classes for the page's script.
    class: &'static str,
    checked: bool,
    /// A checkbox that can't be changed.
    fixed: bool,
    cells: Vec<Cell<'a>>,
}

impl<'a> Row<'a> {
    fn new(key: impl Into<Cow<'a, str>>, cells: Vec<Cell<'a>>) -> Self {
        Self {
            key: key.into(),
            class: "",
            checked: false,
            fixed: false,
            cells,
        }
    }
}

/// A cell's content.
enum Cell<'a> {
    /// The page's title, linking to it.
    Title(&'a str, &'a str),
    Text(&'a str),
    Number(u32),
    /// A time, in milliseconds since the Unix epoch, shown in the reader's
    /// locale by the page's script.
    Time(Option<u64>),
    /// Text the page's script updates, found by its name.
    Field(&'static str, String),
    /// A downloaded file's name, opening it where it can be.
    File(String, bool),
}

fn history_page(library: &Library) -> String {
    let rows: Vec<_> = library
        .history()
        .into_iter()
        .rev()
        .map(|entry| {
            Row::new(
                entry.url.as_str(),
                vec![
                    Cell::Title(&entry.title, &entry.url),
                    Cell::Text(&entry.url),
                    Cell::Text(site(&entry.url)),
                    Cell::Number(entry.visits),
                    Cell::Time(Some(entry.first)),
                    Cell::Time(Some(entry.last)),
                ],
            )
        })
        .collect();
    let table = table(HISTORY_COLUMNS, &rows, "No history yet.");
    page_html("History", &table, Some((LIBRARY_BUTTONS, LIBRARY_ACTIONS)))
}

fn bookmarks_page(library: &Library) -> String {
    let rows: Vec<_> = library
        .bookmarks
        .iter()
        .rev()
        .map(|bookmark| {
            let visited = library.visited(&bookmark.url);
            Row::new(
                bookmark.url.as_str(),
                vec![
                    Cell::Title(&bookmark.title, &bookmark.url),
                    Cell::Text(&bookmark.url),
                    Cell::Text(site(&bookmark.url)),
                    Cell::Time(Some(bookmark.added)),
                    Cell::Time(visited.map(|entry| entry.last)),
                    visited.map_or(Cell::Text(""), |entry| Cell::Number(entry.visits)),
                ],
            )
        })
        .collect();
    let table = table(BOOKMARK_COLUMNS, &rows, "No bookmarks yet.");
    page_html("Bookmarks", &table, Some((LIBRARY_BUTTONS, LIBRARY_ACTIONS)))
}

/// The newest first. Rows are classed `going` while they download.
fn downloads_page(downloads: &Downloads) -> String {
    let rows: Vec<_> = downloads
        .list
        .iter()
        .rev()
        .map(|download| {
            let (status, size) = describe(download);
            Row {
                class: if download.status == Status::Going { "going" } else { "" },
                ..Row::new(
                    download.id.to_string(),
                    vec![
                        Cell::File(download.name(), can_open(download)),
                        Cell::Field("status", status),
                        Cell::Field("size", size),
                        Cell::Text(&download.url),
                        Cell::Time(Some(download.started)),
                    ],
                )
            }
        })
        .collect();
    let table = table(DOWNLOAD_COLUMNS, &rows, "No downloads.");
    page_html("Downloads", &table, Some((DOWNLOAD_BUTTONS, DOWNLOAD_ACTIONS)))
}

fn can_open(download: &Download) -> bool {
    download.status == Status::Done && download.path.exists()
}

/// A download's status and size, as the page shows them.
fn describe(download: &Download) -> (String, String) {
    let status = match download.status {
        Status::Going => match download.total {
            Some(total) => format!("Downloading, {}%", download.received * 100 / total.max(1)),
            None => "Downloading".into(),
        },
        Status::Done if !download.path.exists() => "Moved or deleted".into(),
        Status::Done => "Done".into(),
        Status::Cancelled => "Cancelled".into(),
        Status::Failed => "Failed".into(),
    };
    let size = match (download.status, download.total) {
        (Status::Done, total) => bytes(total.unwrap_or(download.received)),
        (_, Some(total)) => format!("{} of {}", bytes(download.received), bytes(total)),
        (_, None) if download.received > 0 => bytes(download.received),
        (_, None) => String::new(),
    };
    (status, size)
}

/// The downloads' status and size for the page to update, as JSON:
/// `[{"id": "3", "going": true, "status": "...", "size": "..."}]`, the
/// newest first.
fn progress(downloads: &Downloads) -> String {
    let list: Vec<_> = downloads
        .list
        .iter()
        .rev()
        .map(|download| {
            let (status, size) = describe(download);
            serde_json::json!({
                "id": download.id.to_string(),
                "going": download.status == Status::Going,
                "status": status,
                "size": size,
            })
        })
        .collect();
    serde_json::Value::from(list).to_string()
}

/// `n` bytes, in decimal units as GNOME's Files shows them.
fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} bytes");
    }
    let mut value = n as f64 / 1000.;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// The toolbar's buttons, checked where shown, and the settings button,
/// which always shows.
fn settings_page(settings: &Settings) -> String {
    let row = |button: Option<Button>, name, place, does| Row {
        checked: button.is_none_or(|button| settings.shown(button)),
        fixed: button.is_none(),
        ..Row::new(
            button.map_or("settings", Button::key),
            vec![Cell::Text(name), Cell::Text(place), Cell::Text(does)],
        )
    };
    let rows: Vec<_> = Button::ALL
        .into_iter()
        .map(|button| {
            let (name, place, does) = describe_button(button);
            row(Some(button), name, place, does)
        })
        .chain([row(None, "Settings", "Right", "Opens this page. Always shown.")])
        .collect();
    // Groups, each with its own settings first and its parts under them.
    let group = |title: &str, body: String| format!(r#"<section class="group"><h2>{title}</h2>{body}</section>"#);
    let part = |title: &str, lead: &str, body: String| {
        let lead = if lead.is_empty() { String::new() } else { format!(r#"<p class="lead">{lead}</p>"#) };
        format!(r#"<h3>{title}</h3>{lead}{body}"#)
    };
    let content = [
        group(
            "Toolbar",
            [
                toggles(settings, &[Toggle::OnTop, Toggle::Shrink]),
                part("Position", "", position_choices(settings)),
                part("While displayed on top", "", show_choices(settings)),
                part("Buttons", "", format!(r#"<div id="buttons">{}</div>"#, table(SETTINGS_COLUMNS, &rows, ""))),
            ]
            .concat(),
        ),
        group(
            "Search",
            [
                engine_choices(settings),
                toggles(settings, &[Toggle::Keywords]),
                part("Your search engines", "", custom_engines(settings)),
                part("Keywords", "Type one before a search, or after it with a !, to search that engine once.", keywords(settings)),
            ]
            .concat(),
        ),
        group(
            "Privacy",
            [
                toggles(
                    settings,
                    &[
                        Toggle::AdBlock,
                        Toggle::GenericHiding,
                        Toggle::StripAdCookies,
                        Toggle::Gpc,
                        Toggle::CleanLinks,
                        Toggle::HttpsUpgrade,
                    ],
                ),
                part(
                    "Chromium's calls to Google",
                    "What Chromium sends Google on its own, apart from the sites you visit.",
                    toggles(settings, &Toggle::GOOGLE_CALLS),
                ),
            ]
            .concat(),
        ),
        group(
            "Tabs",
            [
                toggles(settings, &[Toggle::SleepTabs, Toggle::RestoreTabs, Toggle::LoadWhenShown]),
                part("New tab", "", new_tab_choices(settings)),
            ]
            .concat(),
        ),
        group(
            "Pages",
            [
                toggles(settings, &[Toggle::Tooltips, Toggle::DarkPages, Toggle::SmoothScrolling, Toggle::BlockAutoplay]),
                part("Zoom", "The size pages open at. Takes effect when brwsr starts again.", zoom_choices(settings)),
            ]
            .concat(),
        ),
        group("Keys", keys(settings)),
        group("Extensions", toggles(settings, &[Toggle::ProtonPass])),
    ]
    .concat();
    // Laid out as a column of groups (see `STYLE`'s `.settings` rules).
    page_html("Settings", &content, Some((SETTINGS_BUTTONS, SETTINGS_ACTIONS))).replacen("<body>", r#"<body class="settings">"#, 1)
}

/// Settings other than buttons, a row each, checked where on. Rows are
/// classed `toggle`, apart from the buttons' selection.
fn toggles(settings: &Settings, list: &[Toggle]) -> String {
    let mut html = String::from(
        r#"<table><thead><tr><th class="pick"></th><th class="name">Setting</th><th class="desc">Description</th></tr></thead><tbody>"#,
    );
    for &toggle in list {
        let (name, does) = match toggle {
            // No cost to name since 0.11.0: floating over the page, the
            // toolbar is shown above it in a subsurface of its own
            // (subsurface::Overlay), so the page keeps its subsurface. Before,
            // GPUI drew the page under the toolbar, which cost about 35%
            // (scrolling at 4K, 165 Hz on a Radeon 780M, 2026-12-05). In
            // everyday use with YouTube playing (2026-12-09), the machine's
            // GPU went from 24% to 11% busy and power from 13.8 to 10.0 W.
            Toggle::OnTop => (
                "Display on top",
                "Floats the toolbar over the page, which scrolls under it. At the top, pages make room for it. At the bottom, it rises above what stays at the bottom of the page under it, such as a cookie banner or a message field.",
            ),
            Toggle::Shrink => (
                "Small instead of rising",
                "At the bottom, the toolbar turns small, showing just the site, where the page keeps something under it, rather than rising above it. Full again when pointed at or its field is focused.",
            ),
            // Chromium loads extensions only as it starts (extensions.rs).
            Toggle::ProtonPass => (
                "Proton Pass",
                "Installs Proton Pass from the Chrome Web Store, for password autofill, and keeps it up to date. Off by default; turned off, it's removed.",
            ),
            Toggle::RestoreTabs => (
                "Continue where you left off",
                "Opens the tabs that were open when brwsr last closed as it starts. Off, Ctrl+Shift+T opens them, once the tabs closed since it started are reopened.",
            ),
            Toggle::Keywords => (
                "Keywords",
                "An engine's keyword before a search, as in \"w Copenhagen\", or after it with a !, as in \"Copenhagen !w\", searches that engine once. Keywords are listed below.",
            ),
            Toggle::AdBlock => (
                "Block ads and trackers",
                "Blocks the requests and hides the elements that uBlock Origin's default filter lists name. Off, pages load everything they ask for: about 36% more requests on 26 sites.",
            ),
            // Off by default, as asked (2026-12-13): on a page that built
            // thousands of elements (headless Chrome 159), The Verge's
            // generic rules added 47% to its time, and finding which of
            // them its classes and ids need another 9%. uBlock Origin has
            // the same cost, and "Ignore generic cosmetic filters" for it.
            Toggle::GenericHiding => (
                "Generic hiding rules",
                "Also hides what the lists' generic rules name on any site, such as an element whose id starts with div-gpt-ad. Off, as with uBlock Origin's \"Ignore generic cosmetic filters\", only the rules for the site you're on hide elements, so a blocked ad can leave an empty space. On, a page that builds many elements can take half again as long, where the lists don't exempt its site.",
            ),
            Toggle::StripAdCookies => (
                "No cookies for ads on other sites",
                "Ad and analytics requests from inside another site (Google's ad and analytics servers and the ad exchanges it shares IDs with) go without cookies and can't set any, so they can't follow you from site to site. Logins, embedded videos, payments and reCAPTCHA keep theirs.",
            ),
            Toggle::Gpc => (
                "Global Privacy Control",
                "Tells every site you don't want your data sold or shared: the Sec-GPC header and navigator.globalPrivacyControl. Several US states require sites to honor it.",
            ),
            Toggle::NoAiModeCheck => (
                "No AI Mode check",
                "Chromium asks Google at every start whether its AI Mode is available to you. brwsr has no AI Mode.",
            ),
            Toggle::NoAutofillLookups => (
                "No form lookups",
                "Chromium sends a fingerprint of every form it sees to Google's autofill server, which tells Google the sites you visit. brwsr has no autofill.",
            ),
            Toggle::NoNetworkClock => (
                "No clock check",
                "Chromium asks Google the time, to say on a certificate error that your clock is wrong.",
            ),
            Toggle::NoReliabilityReports => (
                "No reliability reports",
                "Chromium reports failed and slow connections to Google's own sites back to Google.",
            ),
            Toggle::NoLinkPings => (
                "No link pings",
                "A link with a ping attribute tells the site you clicked it, in a request of its own; the link itself works the same.",
            ),
            Toggle::NoAdApis => (
                "No ad APIs",
                "Turns off the Privacy Sandbox's ad APIs: Topics (interests worked out from your browsing), Protected Audience and Attribution Reporting, as Firefox and Safari don't have them. Ads still show.",
            ),
            Toggle::Tooltips => (
                "Tooltips",
                "Shows a page's tooltip by the pointer, as a link or button describes itself on hover.",
            ),
            Toggle::DarkPages => (
                "Force dark pages",
                "Forces dark mode on pages that have no dark look of their own, per site, while the theme is dark: a site stays in its own look until the Dark pages button or its key forces it dark, and that choice is remembered for the site. The button and key are available only under a dark theme. Some can look wrong: images, charts, brand colors. Turning this off stops the forcing everywhere, without forgetting the sites.",
            ),
            Toggle::SleepTabs => (
                "Sleep tabs",
                "A tab not looked at for 30 minutes gives up its page's memory and processes, and loads the page again when shown. Not while it plays sound or a video, or downloads. What was typed in it and not sent is lost, as when Chrome discards a tab.",
            ),
            Toggle::LoadWhenShown => (
                "Load tabs when shown",
                "Of the tabs opened again as brwsr starts, only the one in front loads; the others load when first shown, so brwsr starts faster.",
            ),
            Toggle::CleanLinks => (
                "Clean addresses",
                "The Smart Search field shows a page's address without tracking parameters (utm_source, gclid, fbclid and the like), so copying it copies a clean link.",
            ),
            Toggle::HttpsUpgrade => (
                "Secure connections first",
                "An http:// address tries https:// first, which keeps what you open from going over the network in plain text, and falls back to http:// where the site has no https://.",
            ),
            Toggle::SmoothScrolling => (
                "Smooth scrolling",
                "Scrolling with a wheel glides. Off, the page moves at once, a step a notch.",
            ),
            Toggle::BlockAutoplay => (
                "No autoplay",
                "Nothing plays sound or video before you click in the page, muted videos included. Some players and moving backgrounds wait for a click.",
            ),
        };
        let _ = write!(
            html,
            r#"<tr data-key="{}" class="toggle{}"><td class="pick"><input type="checkbox" aria-label="On"{}></td><td>{}{}</td><td class="wrap">{}</td></tr>"#,
            toggle.key(),
            // Only on top: dimmed while it isn't, as "While displayed on top".
            if toggle == Toggle::Shrink && !settings.is_on(Toggle::OnTop) { " off" } else { "" },
            if settings.is_on(toggle) { " checked" } else { "" },
            escape(name),
            // A tag rather than a sentence in each description, so the
            // settings that wait for a restart stand out at a glance.
            if toggle.on_restart() { r#" <span class="tag">On restart</span>"# } else { "" },
            escape(does),
        );
    }
    html.push_str("</tbody></table>");
    html
}

/// One of several, a row each with its radio button named `name`; rows are
/// classed `choice`, apart from the buttons' selection. `off` dims them,
/// where they don't apply.
fn choices(id: &str, name: &str, off: bool, rows: &[(&str, &str, &str, bool)]) -> String {
    let off = if off { " off" } else { "" };
    let mut html = format!(
        r#"<table id="{id}" class="choices{off}"><thead><tr><th class="pick"></th><th class="name">Setting</th><th class="desc">Description</th></tr></thead><tbody>"#,
    );
    for &(key, label, does, chosen) in rows {
        let _ = write!(
            html,
            r#"<tr data-key="{}" class="choice"><td class="pick"><input type="radio" name="{name}" aria-label="Chosen"{}></td><td>{}</td><td class="wrap">{}</td></tr>"#,
            // An added engine's is its keyword, which may be anything
            // without a space.
            escape(key),
            if chosen { " checked" } else { "" },
            escape(label),
            escape(does),
        );
    }
    html.push_str("</tbody></table>");
    html
}

/// Where the toolbar is.
fn position_choices(settings: &Settings) -> String {
    let rows = Position::ALL.map(|position| {
        let (label, does) = match position {
            Position::Top => ("Top", "At the top of the window."),
            Position::Bottom => ("Bottom", "At the bottom of the window."),
        };
        (position.key(), label, does, position == settings.position())
    });
    choices("position", "position", false, &rows)
}

/// Pages' zoom (see `webview::page_zoom`), from the next start.
fn zoom_choices(settings: &Settings) -> String {
    let rows: Vec<(String, String, String)> = settings::ZOOMS
        .iter()
        .map(|&zoom| {
            let does = match zoom {
                settings::DEFAULT_ZOOM => "Pages open at this size unless set.",
                _ => "",
            };
            (zoom.to_string(), format!("{zoom}%"), does.to_string())
        })
        .collect();
    let rows: Vec<_> = rows
        .iter()
        .zip(settings::ZOOMS)
        .map(|((key, label, does), zoom)| (key.as_str(), label.as_str(), does.as_str(), zoom == settings.zoom()))
        .collect();
    choices("zoom", "zoom", false, &rows)
}

/// How the toolbar shows while displayed on top of the page; dimmed while
/// it isn't.
fn show_choices(settings: &Settings) -> String {
    let rows = Show::ALL.map(|show| {
        let (label, does) = match show {
            Show::Always => ("Always shown", "Always in sight."),
            Show::Hide => (
                "Hidden while reading",
                "Slides away as you scroll down or type in the page. Scrolling up, pointing at the window's edge it hid behind, Ctrl+L or another tab brings it back.",
            ),
            Show::Small => ("Small until used", "Shows just the site's name until pointed at, or Ctrl+L."),
        };
        (show.key(), label, does, show == settings.show())
    });
    choices("show", "show", !settings.is_on(Toggle::OnTop), &rows)
}

/// The search engine: DuckDuckGo, Google, or one added below.
fn engine_choices(settings: &Settings) -> String {
    let chosen = settings.search_engine();
    let keys: Vec<String> = settings.custom_engines().iter()
        .map(|engine| format!("custom:{}", engine.keyword))
        .collect();
    let mut rows = vec![
        (settings::DEFAULT_ENGINE, "DuckDuckGo",
            "Bing's index with DuckDuckGo's ranking. It keeps no search history and no profile of you.",
            chosen == settings::DEFAULT_ENGINE),
        (settings::GOOGLE_ENGINE, "Google", "https://www.google.com/search?q=%s",
            chosen == settings::GOOGLE_ENGINE),
    ];
    for (engine, key) in settings.custom_engines().iter().zip(&keys) {
        rows.push((key.as_str(), engine.name.as_str(), engine.url.as_str(), chosen == key));
    }
    choices("engine", "engine", false, &rows)
}

/// The engines added here, each with its Remove button, and a row to add
/// one. Rows are classed `plain`, apart from the buttons' selection.
fn custom_engines(settings: &Settings) -> String {
    let mut html = String::from(
        r#"<table class="engines"><thead><tr><th class="name">Name</th><th class="keyword">Keyword</th><th>Address, with %s for the search</th><th class="end"></th></tr></thead><tbody>"#,
    );
    for engine in settings.custom_engines() {
        let _ = write!(
            html,
            r#"<tr class="plain" data-keyword="{keyword}"><td>{}</td><td>{keyword}</td><td class="text">{}</td><td class="end"><button class="negative remove-engine">Remove</button></td></tr>"#,
            escape(&engine.name),
            escape(&engine.url),
            keyword = escape(&engine.keyword),
        );
    }
    html.push_str(
        r#"<tr class="plain add"><td><input id="engine-name" placeholder="SearXNG" aria-label="Name"></td><td><input id="engine-keyword" placeholder="sx" size="6" aria-label="Keyword"></td><td><input id="engine-url" placeholder="https://searx.example/search?q=%s" aria-label="Address"></td><td class="end"><button class="primary" id="add-engine">Add</button></td></tr></tbody></table><p class="note" id="engine-error"></p>"#,
    );
    html
}

/// What a new tab opens; the address's row has its field.
fn new_tab_choices(settings: &Settings) -> String {
    let chosen = settings.new_tab();
    let address = match &chosen {
        settings::NewTabPage::Address(url) => url.clone(),
        _ => String::new(),
    };
    let rows = [
        ("blank", "Nothing", "The Smart Search field, to type in, with the sites you visit most under it."),
        ("engine", "The search engine", "The search engine's front page."),
        ("most-visited", "Sites you visit most", "A page of the sites you visit most."),
        ("address", "An address", ""),
    ];
    let mut html = String::from(
        r#"<table id="new-tab" class="choices"><thead><tr><th class="pick"></th><th class="name">Setting</th><th class="desc">Description</th></tr></thead><tbody>"#,
    );
    for (key, label, does) in rows {
        let does = if key == "address" {
            format!(r#"<input id="new-tab-address" placeholder="example.com" aria-label="Address" value="{}">"#, escape(&address))
        } else {
            escape(does)
        };
        let _ = write!(
            html,
            r#"<tr data-key="{key}" class="choice"><td class="pick"><input type="radio" name="new-tab" aria-label="Chosen"{}></td><td>{}</td><td class="wrap">{does}</td></tr>"#,
            if chosen.key() == key { " checked" } else { "" },
            escape(label),
        );
    }
    html.push_str(r#"</tbody></table><p class="note" id="new-tab-error"></p>"#);
    html
}

/// The shortcuts and their keys, each with a button to change them and one
/// to set them back. Rows are classed `plain`, apart from the buttons'
/// selection.
fn keys(settings: &Settings) -> String {
    let mut html = String::from(r#"<table id="keys"><thead><tr><th class="name">Shortcut</th><th>Keys</th><th class="end"></th></tr></thead><tbody>"#);
    for (shortcut, keys) in crate::keys::SHORTCUTS.iter().zip(crate::keys::current(settings)) {
        let shown = if keys.is_empty() {
            "None".to_string()
        } else {
            keys.iter().map(|key| crate::keys::label(key)).collect::<Vec<_>>().join(", ")
        };
        let changed = settings.keys().contains_key(shortcut.name);
        let _ = write!(
            html,
            r#"<tr class="plain" data-name="{}"><td>{}</td><td class="keys">{}</td><td class="end"><button class="change-key">Change</button>{}</td></tr>"#,
            shortcut.name,
            escape(shortcut.label),
            escape(&shown),
            if changed { r#" <button class="reset-key">Reset</button>"# } else { "" },
        );
    }
    html.push_str(r#"</tbody></table><p class="hint">Change, then press the keys. Backspace leaves it without keys; Esc cancels.</p>"#);
    html
}

/// The sites visited most, a tile each with its favicon, for a new tab.
fn new_tab_page(library: &Library, searcher: &engines::Searcher) -> String {
    let history = library.history();
    let prepared = crate::suggest::prepare(&history, searcher);
    let sites = crate::suggest::most_visited_prepared(&prepared, library::now());
    let mut tiles = String::new();
    for site in &sites {
        let host = url::Url::parse(&site.url).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default();
        let _ = write!(
            tiles,
            r#"<a class="tile" href="{url}"><img src="favicon?host={host}" alt="" onerror="this.style.visibility='hidden'"><span class="name">{name}</span><span class="host">{shown}</span></a>"#,
            url = escape(&site.url),
            host = escape(&host),
            name = escape(&site.text),
            shown = escape(host.strip_prefix("www.").unwrap_or(&host)),
        );
    }
    let content = if tiles.is_empty() {
        r#"<p class="empty">The sites you visit most will show here.</p>"#.to_string()
    } else {
        format!(r#"<div class="tiles">{tiles}</div>"#)
    };
    page_html("New Tab", &content, None).replace("</style>", NEW_TAB_STYLE)
}

/// The new tab page's tiles, before the end of the page's style sheet.
const NEW_TAB_STYLE: &str = r#"
header { display: none; }
.tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 12px; max-width: 960px; margin: 12vh auto 0; padding: 16px; }
.tile { display: flex; flex-direction: column; align-items: center; gap: 6px; padding: 18px 12px; border-radius: 16px; text-decoration: none; text-align: center; }
.tile:hover { background: rgb(136 136 136 / 12%); }
.tile img { width: 32px; height: 32px; }
.tile .name { font-weight: 600; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tile .host { opacity: 0.6; font-size: 0.9em; }
.empty { text-align: center; margin-top: 30vh; }
</style>"#;

/// The built-in engines' keywords, dimmed while keywords are off.
fn keywords(settings: &Settings) -> String {
    let off = if settings.is_on(Toggle::Keywords) { "" } else { " off" };
    let mut html = format!(
        r#"<table id="keywords" class="keywords{off}"><thead><tr><th class="name">Keyword</th><th>Searches</th></tr></thead><tbody>"#
    );
    for engine in engines::built_in() {
        let _ = write!(
            html,
            r#"<tr class="plain"><td>{}</td><td>{}</td></tr>"#,
            escape(&engine.keyword),
            escape(&engine.name)
        );
    }
    html.push_str("</tbody></table>");
    html
}

/// A button's name, where it is, and what it does, for the settings page.
fn describe_button(button: Button) -> (&'static str, &'static str, &'static str) {
    match button {
        Button::Back => ("Back", "Left", "Goes back a page."),
        Button::Forward => ("Forward", "Left", "Goes forward a page."),
        Button::Reload => ("Reload", "Left", "Reloads the page, or stops it loading."),
        Button::CloseTab => ("Close tab", "Tabs", "Closes a tab. Shows on the tab under the pointer."),
        Button::BookmarkTab => ("Bookmark", "Active tab", "Bookmarks the page. Shows on the active tab under the pointer."),
        Button::NewTab => ("New tab", "Right", "Opens a new tab."),
        Button::DarkPages => ("Force dark mode", "Right", "Forces dark mode on pages that have no dark look of their own on this site, or stops forcing; remembered for the site. Available only under a dark theme. Its shortcut does the same."),
        Button::AdBlockSite => ("Ad blocking for the site", "Right", "Turns blocking ads and trackers off for the site in front, or on again, and reloads it."),
        Button::Downloads => ("Downloads", "Right", "Opens Downloads. Shows while the list has downloads in it."),
        Button::Bookmarks => ("Bookmarks", "Right", "Opens Bookmarks."),
        Button::History => ("History", "Right", "Opens History."),
    }
}

/// The host of `url`, without a leading "www.".
fn site(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(host)
}

fn table(columns: &[Column], rows: &[Row], empty: &str) -> String {
    let mut html = String::from(
        r#"<table><thead><tr><th class="pick"><input type="checkbox" id="all" aria-label="All"></th>"#,
    );
    for (heading, number) in columns {
        let class = if *number { r#" class="number""# } else { "" };
        let _ = write!(html, "<th{class}>{}</th>", escape(heading));
    }
    html.push_str("</tr></thead><tbody>");
    for row in rows {
        let class = if row.fixed { "fixed" } else { row.class };
        let _ = write!(
            html,
            r#"<tr data-key="{}" class="{class}"><td class="pick"><input type="checkbox" aria-label="Select"{}{}></td>"#,
            escape(&row.key),
            if row.checked { " checked" } else { "" },
            if row.fixed { " disabled" } else { "" },
        );
        for (cell, (_, number)) in row.cells.iter().zip(columns) {
            match cell {
                Cell::Title(title, url) => {
                    let title = if title.is_empty() { url } else { title };
                    let _ = write!(
                        html,
                        r#"<td class="text"><a href="{}">{}</a></td>"#,
                        escape(url),
                        escape(title)
                    );
                }
                Cell::Text(text) => {
                    let _ = write!(html, r#"<td class="text">{}</td>"#, escape(text));
                }
                Cell::Number(number) => {
                    let _ = write!(html, r#"<td class="number">{number}</td>"#);
                }
                Cell::Time(Some(ms)) => {
                    let _ = write!(html, r#"<td data-ms="{ms}"></td>"#);
                }
                Cell::Time(None) => html.push_str("<td></td>"),
                Cell::Field(name, text) => {
                    let class = if *number { "number" } else { "text" };
                    let _ = write!(html, r#"<td class="{class}" data-field="{name}">{}</td>"#, escape(text));
                }
                Cell::File(name, true) => {
                    let _ = write!(html, r#"<td class="text"><a href="" class="file">{}</a></td>"#, escape(name));
                }
                Cell::File(name, false) => {
                    let _ = write!(html, r#"<td class="text">{}</td>"#, escape(name));
                }
            }
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    if rows.is_empty() {
        let _ = write!(html, r#"<p class="empty">{}</p>"#, escape(empty));
    }
    html
}

/// A page titled `title`, with `content`. A table's page has `actions`:
/// the buttons in its header, and its script, which runs after `SELECTION`.
fn page_html(title: &str, content: &str, actions: Option<(&str, &str)>) -> String {
    let title = escape(title);
    let font = font_css();
    let Colors { accent, green, red, gray } = colors();
    let (buttons, script) = match actions {
        Some((buttons, script)) => (buttons, [SELECTION, script].concat()),
        None => ("", String::new()),
    };
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8"><title>{title}</title>
<style>:root {{ font: {font}; --accent: {accent}; --green: {green}; --red: {red}; --gray: {gray}; --muted-text: color-mix(in srgb, CanvasText 64%, Canvas); }}{STYLE}</style></head>
<body>
<header><h1>{title}</h1>{buttons}</header>
{content}
<script>{script}</script>
</body></html>"#
    )
}

const STYLE: &str = r#"
:root { color-scheme: light dark; }
body { margin: 0; }
header { display: flex; align-items: center; gap: 8px; padding: 16px; }
h1 { font-size: 1.4em; font-weight: 600; margin: 0 auto 0 0; }
h2 { font-size: 1em; font-weight: 600; margin: 8px 16px; }
#count { opacity: 0.7; margin-right: 8px; }
button, input { font: inherit; }
/* Pills in the theme's colors, gray unless primary or negative, with the
   text a darker shade of the button's own color. */
/* As tall as a text field, in the same type: the same font, padding and
   border width. */
button {
  --tone: var(--gray);
  padding: 3px 14px;
  border: 1px solid transparent;
  border-radius: 9999px;
  background: var(--tone);
  color: color-mix(in srgb, var(--tone) 30%, black);
  cursor: pointer;
}
button.primary { --tone: var(--green); }
button.negative { --tone: var(--red); }
button:hover:not(:disabled) { background: color-mix(in srgb, var(--tone) 88%, black); }
button:disabled { opacity: 0.4; cursor: default; }
input:not([type]) { padding: 3px 8px; border: 1px solid #8886; border-radius: 6px; background: Field; color: FieldText; width: 100%; box-sizing: border-box; }
td.end { width: 1px; text-align: right; }
.note { padding: 0 16px; color: var(--red); }
.hint { padding: 0 16px; opacity: 0.7; }
td.keys { white-space: normal; }
tr.recording td.keys { color: var(--accent); }
.note:empty { display: none; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: 6px 12px; border-bottom: 1px solid #8883; white-space: nowrap; }
thead th { position: sticky; top: 0; background: Canvas; font-weight: 600; border-bottom-color: #8886; }
td.text { max-width: 30vw; overflow: hidden; text-overflow: ellipsis; }
.number { text-align: right; }
.pick { width: 1px; padding-right: 0; }
tbody tr { cursor: default; }
tbody tr:hover { background: rgb(136 136 136 / 8%); }
tbody tr.selected { background: color-mix(in srgb, var(--accent) 8%, transparent); }
tbody tr.fixed { opacity: 0.7; }
table.off tbody, tr.off { opacity: 0.6; }
td.wrap { white-space: normal; }
/* Settings: a column of groups at most 1024 px wide, set apart by space;
   each table a rounded card, its rows parted by faint lines, settings'
   names in one column across tables and their descriptions toned down. */
.settings header, .settings .group { max-width: 1024px; margin-left: auto; margin-right: auto; padding-left: 24px; padding-right: 24px; box-sizing: border-box; }
.settings header { padding-top: 32px; padding-bottom: 0; }
.settings .group { margin-top: 40px; }
.settings { padding-bottom: 100px; }
.settings h2 { font-size: 1.25em; margin: 0 0 12px; }
.settings h3 { font-size: 1em; font-weight: 600; margin: 28px 0 4px; }
.settings .lead, .settings .hint { margin: 0 0 8px; padding: 0; color: var(--muted-text); }
.settings .note { padding: 0; margin: 8px 0 0; }
.settings table + .hint { margin-top: 10px; }
.settings .empty { padding: 0; margin: 4px 0; color: var(--muted-text); }
.settings table { --line: rgb(136 136 136 / 10%); border-collapse: separate; border-spacing: 0; border: 1px solid rgb(136 136 136 / 22%); border-radius: 12px; overflow: hidden; table-layout: fixed; margin-top: 8px; }
.settings table + table { margin-top: 12px; }
.settings th, .settings td { border-bottom: 1px solid var(--line); padding: 9px 14px; white-space: normal; vertical-align: top; }
.settings tbody tr:last-child td { border-bottom: 0; }
.settings thead th { position: static; background: rgb(136 136 136 / 6%); border-bottom-color: var(--line); font-size: 0.9em; }
.settings th.desc, .settings td.wrap, #buttons td:last-child, .settings td.keys { color: var(--muted-text); }
.settings th.pick, .settings td.pick { width: 20px; padding-right: 0; }
.settings th.name { width: 32%; }
.settings th.keyword { width: 14%; }
.settings th.end, .settings td.end { width: 190px; }
.settings td.text { max-width: none; overflow: visible; }
.settings td:has(> button), .settings td:has(> input:not([type])) { vertical-align: middle; }
#buttons th:nth-child(3) { width: 14%; }
#buttons th:nth-child(2) { width: 32%; }
.settings tbody tr:hover { background: rgb(136 136 136 / 5%); }
.settings .tag { display: inline-block; margin-left: 6px; padding: 0 7px; border-radius: 9999px; font-size: 0.8em; color: var(--muted-text); background: rgb(136 136 136 / 14%); vertical-align: 1px; }
.settings table.engines input:not([type]) { width: 100%; }
/* The keywords, short and many, in three columns rather than 29 rows. */
.settings #keywords thead { display: none; }
.settings #keywords tbody { display: grid; grid-template-columns: repeat(3, 1fr); }
.settings #keywords tr { display: flex; border-bottom: 1px solid var(--line); }
.settings #keywords td { border: 0; }
.settings #keywords td:first-child { width: 4.5em; flex: none; font-weight: 600; }
.settings #keywords td:last-child { color: var(--muted-text); }
a { color: inherit; }
.empty { padding: 0 16px; opacity: 0.7; }
"#;

/// Checking rows (click, Shift+click for a range, or the checkboxes; a
/// `fixed` row's can't be changed). The page's own script follows and
/// defines `changed(n)`, called with the number checked; `picked(rows)`,
/// called with the rows the reader just checked or unchecked; and `KEY`,
/// the parameter `post(action, keys)` names each row's key with.
const SELECTION: &str = r#"
const rows = [...document.querySelectorAll('tbody tr:not(.fixed):not(.toggle):not(.choice):not(.plain)')];
const boxes = rows.map(row => row.querySelector('input'));
const all = document.getElementById('all');
const count = document.getElementById('count');
let anchor = null;
for (const cell of document.querySelectorAll('[data-ms]')) {
  cell.textContent = new Date(Number(cell.dataset.ms)).toLocaleString();
}
const checked = () => rows.filter((row, i) => boxes[i].checked);
const keys = list => list.map(row => row.dataset.key);
const post = (action, keys) =>
  fetch(action + '?' + new URLSearchParams(keys.map(key => [KEY, key])), { method: 'POST' });
function update() {
  const n = checked().length;
  all.checked = n > 0 && n === rows.length;
  all.indeterminate = n > 0 && n < rows.length;
  all.disabled = rows.length === 0;
  changed(n);
}
rows.forEach((row, i) => {
  row.addEventListener('mousedown', event => { if (event.shiftKey) event.preventDefault(); });
  row.addEventListener('click', event => {
    if (event.target.closest('a')) return;
    if (event.target !== boxes[i]) boxes[i].checked = !boxes[i].checked;
    const touched = [i];
    if (event.shiftKey && anchor !== null) {
      const [from, to] = anchor < i ? [anchor, i] : [i, anchor];
      for (let j = from; j <= to; j++) { boxes[j].checked = boxes[i].checked; touched.push(j); }
    }
    anchor = i;
    update();
    picked(touched.map(j => rows[j]));
  });
});
all.addEventListener('change', () => {
  boxes.forEach(box => box.checked = all.checked);
  update();
  picked(rows);
});
"#;

/// History's and bookmarks' buttons.
const LIBRARY_BUTTONS: &str = r#"<span id="count"></span><button class="primary" id="open" disabled>Open</button><button class="negative" id="delete" disabled>Delete</button>"#;

/// Opening or deleting the selected rows (the buttons, Enter, Delete).
const LIBRARY_ACTIONS: &str = r#"
const KEY = 'url';
const open = document.getElementById('open');
const remove = document.getElementById('delete');
function changed(n) {
  rows.forEach((row, i) => row.classList.toggle('selected', boxes[i].checked));
  count.textContent = n ? `${n} of ${rows.length} selected` : `${rows.length} in all`;
  open.disabled = remove.disabled = n === 0;
}
function picked() {}
open.addEventListener('click', () => keys(checked()).forEach(url => window.open(url, '_blank')));
remove.addEventListener('click', async () => {
  await post('delete', keys(checked()));
  location.reload();
});
document.addEventListener('keydown', event => {
  if (event.target.closest('input:not([type=checkbox]), textarea')) return;
  if (event.key === 'Delete' && !remove.disabled) remove.click();
  if (event.key === 'Enter' && !open.disabled) open.click();
});
update();
"#;

const DOWNLOAD_BUTTONS: &str = r#"<span id="count"></span><button class="primary" id="open" disabled>Open</button><button id="show" disabled>Show in folder</button><button class="negative" id="cancel" disabled>Cancel</button><button class="negative" id="remove" disabled>Remove</button><button class="negative" id="clear" disabled>Clear</button>"#;

/// Opening the selected downloads' files, showing them in the file manager
/// (as clicking one does), cancelling them,
/// removing them from the list, or clearing it (but for those going). The
/// page follows their progress, and reloads when one starts or ends.
const DOWNLOAD_ACTIONS: &str = r#"
const KEY = 'id';
const button = id => document.getElementById(id);
const [open, show, cancel, remove, clear] = ['open', 'show', 'cancel', 'remove', 'clear'].map(button);
const going = row => row.classList.contains('going');
const done = row => row.querySelector('a.file') !== null;
function changed(n) {
  const list = checked();
  rows.forEach((row, i) => row.classList.toggle('selected', boxes[i].checked));
  count.textContent = n ? `${n} of ${rows.length} selected` : `${rows.length} in all`;
  open.disabled = show.disabled = !list.some(done);
  cancel.disabled = !list.some(going);
  remove.disabled = n === 0;
  clear.disabled = !rows.some(row => !going(row));
}
function picked() {}
const act = (action, reload) => async () => {
  await post(action, keys(checked()));
  if (reload) location.reload();
};
open.addEventListener('click', act('open', false));
show.addEventListener('click', act('show', false));
cancel.addEventListener('click', act('cancel', false));
remove.addEventListener('click', act('remove', true));
clear.addEventListener('click', act('clear', true));
for (const link of document.querySelectorAll('a.file')) {
  link.addEventListener('click', event => {
    event.preventDefault();
    post('show', [link.closest('tr').dataset.key]);
  });
}
document.addEventListener('keydown', event => {
  if (event.key === 'Delete' && !remove.disabled) remove.click();
  if (event.key === 'Enter' && !open.disabled) open.click();
});
async function follow() {
  try {
    const list = await (await fetch('progress')).json();
    const same = list.length === rows.length
      && list.every((item, i) => item.id === rows[i].dataset.key && item.going === going(rows[i]));
    if (!same) return location.reload();
    list.forEach((item, i) => {
      rows[i].querySelector('[data-field=status]').textContent = item.status;
      rows[i].querySelector('[data-field=size]').textContent = item.size;
    });
  } catch {}
  setTimeout(follow, 1000);
}
update();
setTimeout(follow, 1000);
"#;

const SETTINGS_BUTTONS: &str = r#"<span id="count"></span>"#;

/// A button's checkbox shows or hides it, and a setting's turns it on or
/// off, at once, as does choosing the toolbar's position or how it shows on
/// top of the page. Those choices dim while it isn't on top.
const SETTINGS_ACTIONS: &str = r#"
const KEY = 'key';
function changed(n) {
  count.textContent = `${n + 1} of ${rows.length + 1} buttons shown`;
}
const set = (list, on, off) => fetch('set?' + new URLSearchParams(
  list.map(row => [row.querySelector('input').checked ? on : off, row.dataset.key])), { method: 'POST' });
function picked(list) { set(list, 'show', 'hide'); }
for (const row of document.querySelectorAll('tr.toggle')) {
  const box = row.querySelector('input');
  row.addEventListener('click', event => {
    if (event.target !== box) box.checked = !box.checked;
    set([row], 'on', 'off');
    if (row.dataset.key === 'on-top') {
      document.getElementById('show').classList.toggle('off', !box.checked);
      document.querySelector('tr[data-key="shrink"]').classList.toggle('off', !box.checked);
    }
    if (row.dataset.key === 'keywords') {
      document.getElementById('keywords').classList.toggle('off', !box.checked);
    }
  });
}
const field = id => document.getElementById(id);
const addEngine = async () => {
  const params = new URLSearchParams([
    ['name', field('engine-name').value],
    ['keyword', field('engine-keyword').value],
    ['url', field('engine-url').value],
  ]);
  const answer = await (await fetch('add-engine?' + params, { method: 'POST' })).text();
  if (answer === 'ok') location.reload();
  else field('engine-error').textContent = answer;
};
field('add-engine').addEventListener('click', addEngine);
for (const id of ['engine-name', 'engine-keyword', 'engine-url']) {
  field(id).addEventListener('keydown', event => { if (event.key === 'Enter') addEngine(); });
}
for (const button of document.querySelectorAll('button.remove-engine')) {
  button.addEventListener('click', async () => {
    const keyword = button.closest('tr').dataset.keyword;
    await fetch('remove-engine?' + new URLSearchParams([['keyword', keyword]]), { method: 'POST' });
    location.reload();
  });
}
for (const row of document.querySelectorAll('tr.choice')) {
  if (row.closest('#new-tab')) continue;
  const radio = row.querySelector('input');
  row.addEventListener('click', () => {
    radio.checked = true;
    fetch('set?' + new URLSearchParams([[radio.name, row.dataset.key]]), { method: 'POST' });
  });
}
// What a new tab opens; an address is saved as it's typed and left.
const newTab = async key => {
  const params = new URLSearchParams([['page', key], ['address', field('new-tab-address').value]]);
  const answer = await (await fetch('new-tab?' + params, { method: 'POST' })).text();
  field('new-tab-error').textContent = answer === 'ok' ? '' : answer;
};
for (const row of document.querySelectorAll('#new-tab tr.choice')) {
  const radio = row.querySelector('input');
  row.addEventListener('click', event => {
    if (event.target.id === 'new-tab-address') return;
    radio.checked = true;
    newTab(row.dataset.key);
  });
}
field('new-tab-address').addEventListener('change', () => {
  document.querySelector('#new-tab tr[data-key="address"] input').checked = true;
  newTab('address');
});
// A shortcut's new keys: brwsr leaves them to this page while it takes
// them (keys=record), in GPUI's notation (ctrl-shift-t).
const keysPost = pairs => fetch('keys?' + new URLSearchParams(pairs), { method: 'POST' });
const KEY_NAMES = {
  ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down', PageUp: 'pageup',
  PageDown: 'pagedown', ' ': 'space', Enter: 'enter', Tab: 'tab', Home: 'home', End: 'end',
  Insert: 'insert', Delete: 'delete', Backspace: 'backspace',
};
const keyName = event => {
  if (/^Key[A-Z]$/.test(event.code)) return event.code.slice(3).toLowerCase();
  if (/^Digit[0-9]$/.test(event.code)) return event.code.slice(5);
  if (/^F[0-9]+$/.test(event.key)) return event.key.toLowerCase();
  return KEY_NAMES[event.key] || (event.key.length === 1 ? event.key.toLowerCase() : null);
};
let recording = null;
const stopRecording = async () => {
  if (!recording) return;
  recording.classList.remove('recording');
  recording = null;
  window.removeEventListener('keydown', onKey, true);
  await keysPost([['do', 'record'], ['on', '0']]);
};
const onKey = async event => {
  if (['Control', 'Shift', 'Alt', 'Meta', 'AltGraph'].includes(event.key)) return;
  event.preventDefault();
  event.stopPropagation();
  const row = recording;
  const plain = !event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey;
  if (plain && event.key === 'Escape') return stopRecording();
  let key = '';
  if (!(plain && event.key === 'Backspace')) {
    const name = keyName(event);
    if (!name || name === '-') return;
    key = [event.ctrlKey && 'ctrl', event.altKey && 'alt', event.shiftKey && 'shift', event.metaKey && 'super', name]
      .filter(Boolean).join('-');
  }
  await stopRecording();
  await keysPost([['do', 'set'], ['name', row.dataset.name], ['key', key]]);
  location.reload();
};
for (const button of document.querySelectorAll('button.change-key')) {
  button.addEventListener('click', async event => {
    event.stopPropagation();
    await stopRecording();
    recording = button.closest('tr');
    recording.classList.add('recording');
    recording.querySelector('td.keys').textContent = 'Press the keys…';
    await keysPost([['do', 'record'], ['on', '1']]);
    window.addEventListener('keydown', onKey, true);
  });
}
for (const button of document.querySelectorAll('button.reset-key')) {
  button.addEventListener('click', async () => {
    await keysPost([['do', 'reset'], ['name', button.closest('tr').dataset.name]]);
    location.reload();
  });
}
window.addEventListener('blur', () => { if (recording) location.reload(); });
window.addEventListener('pagehide', () => { if (recording) navigator.sendBeacon('keys?do=record&on=0'); });
// Not taking keys, whatever this tab's page was doing before it loaded.
keysPost([['do', 'record'], ['on', '0']]);
update();
"#;

/// `text` for HTML text and attribute values.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_choice_keys() {
        let html = choices("engine", "engine", false, &[(r#"custom:x"><b>"#, "X", "", true)]);
        assert!(html.contains(r#"data-key="custom:x&quot;&gt;&lt;b&gt;""#), "{html}");
    }

    #[test]
    fn escapes_page_text() {
        assert_eq!(escape(r#"<a href="x">Tom & 'Jerry'</a>"#), "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;");
    }

    #[test]
    fn names_sites() {
        assert_eq!(site("https://www.example.com/a?b"), "example.com");
        assert_eq!(site("http://localhost:3000"), "localhost:3000");
    }

    #[test]
    fn lists_history_newest_first() {
        let mut library = Library::in_memory();
        library.visit("https://a.example/", "A <1>", false);
        library.visit("https://b.example/", "B", false);
        let page = history_page(&library);
        assert!(page.find("b.example").unwrap() < page.find("a.example").unwrap());
        assert!(page.contains("A &lt;1&gt;"));
        assert!(page.contains("<th>Last visited</th>"));
    }
}
