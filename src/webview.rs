//! A Chromium browser (CEF) as a GPUI view. Chromium draws the page
//! itself, into a subsurface of the window (see `embed.rs`): the view places
//! it, keeps it hidden or shown and focused or not, sets its frame rate, and
//! keeps its tab's state.

use crate::client::{self, SharedState, State};
use cef::{ImplBrowser as _, ImplBrowserHost as _, ImplFrame as _};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::{
    sync::{Arc, LazyLock, atomic::Ordering},
};

/// Pages are drawn at the zoom in the settings, 150% unless set otherwise
/// (`settings::ZOOMS`), as a factor. Rather than Chrome's zoom, which it
/// keeps per site, the page is told its display is that much denser
/// (Chromium's device scale factor, see `cef_app.rs`): at 150%, it lays out
/// at 1/1.5 of the view's size, as when zoomed, and its frames still have
/// one pixel per display pixel. A site zoomed by hand zooms from there: its
/// zoom, saved in the profile, multiplies with this one.
///
/// Chromium takes the scale factor as it starts, so this is the settings'
/// zoom as brwsr started: a change applies from the next start.
pub fn page_zoom() -> f32 {
    static ZOOM: LazyLock<f32> = LazyLock::new(|| crate::settings::lock().zoom() as f32 / 100.);
    *ZOOM
}

/// The view's size in the page's pixels (DIPs), for `size` in GPUI's.
fn page_size(size: Size<Pixels>) -> (i32, i32) {
    (
        (f32::from(size.width) / page_zoom()).round() as i32,
        (f32::from(size.height) / page_zoom()).round() as i32,
    )
}

pub enum WebViewEvent {
    /// URL, title, favicon or loading state changed.
    Changed,
    /// The page asked to open this URL in a new window.
    OpenTab(String),
    /// The page opened a window, which has a browser of its own (see
    /// `client::State::popups`): its state, for a tab's view to take.
    OpenPopup(SharedState),
    /// A link was Ctrl+clicked or middle-clicked: it opens in a tab behind.
    OpenLinkTab(String),
    /// The page was right-clicked.
    RightClick(RightClick),
    /// The page entered (`true`) or left its fullscreen.
    Fullscreen(bool),
    /// The tab was opened for a download, or its page closed itself, and it
    /// shows nothing: it closes.
    Close,
    /// Input in the page, for a toolbar hidden while reading (see
    /// `floating.rs`).
    Reading(crate::floating::Reading),
    /// The embedded page was clicked, which gave it the keyboard: the view
    /// takes GPUI's focus too (see embed.rs).
    Focus,
}

/// What a right-click in the page was on.
#[derive(Clone)]
pub struct RightClick {
    /// Where, in the window.
    pub position: Point<Pixels>,
    /// The selected text; empty if there's none.
    pub selection: String,
    /// The link clicked, if any.
    pub link: Option<String>,
    /// What the editable field clicked allows, if it was one.
    pub editing: Option<Editing>,
    /// Where, in the page (DIPs), for Inspect.
    pub page_at: (i32, i32),
    frame: Option<cef::Frame>,
}

/// What an editable field right-clicked allows, as Chromium says.
#[derive(Clone, Copy)]
pub struct Editing(u32);

impl Editing {
    pub fn can(self, command: EditCommand) -> bool {
        let flag = match command {
            EditCommand::Undo => cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_UNDO,
            EditCommand::Redo => cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_REDO,
            EditCommand::Cut => cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_CUT,
            EditCommand::Copy => cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_COPY,
            EditCommand::Paste => cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_PASTE,
            EditCommand::SelectAll => {
                cef::sys::cef_context_menu_edit_state_flags_t::CM_EDITFLAG_CAN_SELECT_ALL
            }
        };
        self.0 & flag.0 != 0
    }
}

/// Asks the desktop's file chooser for what a page asked (see
/// `client::DialogHandlerImpl`), and hands the page the answer.
fn ask_for_files(dialog: crate::client::FileDialog, cx: &mut App) {
    if dialog.save {
        let path = std::path::Path::new(&dialog.default_path);
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
        let folder = path
            .parent()
            .filter(|folder| folder.is_dir())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(crate::downloads::download_dir);
        let chosen = cx.prompt_for_new_path(&folder, name.as_deref());
        cx.background_spawn(async move {
            let path = answered(chosen.await);
            dialog.answer(path.map(|path| vec![path]));
        })
        .detach();
    } else {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !dialog.folder,
            directories: dialog.folder,
            multiple: dialog.multiple,
            prompt: (!dialog.title.is_empty()).then(|| dialog.title.clone().into()),
        });
        cx.background_spawn(async move { dialog.answer(answered(chosen.await)) }).detach();
    }
}

