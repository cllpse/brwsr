//! CEF side of a web view: the handlers for one browser, and the state the
//! GPUI view (`webview.rs`) keeps from what they report.
//!
//! The handlers run on CEF's own UI thread (see `cef_app.rs`). They send what
//! they learn to GPUI's main thread through an inbox, as changes to the
//! browser's `State`, which lives there; GPUI applies them in order and
//! then lets the views look (see `start_inbox`). Only the view's size and
//! scale, which CEF asks for and waits on, are shared directly (`Shared`).
//! A frame's buffer comes across as a duplicate of its fd.

use crate::{
    corners,
    dmabuf::{FrameTexture, PaintedBuffer},
    subsurface::{self, PageSurface},
};
use cef::{rc::Rc as _, *};
use futures::{StreamExt as _, channel::mpsc};
use gpui_wgpu::wgpu;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc as StdRc, Weak},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
    },
    time::Instant,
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

/// Starts the dodge script in `frame`, or moves its band; with `None`, ends
/// it. For pages on the web only, as the sound watcher.
fn run_dodge_script(frame: &Frame, band: Option<[f32; 3]>) {
    let url = CefString::from(&frame.url()).to_string();
    if !(url.starts_with("http:") || url.starts_with("https:") || url.starts_with("file:")) {
        return;
    }
    let script = match band {
        Some([side, bottom, height]) => crate::floating::dodge_script(side, bottom, height),
        None => crate::floating::stop_script(),
    };
    frame.execute_java_script(Some(&script.as_str().into()), Some(&url.as_str().into()), 0);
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
    if !["http:", "https:", "file:", "brwsr:"].iter().any(|scheme| url.starts_with(scheme)) {
        return;
    }
    let script = match room {
        Some([room, side]) => crate::top::room_script(room, side),
        None => crate::top::stop_script(),
    };
    frame.execute_java_script(Some(&script.as_str().into()), Some(&url.as_str().into()), 0);
}

