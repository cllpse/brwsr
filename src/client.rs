//! CEF side of a web view: the handlers for one browser, and the state the
//! GPUI view (`webview.rs`) keeps from what they report.
//!
//! The handlers run on CEF's own UI thread (see `cef_app.rs`). They send what
//! they learn to GPUI's main thread through an inbox, as changes to the
//! browser's `State`, which lives there; GPUI applies them in order and
//! then lets the views look (see `start_inbox`). Only whether the page may
//! have focus, and its frame rate, which the handlers set as frames come,
//! are shared directly (`Shared`).

use cef::{rc::Rc as _, *};
use futures::{StreamExt as _, channel::mpsc};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc as StdRc, Weak},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering},
    },
};

/// Browsers created and not yet closed; shutdown waits for this to reach 0.
pub static OPEN_BROWSERS: AtomicUsize = AtomicUsize::new(0);

/// A change to one browser's state (by its id), from CEF's thread.
type Update = (usize, Box<dyn FnOnce(&mut State) + Send>);

/// Where handlers send their changes; see `start_inbox`.
static INBOX: OnceLock<mpsc::UnboundedSender<Update>> = OnceLock::new();

/// Ids for browsers' states, and the states by id (on GPUI's thread).
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
thread_local! {
    static STATES: RefCell<HashMap<usize, Weak<RefCell<State>>>> = RefCell::default();
}

/// Which colors pages prefer: 0 as Chromium says, 1 light, 2 dark. See
/// `set_color_scheme`.
static COLOR_SCHEME: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// The open browsers, on CEF's thread, to tell when the theme or the
    /// toolbar's place changes.
    static BROWSERS: RefCell<Vec<Browser>> = const { RefCell::new(Vec::new()) };
    /// Popups allowed and not yet made, on CEF's thread: the opener's
    /// browser id and CEF's popup id, to the popup's state id. CEF names
    /// only the first two if it gives up (`on_before_popup_aborted`).
    static POPUPS: RefCell<HashMap<(i32, i32), usize>> = RefCell::default();
}

/// The toolbar's band for the dodge script (see `floating.rs`): the share of
/// the width it leaves each side, and its distance from the bottom and
/// height in device pixels; `None` while the toolbar doesn't dodge.
static DODGE: Mutex<Option<[f32; 3]>> = Mutex::new(None);

/// The room pages make at their top for the toolbar floating there (see
/// `top.rs`): from the window's top edge to just below the toolbar, in
/// device pixels, and the share of the width the toolbar leaves each side;
/// `None` while it doesn't float there.
static ROOM: Mutex<Option<[f32; 2]>> = Mutex::new(None);

/// Has pages' main frames look for what they keep under the toolbar's band
/// (`side`, `bottom`, `height`, see `floating::dodge_script`), or, with
/// `None`, stop looking.
pub fn set_dodge(band: Option<[f32; 3]>) {
    let Ok(mut dodge) = DODGE.lock() else { return };
    if *dodge == band {
        return;
    }
    *dodge = band;
    drop(dodge);
    crate::cef_app::post_to_ui_thread(move || {
        BROWSERS.with_borrow(|browsers| {
            for browser in browsers {
                if let Some(frame) = browser.main_frame() {
                    run_dodge_script(&frame, band);
                }
            }
        });
    });
}

/// Has DevTools, loading in `frame`, show its own menus (Edit as HTML, Copy
/// selector, ...) in its page, as it does when hosted in a tab: it asks
/// Chromium for native ones, which CEF can't show in the window brwsr embeds
/// pages in (right-clicks made no popup surface), and brwsr's menu has none
/// of their items. DevTools takes the right-click, so brwsr's menu doesn't
/// show over them. Pages don't run it.
fn dev_tools_menus(url: &str) -> Option<&'static str> {
    // By its full address: a script run this way has no base address.
    is_dev_tools(url).then_some(
        "import('devtools://devtools/bundled/ui/legacy/legacy.js').then(UI => { UI.ContextMenu.ContextMenu.useSoftMenu = true; })",
    )
}

/// Starts the dodge script in `frame`, or moves its band; with `None`, ends
/// it.
fn run_dodge_script(frame: &Frame, band: Option<[f32; 3]>) {
    let url = CefString::from(&frame.url()).to_string();
    if let Some(script) = dodge_script(&url, band) {
        frame.execute_java_script(Some(&script.as_str().into()), Some(&url.as_str().into()), 0);
    }
}

/// The script that starts the dodge script in a page at `url`, or moves its
/// band, or with `None` ends it. For pages on the web only, as the sound
/// watcher.
fn dodge_script(url: &str, band: Option<[f32; 3]>) -> Option<String> {
    if !(url.starts_with("http:") || url.starts_with("https:") || url.starts_with("file:")) {
        return None;
    }
    Some(match band {
        Some([side, bottom, height]) => crate::floating::dodge_script(side, bottom, height),
        None => crate::floating::stop_script(),
    })
}

/// Has pages' main frames make room at their top for the toolbar (`room`
/// and `side`, see `top::room_script`), or, with `None`, give it back.
pub fn set_room(room: Option<[f32; 2]>) {
    let Ok(mut kept) = ROOM.lock() else { return };
    if *kept == room {
        return;
    }
    *kept = room;
    drop(kept);
    crate::cef_app::post_to_ui_thread(move || {
        BROWSERS.with_borrow(|browsers| {
            for browser in browsers {
                if let Some(frame) = browser.main_frame() {
                    run_room_script(&frame, room);
                }
            }
        });
    });
}