/// What the file chooser answered: nothing if cancelled, or if it couldn't
/// open.
fn answered<T, E: std::fmt::Display, C>(answer: Result<Result<Option<T>, E>, C>) -> Option<T> {
    match answer {
        Ok(Ok(chosen)) => chosen,
        Ok(Err(error)) => {
            eprintln!("brwsr: no file chooser: {error:#}");
            None
        }
        Err(_) => None,
    }
}

/// The page's editing commands, as its keyboard shortcuts run them.
#[derive(Clone, Copy)]
pub enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditCommand {
    pub fn label(self) -> &'static str {
        match self {
            EditCommand::Undo => "Undo",
            EditCommand::Redo => "Redo",
            EditCommand::Cut => "Cut",
            EditCommand::Copy => "Copy",
            EditCommand::Paste => "Paste",
            EditCommand::SelectAll => "Select All",
        }
    }
}

impl RightClick {
    /// Runs `command` in the frame clicked, like its shortcut in the page.
    pub fn run(&self, command: EditCommand) {
        let Some(frame) = &self.frame else { return };
        match command {
            EditCommand::Undo => frame.undo(),
            EditCommand::Redo => frame.redo(),
            EditCommand::Cut => frame.cut(),
            EditCommand::Copy => frame.copy(),
            EditCommand::Paste => frame.paste(),
            EditCommand::SelectAll => frame.select_all(),
        }
    }
}

pub struct WebView {
    state: SharedState,
    browser: Option<cef::Browser>,
    focus: FocusHandle,
    /// The page's favicon, and which download it came from.
    favicon: Option<(String, Arc<RenderImage>)>,
    /// Images replaced since the last render; their atlas space is freed then.
    stale_images: Vec<Arc<RenderImage>>,
    /// A background tab (`set_hidden`).
    hidden: bool,
    /// The window isn't shown: Hyprland suspended it, on a workspace not
    /// shown or behind a fullscreen window.
    window_hidden: bool,
    /// Whether Chromium was last told the page is hidden.
    told_hidden: bool,
    /// The page is in its fullscreen (the Fullscreen API).
    fullscreen: bool,
    /// The state of the tab of the page's DevTools, while it may be open
    /// (see `show_dev_tools`).
    dev_tools: Option<std::rc::Weak<std::cell::RefCell<client::State>>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WebViewEvent> for WebView {}

/// Live web views, by their state's id, each refreshed after a batch of
/// CEF's changes to it (see `flush_all`). Whether it's new, and so to be
/// refreshed with the next batch whatever it changed: its state may have
/// changed before the view was made for it (a popup's, or DevTools').
#[derive(Default)]
struct WebViews(Vec<(usize, WeakEntity<WebView>, bool)>);

impl Global for WebViews {}

impl WebView {
    pub fn new(url: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = State::new();
        state.borrow_mut().url = Arc::from(url);
        Self::build(state, Some(url), window, cx)
    }

    /// The view of a window a page opened, from its state (see
    /// `WebViewEvent::OpenPopup`). CEF makes its browser; the view takes it
    /// as it comes (`take_browser`).
    pub fn adopt(state: SharedState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(state, None, window, cx)
    }

