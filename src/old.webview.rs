//! A Chromium browser (CEF off-screen rendering) as a GPUI view.
//!
//! Frames normally arrive as GPU buffers. On Wayland they go straight to the
//! compositor, in a subsurface over the view (see `subsurface.rs`), and GPUI
//! doesn't redraw for them. GPUI still paints the page, as a fallback, while
//! something covers it or without a subsurface: frames become textures (see
//! `dmabuf.rs`) drawn through the patched GPUI renderer's external texture
//! registry. The view paints a 1x1 placeholder image, and the renderer
//! substitutes the texture registered under the placeholder's id. With
//! `BRWSR_CPU_FRAMES=1`, frames come as BGRA pixels instead and are drawn
//! as ordinary images.

use crate::{
    client::{self, PaintedFrame, SharedState, State},
    corners::{Patches, Probe},
    keys,
    subsurface::PageSurface,
};
use cef::{ImplBrowser as _, ImplBrowserHost as _, ImplFrame as _};
use gpui_kit::{prelude::FluentBuilder as _, *};
use gpui_wgpu::wgpu;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Weak,
    sync::{
        Arc,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Pages are drawn at 150% (three of Chrome's zoom steps up from 100%). Rather
/// than Chrome's zoom, which it keeps per site, the page is told its display
/// is that much denser: it lays out at 1/1.5 of the view's size, as when
/// zoomed, and its frames still have one pixel per display pixel. A site
/// zoomed by hand zooms from there: its zoom, saved in the profile,
/// multiplies with this one.
pub const PAGE_ZOOM: f32 = 1.5;

/// How often, at most, the page's corners are read back (see
/// `corners::Probe`) while the page changes there, so GPUI's copy of them
/// keeps up.
const CORNER_REFRESH: Duration = Duration::from_millis(1000 / 30);

/// The view's size in the page's pixels (DIPs), for `size` in GPUI's.
fn page_size(size: Size<Pixels>) -> (i32, i32) {
    (
        (f32::from(size.width) / PAGE_ZOOM).round() as i32,
        (f32::from(size.height) / PAGE_ZOOM).round() as i32,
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
    /// GPU path: painted like an image; the renderer draws the registered
    /// frame texture in its place.
    placeholder: Arc<RenderImage>,
    /// The same for the page's corners under its subsurface (see
    /// `corners.rs`): the frame, while `placeholder` stands for nothing.
    corner_image: Arc<RenderImage>,
    /// Reads the page's corners back, and when it last started.
    probe: Option<Probe>,
    corners_probed: Option<Instant>,
    /// CPU path: the newest frame.
    cpu_image: Option<Arc<RenderImage>>,
    /// GPU path: the newest frame, and the part of it with the page.
    gpu_frame: Option<(wgpu::Texture, (u32, u32))>,
    showing_gpu_frame: bool,
    /// The page's favicon, and which download it came from.
    favicon: Option<(String, Arc<RenderImage>)>,
    /// Images replaced since the last render; their atlas space is freed then.
    stale_images: Vec<Arc<RenderImage>>,
    /// Size of the shown frame, so a resize doesn't stretch it.
    frame_size: Option<Size<Pixels>>,
    /// A background tab (`set_hidden`).
    hidden: bool,
    /// The window isn't shown: Hyprland suspended it, on a workspace not
    /// shown or behind a fullscreen window.
    window_hidden: bool,
    /// Whether Chromium was last told the page is hidden.
    told_hidden: bool,
    /// The page is in its fullscreen (the Fullscreen API).
    fullscreen: bool,
    /// The frame rate CEF was last given (see `frame_rate.rs`), and the same
    /// for the sets still on their way (see `vsync::set_rate`).
    rate: i32,
    wanted_rate: Arc<AtomicI32>,
    /// When CEF's thread last set the rate (0: not since we looked).
    rate_set_at: Arc<AtomicU64>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<WebViewEvent> for WebView {}

thread_local! {
    /// Each view's state, by the id of the image it paints the page with.
    static PAGES: RefCell<HashMap<ImageId, Weak<RefCell<State>>>> = RefCell::default();
}

/// GPUI's renderer reports that it draws something over a page (or stopped):
/// GPUI draws the page meanwhile, instead of its subsurface.
fn on_occlusion_change(id: ImageId, covered: bool) {
    let state = PAGES.with_borrow(|pages| pages.get(&id).and_then(Weak::upgrade));
    if let Some(state) = state
        && let Ok(mut state) = state.try_borrow_mut()
        && let Some(page) = &mut state.page
    {
        page.set_covered(covered);
        // GPUI draws the page now, or stops drawing it under the subsurface.
        // Woken, as a page at rest sends nothing that would redraw it, and
        // the floating toolbar would stay under the subsurface.
        state.new_frame = true;
        crate::client::wake_inbox();
    }
}

thread_local! {
    /// A transparent texture, and the device it's on.
    static CLEAR: RefCell<Option<(Arc<wgpu::Device>, wgpu::Texture)>> = const { RefCell::new(None) };
}

/// A 1×1 transparent texture, drawn in the page's place while its
/// subsurface shows it.
fn clear_texture() -> Option<wgpu::Texture> {
    let (device, _) = gpui_wgpu::external_texture::device()?;
    CLEAR.with_borrow_mut(|clear| {
        if let Some((on, texture)) = clear.as_ref()
            && Arc::ptr_eq(on, &device)
        {
            return Some(texture.clone());
        }
        // wgpu zeroes a texture before its first use.
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("clear page"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        *clear = Some((device, texture.clone()));
        Some(texture)
    })
}

/// Live web views, refreshed after every batch of CEF's changes (see
/// `flush_all`).
#[derive(Default)]
struct WebViews(Vec<WeakEntity<WebView>>);

impl Global for WebViews {}

impl WebView {
    pub fn new(url: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = State::new();
        state.borrow_mut().url = url.to_string();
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
        state.borrow_mut().set_geometry(
            page_size(window.viewport_size()),
            window.scale_factor() * PAGE_ZOOM,
        );
        // Match the display, so Chromium doesn't draw frames nobody sees.
        let frame_rate = window
            .refresh_interval(cx)
            .map(|interval| (1. / interval.as_secs_f64()).round() as i32)
            .unwrap_or(60)
            .clamp(30, 240);
        state.borrow_mut().pacer = crate::frame_rate::Pacer::new(frame_rate, Instant::now());
        crate::embed::set_full_rate(&state.borrow().shared.pacing, frame_rate);
        state.borrow_mut().page_wanted = crate::subsurface::wanted() && !crate::embed::on();
        // The subsurface now, rather than once the view is first drawn: it's
        // ready for the first frame of a tab switched to.
        if state.borrow().page_wanted
            && let Ok(page) = PageSurface::new(window)
        {
            state.borrow_mut().page = page;
        }
        let browser = url.and_then(|url| {
            client::create_browser(&state.borrow(), url, frame_rate, client::shared_texture())
        });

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
        cx.default_global::<WebViews>().0.push(this);

        let placeholder = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(1, 1),
        )]));
        let corner_image = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(1, 1),
        )]));
        gpui_wgpu::external_texture::on_occlusion_change(on_occlusion_change);
        PAGES.with_borrow_mut(|pages| pages.insert(placeholder.id, std::rc::Rc::downgrade(&state)));

        let mut this = Self {
            state,
            browser,
            focus,
            placeholder,
            corner_image,
            probe: None,
            corners_probed: None,
            cpu_image: None,
            gpu_frame: None,
            showing_gpu_frame: false,
            favicon: None,
            stale_images: Vec::new(),
            frame_size: None,
            hidden: false,
            window_hidden: false,
            told_hidden: false,
            fullscreen: false,
            rate: frame_rate,
            wanted_rate: Arc::new(AtomicI32::new(frame_rate)),
            rate_set_at: Arc::default(),
            _subscriptions: subscriptions,
        };
        this.window_hidden = !window.is_visible();
        this.tell_hidden();
        this
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        self.browser.as_ref()?.host()
    }

    /// The host to forward input to: none while pages are embedded, as the
    /// compositor gives Chromium its input directly (see embed.rs).
    fn input_host(&self) -> Option<cef::BrowserHost> {
        if crate::embed::on() { None } else { self.host() }
    }

    pub fn url(&self) -> String {
        self.state.borrow().url.clone()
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
        self.state.borrow_mut().url = url.to_string();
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

    /// Puts the page back at the default zoom (`PAGE_ZOOM`), as Chrome's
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
        {
            let mut state = self.state.borrow_mut();
            if hidden {
                state.release_frame_buffers();
            }
            if let Some(page) = &mut state.page {
                page.set_visible(!hidden);
            }
        }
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
            rate: self.rate,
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
    /// A hidden window keeps its tab's last frame, unlike a background tab:
    /// the compositor shows it again the moment the window is, while
    /// Chromium draws the next.
    fn tell_hidden(&mut self) {
        let hidden = self.hidden || self.window_hidden;
        if hidden == self.told_hidden {
            return;
        }
        self.told_hidden = hidden;
        if let Some(host) = self.host() {
            host.was_hidden(hidden as _);
            if !hidden && !crate::embed::on() {
                host.invalidate(cef::PaintElementType::VIEW);
            }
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
    /// what the view has told none so far: its size and scale (CEF asked
    /// for them, but laid the page out at the opener's), whether it's seen,
    /// focus and the frame rate.
    fn take_browser(&mut self, browser: cef::Browser) {
        self.browser = Some(browser);
        let Some(host) = self.host() else { return };
        // Embedded, the popup is placed with the view's next prepaint, and
        // paced by its frames (see embed.rs).
        if !crate::embed::on() {
            host.notify_screen_info_changed();
            host.was_resized();
        }
        host.was_hidden(self.told_hidden as _);
        if self.state.borrow().shared.focused.load(Ordering::Relaxed) {
            host.set_focus(1);
        }
        if !crate::embed::on() {
            crate::vsync::set_rate(host, self.wanted_rate.clone(), self.rate_set_at.clone(), 0);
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

    /// Gives CEF the frame rate the page should be drawn at now, if it
    /// changed (see `frame_rate.rs`), or the same rate again at the moment
    /// that brings its frames in step with the display (see `vsync.rs`).
    ///
    /// A change goes out at once, even where it puts frames out of step:
    /// Chromium starts ticking at a new rate only after its next tick at
    /// the old one, a long wait at the low rate if it's ticking already.
    fn pace(&mut self) {
        // Embedded, as Chromium's frames come (see `embed::Pacing`), but
        // sound keeps the display's rate.
        if crate::embed::on() {
            let (shared, audible) = {
                let state = self.state.borrow();
                (state.shared.clone(), state.audible.any())
            };
            if let Some(host) = self.host() {
                crate::embed::set_audible(&shared.pacing, &host, audible);
            }
            return;
        }
        let now = crate::subsurface::monotonic_ns();
        let set_at = {
            let mut state = self.state.borrow_mut();
            let state = &mut *state;
            let started = self.rate_set_at.swap(0, Ordering::Relaxed);
            if started != 0 {
                state.vsync.timer_started(started);
            }
            if let Some(page) = &state.page {
                for frame in page.take_presented() {
                    state.vsync.presented(frame);
                }
            }
            let rate = state.pacer.rate(state.audible.any(), Instant::now());
            let full = rate == state.pacer.full_rate();
            if rate != self.rate {
                self.rate = rate;
                self.wanted_rate.store(rate, Ordering::Relaxed);
                state.vsync.rate_set(now, full);
                crate::perf::rate_changed();
                Some(now)
            } else if full {
                let at = state.vsync.realign(now);
                if at.is_some() {
                    crate::perf::realigned();
                }
                at
            } else {
                None
            }
        };
        if let Some(at) = set_at
            && let Some(host) = self.host()
        {
            crate::vsync::set_rate(host, self.wanted_rate.clone(), self.rate_set_at.clone(), at);
        }
    }

    /// The page got input: drawn at the display's rate again before CEF
    /// handles it.
    fn input(&mut self, kind: crate::perf::Input) {
        crate::perf::input(kind);
        self.state.borrow_mut().pacer.input(Instant::now());
        if crate::embed::on() {
            let shared = self.state.borrow().shared.clone();
            if let Some(host) = self.host() {
                crate::embed::input(&shared.pacing, &host);
            }
            return;
        }
        self.pace();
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
        self.pace();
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
        let (changed, new_frame, open_requests, popups, link_requests, context_menu, origin) = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::take(&mut state.changed),
                std::mem::take(&mut state.new_frame),
                std::mem::take(&mut state.open_requests),
                std::mem::take(&mut state.popups),
                std::mem::take(&mut state.link_requests),
                state.context_menu.take(),
                state.origin,
            )
        };
        if changed {
            self.update_favicon();
        }
        let refresh_corners = self.check_corners();
        if changed || new_frame || refresh_corners {
            cx.notify();
        }
        if changed {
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
                    px(origin.0 + x as f32 * PAGE_ZOOM),
                    px(origin.1 + y as f32 * PAGE_ZOOM),
                ),
                selection: request.selection,
                link: request.link,
                editing: request.editing.map(Editing),
                frame: request.frame,
            }));
        }
    }

    /// A frame changed the page where its corners are: reads them back,
    /// CORNER_REFRESH apart at most. Returns whether a read found them
    /// changed, so GPUI redraws its copy.
    fn check_corners(&mut self) -> bool {
        let changed = self.probe.as_mut().and_then(Probe::poll).unwrap_or(false);
        let mut state = self.state.borrow_mut();
        let due = state.corners_changed
            && self.corners_probed.is_none_or(|at| at.elapsed() >= CORNER_REFRESH)
            && !self.probe.as_ref().is_some_and(Probe::busy);
        if !due {
            return changed;
        }
        let frame = match &state.frame {
            Some(PaintedFrame::Gpu(texture, content)) => Some((texture.clone(), *content)),
            _ => self.gpu_frame.clone(),
        };
        let Some((texture, content)) = frame else {
            return changed;
        };
        let probe = match &mut self.probe {
            Some(probe) => probe,
            None => {
                let Some((device, queue)) = gpui_wgpu::external_texture::device() else {
                    return true;
                };
                self.probe.insert(Probe::new(device, queue))
            }
        };
        probe.start(&texture, content, &state.corner_squares);
        state.corners_changed = false;
        self.corners_probed = Some(Instant::now());
        changed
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

    /// Takes the newest frame from CEF, if any, and makes it drawable.
    /// Returns whether there was one.
    fn take_frame(&mut self, window: &mut Window) -> bool {
        let frame = self.state.borrow_mut().frame.take();
        // Device pixels to GPUI's.
        let scale = window.scale_factor().max(1.);
        let device_size = match frame {
            None => return false,
            Some(PaintedFrame::Gpu(texture, content_size)) => {
                self.gpu_frame = Some((texture, content_size));
                self.showing_gpu_frame = true;
                content_size
            }
            Some(PaintedFrame::Cpu(bgra, width, height)) => {
                let Some(buffer) = image::RgbaImage::from_raw(width, height, bgra) else {
                    return false;
                };
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                if let Some(old) = self.cpu_image.replace(image) {
                    // Frees the previous frame's atlas texture.
                    let _ = window.drop_image(old);
                }
                self.showing_gpu_frame = false;
                (width, height)
            }
        };
        self.frame_size = Some(size(
            px(device_size.0 as f32 / scale),
            px(device_size.1 as f32 / scale),
        ));
        true
    }

    fn mouse_event(&self, position: Point<Pixels>, modifiers: u32) -> cef::MouseEvent {
        let (x, y) = self.state.borrow().origin;
        cef::MouseEvent {
            x: ((f32::from(position.x) - x) / PAGE_ZOOM).round() as i32,
            y: ((f32::from(position.y) - y) / PAGE_ZOOM).round() as i32,
            modifiers,
        }
    }

    fn send_click(&self, event: &cef::MouseEvent, button: MouseButton, up: bool, clicks: usize) {
        let button = match button {
            MouseButton::Left => cef::MouseButtonType::LEFT,
            MouseButton::Middle => cef::MouseButtonType::MIDDLE,
            MouseButton::Right => cef::MouseButtonType::RIGHT,
            _ => return,
        };
        if let Some(host) = self.input_host() {
            host.send_mouse_click_event(Some(event), button, up as _, clicks.max(1) as _);
        }
    }

    fn cursor_style(&self) -> CursorStyle {
        match self.state.borrow().cursor {
            1 => CursorStyle::Crosshair,
            2 => CursorStyle::PointingHand,
            3 => CursorStyle::IBeam,
            6 => CursorStyle::ResizeRight,
            7 => CursorStyle::ResizeUp,
            10 => CursorStyle::ResizeDown,
            13 => CursorStyle::ResizeLeft,
            8 | 12 | 16 => CursorStyle::ResizeUpRightDownLeft,
            9 | 11 | 17 => CursorStyle::ResizeUpLeftDownRight,
            14 => CursorStyle::ResizeUpDown,
            15 => CursorStyle::ResizeLeftRight,
            18 => CursorStyle::ResizeColumn,
            19 => CursorStyle::ResizeRow,
            30 => CursorStyle::IBeamCursorForVerticalLayout,
            32 => CursorStyle::ContextualMenu,
            33 => CursorStyle::DragLink,
            35 | 38 => CursorStyle::OperationNotAllowed,
            36 => CursorStyle::DragCopy,
            41 => CursorStyle::OpenHand,
            42 => CursorStyle::ClosedHand,
            _ => CursorStyle::Arrow,
        }
    }
}