/// Tells pages whether to prefer dark colors (`prefers-color-scheme`):
/// `Some(dark)` as the Omarchy theme is, `None` to leave it to Chromium.
///
/// Chromium doesn't follow the desktop here: under a dark theme, with
/// GNOME's `color-scheme` and the settings portal at `prefer-dark` (as
/// `omarchy theme set` leaves them), pages saw light; its desktop
/// integration doesn't run with CEF on its own thread (as with the overlay
/// scrollbars in `cef_app.rs`). CEF's `SetChromeColorScheme` didn't reach
/// off-screen browsers' pages either. So each browser emulates the media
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
pub fn start_inbox(after: fn(&mut gpui_kit::App), cx: &mut gpui_kit::App) {
    let (sender, mut receiver) = mpsc::unbounded::<Update>();
    INBOX.set(sender).expect("the inbox starts once");
    let apply = |(id, change): Update| {
        let state = STATES.with_borrow(|states| states.get(&id).and_then(Weak::upgrade));
        if let Some(state) = state {
            change(&mut state.borrow_mut());
        }
    };
    cx.spawn(async move |cx| {
        while let Some(first) = receiver.next().await {
            {
                let _inbox = crate::perf::time(crate::perf::Section::Inbox);
                apply(first);
                while let Ok(update) = receiver.try_recv() {
                    apply(update);
                }
            }
            let _flush = crate::perf::time(crate::perf::Section::Flush);
            cx.update(after);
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

/// Has the views look at their states again (`after` in `start_inbox`), as
/// after a change from CEF, for a change made on GPUI's thread where
/// there's no context to redraw with. No browser has id 0.
pub fn wake_inbox() {
    if let Some(inbox) = INBOX.get() {
        let _ = inbox.unbounded_send((0, Box::new(|_| {})));
    }
}

/// What CEF's thread and GPUI's share directly: the view's size in DIPs and
/// the device scale factor, which CEF asks for and waits on, the newest
/// frame, and whether the page may have focus.
#[derive(Default)]
pub struct Shared {
    geometry: Mutex<((i32, i32), f32)>,
    painted: Mutex<Painted>,
    /// The view has GPUI's focus in the active window (see `FocusHandlerImpl`).
    pub focused: AtomicBool,
    /// An embedded page's frame rate (see embed.rs), paced on CEF's UI
    /// thread as its frames come.
    pub pacing: Mutex<crate::embed::Pacing>,
}

/// Frames CEF painted that GPUI hasn't taken yet. Only the newest is kept:
/// while GPUI's thread is busy, CEF goes on painting, and GPUI then shows
/// the latest frame rather than each in turn.
#[derive(Default)]
struct Painted {
    newest: Option<PaintedBuffer>,
    /// Each frame's share of the page that changed, and when it came (for
    /// the pacer).
    frames: Vec<(f64, Instant)>,
}

impl Shared {
    /// Keeps CEF's newest frame. Returns whether GPUI has to be told
    /// (whether it was waiting for none), and whether the frame took the
    /// place of one GPUI never took.
    fn paint(&self, mut buffer: PaintedBuffer) -> (bool, bool) {
        let Ok(mut painted) = self.painted.lock() else {
            return (false, false);
        };
        painted.frames.push((buffer.share(), Instant::now()));
        let older = painted.newest.take();
        let superseded = older.is_some();
        if let Some(older) = older {
            buffer.replace(older);
        }
        painted.newest = Some(buffer);
        (painted.frames.len() == 1, superseded)
    }
}

/// A frame from CEF, waiting for the view to show it.
pub enum PaintedFrame {
    /// GPU path (`on_accelerated_paint`): a texture on GPUI's device, and the
    /// visible part of it (width, height) in device pixels.
    Gpu(wgpu::Texture, (u32, u32)),
    /// CPU path (`on_paint`): BGRA pixels, width, height.
    Cpu(Vec<u8>, u32, u32),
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
    /// What CEF's thread reads directly; see `set_geometry`.
    pub shared: Arc<Shared>,
    /// View size in DIPs and the device scale factor, reported to CEF: the
    /// display's scale times the page zoom (see `webview.rs`).
    pub view_size: (i32, i32),
    pub scale: f32,
    /// Window position of the view's top-left corner, for mouse events.
    pub origin: (f32, f32),

    /// Newest frame, taken by the view when it renders.
    pub frame: Option<PaintedFrame>,
    frame_texture: Option<FrameTexture>,
    import_error_logged: bool,
    /// Shows GPU frames over the view, so GPUI needn't draw them (see
    /// `subsurface.rs`); created by the view once it's on screen.
    pub page: Option<PageSurface>,
    /// Whether to use `page` (cleared if it can't be created).
    pub page_wanted: bool,

    pub url: String,
    pub title: String,
    /// Where the page's favicon is, as the page last said.
    pub favicon_url: Option<String>,
    /// The newest favicon downloaded from `favicon_url`. Until the page's
    /// own arrives, an earlier page's on the same site (so going from page
    /// to page there doesn't flash the dotted circle).
    pub favicon: Option<Favicon>,
    /// The host of the page the main frame shows. Not `url`'s: that's set to
    /// a typed address before it loads.
    pub page_host: Option<String>,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// `cef_cursor_type_t` of the cursor the page wants.
    pub cursor: i32,

    /// Links Ctrl+Shift+clicked, and windows the page opened that CEF
    /// couldn't be given a browser for: tabs that come to the front.
    pub open_requests: Vec<String>,
    /// Windows the page opened (`window.open`, `target=_blank`), each with a
    /// browser CEF makes from this one (see `on_before_popup`), waiting for
    /// a tab: their states, already receiving that browser's changes.
    pub popups: Vec<SharedState>,
    /// A popup's browser, once CEF has made it, for the view to take.
    pub created: Option<Browser>,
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
    /// A new frame arrived since the view last looked.
    pub new_frame: bool,
    /// The page's frames that are playing sound (see `audio.rs`).
    pub audible: crate::audio::Audible,
    /// The page's frames playing a video that keeps the display awake (see
    /// `video.rs`).
    pub video: crate::video::Playing,
    /// How far up from the page's bottom edge what it keeps there under the
    /// toolbar reaches, in device pixels, as the dodge script last reported
    /// (see `floating.rs`).
    pub lift: f32,
    /// How often the page should be drawn, from what its frames change and
    /// its input (see `frame_rate.rs`).
    pub pacer: crate::frame_rate::Pacer,
    /// Its frame timer, against the display's vblanks (see `vsync.rs`).
    pub vsync: crate::vsync::Phase,
    /// Where GPUI draws the page's corners under its subsurface (see
    /// `corners.rs`), in the frame's pixels; set as the view is laid out.
    pub corner_squares: Vec<(i32, i32, i32, i32)>,
    /// A frame shown through the subsurface changed one of them since GPUI
    /// last drew.
    pub corners_changed: bool,
    /// The page entered (`true`) or left its fullscreen (the Fullscreen API)
    /// since the view last looked.
    pub fullscreen_request: Option<bool>,
    /// The embedded page took focus (see embed.rs).
    pub focus_request: bool,
    /// Where the embedded browser was placed, in DIPs (see embed.rs).
    pub embed_bounds: (i32, i32, i32, i32),
    /// The tab was opened for what turned out to be a download, and shows
    /// nothing: it closes, as in Chrome.
    pub close_request: bool,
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

    /// Sets the view's size (DIPs) and scale, for CEF too. Returns whether
    /// each changed.
    pub fn set_geometry(&mut self, view_size: (i32, i32), scale: f32) -> (bool, bool) {
        let changed = (self.view_size != view_size, self.scale != scale);
        self.view_size = view_size;
        self.scale = scale;
        if let Ok(mut geometry) = self.shared.geometry.lock() {
            *geometry = (view_size, scale);
        }
        changed
    }

    /// Takes CEF's newest frame: shown through the subsurface, or kept for
    /// GPUI to draw.
    fn take_painted(&mut self) {
        let Some((newest, frames)) = self
            .shared
            .painted
            .lock()
            .ok()
            .map(|mut painted| (painted.newest.take(), std::mem::take(&mut painted.frames)))
        else {
            return;
        };
        let painted_at = frames.last().map_or_else(Instant::now, |&(_, at)| at);
        for (share, at) in frames {
            self.pacer.frame(share, at);
        }
        if let Some(buffer) = newest {
            crate::perf::taken(painted_at.elapsed());
            self.paint(buffer, painted_at);
        }
    }

    /// Shows a frame CEF painted at `painted_at`.
    fn paint(&mut self, buffer: PaintedBuffer, painted_at: Instant) {
        let Some((device, queue)) = gpui_wgpu::external_texture::device() else {
            return;
        };
        let texture = self
            .frame_texture
            .get_or_insert_with(|| FrameTexture::new(device, queue));
        let import = crate::perf::time(crate::perf::Section::Import);
        // SAFETY: CEF and GPUI share the GPU and Vulkan driver.
        let frame = match unsafe { texture.update(&buffer) } {
            Ok(frame) => frame,
            Err(error) => {
                if !self.import_error_logged {
                    self.import_error_logged = true;
                    eprintln!("brwsr: can't show a GPU frame: {error}");
                }
                return;
            }
        };
        drop(import);
        let showed_page = self.page.as_ref().is_some_and(PageSurface::shows_page);
        let shown = self.page.as_mut().is_some_and(|page| {
            let _commit = crate::perf::time(crate::perf::Section::Commit);
            page.present(&subsurface::Frame {
                key: frame.key,
                fd: std::os::fd::AsFd::as_fd(&buffer.fd),
                offset: buffer.offset as u32,
                stride: buffer.stride,
                modifier: frame.modifier,
                format: frame.drm_format,
                size: frame.size,
                content: frame.content_size,
                damage: buffer.update,
            })
        });
        if shown {
            crate::perf::committed(painted_at.elapsed());
        }
        // Kept either way: GPUI draws it if the page gets covered.
        self.frame = Some(PaintedFrame::Gpu(frame.texture, frame.content_size));
        // GPUI draws this frame, or starts or stops drawing under the
        // subsurface.
        let shows_page = self.page.as_ref().is_some_and(PageSurface::shows_page);
        self.new_frame = !shown || shows_page != showed_page;
        // GPUI's copy of the page's corners may be out of date.
        if shown && !self.corner_squares.is_empty() {
            let squares = &self.corner_squares;
            self.corners_changed |= buffer.update.is_none_or(|damage| {
                squares
                    .iter()
                    .any(|&square| corners::overlap(damage, square))
            });
        }
    }

    /// Lets go of the browser's frame buffers while it's hidden.
    pub fn release_frame_buffers(&mut self) {
        if let Some(texture) = &mut self.frame_texture {
            texture.release_imports();
        }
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

    fn geometry(&self) -> ((i32, i32), f32) {
        self.shared
            .geometry
            .lock()
            .map(|geometry| *geometry)
            .unwrap_or_default()
    }
}

wrap_render_handler! {
    struct RenderHandlerImpl {
        handlers: Handlers,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let ((width, height), _) = self.handlers.geometry();
                rect.width = width.max(1);
                rect.height = height.max(1);
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let Some(screen_info) = screen_info else {
                return 0;
            };
            screen_info.device_scale_factor = self.handlers.geometry().1.max(1.);
            1
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            // Popup widgets (<select> menus) are not shown yet.
            if type_ != PaintElementType::VIEW || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF passes width*height BGRA pixels, valid for this call.
            let bgra = unsafe { std::slice::from_raw_parts(buffer, len) }.to_vec();
            crate::perf::painted(self.handlers.id, 1., false);
            self.handlers.send(move |state| {
                state.frame = Some(PaintedFrame::Cpu(bgra, width as u32, height as u32));
                state.new_frame = true;
                // These frames' changes aren't weighed: the display's rate.
                state.pacer.frame(1., std::time::Instant::now());
            });
        }

        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            let Some(info) = info else { return };
            if type_ != PaintElementType::VIEW {
                return;
            }
            match PaintedBuffer::new(info) {
                Ok(buffer) => {
                    let share = buffer.share();
                    let (tell, superseded) = self.handlers.shared.paint(buffer);
                    crate::perf::painted(self.handlers.id, share, superseded);
                    if tell {
                        self.handlers.send(State::take_painted);
                    }
                }
                Err(error) => self.handlers.send(move |state| {
                    if !state.import_error_logged {
                        state.import_error_logged = true;
                        eprintln!("brwsr: can't show a GPU frame: {error}");
                    }
                }),
            }
        }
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
            if frame.is_some_and(|frame| frame.is_main() != 0) {
                let url = url.map(|url| url.to_string()).unwrap_or_default();
                self.handlers.update(move |state| {
                    // A different site: its favicon (if any) is announced
                    // anew, and the last one's doesn't stay meanwhile.
                    let host = host_of(&url);
                    if host != state.page_host {
                        state.favicon_url = None;
                        state.favicon = None;
                        state.page_host = host;
                    }
                    state.url = url;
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
            if let Some((frame, audible)) = crate::audio::report(&message) {
                self.handlers.send(move |state| {
                    let was = state.audible.any();
                    state.audible.set(frame, audible);
                    state.changed |= was != state.audible.any();
                });
                return 1;
            }
            if let Some((frame, video)) = crate::video::report(&message) {
                self.handlers.send(move |state| {
                    let was = state.video.any();
                    state.video.set(frame, video);
                    state.changed |= was != state.video.any();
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

        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: ::std::os::raw::c_ulong,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            let cursor = *type_.as_ref() as i32;
            self.handlers.update(move |state| state.cursor = cursor);
            // Handled: the view sets the cursor.
            1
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
                crate::adblock::on_load_start(frame);
                crate::audio::on_load_start(frame);
                crate::video::on_load_start(frame);
                let id = CefString::from(&frame.identifier()).to_string();
                let main = frame.is_main() != 0;
                let dodge = DODGE.lock().ok().and_then(|dodge| *dodge);
                if main && dodge.is_some() {
                    run_dodge_script(frame, dodge);
                }
                let room = ROOM.lock().ok().and_then(|room| *room);
                if main && room.is_some() {
                    run_room_script(frame, room);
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
            // CEF asks the popup's size before its tab's view is laid out:
            // the page's, which it will have.
            if let Ok(mut geometry) = shared.geometry.lock() {
                *geometry = self.handlers.geometry();
            }
            if crate::embed::on() {
                // Windowed, where the page is, in the window's surface: the
                // surface is set past what the cef crate copies (see
                // `embed::adapt`).
                let (x, y, width, height) =
                    crate::embed::placed().map_or((0, 0, 800, 600), |placed| placed.dips);
                window_info.windowless_rendering_enabled = 0;
                window_info.shared_texture_enabled = 0;
                window_info.bounds = Rect { x, y, width, height };
                window_info.runtime_style = RuntimeStyle::ALLOY;
            } else {
                window_info.windowless_rendering_enabled = 1;
                window_info.shared_texture_enabled = shared_texture() as _;
            }
            settings.background_color = BACKGROUND;
            *client = Some(new_client(Handlers {
                id,
                shared: shared.clone(),
            }));
            POPUPS.with_borrow_mut(|popups| popups.insert((browser.identifier(), popup_id), id));
            // Before any of the popup's own changes in the inbox, so its
            // state is there for them.
            self.handlers.update(move |state| {
                let popup = State::adopt(id, shared);
                popup.borrow_mut().url = url;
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
            // Chromium can't show its own menus for an off-screen browser;
            // the view shows one instead.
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
            if browser.is_some_and(|browser| browser.has_document() == 0) {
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
            if crate::embed::on() {
                self.handlers.send(|state| state.focus_request = true);
            }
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
            render: RenderHandler,
            display: DisplayHandler,
            load: LoadHandler,
            life_span: LifeSpanHandler,
            context_menu: ContextMenuHandler,
            request: RequestHandler,
            download: DownloadHandler,
            focus: FocusHandler,
            handlers: Handlers,
        }

        impl Client {
            fn render_handler(&self) -> Option<RenderHandler> {
                Some(self.render.clone())
            }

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

            // Holds nothing, so made as asked for.
            fn permission_handler(&self) -> Option<PermissionHandler> {
                Some(PermissionHandlerImpl::new())
            }

            // CEF's patch reports each frame of an embedded page this way
            // (see embed.rs).
            fn on_process_message_received(
                &self,
                browser: Option<&mut Browser>,
                _frame: Option<&mut Frame>,
                source_process: ProcessId,
                message: Option<&mut ProcessMessage>,
            ) -> ::std::os::raw::c_int {
                let (Some(browser), Some(message)) = (browser, message) else {
                    return 0;
                };
                let Some(share) = crate::embed::frame_share(source_process, message) else {
                    return 0;
                };
                if let Some(host) = browser.host() {
                    crate::embed::frame(&self.handlers.shared.pacing, &host, share);
                }
                1
            }
        }
    }
}

use client_impl::ClientImpl;

/// Where a page sets no background: opaque white, like Chrome. CEF's
/// default (0) makes off-screen pages transparent there, which the page's
/// subsurface (XRGB, alpha ignored) shows as black.
const BACKGROUND: u32 = 0xFFFF_FFFF;

/// Whether frames come as GPU buffers (dmabufs) rather than as CPU pixels
/// through `on_paint` (`BRWSR_CPU_FRAMES`).
pub fn shared_texture() -> bool {
    std::env::var_os("BRWSR_CPU_FRAMES").is_none()
}

/// The handlers for one browser, reporting through `handlers`.
fn new_client(handlers: Handlers) -> Client {
    let life_span = LifeSpanHandlerImpl::new(handlers.clone());
    if crate::embed::on() {
        crate::embed::adapt(&life_span);
    }
    ClientImpl::new(
        RenderHandlerImpl::new(handlers.clone()),
        DisplayHandlerImpl::new(handlers.clone()),
        LoadHandlerImpl::new(handlers.clone()),
        life_span,
        ContextMenuHandlerImpl::new(handlers.clone()),
        RequestHandlerImpl::new(handlers.clone()),
        DownloadHandlerImpl::new(handlers.clone()),
        FocusHandlerImpl::new(handlers.clone()),
        handlers,
    )
}

/// Creates an off-screen browser for `url`, reporting to `state`, on CEF's
/// thread; waits for it. `shared_texture` selects the GPU frame path;
/// otherwise frames come through `on_paint` (CPU).
pub fn create_browser(
    state: &State,
    url: &str,
    frame_rate: i32,
    shared_texture: bool,
) -> Option<Browser> {
    let handlers = Handlers {
        id: state.id,
        shared: state.shared.clone(),
    };
    let url = url.to_string();
    let embed_bounds = crate::embed::on().then(|| {
        let (width, height) = state.view_size;
        let (x, y) = state.origin;
        let zoom = crate::webview::PAGE_ZOOM;
        ((x / zoom).round() as i32, (y / zoom).round() as i32, width.max(1), height.max(1))
    });
    crate::cef_app::on_ui_thread(move || {
        if let Some(bounds) = embed_bounds {
            let settings = BrowserSettings {
                background_color: BACKGROUND,
                ..Default::default()
            };
            let mut client = new_client(handlers);
            let mut context = crate::adblock::request_context();
            return crate::embed::create_browser(bounds, &mut client, &url, &settings, context.as_mut());
        }
        let window_info = WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: shared_texture as _,
            ..Default::default()
        };
        let settings = BrowserSettings {
            windowless_frame_rate: frame_rate,
            background_color: BACKGROUND,
            ..Default::default()
        };
        let mut client = new_client(handlers);
        // Checks requests against the ad blocker's lists.
        let mut context = crate::adblock::request_context();
        browser_host_create_browser_sync(
            Some(&window_info),
            Some(&mut client),
            Some(&url.as_str().into()),
            Some(&settings),
            None,
            context.as_mut(),
        )
    })
    .flatten()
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