    /// A view of `state`, with a new browser for `url` if given.
    fn build(
        state: SharedState,
        url: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        state.borrow_mut().view_size = page_size(window.viewport_size());
        // The display's, which Chromium draws at; for the performance log.
        let frame_rate = window
            .refresh_interval(cx)
            .map(|interval| (1. / interval.as_secs_f64()).round() as i32)
            .unwrap_or(60)
            .clamp(30, 240);
        state.borrow_mut().display_rate = frame_rate;
        let browser = url.and_then(|url| client::create_browser(&state.borrow(), url));

        // The page has focus while the view has it and the window is the
        // active one, as in Chrome: without the window, a page that still
        // had it (`document.hasFocus()`) would take the user to be there,
        // and a chat site to have its messages read. GPUI's focus events
        // follow the window's activation too, but only with the next frame
        // drawn, which a window going out of sight may not draw.
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.on_focus_in(&focus, window, |this, window, _| {
                this.tell_focus(window.is_window_active());
            }),
            cx.on_focus_out(&focus, window, |this, _, _, _| this.tell_focus(false)),
            cx.observe_window_activation(window, |this, window, _| {
                if this.focus.is_focused(window) {
                    this.tell_focus(window.is_window_active());
                }
            }),
            cx.observe_window_visibility(window, |this, visibility, _, _| {
                this.window_hidden = !visibility.is_visible();
                this.tell_hidden();
                this.report();
            }),
        ];
        let this = cx.entity().downgrade();
        let id = state.borrow().id;
        cx.default_global::<WebViews>().0.push((id, this, true));

        let mut this = Self {
            state,
            browser,
            focus,
            favicon: None,
            stale_images: Vec::new(),
            hidden: false,
            window_hidden: false,
            told_hidden: false,
            fullscreen: false,
            dev_tools: None,
            _subscriptions: subscriptions,
        };
        this.window_hidden = !window.is_visible();
        this.tell_hidden();
        this
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        self.browser.as_ref()?.host()
    }

    /// The page's address, shared: cloning it is a pointer's rather
    /// than a string's, so renders can hold it across a frame.
    pub fn url(&self) -> Arc<str> {
        self.state.borrow().url.clone()
    }

    /// The host of the page the main frame shows, as last reported.
    pub fn page_host(&self) -> Option<Arc<str>> {
        self.state.borrow().page_host.clone()
    }

    /// Opens DevTools for the page, inspecting the element at `at` (DIPs in
    /// the page) if given: a new tab's state, or `None` where it's open
    /// already (in the tab `dev_tools` names) or can't be.
    pub fn show_dev_tools(&mut self, at: Option<(i32, i32)>) -> Option<SharedState> {
        let state = client::show_dev_tools(self.browser.as_ref()?, at)?;
        self.dev_tools = Some(std::rc::Rc::downgrade(&state));
        Some(state)
    }

    /// The state of the tab of the page's DevTools, while it's open.
    pub fn dev_tools(&self) -> Option<SharedState> {
        self.dev_tools.as_ref()?.upgrade()
    }

    pub fn has_dev_tools(&self) -> bool {
        self.browser.as_ref().is_some_and(client::has_dev_tools)
    }

    /// Closes the page's DevTools, and with it its tab.
    pub fn close_dev_tools(&self) {
        if let Some(browser) = &self.browser {
            client::close_dev_tools(browser);
        }
    }

    /// Whether the view is of `state`.
    pub fn is_state(&self, state: &SharedState) -> bool {
        std::rc::Rc::ptr_eq(&self.state, state)
    }

    /// Whether the view shows DevTools.
    pub fn is_dev_tools(&self) -> bool {
        client::is_dev_tools(&self.url())
    }

    /// The tooltip under the pointer; empty for none.
    pub fn tooltip(&self) -> String {
        self.state.borrow().tooltip.clone()
    }

    pub fn title(&self) -> String {
        self.state.borrow().title.clone()
    }

    pub fn favicon(&self) -> Option<Arc<RenderImage>> {
        self.favicon.as_ref().map(|(_, image)| image.clone())
    }

    /// Whether the page is playing sound (see `audio.rs`).
    /// How far up from the page's bottom edge what it keeps there under the
    /// toolbar reaches, in device pixels (see `floating.rs`).
    pub fn lift(&self) -> f32 {
        self.state.borrow().lift
    }

    pub fn is_audible(&self) -> bool {
        self.state.borrow().audible.any()
    }

    /// Whether a video playing in the page keeps the display awake (see
    /// `video.rs`).
    pub fn plays_video(&self) -> bool {
        self.state.borrow().video.any()
    }

    pub fn is_loading(&self) -> bool {
        self.state.borrow().loading
    }

    pub fn can_go_back(&self) -> bool {
        self.state.borrow().can_go_back
    }

    pub fn can_go_forward(&self) -> bool {
        self.state.borrow().can_go_forward
    }

    pub fn load_url(&self, url: &str) {
        self.state.borrow_mut().url = Arc::from(url);
        if let Some(frame) = self.browser.as_ref().and_then(|browser| browser.main_frame()) {
            frame.load_url(Some(&url.into()));
        }
    }