/// Starts the room script in `frame`, or changes its room; with `None`,
/// gives the page its own layout back. For pages on the web and brwsr's
/// own, which would start under the toolbar too.
fn run_room_script(frame: &Frame, room: Option<[f32; 2]>) {
    let url = CefString::from(&frame.url()).to_string();
    if let Some(script) = room_script(&url, room) {
        frame.execute_java_script(Some(&script.as_str().into()), Some(&url.as_str().into()), 0);
    }
}

fn room_script(url: &str, room: Option<[f32; 2]>) -> Option<String> {
    if !["http:", "https:", "file:", "brwsr:"].iter().any(|scheme| url.starts_with(scheme)) {
        return None;
    }
    Some(match room {
        Some([room, side]) => crate::top::room_script(room, side),
        None => crate::top::stop_script(),
    })
}

/// The scripts brwsr runs in a frame that starts loading, run as one: each
/// on its own was a message to the frame's renderer, and a script for it to
/// compile, up to seven per main frame and four per ad or embed frame. In
/// a block each, so one that throws doesn't stop the rest.
#[derive(Default)]
struct LoadScripts(String);

impl LoadScripts {
    fn add(&mut self, script: Option<impl AsRef<str>>) {
        if let Some(script) = script {
            self.0.push_str("try {\n");
            self.0.push_str(script.as_ref());
            self.0.push_str("\n} catch (_) {}\n");
        }
    }

    fn run(self, frame: &Frame, url: &str) {
        if !self.0.is_empty() {
            frame.execute_java_script(Some(&self.0.as_str().into()), Some(&url.into()), 0);
        }
    }
}