/// Paints the frame (`image` in `image_bounds`) at the page's corners in
/// `bounds`, where Hyprland's rounding cuts its subsurface.
fn paint_corners(
    patches: &Patches,
    bounds: Bounds<Pixels>,
    image_bounds: Bounds<Pixels>,
    image: Arc<RenderImage>,
    window: &mut Window,
) {
    let scale = window.scale_factor();
    let device = |pixels: u32| px(pixels as f32 / scale);
    for (corner, _) in patches.corners.iter().enumerate().filter(|(_, patched)| **patched) {
        for &(first, rows, width) in &patches.runs {
            let (width, height) = (device(width), device(rows));
            let x = if corner % 2 == 0 { bounds.left() } else { bounds.right() - width };
            let y = if corner < 2 {
                bounds.top() + device(first)
            } else {
                bounds.bottom() - device(first) - height
            };
            let clip = Bounds::new(point(x, y), size(width, height));
            let _ = window.paint_image(clip, image_bounds, Corners::default(), image.clone(), 0, false);
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        gpui_wgpu::external_texture::remove(self.placeholder.id);
        gpui_wgpu::external_texture::remove(self.corner_image.id);
        PAGES.with_borrow_mut(|pages| pages.remove(&self.placeholder.id));
        // CEF's handlers keep the state until the browser has closed; the
        // page must disappear now.
        self.state.borrow_mut().page = None;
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
        let new_frame = self.take_frame(window);

        // While the page's subsurface shows it, GPUI draws nothing under
        // it but the slivers Hyprland cuts from its corners (see
        // corners.rs), so a translucent window shows the desktop through the
        // page.
        // The page's sprite stays (transparent), so GPUI's renderer still
        // sees what's drawn over it (see subsurface.rs).
        let on_subsurface = self
            .state
            .borrow()
            .page
            .as_ref()
            .is_some_and(PageSurface::shows_page);
        if new_frame && !on_subsurface {
            crate::perf::gpui_frame();
        }
        if self.showing_gpu_frame {
            let texture = if on_subsurface {
                clear_texture().map(|texture| (texture, (1, 1)))
            } else {
                self.gpu_frame.clone()
            };
            if let Some((texture, content_size)) = texture {
                gpui_wgpu::external_texture::set(self.placeholder.id, texture, content_size);
            }
        }
        // The page's corners, if the subsurface's are cut (see corners.rs).
        let corner_image = if on_subsurface
            && self.showing_gpu_frame
            && let Some((texture, content_size)) = self.gpu_frame.clone()
        {
            gpui_wgpu::external_texture::set(self.corner_image.id, texture, content_size);
            Some(self.corner_image.clone())
        } else {
            None
        };
        self.state.borrow_mut().corners_changed = false;
        let image = if self.showing_gpu_frame {
            Some(self.placeholder.clone())
        } else {
            self.cpu_image.clone()
        };
        let frame_size = self.frame_size;
        let state = self.state.clone();
        let host = self.host();

        div()
            .id("webview")
            .size_full()
            .overflow_hidden()
            .when(!on_subsurface && !crate::embed::on(), |this| this.bg(gpui::white()))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .cursor(self.cursor_style())
            .child(
                canvas(
                    // Keep CEF's view size and our origin in step with layout.
                    move |bounds, window, _| {
                        let view_size = page_size(bounds.size);
                        let display_scale = window.scale_factor();
                        let window_size = window.viewport_size();
                        let patches = Patches::new(
                            [
                                f32::from(bounds.left()),
                                f32::from(bounds.top()),
                                f32::from(bounds.right()),
                                f32::from(bounds.bottom()),
                            ],
                            (f32::from(window_size.width), f32::from(window_size.height)),
                            display_scale,
                            window.is_fullscreen(),
                        );
                        let scale = display_scale * PAGE_ZOOM;
                        let (resized, rescaled) = {
                            let mut state = state.borrow_mut();
                            state.origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                            let (resized, rescaled) = state.set_geometry(view_size, scale);
                            state.corner_squares = patches.squares((
                                (f32::from(bounds.size.width) * display_scale).round() as i32,
                                (f32::from(bounds.size.height) * display_scale).round() as i32,
                            ));
                            if state.page_wanted && state.page.is_none() {
                                match PageSurface::new(window) {
                                    Ok(page) => state.page = page,
                                    Err(error) => {
                                        state.page_wanted = false;
                                        eprintln!("brwsr: GPUI draws pages itself: {error}");
                                    }
                                }
                            }
                            let origin = state.origin;
                            if let Some(page) = &mut state.page {
                                page.set_view(
                                    origin,
                                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                                    display_scale,
                                );
                            }
                            (resized, rescaled)
                        };
                        if let Some(host) = &host {
                            if crate::embed::on() {
                                let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                                let bounds = crate::embed::bounds_in_dips(
                                    origin,
                                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                                    PAGE_ZOOM,
                                );
                                crate::embed::set_placed(crate::embed::Placed { dips: bounds, origin });
                                if std::mem::replace(&mut state.borrow_mut().embed_bounds, bounds) != bounds {
                                    crate::embed::set_bounds(host, bounds);
                                }
                            } else {
                                if rescaled {
                                    host.notify_screen_info_changed();
                                }
                                if resized || rescaled {
                                    host.was_resized();
                                }
                            }
                        }
                        patches
                    },
                    move |bounds, patches, window, _| {
                        // Draw at the frame's own size, anchored top-left: the
                        // last frame stays sharp while a resize is pending.
                        let frame = frame_size.unwrap_or(bounds.size);
                        if on_subsurface {
                            // White where the frame doesn't reach, as under
                            // GPUI's own page. Before the page: not over it.
                            let (width, height) = (
                                bounds.size.width - frame.width,
                                bounds.size.height - frame.height,
                            );
                            if width > px(0.) {
                                let origin = point(bounds.origin.x + frame.width, bounds.origin.y);
                                let size = size(width, bounds.size.height);
                                window.paint_quad(fill(Bounds::new(origin, size), gpui::white()));
                            }
                            if height > px(0.) {
                                let origin = point(bounds.origin.x, bounds.origin.y + frame.height);
                                let size = size(frame.width.min(bounds.size.width), height);
                                window.paint_quad(fill(Bounds::new(origin, size), gpui::white()));
                            }
                        }
                        let image_bounds = Bounds::new(bounds.origin, frame);
                        // Before the page, so not over it.
                        if let Some(corner_image) = corner_image
                            && !patches.is_empty()
                        {
                            paint_corners(&patches, bounds, image_bounds, corner_image, window);
                        }
                        let Some(image) = image else { return };
                        let _ = window.paint_image(
                            bounds,
                            image_bounds,
                            Corners::default(),
                            image,
                            0,
                            false,
                        );
                    },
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
                let flags = keys::modifiers(&event.modifiers, event.pressed_button);
                let mouse = this.mouse_event(event.position, flags);
                if let Some(host) = this.input_host() {
                    host.send_mouse_move_event(Some(&mouse), 0);
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, window, _| {
                if !hovered {
                    let mouse = this.mouse_event(window.mouse_position(), 0);
                    if let Some(host) = this.input_host() {
                        host.send_mouse_move_event(Some(&mouse), 1);
                    }
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.input(crate::perf::Input::Scroll);
                let delta = event.delta.pixel_delta(px(40.));
                // Positive is up the page, as CEF takes it.
                let by = f32::from(delta.y);
                if by != 0. {
                    use crate::floating::Reading;
                    cx.emit(WebViewEvent::Reading(if by > 0. { Reading::Up(by) } else { Reading::Down(-by) }));
                }
                let mouse = this.mouse_event(event.position, keys::modifiers(&event.modifiers, None));
                if let Some(host) = this.input_host() {
                    host.send_mouse_wheel_event(
                        Some(&mouse),
                        f32::from(delta.x).round() as i32,
                        f32::from(delta.y).round() as i32,
                    );
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                this.input(crate::perf::Input::Key);
                // Esc leaves the page's fullscreen, as in Chrome; the page
                // doesn't get it.
                if this.fullscreen && event.keystroke.key == "escape" {
                    this.exit_fullscreen();
                    cx.stop_propagation();
                    return;
                }
                if keys::is_paste(&event.keystroke) {
                    crate::clipboard::offer_to_pages(cx);
                }
                let modifiers = &event.keystroke.modifiers;
                if let Some(reading) = crate::floating::reading_for_key(
                    &event.keystroke.key,
                    modifiers.shift,
                    modifiers.control || modifiers.alt || modifiers.platform,
                ) {
                    cx.emit(WebViewEvent::Reading(reading));
                }
                if let Some(host) = this.input_host() {
                    for key in keys::key_events(&event.keystroke, true, event.is_held) {
                        host.send_key_event(Some(&key));
                    }
                }
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                this.input(crate::perf::Input::Other);
                if let Some(host) = this.input_host() {
                    for key in keys::key_events(&event.keystroke, false, false) {
                        host.send_key_event(Some(&key));
                    }
                }
                cx.stop_propagation();
            }))
    }
}

impl WebView {
    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.input(crate::perf::Input::Click);
        window.focus(&self.focus, cx);
        let flags = keys::modifiers(&event.modifiers, Some(event.button));
        let mouse = self.mouse_event(event.position, flags);
        self.send_click(&mouse, event.button, false, event.click_count);
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.input(crate::perf::Input::Other);
        let mouse = self.mouse_event(event.position, keys::modifiers(&event.modifiers, None));
        self.send_click(&mouse, event.button, true, event.click_count);
    }
}

/// Lets every web view pick up what CEF's handlers changed. Runs after each
/// batch of their changes (see `client::start_inbox`).
pub fn flush_all(cx: &mut App) {
    let views = cx.default_global::<WebViews>().0.clone();
    for view in views {
        let _ = view.update(cx, |view, cx| view.flush(cx));
    }
    cx.default_global::<WebViews>()
        .0
        .retain(|view| view.upgrade().is_some());
}

/// Asks every browser to close (before quitting).
pub fn close_all(cx: &mut App) {
    let views = cx.default_global::<WebViews>().0.clone();
    for view in views {
        let _ = view.update(cx, |view, _| view.close());
    }
}