    pub fn go_back(&self) {
        if let Some(browser) = &self.browser {
            browser.go_back();
        }
    }

    pub fn go_forward(&self) {
        if let Some(browser) = &self.browser {
            browser.go_forward();
        }
    }

    pub fn reload(&self) {
        if let Some(browser) = &self.browser {
            browser.reload();
        }
    }

    /// Reloads the page without its cache: what it loads comes from the
    /// network again, as after a change on the server.
    pub fn force_reload(&self) {
        if let Some(browser) = &self.browser {
            browser.reload_ignore_cache();
        }
    }

    /// Puts the page back at the default zoom (`page_zoom`), as Chrome's
    /// Ctrl+0: Chromium forgets the zoom it saved for the site.
    pub fn reset_zoom(&self) {
        if let Some(host) = self.host() {
            host.zoom(cef::sys::cef_zoom_command_t::CEF_ZOOM_COMMAND_RESET.into());
        }
    }

    /// Takes the page out of its fullscreen (Esc, F11, another tab).
    pub fn exit_fullscreen(&self) {
        if self.fullscreen
            && let Some(host) = self.host()
        {
            host.exit_fullscreen(1);
        }
    }

    pub fn stop(&self) {
        if let Some(browser) = &self.browser {
            browser.stop_load();
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Background tabs are hidden, so Chromium stops drawing them.
    pub fn set_hidden(&mut self, hidden: bool) {
        if hidden == self.hidden {
            return;
        }
        self.hidden = hidden;
        self.tell_hidden();
        self.report();
    }

    /// Tells the performance log what the tab is doing (see `perf.rs`).
    fn report(&self) {
        if !crate::perf::enabled() {
            return;
        }
        let state = self.state.borrow();
        let tab = crate::perf::TabState {
            background: self.hidden,
            window_hidden: self.window_hidden,
            host: state.page_host.clone(),
            rate: state.display_rate,
            loading: state.loading,
            audible: state.audible.any(),
        };
        crate::perf::tab(state.id, tab);
    }

    /// Tells Chromium whether the page is seen: its tab is the window's
    /// active one, and the window is shown.
    ///
    /// Chromium draws only a page it's told is visible, and the page is
    /// told so too: it can start media held back until it's first seen
    /// (YouTube's video), resume what it paused while hidden, or take the
    /// user to have seen it. So a background tab isn't drawn ahead of a
    /// click, as it once was while the pointer rested on it, though a tab
    /// never shown before now takes about 175 ms to appear, against 14.
    ///
    fn tell_hidden(&mut self) {
        let hidden = self.hidden || self.window_hidden;
        if hidden == self.told_hidden {
            return;
        }
        self.told_hidden = hidden;
        if let Some(host) = self.host() {
            host.was_hidden(hidden as _);
        }
    }

    /// Gives the page focus or takes it away. Chromium asks before it
    /// focuses a page (see `client::FocusHandlerImpl`), so it's told first.
    fn tell_focus(&self, focused: bool) {
        let shared = self.state.borrow().shared.clone();
        shared.focused.store(focused, Ordering::Relaxed);
        if let Some(host) = self.host() {
            host.set_focus(focused as _);
        }
    }

    /// CEF's id for the browser, while open.
    pub fn browser_id(&self) -> Option<i32> {
        self.browser.as_ref().map(|browser| browser.identifier())
    }

    /// Takes the browser CEF made for a popup (see `adopt`), and tells it
    /// what the view has told none so far: whether it's seen, and focus. It's
    /// placed with the view's next prepaint, and paced by its frames (see
    /// embed.rs).
    fn take_browser(&mut self, browser: cef::Browser) {
        self.browser = Some(browser);
        let Some(host) = self.host() else { return };
        host.was_hidden(self.told_hidden as _);
        if self.state.borrow().shared.focused.load(Ordering::Relaxed) {
            host.set_focus(1);
        }
    }

    /// Asks CEF to close the browser; it finishes asynchronously.
    pub fn close(&mut self) {
        self.state.borrow_mut().closing = true;
        if let Some(browser) = self.browser.take()
            && let Some(host) = browser.host()
        {
            host.close_browser(1);
        }
    }

    /// The page got input, for the performance log.
    fn input(&mut self, kind: crate::perf::Input) {
        crate::perf::input(kind);
    }

    /// Picks up what CEF's handlers changed since the last batch.
    fn flush(&mut self, cx: &mut Context<Self>) {
        let (created, closed, closing) = {
            let mut state = self.state.borrow_mut();
            (state.created.take(), std::mem::take(&mut state.closed), state.closing)
        };
        // Only a popup's view has no browser yet.
        if let Some(browser) = created
            && self.browser.is_none()
            && !closed
            && !closing
        {
            self.take_browser(browser);
        }
        if closed {
            // CEF has let go of the browser already.
            self.browser = None;
            self.state.borrow_mut().closing = true;
            cx.emit(WebViewEvent::Close);
        }
        let fullscreen = self.state.borrow_mut().fullscreen_request.take();
        if let Some(fullscreen) = fullscreen
            && fullscreen != self.fullscreen
        {
            self.fullscreen = fullscreen;
            cx.emit(WebViewEvent::Fullscreen(fullscreen));
        }
        if std::mem::take(&mut self.state.borrow_mut().close_request) {
            cx.emit(WebViewEvent::Close);
        }
        if std::mem::take(&mut self.state.borrow_mut().focus_request) {
            cx.emit(WebViewEvent::Focus);
        }
        let file_dialog = self.state.borrow_mut().file_dialog.take();
        if let Some(dialog) = file_dialog {
            ask_for_files(dialog, cx);
        }
        let (changed, open_requests, popups, link_requests, context_menu, origin) = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::take(&mut state.changed),
                std::mem::take(&mut state.open_requests),
                std::mem::take(&mut state.popups),
                std::mem::take(&mut state.link_requests),
                state.context_menu.take(),
                state.origin,
            )
        };
        if changed {
            self.update_favicon();
            self.keep_favicon();
            cx.notify();
            cx.emit(WebViewEvent::Changed);
        }
        self.report();
        for url in open_requests {
            cx.emit(WebViewEvent::OpenTab(url));
        }
        for popup in popups {
            cx.emit(WebViewEvent::OpenPopup(popup));
        }
        for url in link_requests {
            cx.emit(WebViewEvent::OpenLinkTab(url));
        }
        if let Some(request) = context_menu {
            let (x, y) = request.position;
            cx.emit(WebViewEvent::RightClick(RightClick {
                position: point(
                    px(origin.0 + x as f32 * page_zoom()),
                    px(origin.1 + y as f32 * page_zoom()),
                ),
                selection: request.selection,
                link: request.link,
                editing: request.editing.map(Editing),
                page_at: request.position,
                frame: request.frame,
            }));
        }
    }