/// Tells pages whether to prefer dark colors (`prefers-color-scheme`):
/// `Some(dark)` as the Omarchy theme is, `None` to leave it to Chromium.
///
/// Chromium doesn't follow the desktop here: under a dark theme, with
/// GNOME's `color-scheme` and the settings portal at `prefer-dark` (as
/// `omarchy theme set` leaves them), pages saw light; its desktop
/// integration doesn't run with CEF on its own thread (as with the overlay
/// scrollbars in `cef_app.rs`). CEF's `SetChromeColorScheme` didn't reach
/// the pages either (tried with pages drawn off screen, before 0.15). So each browser emulates the media
/// feature, as DevTools does, which reached a cross-site frame and lasted
/// across reloads and cross-site navigations.
pub fn set_color_scheme(dark: Option<bool>) {
    let scheme = match dark {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    if COLOR_SCHEME.swap(scheme, Ordering::SeqCst) != scheme {
        crate::cef_app::post_to_ui_thread(|| {
            BROWSERS.with_borrow(|browsers| browsers.iter().for_each(emulate_color_scheme));
        });
        // Forced dark mode follows a dark theme (see dark.rs).
        crate::dark::follow_settings();
    }
}

/// Whether the theme is dark, as last set.
pub fn theme_is_dark() -> bool {
    COLOR_SCHEME.load(Ordering::SeqCst) == 2
}

/// Darkens pages without a dark look of their own, or stops, in every
/// tab, as each tab's site now says (see `dark.rs`).
pub fn apply_auto_dark() {
    crate::cef_app::post_to_ui_thread(|| {
        BROWSERS.with_borrow(|browsers| browsers.iter().for_each(emulate_auto_dark));
    });
}

/// Has `browser`'s pages darkened as its site says, or stopped. On
/// CEF's thread.
fn emulate_auto_dark(browser: &Browser) {
    let on = browser.main_frame().is_some_and(|frame| {
        let url = CefString::from(&frame.url()).to_string();
        crate::dark::on_for_host(host_of(&url).as_deref())
    });
    emulate_auto_dark_for(browser, on);
}

/// Has `browser`'s pages darkened (`on`), or stopped, with no time
/// spent looking up its site. On CEF's thread.
fn emulate_auto_dark_for(browser: &Browser, on: bool) {
    let message = format!(
        r#"{{"id":2,"method":"Emulation.setAutoDarkModeOverride","params":{{"enabled":{on}}}}}"#
    );
    if let Some(host) = browser.host() {
        host.send_dev_tools_message(Some(message.as_bytes()));
    }
}

/// Has `browser`'s pages prefer the colors `COLOR_SCHEME` says. On CEF's
/// thread.
fn emulate_color_scheme(browser: &Browser) {
    let value = match COLOR_SCHEME.load(Ordering::SeqCst) {
        1 => "light",
        2 => "dark",
        _ => "",
    };
    let message = format!(
        r#"{{"id":1,"method":"Emulation.setEmulatedMedia","params":{{"features":[{{"name":"prefers-color-scheme","value":"{value}"}}]}}}}"#
    );
    if let Some(host) = browser.host() {
        host.send_dev_tools_message(Some(message.as_bytes()));
    }
}

/// Applies the handlers' changes on GPUI's main thread as they come, then
/// calls `after` so views can pick them up. Call before creating browsers.
pub fn start_inbox(after: fn(&[usize], &mut gpui_kit::App), cx: &mut gpui_kit::App) {
    let (sender, mut receiver) = mpsc::unbounded::<Update>();
    INBOX.set(sender).expect("the inbox starts once");
    // The states a batch changed, for `after`.
    let mut changed = Vec::new();
    let apply = |(id, change): Update, changed: &mut Vec<usize>| {
        let state = STATES.with_borrow(|states| states.get(&id).and_then(Weak::upgrade));
        if let Some(state) = state {
            change(&mut state.borrow_mut());
        }
        if !changed.contains(&id) {
            changed.push(id);
        }
    };
    cx.spawn(async move |cx| {
        while let Some(first) = receiver.next().await {
            {
                let _inbox = crate::perf::time(crate::perf::Section::Inbox);
                apply(first, &mut changed);
                while let Ok(update) = receiver.try_recv() {
                    apply(update, &mut changed);
                }
            }
            let _flush = crate::perf::time(crate::perf::Section::Flush);
            cx.update(|cx| after(&changed, cx));
            changed.clear();
        }
    })
    .detach();
}

/// Sends a change to the state with `id`, for GPUI's thread.
fn send(id: usize, change: impl FnOnce(&mut State) + Send + 'static) {
    if let Some(inbox) = INBOX.get() {
        let _ = inbox.unbounded_send((id, Box::new(change)));
    }
}

/// What CEF's thread and GPUI's share directly: whether the page may have
/// focus. Also, for CEF's handlers alone, whether a page has loaded.
#[derive(Default)]
pub struct Shared {
    /// The view has GPUI's focus in the active window (see `FocusHandlerImpl`).
    pub focused: AtomicBool,
    /// A page has started loading in the main frame (`on_load_start`), so
    /// the tab isn't one opened just for a download. CEF's own
    /// `has_document` won't do: it turns false at every navigation the main
    /// frame commits, `history.pushState` among them, until a new document
    /// loads, so an app that changes its address that way (Google Photos)
    /// seemed to have none, and its tab closed on its next download.
    pub loaded: AtomicBool,
    /// Chromium has put a frame of the page on screen, which `State::drawn`
    /// then learns of, once.
    pub drawn: AtomicBool,
}

/// What a right-click in the page was on, for the view's own menu.
pub struct ContextMenuRequest {
    /// Where, in DIPs from the view's top-left corner.
    pub position: (i32, i32),
    /// The selected text, if any.
    pub selection: String,
    /// The link clicked, if any.
    pub link: Option<String>,
    /// What the editable field clicked allows, if it was one: Chromium's
    /// `CM_EDITFLAG_*` bits.
    pub editing: Option<u32>,
    /// The frame clicked in, which has the selection.
    pub frame: Option<Frame>,
}

/// A browser's state, kept on GPUI's thread from what its CEF handlers report.
#[derive(Default)]
pub struct State {
    /// Identifies the browser's changes in the inbox.
    pub id: usize,
    /// What CEF's thread reads directly.
    pub shared: Arc<Shared>,
    /// The view's size in DIPs, where the first page is placed before the
    /// view is laid out (see `create_browser`).
    pub view_size: (i32, i32),
    /// Window position of the view's top-left corner, for the context menu.
    pub origin: (f32, f32),

    /// Chromium has put a frame of the page on screen. Until then, nothing
    /// is under the page's subsurface but the window, which is transparent
    /// there, so the view shows white, as a page does before it paints.
    pub drawn: bool,

    pub url: Arc<str>,
    pub title: String,
    /// Where the page's favicon is, as the page last said.
    pub favicon_url: Option<String>,
    /// The newest favicon downloaded from `favicon_url`. Until the page's
    /// own arrives, an earlier page's on the same site (so going from page
    /// to page there doesn't flash the dotted circle).
    pub favicon: Option<Favicon>,
    /// The host of the page the main frame shows. Not `url`'s: that's set to
    /// a typed address before it loads.
    pub page_host: Option<Arc<str>>,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,

    /// Links Ctrl+Shift+clicked, and windows the page opened that CEF
    /// couldn't be given a browser for: tabs that come to the front.
    pub open_requests: Vec<String>,
    /// Windows the page opened (`window.open`, `target=_blank`), each with a
    /// browser CEF makes from this one (see `on_before_popup`), waiting for
    /// a tab: their states, already receiving that browser's changes.
    pub popups: Vec<SharedState>,
    /// A popup's browser, once CEF has made it, for the view to take.
    pub created: Option<Browser>,
    /// The page asked for files to upload, or where to save one (see
    /// `DialogHandlerImpl`).
    pub file_dialog: Option<FileDialog>,
    /// The view closed the browser (`WebView::close`): its closing is ours,
    /// not the page's.
    pub closing: bool,
    /// The page closed its browser itself (`window.close()`), or CEF gave up
    /// on making the popup: the tab has nothing left to show.
    pub closed: bool,
    /// Links Ctrl+clicked or middle-clicked: tabs that open behind.
    pub link_requests: Vec<String>,
    /// The page was right-clicked: the menu to show.
    pub context_menu: Option<ContextMenuRequest>,
    /// Something above changed since the view last looked.
    pub changed: bool,
    /// The page's frames that are playing sound (see `audio.rs`).
    pub audible: crate::audio::Audible,
    /// The page's frames playing a video that keeps the display awake (see
    /// `video.rs`).
    pub video: crate::video::Playing,
    /// How far up from the page's bottom edge what it keeps there under the
    /// toolbar reaches, in device pixels, as the dodge script last reported
    /// (see `floating.rs`).
    pub lift: f32,
    /// The page entered (`true`) or left its fullscreen (the Fullscreen API)
    /// since the view last looked.
    pub fullscreen_request: Option<bool>,
    /// The embedded page took focus (see embed.rs).
    pub focus_request: bool,
    /// Where the embedded browser was placed, in DIPs (see embed.rs).
    pub embed_bounds: (i32, i32, i32, i32),
    /// The display's frame rate, which Chromium draws the page at, for the
    /// performance log.
    pub display_rate: i32,
    /// The tab was opened for what turned out to be a download, and shows
    /// nothing: it closes, as in Chrome.
    pub close_request: bool,
    /// The tooltip under the pointer, as the page last said; empty for none.
    pub tooltip: String,
}

impl State {
    /// A new browser's state, registered for its handlers' changes.
    pub fn new() -> SharedState {
        Self::adopt(NEXT_ID.fetch_add(1, Ordering::Relaxed), Arc::default())
    }

    /// The state of a browser whose handlers already report as `id`, with
    /// `shared`: a popup's, made on CEF's thread (see `on_before_popup`).
    fn adopt(id: usize, shared: Arc<Shared>) -> SharedState {
        let mut state = State::default();
        state.id = id;
        state.shared = shared;
        let state = StdRc::new(RefCell::new(state));
        STATES.with_borrow_mut(|states| states.insert(id, StdRc::downgrade(&state)));
        state
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = STATES.try_with(|states| states.borrow_mut().remove(&self.id));
        // A popup's browser no view took (its opener's tab closed first)
        // would stay open, unseen, and hold up shutdown.
        if let Some(browser) = self.created.take()
            && let Some(host) = browser.host()
        {
            host.close_browser(1);
        }
    }
}

pub type SharedState = StdRc<RefCell<State>>;

/// A decoded favicon: straight-alpha BGRA pixels (what GPUI images use),
/// and where they came from.
pub struct Favicon {
    pub url: String,
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What every handler of one browser holds: where its changes go, and what
/// it reads directly.
#[derive(Clone)]
struct Handlers {
    id: usize,
    shared: Arc<Shared>,
}

impl Handlers {
    /// Sends a change to the browser's state, for GPUI's thread.
    fn send(&self, change: impl FnOnce(&mut State) + Send + 'static) {
        send(self.id, change);
    }

    /// Sends a change the view shows (`changed`).
    fn update(&self, change: impl FnOnce(&mut State) + Send + 'static) {
        self.send(|state| {
            change(state);
            state.changed = true;
        });
    }
}

wrap_display_handler! {
    struct DisplayHandlerImpl {
        handlers: Handlers,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if let Some(frame) = frame && frame.is_main() != 0 {
                // A new site: its dark pages choice applies, not the
                // last site's (see dark.rs).
                if let Some(browser) = _browser.as_deref() {
                    let url = url.map(|url| url.to_string()).unwrap_or_default();
                    emulate_auto_dark_for(browser, crate::dark::on_for_host(host_of(&url).as_deref()));
                }
                let url = url.map(|url| url.to_string()).unwrap_or_default();
                self.handlers.update(move |state| {
                    // A different site: its favicon (if any) is announced
                    // anew, and the last one's doesn't stay meanwhile.
                    let host = host_of(&url).map(Arc::from);
                    if host != state.page_host {
                        state.favicon_url = None;
                        state.favicon = None;
                        state.page_host = host;
                    }
                    state.url = Arc::from(url);
                });
            }
        }

        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            // The ad blocker's, the sound and video watchers' and the
            // toolbar's dodge page scripts talk through the console.
            let (Some(browser), Some(message)) = (browser, message) else {
                return 0;
            };
            let message = message.to_string();
            if let Some(lift) = crate::floating::report(&message) {
                self.handlers.update(move |state| state.lift = lift);
                return 1;
            }
            if let Some(report) = crate::audio::report(&message) {
                self.handlers.send(move |state| {
                    let was = (state.audible.any(), state.video.any());
                    state.audible.set(report.frame.clone(), report.audible);
                    state.video.set(report.frame, report.video);
                    state.changed |= was != (state.audible.any(), state.video.any());
                });
                return 1;
            }
            crate::adblock::on_console_message(browser, &message) as _
        }

        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: ::std::os::raw::c_int) {
            // Off-screen, CEF only resizes the content: the window goes
            // fullscreen in the browser (see `Browser::on_webview_event`).
            self.handlers.update(move |state| state.fullscreen_request = Some(fullscreen != 0));
        }

        // Chromium leaves a page's tooltip to the embedder: the window shows
        // it (see `browser::render_tooltip`).
        fn on_tooltip(&self, _browser: Option<&mut Browser>, text: Option<&mut CefString>) -> ::std::os::raw::c_int {
            let text = text.map(|text| text.to_string()).unwrap_or_default();
            self.handlers.update(move |state| state.tooltip = text);
            1
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(|title| title.to_string()).unwrap_or_default();
            self.handlers.update(move |state| state.title = title);
        }

        fn on_favicon_urlchange(
            &self,
            browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            let Some(url) = icon_urls.and_then(first_string) else {
                return;
            };
            let announced = url.clone();
            self.handlers.update(move |state| state.favicon_url = Some(announced));
            // Chromium fetches it (with the page's cookies and cache) and
            // decodes it, .ico included.
            if let Some(host) = browser.and_then(|browser| browser.host()) {
                let mut callback = FaviconCallback::new(self.handlers.clone());
                host.download_image(Some(&url.as_str().into()), 1, 64, 0, Some(&mut callback));
            }
        }

    }
}

