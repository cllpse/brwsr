//! Chromium draws each page itself, straight into a subsurface of the
//! window. It needs CEF
//! built with the Wayland embedding of chromiumembedded/cef#2804 (open pull
//! requests #4233, #4391 to #4393) and brwsr's own patch on top, which
//! cllpse/brwsr-cef's `wayland-embed` branch builds and cef.sh fetches.
//! Without that CEF, browsers fail to open.
//!
//! Measured at 4K/165 Hz against the off-screen path (docs/benchmarks.md as
//! of v0.16.9, its 0.15 table):
//! scrolling took 14.2 W instead of 18.9 W, the GPU 32% busy instead of
//! 53%, and Chrome's 6.2 ms frame times instead of 6.9 ms; WebGL 25 W
//! instead of 40 W.
//!
//! How it works:
//! - Chromium runs on Ozone/Wayland, on GPUI's own connection
//!   (`cef_settings_t.wayland_display`), which a subsurface needs: a
//!   wl_surface belongs to one connection.
//! - Each browser is windowed, its surface a subsurface of the window's
//!   (`cef_window_info_t.parent_wayland_surface`), placed with
//!   `CefBrowserHost::SetWindowBounds`. Background tabs are hidden with
//!   `WasHidden`. A page's popup windows are made the same way
//!   (`adapt`).
//! - Pages are drawn at the settings' zoom (150% unless set) by Chromium's
//!   device scale factor (`--force-device-scale-factor`).
//! - The compositor gives Chromium its input itself, so the view forwards
//!   none to CEF. GPUI still gets the pointer's input over the page via its
//!   own Wayland pointer (`init_pointer`), for what the window does with
//!   it: the floating toolbar's hiding while reading, focus, closing a
//!   menu.
//! - What GPUI draws over the page (the floating toolbar, the context menu,
//!   suggestions) is shown above it in subsurfaces of brwsr's own
//!   (`subsurface::Overlay`). Chromium puts
//!   its subsurfaces under them. They take the pointer's input there, which
//!   goes to GPUI the same way.
//! - Pages are drawn at the display's rate, as in Chrome. Chromium reports
//!   the share of the page each frame changed (`frame_share`), which the
//!   performance log counts.
//!
//! Not handled: the page's corners under Hyprland's rounding, and when
//! frames reach the
//! screen, which Chromium alone sees: the performance log counts frames
//! drawn, not shown.
//!
//! The new API is CEF's "next" version. Its struct fields are appended to
//! those of version 15800, which the cef crate binds, and CEF reads a field
//! only when the struct's `size` covers it. Its one new method,
//! `set_window_bounds`, is the last of `cef_browser_host_t` for a client of
//! that version, where the crate's bindings (of the experimental version)
//! have `set_ax_viewport_collapse`: the process declares version "next"
//! (`api_version`), and calls it through that slot.