    /// Gives the page's favicon to the profile's, for suggestions (see
    /// `favicons.rs`), as the page changes. Looked for in each tab as the
    /// toolbar was drawn before, parsing each tab's address each time.
    fn keep_favicon(&self) {
        let Some((_, favicon)) = &self.favicon else { return };
        let state = self.state.borrow();
        if let Some(host) = url::Url::parse(&state.url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|url| url.host_str().map(str::to_string))
        {
            drop(state);
            crate::favicons::lock().seen(&host, favicon);
        }
    }

    fn update_favicon(&mut self) {
        let state = self.state.borrow();
        // Each image goes with the address it was downloaded from: a page
        // announcing a new favicon doesn't make the old pixels its.
        let current = state.favicon.as_ref().map(|favicon| &favicon.url);
        if current == self.favicon.as_ref().map(|(url, _)| url) {
            return;
        }
        let new = state.favicon.as_ref().and_then(|favicon| {
            let buffer =
                image::RgbaImage::from_raw(favicon.width, favicon.height, favicon.bgra.clone())?;
            let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
            Some((favicon.url.clone(), image))
        });
        drop(state);
        if let Some((_, old)) = std::mem::replace(&mut self.favicon, new) {
            self.stale_images.push(old);
        }
    }

}

impl Drop for WebView {
    fn drop(&mut self) {
        crate::perf::tab_closed(self.state.borrow().id);
        self.close();
    }
}

/// The key context of a page: key bindings for it go to the page itself
/// (see `browser::init`).
pub const KEY_CONTEXT: &str = "WebView";