wrap_download_image_callback! {
    struct FaviconCallback {
        handlers: Handlers,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(
            &self,
            image_url: Option<&CefString>,
            _http_status_code: ::std::os::raw::c_int,
            image: Option<&mut Image>,
        ) {
            let Some(url) = image_url.map(|url| url.to_string()) else {
                return;
            };
            let favicon = image.and_then(|image| {
                let (mut width, mut height) = (0, 0);
                let bitmap = image.as_bitmap(
                    1.,
                    ColorType::BGRA_8888,
                    AlphaType::POSTMULTIPLIED,
                    Some(&mut width),
                    Some(&mut height),
                )?;
                let mut bgra = vec![0; bitmap.size()];
                bitmap.data(Some(&mut bgra), 0);
                (width > 0 && height > 0 && bgra.len() == width as usize * height as usize * 4)
                    .then_some(Favicon {
                        url: url.clone(),
                        bgra,
                        width: width as u32,
                        height: height as u32,
                    })
            });
            self.handlers.update(move |state| {
                // Ignore a download that a newer favicon replaced.
                if state.favicon_url.as_ref() == Some(&url) {
                    state.favicon = favicon;
                }
            });
        }
    }
}

wrap_load_handler! {
    struct LoadHandlerImpl {
        handlers: Handlers,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if let Some(frame) = frame {
                let url = CefString::from(&frame.url()).to_string();
                let main = frame.is_main() != 0;
                let mut scripts = LoadScripts::default();
                scripts.add(crate::adblock::load_script(frame, &url));
                scripts.add(crate::privacy::load_script());
                scripts.add(crate::audio::load_script(frame, &url));
                if main {
                    // Its site's dark pages choice, as the override
                    // lasts across navigations (see dark.rs).
                    if let Some(browser) = browser.as_deref() {
                        emulate_auto_dark_for(browser, crate::dark::on_for_host(host_of(&url).as_deref()));
                    }
                    self.handlers.shared.loaded.store(true, Ordering::Relaxed);
                    let dodge = DODGE.lock().ok().and_then(|dodge| *dodge);
                    scripts.add(dodge.and_then(|band| dodge_script(&url, Some(band))));
                    let room = ROOM.lock().ok().and_then(|room| *room);
                    scripts.add(room.and_then(|room| room_script(&url, Some(room))));
                    scripts.add(dev_tools_menus(&url));
                }
                scripts.run(frame, &url);
                let id = CefString::from(&frame.identifier()).to_string();
                if crate::perf::enabled() && let Some(browser) = browser.as_deref() {
                    let tab_host = if main {
                        host_of(&url)
                    } else {
                        browser.main_frame().and_then(|frame| host_of(&CefString::from(&frame.url()).to_string()))
                    };
                    crate::perf::renderer_document(browser.identifier(), &id, main, tab_host, host_of(&url));
                }
                self.handlers.send(move |state| {
                    let was = (state.audible.any(), state.video.any());
                    state.audible.loading(&id, main);
                    state.video.loading(&id, main);
                    state.changed |= was != (state.audible.any(), state.video.any());
                    // A new document keeps nothing under the toolbar yet.
                    if main && state.lift > 0. {
                        state.lift = 0.;
                        state.changed = true;
                    }
                });
            }
        }

        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            // The color under the page again: a new document goes back to
            // the one the browser was created with, not the override's, so
            // a tab made before the theme changed lost it on every load.
            // Sent as loading starts, it didn't hold (the old document's
            // still in front then); as loading ends it does (both seen on
            // screen, 2026-12-15). Until then such a tab's page shows the
            // old color, where it sets none of its own.
            if is_loading == 0 && let Some(browser) = _browser.as_deref() {
                emulate_background(browser);
            }
            self.handlers.update(move |state| {
                state.loading = is_loading != 0;
                state.can_go_back = can_go_back != 0;
                state.can_go_forward = can_go_forward != 0;
            });
        }
    }
}

