//! Chromium draws each page itself, straight into a subsurface of the
//! window, instead of off screen into buffers brwsr then shows (webview.rs's
//! off-screen path, still there with `BRWSR_OFF_SCREEN=1`). It needs CEF
//! built with the Wayland embedding of chromiumembedded/cef#2804 (open pull
//! requests #4233, #4391 to #4393) and brwsr's own patch on top, which
//! cllpse/brwsr-cef's `wayland-embed` branch builds and cef.sh fetches.
//! Without that CEF, browsers fail to open.
//!
//! Measured at 4K/165 Hz against the off-screen path (docs/benchmarks.md):
//! scrolling took 14.2 W instead of 18.9 W, the GPU 32% busy instead of
//! 53%, and Chrome's 6.2 ms frame times instead of 6.9 ms; WebGL 25 W
//! instead of 40 W.
//!
//! What changes then:
//! - Chromium runs on Ozone/Wayland, on GPUI's own connection
//!   (`cef_settings_t.wayland_display`), which a subsurface needs: a
//!   wl_surface belongs to one connection.
//! - Each browser is windowed, its surface a subsurface of the window's
//!   (`cef_window_info_t.parent_wayland_surface`), placed with
//!   `CefBrowserHost::SetWindowBounds`. Background tabs are hidden with
//!   `WasHidden`, as before. A page's popup windows are made the same way
//!   (`adapt`).
//! - Pages are drawn at 150% by Chromium's device scale factor
//!   (`--force-device-scale-factor`), as the off-screen path reports it.
//! - The compositor gives Chromium its input itself, so the view forwards
//!   none to CEF. GPUI still gets the pointer's input over the page, as
//!   events of its own (`forward_pointer`): what the window does with it
//!   (the floating toolbar's hiding while reading, focus, closing a menu,
//!   the frame rate) stays as it was.
//! - What GPUI draws over the page (the floating toolbar, the context menu,
//!   suggestions) is shown above it in subsurfaces of brwsr's own, as the
//!   floating toolbar is off screen (`subsurface::Overlay`). Chromium puts
//!   its subsurfaces under them. They take the pointer's input there, which
//!   goes to GPUI the same way.
//! - Pages whose frames change little are drawn at 30 fps as off screen
//!   (`frame_rate.rs`, `Pacing`): Chromium reports the share of the page
//!   each frame changed, and `SetWindowlessFrameRate` throttles it.
//!
//! Not handled: the corners under Hyprland's rounding (corners.rs), and the
//! performance log's frame figures, which come from the off-screen path.
//!
//! The new API is CEF's "next" version. Its struct fields are appended to
//! those of version 15800, which the cef crate binds, and CEF reads a field
//! only when the struct's `size` covers it. Its one new method,
//! `set_window_bounds`, is the last of `cef_browser_host_t` for a client of
//! that version, where the crate's bindings (of the experimental version)
//! have `set_ax_viewport_collapse`: the process declares version "next"
//! (`api_version`), and calls it through that slot.

use crate::frame_rate::Pacer;
use gpui_kit::AppContext as _;
use cef::{rc::ConvertParam as _, rc::ConvertReturnValue as _, rc::Rc as _, *};
use futures::{StreamExt as _, channel::mpsc};
use std::{
    ffi::{c_int, c_void},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Whether pages are embedded: unless `BRWSR_OFF_SCREEN=1` asks for the
/// off-screen path.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("BRWSR_OFF_SCREEN").is_none_or(|value| value != "1"))
}

/// The CEF API version the process declares (see the module's docs).
pub fn api_version() -> i32 {
    if on() { sys::CEF_API_VERSION_NEXT } else { sys::CEF_API_VERSION_LAST }
}

/// `cef_settings_t` of version "next" on Linux: `wayland_display` appended.
#[repr(C)]
struct SettingsNext {
    base: sys::_cef_settings_t,
    wayland_display: *mut c_void,
}