impl Render for WebView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = crate::perf::time(crate::perf::Section::Render);
        for image in self.stale_images.drain(..) {
            let _ = window.drop_image(image);
        }
        let state = self.state.clone();
        let host = self.host();
        // Until Chromium puts the page's first frame on screen, its
        // subsurface is empty and the window is transparent under it: white
        // there under a light theme, as Chrome's page area is before a page
        // paints, and the theme's background under a dark one, so a tab
        // opening or waking doesn't flash white. Not after, so that the
        // desktop's blur shows through the page in an unfocused window, as
        // through other windows.
        let drawn = self.state.borrow().drawn;
        let blank = if crate::client::theme_is_dark() {
            cx.global::<crate::theme::Look>().bar
        } else {
            gpui_kit::white()
        };

        // The compositor gives Chromium the page's input itself. GPUI gets
        // the pointer's too, as events of its own (see
        // `embed::init_pointer`), and the keyboard's: the view reacts to
        // them, but forwards none.
        div()
            .id("webview")
            .size_full()
            .overflow_hidden()
            .when(!drawn, |this| this.bg(blank))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .child(
                canvas(
                    // Places the page where layout put the view.
                    move |bounds, _, _| {
                        let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                        state.borrow_mut().origin = origin;
                        let Some(host) = &host else { return };
                        let dips = crate::embed::bounds_in_dips(
                            origin,
                            (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                            page_zoom(),
                        );
                        crate::embed::set_placed(crate::embed::Placed { dips, origin });
                        if std::mem::replace(&mut state.borrow_mut().embed_bounds, dips) != dips {
                            crate::embed::set_bounds(host, dips);
                        }
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.input(crate::perf::Input::Move);
                // Near the window's top or bottom edge, for a toolbar
                // hidden there.
                let edge = px(crate::floating::EDGE);
                if event.position.y >= window.viewport_size().height - edge {
                    cx.emit(WebViewEvent::Reading(crate::floating::Reading::Edge(crate::settings::Position::Bottom)));
                } else if event.position.y <= edge {
                    cx.emit(WebViewEvent::Reading(crate::floating::Reading::Edge(crate::settings::Position::Top)));
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.input(crate::perf::Input::Scroll);
                // Positive is up the page.
                let by = f32::from(event.delta.pixel_delta(px(40.)).y);
                if by != 0. {
                    use crate::floating::Reading;
                    cx.emit(WebViewEvent::Reading(if by > 0. { Reading::Up(by) } else { Reading::Down(-by) }));
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.input(crate::perf::Input::Key);
                // Esc leaves the page's fullscreen, as in Chrome.
                if this.fullscreen && event.keystroke.key == "escape" {
                    this.exit_fullscreen();
                    cx.stop_propagation();
                    return;
                }
                let modifiers = &event.keystroke.modifiers;
                if let Some(reading) = crate::floating::reading_for_key(
                    &event.keystroke.key,
                    modifiers.shift,
                    modifiers.control || modifiers.alt || modifiers.platform,
                ) {
                    cx.emit(WebViewEvent::Reading(reading));
                }
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, _: &KeyUpEvent, _, cx| {
                this.input(crate::perf::Input::Other);
                cx.stop_propagation();
            }))
    }
}

impl WebView {
    fn on_mouse_down(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.input(crate::perf::Input::Click);
        window.focus(&self.focus, cx);
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.input(crate::perf::Input::Other);
    }
}

/// Lets the web views pick up what CEF's handlers changed, after each batch
/// of their changes (see `client::start_inbox`): those whose states it
/// changed (`changed`, by id), and new ones. Each view once a batch was
/// each tab's work for a change in one, such as a cursor change over a
/// link.
pub fn flush_all(changed: &[usize], cx: &mut App) {
    let views: Vec<_> = cx
        .default_global::<WebViews>()
        .0
        .iter_mut()
        .filter_map(|(id, view, new)| (std::mem::take(new) || changed.contains(id)).then(|| view.clone()))
        .collect();
    for view in views {
        let _ = view.update(cx, |view, cx| view.flush(cx));
    }
    cx.default_global::<WebViews>()
        .0
        .retain(|(_, view, _)| view.upgrade().is_some());
}

/// Asks every browser to close (before quitting).
pub fn close_all(cx: &mut App) {
    let views: Vec<_> = cx.default_global::<WebViews>().0.iter().map(|(_, view, _)| view.clone()).collect();
    for view in views {
        let _ = view.update(cx, |view, _| view.close());
    }
}