wrap_life_span_handler! {
    struct LifeSpanHandlerImpl {
        handlers: Handlers,
    }

    impl LifeSpanHandler {
        // New windows become tabs, each with a browser CEF makes from the
        // page's: the page keeps the window `window.open` returns, and the
        // new one its `window.opener`. Sign-in windows depend on both:
        // claude.ai's "Continue with Google" opens two, which post the
        // result back to the page and close. Cancelled and reopened as
        // ordinary tabs, as before, they got `null` and had no opener.
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            window_info: Option<&mut WindowInfo>,
            client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let url = target_url.map(|url| url.to_string()).unwrap_or_default();
            let (Some(browser), Some(window_info), Some(client), Some(settings)) =
                (browser, window_info, client, settings)
            else {
                // Nothing to make the browser with: an ordinary tab, and no
                // popup.
                if !url.is_empty() {
                    self.handlers.update(move |state| state.open_requests.push(url));
                }
                return 1;
            };
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let shared = Arc::new(Shared::default());
            // Windowed, where the page is, in the window's surface: the
            // surface is set past what the cef crate copies (see
            // `embed::adapt`).
            let (x, y, width, height) =
                crate::embed::placed().map_or((0, 0, 800, 600), |placed| placed.dips);
            window_info.windowless_rendering_enabled = 0;
            window_info.shared_texture_enabled = 0;
            window_info.bounds = Rect { x, y, width, height };
            window_info.runtime_style = RuntimeStyle::ALLOY;
            settings.background_color = background_color();
            *client = Some(new_client(Handlers {
                id,
                shared: shared.clone(),
            }));
            POPUPS.with_borrow_mut(|popups| popups.insert((browser.identifier(), popup_id), id));
            // Before any of the popup's own changes in the inbox, so its
            // state is there for them.
            self.handlers.update(move |state| {
                let popup = State::adopt(id, shared);
                popup.borrow_mut().url = Arc::from(url);
                state.popups.push(popup);
            });
            0
        }

        // The popup's tab closes again.
        fn on_before_popup_aborted(
            &self,
            browser: Option<&mut Browser>,
            popup_id: ::std::os::raw::c_int,
        ) {
            let Some(browser) = browser else { return };
            if let Some(id) =
                POPUPS.with_borrow_mut(|popups| popups.remove(&(browser.identifier(), popup_id)))
            {
                send(id, |state| state.closed = true);
            }
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            OPEN_BROWSERS.fetch_add(1, Ordering::SeqCst);
            if let Some(browser) = browser {
                emulate_color_scheme(browser);
                // Created with it already, unless the theme changed meanwhile.
                emulate_background(browser);
                emulate_auto_dark(browser);
                BROWSERS.with_borrow_mut(|browsers| browsers.push(browser.clone()));
                let id = self.handlers.id;
                POPUPS.with_borrow_mut(|popups| popups.retain(|_, popup| *popup != id));
                // A popup's view takes it; others have theirs already.
                let browser = browser.clone();
                self.handlers.send(move |state| state.created = Some(browser));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            OPEN_BROWSERS.fetch_sub(1, Ordering::SeqCst);
            if let Some(browser) = browser {
                let id = browser.identifier();
                BROWSERS.with_borrow_mut(|browsers| browsers.retain(|open| open.identifier() != id));
            }
            // The page closed itself (`window.close()`, as a sign-in popup
            // does when done): its tab goes too.
            self.handlers.send(|state| {
                if !state.closing {
                    state.closed = true;
                }
            });
        }
    }
}