/// `cef_window_info_t` of version "next" on Linux: the parent surfaces
/// appended.
#[repr(C)]
struct WindowInfoNext {
    base: sys::_cef_window_info_t,
    parent_wayland_surface: *mut c_void,
    parent_xdg_surface: *mut c_void,
}

type SetWindowBounds = unsafe extern "C" fn(*mut sys::_cef_browser_host_t, *const sys::_cef_rect_t);

/// GPUI's wl_display and its window's wl_surface, once the window is open.
#[derive(Clone, Copy)]
pub struct Surfaces {
    pub display: *mut c_void,
    pub surface: *mut c_void,
}

// SAFETY: plain pointers to GPUI's display and surface, which live as long as
// the window; CEF's thread only hands them to Chromium.
unsafe impl Send for Surfaces {}
unsafe impl Sync for Surfaces {}

static SURFACES: OnceLock<Surfaces> = OnceLock::new();

/// The window's display and surface, from GPUI. brwsr has one window, and
/// pages are embedded in it.
pub fn surfaces_of(window: &gpui_kit::Window) -> Result<Surfaces, String> {
    use raw_window_handle::{HasDisplayHandle as _, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    let display = match window.display_handle().map_err(|error| error.to_string())?.as_raw() {
        RawDisplayHandle::Wayland(handle) => handle.display.as_ptr(),
        _ => return Err("not a Wayland display".into()),
    };
    let surface = match HasWindowHandle::window_handle(window).map_err(|error| error.to_string())?.as_raw() {
        RawWindowHandle::Wayland(handle) => handle.surface.as_ptr(),
        _ => return Err("not a Wayland window".into()),
    };
    Ok(Surfaces { display, surface })
}

/// The surfaces pages are embedded in, once CEF has started with them.
pub fn surfaces() -> Option<Surfaces> {
    SURFACES.get().copied()
}

/// `cef::initialize`, with GPUI's display for Chromium to share.
pub fn initialize(args: &args::Args, settings: &Settings, app: &mut App, surfaces: Surfaces) -> i32 {
    let _ = SURFACES.set(surfaces);
    let main_args: sys::_cef_main_args_t = args.as_main_args().clone().into();
    let mut settings = SettingsNext {
        base: settings.clone().into(),
        wayland_display: surfaces.display,
    };
    settings.base.size = size_of::<SettingsNext>();
    // SAFETY: the structs outlive the call; CEF takes the reference added to
    // the app.
    unsafe {
        app.add_ref();
        sys::cef_initialize(
            &main_args,
            &settings.base,
            ImplApp::get_raw(app),
            std::ptr::null_mut(),
        )
    }
}

/// `browser_host_create_browser_sync` for a windowed browser in the window's
/// surface, at `bounds` (DIPs of Chromium's scale, relative to the window).
/// On CEF's UI thread.
pub fn create_browser(
    bounds: (i32, i32, i32, i32),
    client: &mut Client,
    url: &str,
    settings: &BrowserSettings,
    context: Option<&mut RequestContext>,
) -> Option<Browser> {
    let surfaces = surfaces()?;
    let (x, y, width, height) = bounds;
    let window_info = WindowInfo {
        bounds: Rect { x, y, width, height },
        runtime_style: RuntimeStyle::ALLOY,
        ..Default::default()
    };
    let mut window_info = WindowInfoNext {
        base: window_info.into(),
        parent_wayland_surface: surfaces.surface,
        parent_xdg_surface: std::ptr::null_mut(),
    };
    window_info.base.size = size_of::<WindowInfoNext>();
    let url = CefString::from(url);
    let settings: sys::_cef_browser_settings_t = settings.clone().into();
    // SAFETY: the structs outlive the call; CEF takes the references added
    // to the client and the context.
    let browser = unsafe {
        client.add_ref();
        let context = context
            .map(|context| {
                context.add_ref();
                ImplRequestContext::get_raw(context)
            })
            .unwrap_or(std::ptr::null_mut());
        sys::cef_browser_host_create_browser_sync(
            &window_info.base,
            ImplClient::get_raw(client),
            (&url).into_raw(),
            &settings,
            std::ptr::null_mut(),
            context,
        )
    };
    (!browser.is_null()).then(|| browser.wrap_result())
}

/// Places the browser in the window: `CefBrowserHost::SetWindowBounds`, in
/// DIPs of Chromium's scale.
pub fn set_bounds(host: &BrowserHost, bounds: (i32, i32, i32, i32)) {
    let raw = ImplBrowserHost::get_raw(host);
    if raw.is_null() {
        return;
    }
    let (x, y, width, height) = bounds;
    let rect = sys::_cef_rect_t { x, y, width, height };
    // SAFETY: CEF's struct for a client of version "next", whose last member
    // is set_window_bounds (see the module's docs), checked against its size.
    unsafe {
        if (*raw).base.size < size_of::<sys::_cef_browser_host_t>() {
            return;
        }
        let slot = (*raw).set_ax_viewport_collapse;
        if let Some(slot) = slot {
            let set_window_bounds: SetWindowBounds = std::mem::transmute(slot);
            set_window_bounds(raw, &rect);
        }
    }
}

/// A view's bounds in the window, in DIPs of Chromium's scale (`zoom`: the
/// device scale factor it's forced to).
pub fn bounds_in_dips(origin: (f32, f32), size: (f32, f32), zoom: f32) -> (i32, i32, i32, i32) {
    let x = (origin.0 / zoom).round() as i32;
    let y = (origin.1 / zoom).round() as i32;
    let right = ((origin.0 + size.0) / zoom).round() as i32;
    let bottom = ((origin.1 + size.1) / zoom).round() as i32;
    (x, y, (right - x).max(1), (bottom - y).max(1))
}

/// Where the page is, as last laid out: in DIPs of Chromium's scale, and
/// its origin in the window in logical pixels. Every tab's page is in the
/// same place, so a new tab or a popup opens there.
#[derive(Clone, Copy)]
pub struct Placed {
    pub dips: (i32, i32, i32, i32),
    pub origin: (f32, f32),
}

static PLACED: Mutex<Option<Placed>> = Mutex::new(None);

/// Notes where the page is (see `Placed`).
pub fn set_placed(placed: Placed) {
    if let Ok(mut slot) = PLACED.lock() {
        *slot = Some(placed);
    }
}

pub fn placed() -> Option<Placed> {
    PLACED.lock().ok().and_then(|placed| *placed)
}

// --- The frame rate ---

/// The frame rate of an embedded page, as off screen (see `frame_rate.rs`):
/// the display's, or `LOW_RATE` while its frames change little. Chromium
/// reports each frame's change on CEF's UI thread, where it's weighed at
/// once (`frame`), so GPUI's thread doesn't wake for frames; input and sound
/// come from GPUI's thread (`input`, `set_audible`).
#[derive(Default)]
pub struct Pacing {
    pacer: Pacer,
    audible: bool,
    /// The rate CEF was given: 0 for the display's.
    set: i32,
}

impl Pacing {
    /// Gives CEF the rate the page should have now, if it changed. CEF's
    /// patch throttles an embedded browser at a rate above 0, and lets it
    /// draw with the display at 0.
    fn apply(&mut self, host: &BrowserHost, now: Instant) {
        let rate = self.pacer.rate(self.audible, now);
        let set = if rate >= self.pacer.full_rate() { 0 } else { rate };
        if set != self.set {
            self.set = set;
            host.set_windowless_frame_rate(set);
        }
    }
}

/// The display's rate, `rate` frames a second.
pub fn set_full_rate(pacing: &Mutex<Pacing>, rate: i32) {
    if let Ok(mut pacing) = pacing.lock() {
        pacing.pacer = Pacer::new(rate, Instant::now());
    }
}

/// Chromium committed a frame that changed `share` of the page. On CEF's UI
/// thread.
pub fn frame(pacing: &Mutex<Pacing>, host: &BrowserHost, share: f64) {
    let now = Instant::now();
    if let Ok(mut pacing) = pacing.lock() {
        pacing.pacer.frame(share, now);
        pacing.apply(host, now);
    }
}

/// The page got input: the display's rate at once.
pub fn input(pacing: &Mutex<Pacing>, host: &BrowserHost) {
    let now = Instant::now();
    if let Ok(mut pacing) = pacing.lock() {
        pacing.pacer.input(now);
        pacing.apply(host, now);
    }
}

/// Whether the page plays sound, which keeps the display's rate.
pub fn set_audible(pacing: &Mutex<Pacing>, host: &BrowserHost, audible: bool) {
    if let Ok(mut pacing) = pacing.lock()
        && pacing.audible != audible
    {
        pacing.audible = audible;
        pacing.apply(host, Instant::now());
    }
}

/// The share of the page a frame changed, from the process message CEF's
/// patch sends for each frame of an embedded browser.
pub fn frame_share(source: ProcessId, message: &ProcessMessage) -> Option<f64> {
    if source != ProcessId::BROWSER || CefString::from(&message.name()).to_string() != "WaylandEmbeddedFrame" {
        return None;
    }
    Some(message.argument_list()?.double(0))
}

// --- Popups ---

type OnBeforePopup = unsafe extern "C" fn(
    *mut sys::_cef_life_span_handler_t,
    *mut sys::_cef_browser_t,
    *mut sys::_cef_frame_t,
    c_int,
    *const sys::cef_string_t,
    *const sys::cef_string_t,
    sys::cef_window_open_disposition_t,
    c_int,
    *const sys::cef_popup_features_t,
    *mut sys::_cef_window_info_t,
    *mut *mut sys::_cef_client_t,
    *mut sys::_cef_browser_settings_t,
    *mut *mut sys::_cef_dictionary_value_t,
    *mut c_int,
) -> c_int;

/// The cef crate's `on_before_popup`, which calls brwsr's.
static ON_BEFORE_POPUP: OnceLock<OnBeforePopup> = OnceLock::new();

/// Lets the life span handler's `on_before_popup` embed the popup: the cef
/// crate copies only the window info's fields of version 15800 in and back
/// out, so the parent surface, past them, is set here after brwsr's handler
/// made the popup windowed (see `client::LifeSpanHandlerImpl`).
pub fn adapt(handler: &LifeSpanHandler) {
    let raw = ImplLifeSpanHandler::get_raw(handler);
    if raw.is_null() {
        return;
    }
    // SAFETY: the handler's own struct, not yet handed to CEF.
    unsafe {
        let Some(original) = (*raw).on_before_popup else { return };
        if std::ptr::fn_addr_eq(original, on_before_popup as OnBeforePopup) {
            return;
        }
        let _ = ON_BEFORE_POPUP.set(original);
        (*raw).on_before_popup = Some(on_before_popup);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn on_before_popup(
    handler: *mut sys::_cef_life_span_handler_t,
    browser: *mut sys::_cef_browser_t,
    frame: *mut sys::_cef_frame_t,
    popup_id: c_int,
    target_url: *const sys::cef_string_t,
    target_frame_name: *const sys::cef_string_t,
    target_disposition: sys::cef_window_open_disposition_t,
    user_gesture: c_int,
    popup_features: *const sys::cef_popup_features_t,
    window_info: *mut sys::_cef_window_info_t,
    client: *mut *mut sys::_cef_client_t,
    settings: *mut sys::_cef_browser_settings_t,
    extra_info: *mut *mut sys::_cef_dictionary_value_t,
    no_javascript_access: *mut c_int,
) -> c_int {
    let Some(original) = ON_BEFORE_POPUP.get() else {
        return 1;
    };
    // SAFETY: CEF's arguments, passed on as they came.
    let cancel = unsafe {
        original(
            handler,
            browser,
            frame,
            popup_id,
            target_url,
            target_frame_name,
            target_disposition,
            user_gesture,
            popup_features,
            window_info,
            client,
            settings,
            extra_info,
            no_javascript_access,
        )
    };
    if cancel == 0
        && !window_info.is_null()
        && let Some(surfaces) = surfaces()
    {
        // SAFETY: CEF's window info for the popup, as large as its `size`.
        unsafe {
            if (*window_info).windowless_rendering_enabled == 0 {
                if (*window_info).size >= size_of::<WindowInfoNext>() {
                    let next = window_info.cast::<WindowInfoNext>();
                    (*next).parent_wayland_surface = surfaces.surface;
                    (*next).parent_xdg_surface = std::ptr::null_mut();
                } else {
                    eprintln!("brwsr: CEF's popup window info has no parent surface");
                }
            }
        }
    }
    cancel
}

// --- The pointer over Chromium's surfaces and the overlays ---

/// What the pointer did, from its thread, by surface protocol id. Positions
/// are in the surface, in logical pixels.
enum PointerEvent {
    Enter { surface: u32, at: (f64, f64) },
    Leave { surface: u32 },
    Motion { at: (f64, f64) },
    Button { button: u32, pressed: bool },
    /// One frame's scrolling: in pixels (touchpads), and in wheel notches.
    Scroll { pixels: (f64, f64), notches: (f64, f64) },
}

/// The overlays' surfaces (`subsurface::Overlay`), which get the default
/// cursor: GPUI sets its cursor only while the pointer is over its own.
static OVERLAY_SURFACES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// An overlay's surface, by protocol id (see `OVERLAY_SURFACES`).
pub fn add_overlay_surface(id: u32) {
    if let Ok(mut surfaces) = OVERLAY_SURFACES.lock() {
        surfaces.push(id);
    }
}

fn is_overlay_surface(id: u32) -> bool {
    OVERLAY_SURFACES.lock().is_ok_and(|surfaces| surfaces.contains(&id))
}

/// Set to end the pointer's thread (`stop_pointer`).
static STOP: AtomicBool = AtomicBool::new(false);
type Stopper = (wayland_client::Connection, wayland_client::QueueHandle<PointerThread>, std::sync::mpsc::Receiver<()>);
static STOPPER: Mutex<Option<Stopper>> = Mutex::new(None);

/// Gives GPUI the pointer's input over surfaces it doesn't know: Chromium's
/// page and popups, and the overlays above them. GPUI's own surface gets
/// the pointer only where nothing covers it, so over the page GPUI would
/// otherwise see none of it.
///
/// A thread of its own, on GPUI's connection and an event queue of its own,
/// binds the seat's pointer: every `wl_pointer` of the connection gets each
/// event. Events go to GPUI's thread, which hands them to the window as its
/// own (`Window::dispatch_event`), at the place in the window: the
/// overlay's, or the page's.
pub fn forward_pointer(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    if !on() {
        return;
    }
    let (conn, gpui_surface) = match crate::subsurface::connection_of(window) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("brwsr: no pointer over embedded pages: {error}");
            return;
        }
    };
    let (sender, mut receiver) = mpsc::unbounded();
    let (stopped, on_stop) = std::sync::mpsc::channel();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let _ = conn.flush();
    if let Ok(mut stopper) = STOPPER.lock() {
        *stopper = Some((conn.clone(), qh.clone(), on_stop));
    }
    let spawned = std::thread::Builder::new().name("brwsr-pointer".into()).spawn(move || {
        let mut state = PointerThread {
            sender,
            qh,
            pointer: None,
            shapes: None,
            shape: None,
            wheel: false,
            scroll: None,
        };
        while !STOP.load(Ordering::Relaxed) {
            if let Err(error) = queue.blocking_dispatch(&mut state) {
                eprintln!("brwsr: pointer dispatch: {error}");
                break;
            }
        }
        let _ = stopped.send(());
    });
    if let Err(error) = spawned {
        eprintln!("brwsr: no pointer over embedded pages: {error}");
        return;
    }
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let mut forward = Forward {
            gpui_surface,
            on: None,
            at: (0., 0.),
            position: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
            pressed: None,
            clicks: 0,
            last_click: None,
        };
        while let Some(event) = receiver.next().await {
            let _ = cx.update_window(handle, |_, window, cx| forward.handle(event, window, cx));
        }
    })
    .detach();
}

