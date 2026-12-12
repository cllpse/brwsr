//! The browser's own pages: brwsr://history and brwsr://bookmarks, tables
//! of what `library.rs` keeps; brwsr://downloads (`downloads.rs`); and
//! brwsr://settings (`settings.rs`). Rows can be selected, several at once,
//! and acted on.
//!
//! A page acts by posting to its own addresses (`delete`, `set`, ...), with
//! the rows' keys as parameters; only the page itself may (the request must
//! come from a frame showing it). Rows open with `window.open`, which the
//! browser turns into tabs.

use crate::{
    downloads::{self, Download, Downloads, Status},
    library::{self, Library},
    settings::{self, Button, Position, Settings, Show, Toggle},
};
use cef::{wrapper::stream_resource_handler::StreamResourceHandler, *};
use std::{borrow::Cow, fmt::Write as _, sync::Mutex};

pub const SCHEME: &str = "brwsr";
pub const HISTORY_URL: &str = "brwsr://history/";
pub const BOOKMARKS_URL: &str = "brwsr://bookmarks/";
pub const DOWNLOADS_URL: &str = "brwsr://downloads/";
pub const SETTINGS_URL: &str = "brwsr://settings/";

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

/// The pages' accent, the toolbar's (the theme's `accent`), as CSS.
static ACCENT: Mutex<Option<String>> = Mutex::new(None);

/// Sets the pages' accent, for the selected rows, to the toolbar's.
pub fn set_accent(accent: gpui_kit::Hsla) {
    let rgba = gpui_kit::Rgba::from(accent);
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    *ACCENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(format!(
        "rgb({} {} {})",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    ));
}

/// The pages' accent: the toolbar's, or else the blue they had before.
fn accent_css() -> String {
    ACCENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .unwrap_or_else(|| "#3d7eff".into())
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
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _scheme_name: Option<&CefString>,
            request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let request = request?;
            let url = url::Url::parse(&CefString::from(&request.url()).to_string()).ok()?;
            let method = CefString::from(&request.method()).to_string();
            let from = frame.map(|frame| CefString::from(&frame.url()).to_string());
            let page = url.host_str().unwrap_or_default().to_string();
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
            let (mime, body) = match (page.as_str(), url.path()) {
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
                    // Turned on: installed at once. It reads the settings.
                    drop(settings);
                    if install {
                        crate::extensions::start();
                    }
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

const SETTINGS_COLUMNS: &[Column] = &[("Button", false), ("Where", false), ("Does", false)];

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
        .history
        .iter()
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
    let content = format!(
        r#"<h2>Toolbar</h2>{}<h2>Position</h2>{}<h2>While displayed on top</h2>{}<h2>Toolbar buttons</h2>{}<h2>Zoom</h2>{}<h2>Start</h2>{}<h2>Extensions</h2>{}"#,
        toggles(settings, &[Toggle::OnTop, Toggle::Shrink]),
        position_choices(settings),
        show_choices(settings),
        table(SETTINGS_COLUMNS, &rows, ""),
        zoom_choices(settings),
        toggles(settings, &[Toggle::RestoreTabs]),
        toggles(settings, &[Toggle::ProtonPass]),
    );
    page_html("Settings", &content, Some((SETTINGS_BUTTONS, SETTINGS_ACTIONS)))
}

/// Settings other than buttons, a row each, checked where on. Rows are
/// classed `toggle`, apart from the buttons' selection.
fn toggles(settings: &Settings, list: &[Toggle]) -> String {
    let mut html = String::from(
        r#"<table><thead><tr><th class="pick"></th><th>Setting</th><th>Does</th></tr></thead><tbody>"#,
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
                "Installs Proton Pass from the Chrome Web Store, for password autofill, and keeps it up to date. Off by default; turned off, it's removed. Takes effect when brwsr starts again.",
            ),
            Toggle::RestoreTabs => (
                "Continue where you left off",
                "Opens the tabs that were open when brwsr last closed as it starts. Off, Ctrl+Shift+T opens them, once the tabs closed since it started are reopened.",
            ),
        };
        let _ = write!(
            html,
            r#"<tr data-key="{}" class="toggle{}"><td class="pick"><input type="checkbox" aria-label="On"{}></td><td>{}</td><td class="wrap">{}</td></tr>"#,
            toggle.key(),
            // Only on top: dimmed while it isn't, as "While displayed on top".
            if toggle == Toggle::Shrink && !settings.is_on(Toggle::OnTop) { " off" } else { "" },
            if settings.is_on(toggle) { " checked" } else { "" },
            escape(name),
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
        r#"<table id="{id}" class="choices{off}"><thead><tr><th class="pick"></th><th>Setting</th><th>Does</th></tr></thead><tbody>"#,
    );
    for &(key, label, does, chosen) in rows {
        let _ = write!(
            html,
            r#"<tr data-key="{key}" class="choice"><td class="pick"><input type="radio" name="{name}" aria-label="Chosen"{}></td><td>{}</td><td class="wrap">{}</td></tr>"#,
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
                settings::DEFAULT_ZOOM => "Pages open at this size unless set. Takes effect when brwsr starts again.",
                _ => "Takes effect when brwsr starts again.",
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

/// A button's name, where it is, and what it does, for the settings page.
fn describe_button(button: Button) -> (&'static str, &'static str, &'static str) {
    match button {
        Button::Back => ("Back", "Left", "Goes back a page."),
        Button::Forward => ("Forward", "Left", "Goes forward a page."),
        Button::Reload => ("Reload", "Left", "Reloads the page, or stops it loading."),
        Button::CloseTab => ("Close tab", "Tabs", "Closes a tab. Shows on the tab under the pointer."),
        Button::BookmarkTab => ("Bookmark", "Active tab", "Bookmarks the page. Shows on the active tab under the pointer."),
        Button::NewTab => ("New tab", "Right", "Opens a new tab."),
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
    let accent = accent_css();
    let (buttons, script) = match actions {
        Some((buttons, script)) => (buttons, [SELECTION, script].concat()),
        None => ("", String::new()),
    };
    format!(
        r#"<!doctype html>
<html><head><meta charset="utf-8"><title>{title}</title>
<style>:root {{ font: {font}; --accent: {accent}; }}{STYLE}</style></head>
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
button { padding: 4px 12px; }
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
a { color: inherit; }
.empty { padding: 0 16px; opacity: 0.7; }
"#;

/// Checking rows (click, Shift+click for a range, or the checkboxes; a
/// `fixed` row's can't be changed). The page's own script follows and
/// defines `changed(n)`, called with the number checked; `picked(rows)`,
/// called with the rows the reader just checked or unchecked; and `KEY`,
/// the parameter `post(action, keys)` names each row's key with.
const SELECTION: &str = r#"
const rows = [...document.querySelectorAll('tbody tr:not(.fixed):not(.toggle):not(.choice)')];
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
const LIBRARY_BUTTONS: &str = r#"<span id="count"></span><button id="open" disabled>Open</button><button id="delete" disabled>Delete</button>"#;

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

const DOWNLOAD_BUTTONS: &str = r#"<span id="count"></span><button id="open" disabled>Open</button><button id="show" disabled>Show in folder</button><button id="cancel" disabled>Cancel</button><button id="remove" disabled>Remove</button><button id="clear" disabled>Clear</button>"#;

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
  });
}
for (const row of document.querySelectorAll('tr.choice')) {
  const radio = row.querySelector('input');
  row.addEventListener('click', () => {
    radio.checked = true;
    fetch('set?' + new URLSearchParams([[radio.name, row.dataset.key]]), { method: 'POST' });
  });
}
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