wrap_context_menu_handler! {
    struct ContextMenuHandlerImpl {
        handlers: Handlers,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            // The view shows brwsr's own menu instead of Chromium's.
            if let Some(model) = model {
                model.clear();
            }
            let Some(params) = params else { return };
            let text = |value: CefStringUserfree| CefString::from(&value).to_string();
            let request = ContextMenuRequest {
                position: (params.xcoord(), params.ycoord()),
                selection: text(params.selection_text()),
                link: Some(text(params.link_url())).filter(|url| !url.is_empty()),
                editing: (params.is_editable() != 0).then(|| params.edit_state_flags().as_ref().0),
                frame: frame.map(|frame| frame.clone()),
            };
            self.handlers.update(move |state| state.context_menu = Some(request));
        }
    }
}

wrap_request_handler! {
    struct RequestHandlerImpl {
        handlers: Handlers,
    }

    impl RequestHandler {
        // Links clicked to open elsewhere become tabs, and the page stays.
        // Requests themselves aren't handled here: the ad blocker checks them
        // through the request context (see adblock.rs).
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(url) = target_url.map(|url| url.to_string()).filter(|url| !url.is_empty())
            else {
                return 0;
            };
            if target_disposition == WindowOpenDisposition::NEW_BACKGROUND_TAB {
                self.handlers.update(move |state| state.link_requests.push(url));
            } else if target_disposition == WindowOpenDisposition::NEW_FOREGROUND_TAB {
                self.handlers.update(move |state| state.open_requests.push(url));
            } else {
                return 0;
            }
            1
        }
    }
}

wrap_download_handler! {
    struct DownloadHandlerImpl {
        handlers: Handlers,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else {
                return 0;
            };
            let url = CefString::from(&item.url()).to_string();
            let name = suggested_name.map(CefString::to_string).unwrap_or_default();
            let browser_id = browser.as_deref().map(|browser| browser.identifier());
            let path = crate::downloads::lock().start(item.id(), browser_id, &url, &name);
            // Saved there without asking.
            callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
            // A tab opened for what turned out to be a download shows
            // nothing, and closes, as in Chrome.
            if browser.is_some() && !self.handlers.shared.loaded.load(Ordering::Relaxed) {
                self.handlers.send(|state| state.close_request = true);
            }
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            if let Some(item) = download_item {
                crate::downloads::updated(item, callback.as_deref());
            }
        }
    }
}

/// A page's request for files, for the view to ask the desktop's file chooser.
pub struct FileDialog {
    /// Where to save a file, rather than files to open.
    pub save: bool,
    /// Folders, rather than files.
    pub folder: bool,
    pub multiple: bool,
    pub title: String,
    /// The file name, or folder, the page suggests.
    pub default_path: String,
    /// Takes the paths chosen, or none if cancelled.
    pub callback: FileDialogCallback,
}

impl FileDialog {
    /// Hands the paths chosen to the page; none cancels.
    pub fn answer(self, paths: Option<Vec<std::path::PathBuf>>) {
        match paths.filter(|paths| !paths.is_empty()) {
            Some(paths) => {
                let mut list = CefStringList::new();
                for path in &paths {
                    list.append(&path.to_string_lossy());
                }
                self.callback.cont(Some(&mut list));
            }
            None => self.callback.cancel(),
        }
    }
}

wrap_dialog_handler! {
    struct DialogHandlerImpl {
        handlers: Handlers,
    }

    impl DialogHandler {
        /// CEF's own file dialog runs only without its multi-threaded
        /// message loop, which brwsr uses: it canceled every upload. The view
        /// asks the desktop's file chooser (the portal's), through GPUI.
        fn on_file_dialog(
            &self,
            _browser: Option<&mut Browser>,
            mode: FileDialogMode,
            title: Option<&CefString>,
            default_file_path: Option<&CefString>,
            _accept_filters: Option<&mut CefStringList>,
            _accept_extensions: Option<&mut CefStringList>,
            _accept_descriptions: Option<&mut CefStringList>,
            callback: Option<&mut FileDialogCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.cloned() else { return 0 };
            let dialog = FileDialog {
                save: mode == FileDialogMode::SAVE,
                folder: mode == FileDialogMode::OPEN_FOLDER,
                multiple: mode == FileDialogMode::OPEN_MULTIPLE,
                title: title.map(CefString::to_string).unwrap_or_default(),
                default_path: default_file_path.map(CefString::to_string).unwrap_or_default(),
                callback,
            };
            self.handlers.send(move |state| {
                // A page asks once at a time; an earlier request is over.
                if let Some(earlier) = state.file_dialog.replace(dialog) {
                    earlier.answer(None);
                }
            });
            1
        }
    }
}