/// Ends the pointer's thread, before GPUI disconnects from the display.
pub fn stop_pointer() {
    let Some((conn, qh, stopped)) = STOPPER.lock().ok().and_then(|mut stopper| stopper.take()) else {
        return;
    };
    STOP.store(true, Ordering::Relaxed);
    // An event for its queue, to wake it.
    conn.display().sync(&qh, ());
    let _ = conn.flush();
    let _ = stopped.recv_timeout(Duration::from_millis(200));
}

/// The pointer's thread: its pointer and the scrolling of the current
/// frame.
struct PointerThread {
    sender: mpsc::UnboundedSender<PointerEvent>,
    qh: wayland_client::QueueHandle<PointerThread>,
    pointer: Option<wayland_client::protocol::wl_pointer::WlPointer>,
    shapes: Option<CursorShapeManager>,
    shape: Option<CursorShapeDevice>,
    /// The frame's scrolling comes from a wheel: its continuous values are
    /// left out, as GPUI does.
    wheel: bool,
    scroll: Option<((f64, f64), (f64, f64))>,
}

use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1 as CursorShapeDevice},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1 as CursorShapeManager,
};

impl PointerThread {
    fn send(&self, event: PointerEvent) {
        let _ = self.sender.unbounded_send(event);
    }

    fn shape_device(&mut self) {
        if self.shape.is_none()
            && let (Some(shapes), Some(pointer)) = (&self.shapes, &self.pointer)
        {
            self.shape = Some(shapes.get_pointer(pointer, &self.qh, ()));
        }
    }