use cef::{rc::ConvertParam as _, rc::ConvertReturnValue as _, rc::Rc as _, *};
use std::{
    ffi::{c_int, c_void},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

/// The CEF API version the process declares (see the module's docs).
pub fn api_version() -> i32 {
    sys::CEF_API_VERSION_NEXT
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

/// `CefBrowserHost::ShowDevTools` for `host`'s page, its DevTools a windowed
/// browser in the window's surface at `bounds`, as `create_browser` makes a
/// page's: the cef crate's call copies only the window info's fields of
/// version 15800, without the parent surface. With `at`, the element there
/// (DIPs in the page) is inspected. On CEF's UI thread.
pub fn show_dev_tools(
    host: &BrowserHost,
    bounds: (i32, i32, i32, i32),
    client: &mut Client,
    settings: &BrowserSettings,
    at: Option<(i32, i32)>,
) {
    let raw = ImplBrowserHost::get_raw(host);
    let Some(surfaces) = surfaces() else { return };
    if raw.is_null() {
        return;
    }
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
    let settings: sys::_cef_browser_settings_t = settings.clone().into();
    let point = at.map(|(x, y)| sys::_cef_point_t { x, y });
    // SAFETY: the structs outlive the call; CEF takes the reference added to
    // the client.
    unsafe {
        let Some(show) = (*raw).show_dev_tools else { return };
        client.add_ref();
        show(
            raw,
            &window_info.base,
            ImplClient::get_raw(client),
            &settings,
            point.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
        );
    }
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

// --- Frames ---

/// The share of the page a frame changed, from the process message CEF's
/// patch sends for each frame of an embedded browser.
pub fn frame_share(source: ProcessId, message: &ProcessMessage) -> Option<f64> {
    if source != ProcessId::BROWSER {
        return None;
    }
    // Compared as CEF holds it, without copying it to a string of our own
    // twice: it comes for every frame a page draws.
    let name = message.name();
    let name: Option<&sys::_cef_string_utf16_t> = (&name).into();
    if !is_frame_message(CefString::from(*name?).as_slice()?) {
        return None;
    }
    Some(message.argument_list()?.double(0))
}

fn is_frame_message(name: &[u16]) -> bool {
    name.iter().copied().eq("WaylandEmbeddedFrame".encode_utf16())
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

/// The window's own surface, by protocol id. One: a process has one window
/// (an incognito window is a process of its own, see `incognito.rs`), and
/// so does `placed`, which every surface not an overlay's is taken to be
/// in. A second window in a process would have its pages' pointer input
/// given to the first window, at the first's page's place.
static GPUI_SURFACE: AtomicU32 = AtomicU32::new(0);

/// Connects GPUI's own pointer handling to Chromium's pages and the overlays
/// above them. GPUI's surface gets the pointer only where nothing covers it;
/// registering the foreign surface locator lets GPUI handle Wayland pointer
/// events over embedded pages and overlays on its own thread. Once per
/// process (see `GPUI_SURFACE`).
pub fn init_pointer(window: &gpui_kit::Window) {
    match crate::subsurface::surface_id_of(window) {
        Ok(surface_id) => {
            let first = GPUI_SURFACE.compare_exchange(0, surface_id, Ordering::Relaxed, Ordering::Relaxed);
            if let Err(had) = first {
                // Kept for the first window, whose pages it already routes.
                debug_assert!(false, "a second window ({surface_id}) in a process, after {had}: see GPUI_SURFACE");
                eprintln!("brwsr: a second window's pages get no pointer input from GPUI");
                return;
            }
            gpui_linux::set_foreign_surface_locator(locate_foreign_surface);
        }
        Err(error) => {
            eprintln!("brwsr: no pointer over embedded pages: {error}");
        }
    }
}

fn locate_foreign_surface(surface_id: u32) -> Option<gpui_linux::ForeignSurface> {
    let parent_surface_id = GPUI_SURFACE.load(Ordering::Relaxed);
    if parent_surface_id == 0 || surface_id == parent_surface_id {
        return None;
    }
    if let Some(origin) = crate::subsurface::overlay_origin(surface_id) {
        return Some(gpui_linux::ForeignSurface {
            parent_surface_id,
            origin,
            kind: gpui_linux::ForeignSurfaceKind::Overlay,
        });
    }
    let origin = placed()?.origin;
    Some(gpui_linux::ForeignSurface {
        parent_surface_id,
        origin,
        kind: gpui_linux::ForeignSurfaceKind::Page,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn knows_the_frame_message() {
        let utf16 = |name: &str| name.encode_utf16().collect::<Vec<_>>();
        assert!(super::is_frame_message(&utf16("WaylandEmbeddedFrame")));
        assert!(!super::is_frame_message(&utf16("WaylandEmbeddedFrames")));
        assert!(!super::is_frame_message(&utf16("WaylandEmbedded")));
        assert!(!super::is_frame_message(&utf16("")));
    }
}