wrap_focus_handler! {
    struct FocusHandlerImpl {
        handlers: Handlers,
    }

    impl FocusHandler {
        /// Chromium focuses a page as it loads, a background tab's too, and
        /// in a window not active: the page's `document.hasFocus()` then
        /// says the user is there. The page gets focus only from GPUI's
        /// (see `WebView::tell_focus`).
        fn on_set_focus(&self, _browser: Option<&mut Browser>, _source: FocusSource) -> ::std::os::raw::c_int {
            !self.handlers.shared.focused.load(Ordering::Relaxed) as _
        }

        /// An embedded page has the keyboard once clicked (see embed.rs):
        /// GPUI's focus follows, off the address bar.
        fn on_got_focus(&self, _browser: Option<&mut Browser>) {
            self.handlers.send(|state| state.focus_request = true);
        }
    }
}

wrap_permission_handler! {
    struct PermissionHandlerImpl;

    impl PermissionHandler {
        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            _requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            // A page downloading another file with no input since its last
            // download: Chromium asks first, and with nothing to show the
            // question, the download would wait for good. Allowed, as in
            // Firefox. Other prompts get CEF's default.
            let multiple_downloads =
                sys::cef_permission_request_types_t::CEF_PERMISSION_TYPE_MULTIPLE_DOWNLOADS as u32;
            if requested_permissions == multiple_downloads
                && let Some(callback) = callback
            {
                callback.cont(PermissionRequestResult::ACCEPT);
                return 1;
            }
            0
        }
    }
}

/// A handler for each of CEF's questions; `new` takes one argument each,
/// past clippy's limit.
#[allow(clippy::too_many_arguments)]
mod client_impl {
    use super::*;

    wrap_client! {
        pub struct ClientImpl {
            display: DisplayHandler,
            load: LoadHandler,
            life_span: LifeSpanHandler,
            context_menu: ContextMenuHandler,
            request: RequestHandler,
            download: DownloadHandler,
            focus: FocusHandler,
            dialog: DialogHandler,
            handlers: Handlers,
        }

        impl Client {
            fn display_handler(&self) -> Option<DisplayHandler> {
                Some(self.display.clone())
            }

            fn load_handler(&self) -> Option<LoadHandler> {
                Some(self.load.clone())
            }

            fn life_span_handler(&self) -> Option<LifeSpanHandler> {
                Some(self.life_span.clone())
            }

            fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
                Some(self.context_menu.clone())
            }

            fn request_handler(&self) -> Option<RequestHandler> {
                Some(self.request.clone())
            }

            fn download_handler(&self) -> Option<DownloadHandler> {
                Some(self.download.clone())
            }

            fn focus_handler(&self) -> Option<FocusHandler> {
                Some(self.focus.clone())
            }

            fn dialog_handler(&self) -> Option<DialogHandler> {
                Some(self.dialog.clone())
            }

            // Holds nothing, so made as asked for.
            fn permission_handler(&self) -> Option<PermissionHandler> {
                Some(PermissionHandlerImpl::new())
            }

            // CEF's patch reports each frame of an embedded page this way
            // (see embed.rs), for the performance log.
            fn on_process_message_received(
                &self,
                _browser: Option<&mut Browser>,
                _frame: Option<&mut Frame>,
                source_process: ProcessId,
                message: Option<&mut ProcessMessage>,
            ) -> ::std::os::raw::c_int {
                let Some(message) = message else {
                    return 0;
                };
                let Some(share) = crate::embed::frame_share(source_process, message) else {
                    return 0;
                };
                crate::perf::painted(self.handlers.id, share);
                if !self.handlers.shared.drawn.swap(true, Ordering::Relaxed) {
                    self.handlers.update(|state| state.drawn = true);
                }
                1
            }
        }
    }
}

use client_impl::ClientImpl;

/// Where a page sets no background under a light theme: opaque white, like
/// Chrome. Opaque in any theme, so its frames have no alpha for Hyprland to
/// blur behind (see `cef_app.rs`); CEF also takes only a fully opaque or
/// fully transparent alpha.
const BACKGROUND: u32 = 0xFFFF_FFFF;

/// The color under pages: white, or the theme's background under a dark
/// theme (`set_background_color`), the same the view shows before a page's
/// first frame. It's the color before a page paints, so a dark theme
/// doesn't flash white on every new tab and navigation, and also the canvas
/// of a page that sets no color of its own, which then shows its default
/// black text on the dark color: a trade taken for the flash.
static BACKGROUND_COLOR: AtomicU32 = AtomicU32::new(BACKGROUND);

/// Sets the color under pages: `Some` theme background under a dark
/// theme, `None` for white. New browsers are created with it, and open
/// ones take it at once (`emulate_background`).
pub fn set_background_color(color: Option<gpui_kit::Hsla>) {
    let color = color.map_or(BACKGROUND, opaque_argb);
    if BACKGROUND_COLOR.swap(color, Ordering::Relaxed) != color {
        crate::cef_app::post_to_ui_thread(|| {
            BROWSERS.with_borrow(|browsers| browsers.iter().for_each(emulate_background));
        });
    }
}

/// `color` as CEF's ARGB, fully opaque whatever the theme's alpha.
fn opaque_argb(color: gpui_kit::Hsla) -> u32 {
    let color = color.to_rgb();
    let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u32;
    0xFF00_0000 | channel(color.r) << 16 | channel(color.g) << 8 | channel(color.b)
}

fn background_color() -> u32 {
    BACKGROUND_COLOR.load(Ordering::Relaxed)
}