    fn scrolled(&mut self) -> &mut ((f64, f64), (f64, f64)) {
        self.scroll.get_or_insert(((0., 0.), (0., 0.)))
    }
}

impl wayland_client::Dispatch<wayland_client::protocol::wl_registry::WlRegistry, ()> for PointerThread {
    fn event(
        state: &mut Self,
        registry: &wayland_client::protocol::wl_registry::WlRegistry,
        event: wayland_client::protocol::wl_registry::Event,
        _: &(),
        _: &wayland_client::Connection,
        qh: &wayland_client::QueueHandle<Self>,
    ) {
        use wayland_client::protocol::{wl_registry::Event, wl_seat::WlSeat};
        let Event::Global { name, interface, version } = event else {
            return;
        };
        match interface.as_str() {
            // The first seat: the desktop has one.
            "wl_seat" if state.pointer.is_none() => {
                registry.bind::<WlSeat, _, _>(name, version.min(8), qh, ());
            }
            "wp_cursor_shape_manager_v1" => {
                state.shapes = Some(registry.bind(name, 1, qh, ()));
                state.shape_device();
            }
            _ => {}
        }
    }
}

impl wayland_client::Dispatch<wayland_client::protocol::wl_seat::WlSeat, ()> for PointerThread {
    fn event(
        state: &mut Self,
        seat: &wayland_client::protocol::wl_seat::WlSeat,
        event: wayland_client::protocol::wl_seat::Event,
        _: &(),
        _: &wayland_client::Connection,
        qh: &wayland_client::QueueHandle<Self>,
    ) {
        use wayland_client::{WEnum, protocol::wl_seat::{Capability, Event}};
        if let Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event
            && capabilities.contains(Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(qh, ()));
            state.shape_device();
        }
    }
}