/// Has `browser`'s pages drawn on `BACKGROUND_COLOR`. CEF takes its
/// background color only as a browser is created; DevTools' override
/// changes it in an open one, as the theme changes. On CEF's thread.
fn emulate_background(browser: &Browser) {
    let color = background_color();
    let message = format!(
        r#"{{"id":3,"method":"Emulation.setDefaultBackgroundColorOverride","params":{{"color":{{"r":{},"g":{},"b":{},"a":1}}}}}}"#,
        color >> 16 & 0xFF,
        color >> 8 & 0xFF,
        color & 0xFF,
    );
    if let Some(host) = browser.host() {
        host.send_dev_tools_message(Some(message.as_bytes()));
    }
}

/// The handlers for one browser, reporting through `handlers`.
fn new_client(handlers: Handlers) -> Client {
    let life_span = LifeSpanHandlerImpl::new(handlers.clone());
    crate::embed::adapt(&life_span);
    ClientImpl::new(
        DisplayHandlerImpl::new(handlers.clone()),
        LoadHandlerImpl::new(handlers.clone()),
        life_span,
        ContextMenuHandlerImpl::new(handlers.clone()),
        RequestHandlerImpl::new(handlers.clone()),
        DownloadHandlerImpl::new(handlers.clone()),
        FocusHandlerImpl::new(handlers.clone()),
        DialogHandlerImpl::new(handlers.clone()),
        handlers,
    )
}

/// Creates a browser for `url`, embedded in the window where the view will
/// be, reporting to `state`, on CEF's thread; waits for it.
pub fn create_browser(state: &State, url: &str) -> Option<Browser> {
    let handlers = Handlers {
        id: state.id,
        shared: state.shared.clone(),
    };
    let url = url.to_string();
    let (width, height) = state.view_size;
    let (x, y) = state.origin;
    let zoom = crate::webview::page_zoom();
    let bounds = ((x / zoom).round() as i32, (y / zoom).round() as i32, width.max(1), height.max(1));
    crate::cef_app::on_ui_thread(move || {
        let settings = BrowserSettings {
            background_color: background_color(),
            ..Default::default()
        };
        let mut client = new_client(handlers);
        // Checks requests against the ad blocker's lists.
        let mut context = crate::adblock::request_context();
        crate::embed::create_browser(bounds, &mut client, &url, &settings, context.as_mut())
    })
    .flatten()
}

/// Opens DevTools for `browser`'s page, inspecting the element at `at`
/// (DIPs in the page) if given. DevTools is a browser of its own, embedded
/// where the page is and made by CEF, reporting to the state returned, for
/// a tab's view to take, as a popup's does. While it's open CEF shows it
/// again (and inspects), and `None` comes back. On GPUI's thread.
pub fn show_dev_tools(browser: &Browser, at: Option<(i32, i32)>) -> Option<SharedState> {
    let host = browser.host()?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let shared = Arc::new(Shared::default());
    let handlers = Handlers { id, shared: shared.clone() };
    let bounds = crate::embed::placed().map_or((0, 0, 800, 600), |placed| placed.dips);
    let opened = crate::cef_app::on_ui_thread(move || {
        let open = host.has_dev_tools() != 0;
        let settings = BrowserSettings {
            background_color: background_color(),
            ..Default::default()
        };
        // CEF uses the client only for a new DevTools browser.
        let mut client = new_client(handlers);
        crate::embed::show_dev_tools(&host, bounds, &mut client, &settings, at);
        !open
    })?;
    opened.then(|| {
        let state = State::adopt(id, shared);
        state.borrow_mut().url = Arc::from(DEV_TOOLS_URL);
        state
    })
}

/// Whether `browser`'s page has DevTools open.
pub fn has_dev_tools(browser: &Browser) -> bool {
    let Some(host) = browser.host() else { return false };
    crate::cef_app::on_ui_thread(move || host.has_dev_tools() != 0).unwrap_or(false)
}

/// Closes `browser`'s page's DevTools, and so its tab.
pub fn close_dev_tools(browser: &Browser) {
    if let Some(host) = browser.host() {
        crate::cef_app::post_to_ui_thread(move || host.close_dev_tools());
    }
}

/// Where DevTools' pages are.
pub const DEV_TOOLS_URL: &str = "devtools://devtools/";

/// Whether `url` is DevTools': its tab can't load it again (on waking,
/// restoring, reopening), as it belongs to the page it inspects.
pub fn is_dev_tools(url: &str) -> bool {
    url.starts_with("devtools:")
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().map(str::to_string)
}

/// The first string in a list CEF owns (without taking ownership of it).
fn first_string(list: &mut CefStringList) -> Option<String> {
    let raw: *mut sys::_cef_string_list_t = list.into();
    // SAFETY: `raw` is CEF's list, valid for this callback; the value is
    // copied out before returning.
    unsafe {
        if raw.is_null() || sys::cef_string_list_size(raw) == 0 {
            return None;
        }
        let mut value = std::mem::zeroed();
        (sys::cef_string_list_value(raw, 0, &mut value) > 0)
            .then(|| CefString::from(std::ptr::from_ref(&value)).to_string())
            .filter(|url| !url.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::opaque_argb;

    #[test]
    fn the_background_is_always_opaque() {
        // A translucent theme color still gives CEF a fully opaque one:
        // it takes no partial alpha, and Hyprland would blur behind it.
        let color = gpui_kit::Rgba { r: 0x1a as f32 / 255., g: 0x1b as f32 / 255., b: 0x26 as f32 / 255., a: 0.5 };
        assert_eq!(opaque_argb(color.into()), 0xFF1A_1B26);
    }
}