impl wayland_client::Dispatch<wayland_client::protocol::wl_pointer::WlPointer, ()> for PointerThread {
    fn event(
        state: &mut Self,
        _: &wayland_client::protocol::wl_pointer::WlPointer,
        event: wayland_client::protocol::wl_pointer::Event,
        _: &(),
        _: &wayland_client::Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
        use wayland_client::{
            Proxy as _, WEnum,
            protocol::wl_pointer::{Axis, AxisSource, ButtonState, Event},
        };
        let axis = |axis: Axis, value: f64| match axis {
            Axis::HorizontalScroll => (value, 0.),
            _ => (0., value),
        };
        match event {
            Event::Enter { serial, surface: wl_surface, surface_x, surface_y } => {
                let surface = wl_surface.id().protocol_id();
                if is_overlay_surface(surface)
                    && let Some(shape) = &state.shape
                {
                    shape.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                state.send(PointerEvent::Enter { surface, at: (surface_x, surface_y) });
            }
            Event::Leave { surface, .. } => {
                state.send(PointerEvent::Leave { surface: surface.id().protocol_id() });
            }
            Event::Motion { surface_x, surface_y, .. } => {
                state.send(PointerEvent::Motion { at: (surface_x, surface_y) });
            }
            Event::Button { button, state: WEnum::Value(pressed), .. } => {
                state.send(PointerEvent::Button { button, pressed: pressed == ButtonState::Pressed });
            }
            Event::AxisSource { axis_source: WEnum::Value(source) } => {
                state.wheel = source == AxisSource::Wheel;
            }
            Event::Axis { axis: WEnum::Value(which), value, .. } => {
                if !state.wheel {
                    let (x, y) = axis(which, value);
                    let (pixels, _) = state.scrolled();
                    pixels.0 += x;
                    pixels.1 += y;
                }
            }
            Event::AxisDiscrete { axis: WEnum::Value(which), discrete } => {
                let (x, y) = axis(which, discrete as f64);
                let (_, notches) = state.scrolled();
                notches.0 += x;
                notches.1 += y;
            }
            Event::AxisValue120 { axis: WEnum::Value(which), value120 } => {
                let (x, y) = axis(which, value120 as f64 / 120.);
                let (_, notches) = state.scrolled();
                notches.0 += x;
                notches.1 += y;
            }
            Event::Frame => {
                state.wheel = false;
                if let Some((pixels, notches)) = state.scroll.take() {
                    state.send(PointerEvent::Scroll { pixels, notches });
                }
            }
            _ => {}
        }
    }
}

impl wayland_client::Dispatch<wayland_client::protocol::wl_callback::WlCallback, ()> for PointerThread {
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_callback::WlCallback,
        _: wayland_client::protocol::wl_callback::Event,
        _: &(),
        _: &wayland_client::Connection,
        _: &wayland_client::QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(PointerThread: ignore CursorShapeManager);
wayland_client::delegate_noop!(PointerThread: ignore CursorShapeDevice);

/// Linux's button codes (input-event-codes.h).
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

/// As GPUI's Wayland client counts clicks, and scrolls.
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const DOUBLE_CLICK_DISTANCE: f32 = 5.;
const SCROLL_LINES: f32 = 3.;
const SCROLL_PIXELS: f32 = 3.;

/// The pointer's state on GPUI's thread, for the events it gives the window.
struct Forward {
    gpui_surface: u32,
    /// The surface the pointer is over, unless it's GPUI's own.
    on: Option<u32>,
    /// Where on it.
    at: (f64, f64),
    /// Where in the window, as last given.
    position: gpui_kit::Point<gpui_kit::Pixels>,
    pressed: Option<gpui_kit::MouseButton>,
    clicks: usize,
    last_click: Option<(Instant, gpui_kit::MouseButton, gpui_kit::Point<gpui_kit::Pixels>)>,
}

impl Forward {
    /// Where the pointer is in the window: on an overlay, from its place;
    /// on anything else of Chromium's, from the page's.
    fn locate(&mut self) -> Option<gpui_kit::Point<gpui_kit::Pixels>> {
        let surface = self.on?;
        let origin = crate::subsurface::overlay_origin(surface).or_else(|| placed().map(|placed| placed.origin))?;
        self.position = gpui_kit::point(
            gpui_kit::px(origin.0 + self.at.0 as f32),
            gpui_kit::px(origin.1 + self.at.1 as f32),
        );
        Some(self.position)
    }

    fn handle(&mut self, event: PointerEvent, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        use gpui_kit::{
            MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection,
            PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px,
        };
        let modifiers = window.modifiers();
        let input = match event {
            PointerEvent::Enter { surface, at } => {
                self.pressed = None;
                if surface == self.gpui_surface {
                    self.on = None;
                    return;
                }
                self.on = Some(surface);
                self.at = at;
                let Some(position) = self.locate() else { return };
                PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers })
            }
            PointerEvent::Leave { surface } => {
                if self.on != Some(surface) {
                    return;
                }
                self.on = None;
                let pressed_button = self.pressed.take();
                // Onto GPUI's surface, whose own events may have come first:
                // the pointer is in the window.
                if window.is_window_hovered() {
                    return;
                }
                PlatformInput::MouseExited(MouseExitEvent { position: self.position, pressed_button, modifiers })
            }
            PointerEvent::Motion { at } => {
                self.at = at;
                let Some(position) = self.locate() else { return };
                PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: self.pressed, modifiers })
            }
            PointerEvent::Button { button, pressed } => {
                let button = match button {
                    BTN_LEFT => MouseButton::Left,
                    BTN_RIGHT => MouseButton::Right,
                    BTN_MIDDLE => MouseButton::Middle,
                    BTN_SIDE => MouseButton::Navigate(NavigationDirection::Back),
                    BTN_EXTRA => MouseButton::Navigate(NavigationDirection::Forward),
                    _ => return,
                };
                let Some(position) = self.locate() else { return };
                if pressed {
                    let now = Instant::now();
                    let again = self.last_click.is_some_and(|(at, last, place)| {
                        now.duration_since(at) < DOUBLE_CLICK_INTERVAL
                            && last == button
                            && (f32::from(place.x - position.x)).abs() <= DOUBLE_CLICK_DISTANCE
                            && (f32::from(place.y - position.y)).abs() <= DOUBLE_CLICK_DISTANCE
                    });
                    self.clicks = if again { self.clicks + 1 } else { 1 };
                    self.last_click = Some((now, button, position));
                    self.pressed = Some(button);
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: self.clicks,
                        first_mouse: false,
                    })
                } else {
                    self.pressed = None;
                    PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: self.clicks })
                }
            }
            PointerEvent::Scroll { pixels, notches } => {
                let Some(position) = self.locate() else { return };
                // Up the page is positive, as GPUI has it; with Shift,
                // across.
                let flip = |(x, y): (f64, f64), by: f32| {
                    let (x, y) = (-(x as f32) * by, -(y as f32) * by);
                    if modifiers.shift { (x + y, 0.) } else { (x, y) }
                };
                let delta = if pixels != (0., 0.) {
                    let (x, y) = flip(pixels, SCROLL_PIXELS);
                    ScrollDelta::Pixels(point(px(x), px(y)))
                } else {
                    let (x, y) = flip(notches, SCROLL_LINES);
                    ScrollDelta::Lines(point(x, y))
                };
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta,
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                })
            }
        };
        window.dispatch_event(input, cx);
    }
}
