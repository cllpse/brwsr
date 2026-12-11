//! Shows a web view's frames in a Wayland subsurface of GPUI's window.
//!
//! Drawing each page frame through GPUI means a full redraw of the window
//! for every frame: CPU time in GPUI and a full-window GPU pass, before the
//! compositor composites the window again. Instead, each of Chromium's
//! pooled frame buffers becomes a `wl_buffer` (once), and a new frame is just
//! an attach and commit on a subsurface placed over the page area. The
//! compositor reads the buffer directly, and GPUI redraws only when its own
//! content changes.
//!
//! - The subsurface sits above GPUI's surface, so whatever GPUI draws over
//!   the page (the context menu) would be hidden. GPUI's renderer reports
//!   when that happens (`external_texture::on_occlusion_change`); GPUI then
//!   draws the page in its next frame, and the subsurface goes away along
//!   with that frame (in synchronized mode, so the page doesn't blink). It
//!   comes back once the page is uncovered.
//! - While the subsurface shows the page, GPUI draws nothing under it (see
//!   `WebView::render`). A translucent window, such as an unfocused one with
//!   Hyprland's `inactive_opacity`, shows the desktop through the page as
//!   through other windows, not GPUI's copy of an older frame. The exception
//!   is the slivers Hyprland's rounding cuts from the subsurface's corners,
//!   where they aren't the window's: GPUI draws the page there (see
//!   `corners.rs`).
//! - It takes no input: its input region is empty, so the pointer goes to
//!   GPUI's surface underneath, as before.
//! - It's desynchronized, so frames show without a commit of GPUI's surface.
//!   Its position is applied with GPUI's next commit, which follows the
//!   prepaint that sets it.
//! - It shares GPUI's Wayland connection (libwayland), on an event queue of
//!   its own, dispatched here. Nothing here blocks on the compositor:
//!   setup waits for replies across frames instead of round trips.
//! - Buffer reuse and synchronization are as in `dmabuf.rs`: Chromium
//!   reuses a buffer only frames after handing it over, and the kernel
//!   orders the compositor's reads against Chromium's writes.
//! - The compositor reports when it shows each frame (`wp_presentation`),
//!   which keeps Chromium's frames in step with the display (`vsync.rs`).
//!
//! The floating toolbar floats over the page, so it would always be covered
//! by the page's subsurface, and GPUI would draw every page frame. Instead
//! it's shown above the page as well, in a subsurface of its own (`Overlay`).

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, BorrowedFd},
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{dmabuf::ImportKey, vsync::Presented};
use gpui_kit::{Bounds, Corners, DevicePixels, ImageId, Pixels, RenderImage, Window};
use gpui_wgpu::{external_texture, wgpu};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    protocol::{
        wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor,
        wl_region::WlRegion, wl_registry::WlRegistry, wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface, wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
    linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
        zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
    },
    presentation_time::client::{
        wp_presentation::WpPresentation,
        wp_presentation_feedback::{self, WpPresentationFeedback},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

/// Whether pages go to subsurfaces at all: not with frames as CPU pixels
/// (`BRWSR_CPU_FRAMES`) or copies (`BRWSR_COPY_FRAMES`), nor with
/// `BRWSR_NO_SUBSURFACE`.
pub fn wanted() -> bool {
    ["BRWSR_CPU_FRAMES", "BRWSR_NO_SUBSURFACE", "BRWSR_COPY_FRAMES"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
}

/// Now on CLOCK_MONOTONIC (the compositor's presentation clock), in ns.
pub fn monotonic_ns() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write to.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// `DRM_FORMAT_XRGB8888` and `DRM_FORMAT_XBGR8888`: Chromium's BGRA and RGBA
/// frames, declared opaque so the compositor doesn't blend them.
pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const DRM_FORMAT_XBGR8888: u32 = u32::from_le_bytes(*b"XB24");

/// GPUI's BGRA and RGBA frames, with alpha, for the overlay.
const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// As in `dmabuf.rs`: how many of Chromium's buffers to keep, and when an
/// unused one is dropped.
const MAX_BUFFERS: usize = 8;
const STALE_AFTER_FRAMES: u64 = 30;

/// One frame from Chromium, valid during `on_accelerated_paint`.
pub struct Frame<'a> {
    /// Identifies the buffer.
    pub key: ImportKey,
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
    /// Explicit layout modifier (never `DRM_FORMAT_MOD_INVALID`).
    pub modifier: u64,
    pub format: u32,
    /// Buffer size, and the part of it that holds the page, in pixels.
    pub size: (u32, u32),
    pub content: (u32, u32),
    /// What changed since the previous frame (x, y, width, height), if known.
    pub damage: Option<(i32, i32, i32, i32)>,
}

impl Frame<'_> {
    /// Identifies the `wl_buffer` for this frame's buffer: the buffer, and
    /// the size and format the `wl_buffer` was created with.
    fn buffer_key(&self) -> BufferKey {
        (self.key, self.size, self.format)
    }
}

type BufferKey = (ImportKey, (u32, u32), u32);

/// Wayland objects shared by all page surfaces, on GPUI's connection.
struct Globals {
    conn: Connection,
    queue: RefCell<EventQueue<Registry>>,
    qh: QueueHandle<Registry>,
    registry: RefCell<Registry>,
}

#[derive(Default)]
struct Registry {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    viewporter: Option<WpViewporter>,
    presentation: Option<WpPresentation>,
    idle_inhibit: Option<ZwpIdleInhibitManagerV1>,
    /// The presentation clock is CLOCK_MONOTONIC, ours.
    monotonic_clock: bool,
    /// (format, modifier) pairs the compositor imports.
    modifiers: Vec<(u32, u64)>,
    /// Globals bound and their initial events received.
    ready: bool,
}

/// The `wl_display.sync` sent once the globals are listed (and bound), and
/// the one sent after that, once the dmabuf global's formats are in.
#[derive(Clone, Copy)]
enum Sync {
    Listed,
    Bound,
}

thread_local! {
    /// Never dropped: GPUI disconnects from the display before thread-local
    /// destructors run at exit, and destroying our proxies then crashes.
    static GLOBALS: RefCell<Option<&'static Globals>> = const { RefCell::new(None) };
}

impl Globals {
    /// The globals for `display`, starting setup on first use.
    fn get(display: *mut std::ffi::c_void) -> &'static Globals {
        GLOBALS.with_borrow_mut(|globals| {
            *globals.get_or_insert_with(|| {
                // SAFETY: `display` is GPUI's live wl_display, which outlives
                // every window and so every use of these globals.
                let backend = unsafe { Backend::from_foreign_display(display.cast()) };
                let conn = Connection::from_backend(backend);
                let queue = conn.new_event_queue();
                let qh = queue.handle();
                let wl_display = conn.display();
                wl_display.get_registry(&qh, ());
                wl_display.sync(&qh, Sync::Listed);
                let _ = conn.flush();
                Box::leak(Box::new(Globals {
                    conn,
                    queue: RefCell::new(queue),
                    qh,
                    registry: RefCell::new(Registry::default()),
                }))
            })
        })
    }

    /// Handles events GPUI's event loop has read for our queue.
    fn dispatch(&self) {
        let (Ok(mut queue), Ok(mut registry)) =
            (self.queue.try_borrow_mut(), self.registry.try_borrow_mut())
        else {
            return;
        };
        if let Err(error) = queue.dispatch_pending(&mut registry) {
            eprintln!("brwsr: wayland dispatch: {error}");
        }
    }

    fn flush(&self) {
        let _ = self.conn.flush();
    }
}

/// A web view's subsurface.
pub struct PageSurface {
    globals: &'static Globals,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    buffers: Vec<Buffer>,
    frames: u64,
    /// The view's position in the window and size, in logical pixels, and
    /// the window's scale factor.
    view: Option<View>,
    /// Source size (pixels) and destination size (logical) last set.
    viewport_size: Option<((u32, u32), (i32, i32))>,
    /// The newest frame: its buffer and content size, to show again after
    /// the subsurface was unmapped.
    last: Option<(BufferKey, (u32, u32))>,
    visible: bool,
    covered: bool,
    mapped: bool,
    /// In synchronized mode: its last change waits for GPUI's next commit.
    synced: bool,
    /// Frames the compositor showed since `take_presented`.
    presented: Arc<Mutex<Vec<Presented>>>,
}

/// What a frame's presentation feedback needs: when the frame was
/// committed, and where to report it.
struct Feedback {
    committed: u64,
    presented: Arc<Mutex<Vec<Presented>>>,
}

/// Feedback for frames nobody took is dropped beyond this many.
const MAX_PRESENTED: usize = 64;

#[derive(Clone, Copy, PartialEq)]
struct View {
    origin: (i32, i32),
    size: (f32, f32),
    scale: f32,
}

struct Buffer {
    key: BufferKey,
    buffer: WlBuffer,
    last_used: u64,
}

impl PageSurface {
    /// A subsurface over `window`, or `Ok(None)` while setup is still waiting
    /// for the compositor. Errs if `window` isn't a Wayland window or the
    /// compositor lacks what this needs.
    pub fn new(window: &Window) -> Result<Option<Self>, String> {
        let (globals, parent) = window_surface(window)?;
        let registry = globals.registry.borrow();
        if !registry.ready {
            return Ok(None);
        }
        let (Some(compositor), Some(subcompositor), Some(_), Some(viewporter)) = (
            &registry.compositor,
            &registry.subcompositor,
            &registry.dmabuf,
            &registry.viewporter,
        ) else {
            return Err("the compositor lacks subsurfaces, dmabufs or viewports".into());
        };

        let qh = &globals.qh;
        let surface = compositor.create_surface(qh, ());
        let subsurface = subcompositor.get_subsurface(&surface, &parent, qh, ());
        subsurface.set_desync();
        // New subsurfaces go on top: under the window's overlay instead.
        if let Some(overlay) = overlay_on(&parent) {
            subsurface.place_below(&overlay);
        }
        let viewport = viewporter.get_viewport(&surface, qh, ());
        // Input goes to GPUI's surface underneath.
        let empty = compositor.create_region(qh, ());
        surface.set_input_region(Some(&empty));
        empty.destroy();
        surface.commit();
        drop(registry);
        globals.flush();
        Ok(Some(Self {
            globals,
            surface,
            subsurface,
            viewport,
            buffers: Vec::new(),
            frames: 0,
            view: None,
            viewport_size: None,
            last: None,
            visible: true,
            covered: false,
            mapped: false,
            synced: false,
            presented: Arc::default(),
        }))
    }

    /// Frames the compositor showed since the last call, at a vblank, on
    /// CLOCK_MONOTONIC.
    pub fn take_presented(&self) -> Vec<Presented> {
        self.globals.dispatch();
        self.presented
            .lock()
            .map(|mut presented| std::mem::take(&mut *presented))
            .unwrap_or_default()
    }

    /// Places the subsurface over the view: `origin` and `size` in logical
    /// pixels within the window. Call while GPUI prepaints, so the new
    /// position comes with GPUI's next commit.
    pub fn set_view(&mut self, origin: (f32, f32), size: (f32, f32), scale: f32) {
        self.globals.dispatch();
        let view = View {
            origin: (origin.0.round() as i32, origin.1.round() as i32),
            size,
            scale,
        };
        let old = self.view.replace(view);
        if old.map(|old| old.origin) != Some(view.origin) {
            self.subsurface.set_position(view.origin.0, view.origin.1);
        }
        // Crop the shown frame to the new size now, rather than at the next
        // frame: a subsurface isn't clipped to its window. A frame that came
        // before the view was placed (a tab never shown) shows now.
        if (self.mapped && old != Some(view)) || (!self.mapped && old.is_none()) {
            self.show_last();
        }
        // Covered: GPUI draws the page in the frame this prepaint is for
        // (`shows_page` is false). Unmapped with that frame's commit.
        if self.covered && self.mapped {
            if !self.synced {
                self.subsurface.set_sync();
                self.synced = true;
            }
            self.unmap();
        }
    }

    /// Hidden (a background tab): unmapped, and its buffers released but the
    /// newest frame's. Shown again: that frame (or a newer one that came
    /// meanwhile) is back at once, until Chromium draws the page anew. It
    /// costs no memory: the web view keeps the same buffer for GPUI to draw.
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if visible {
            self.show_last();
            return;
        }
        self.unmap();
        let last_key = self.last.map(|(key, _)| key);
        self.buffers.retain(|buffer| {
            let keep = Some(buffer.key) == last_key;
            if !keep {
                buffer.buffer.destroy();
            }
            keep
        });
        self.globals.flush();
    }

    /// GPUI draws something over the page: GPUI shows the page meanwhile.
    /// The subsurface stays until GPUI draws a frame with the page (see
    /// `set_view`).
    pub fn set_covered(&mut self, covered: bool) {
        if covered == self.covered {
            return;
        }
        self.covered = covered;
        if !covered {
            self.show_last();
        }
    }

    /// Whether the subsurface shows the page, so GPUI must not draw it.
    pub fn shows_page(&self) -> bool {
        self.mapped && !self.covered
    }

    /// Shows `frame` if the subsurface is in use; returns whether it did. Else
    /// GPUI must draw the frame. Call during `on_accelerated_paint`.
    pub fn present(&mut self, frame: &Frame) -> bool {
        self.globals.dispatch();
        self.frames += 1;
        let frames = self.frames;
        let last_key = self.last.map(|(key, _)| key);
        self.buffers.retain(|buffer| {
            let keep =
                frames - buffer.last_used <= STALE_AFTER_FRAMES || Some(buffer.key) == last_key;
            if !keep {
                buffer.buffer.destroy();
            }
            keep
        });
        let key = frame.buffer_key();
        if !self.buffers.iter().any(|buffer| buffer.key == key) {
            let Some(buffer) = self.create_buffer(frame) else {
                // GPUI draws this frame, so stop showing an older one over it.
                self.unmap();
                self.last = None;
                return false;
            };
            if self.buffers.len() >= MAX_BUFFERS
                && let Some(oldest) = (0..self.buffers.len())
                    .filter(|&i| Some(self.buffers[i].key) != last_key)
                    .min_by_key(|&i| self.buffers[i].last_used)
            {
                self.buffers.swap_remove(oldest).buffer.destroy();
            }
            self.buffers.push(Buffer {
                key,
                buffer,
                last_used: frames,
            });
        }
        if let Some(buffer) = self.buffers.iter_mut().find(|buffer| buffer.key == key) {
            buffer.last_used = frames;
        }
        self.last = Some((key, frame.content));
        if !self.visible || self.covered || self.view.is_none() {
            return false;
        }
        // Damage is relative to the previous frame, which is what's shown
        // only if we were showing frames already.
        let damage = frame.damage.filter(|_| self.mapped);
        self.attach_last(damage);
        true
    }

    fn create_buffer(&self, frame: &Frame) -> Option<WlBuffer> {
        let registry = self.globals.registry.borrow();
        let dmabuf = registry.dmabuf.as_ref()?;
        if !registry.modifiers.contains(&(frame.format, frame.modifier)) {
            return None;
        }
        let params = dmabuf.create_params(&self.globals.qh, ());
        params.add(
            frame.fd,
            0,
            frame.offset,
            frame.stride,
            (frame.modifier >> 32) as u32,
            frame.modifier as u32,
        );
        let buffer = params.create_immed(
            frame.size.0 as i32,
            frame.size.1 as i32,
            frame.format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.globals.qh,
            (),
        );
        params.destroy();
        Some(buffer)
    }

    /// Shows the newest frame again, entirely (after unmapping or a resize).
    fn show_last(&mut self) {
        if self.visible && !self.covered {
            self.attach_last(None);
        }
    }

    /// Attaches the newest frame, cropped to the view; `damage: None` means
    /// all of it changed.
    fn attach_last(&mut self, damage: Option<(i32, i32, i32, i32)>) {
        let (Some((key, content)), Some(view)) = (self.last, self.view) else {
            return;
        };
        let Some(buffer) = self.buffers.iter().find(|buffer| buffer.key == key) else {
            return;
        };
        let scale = view.scale.max(0.1);
        let source = (
            content.0.min((view.size.0 * scale).round() as u32).max(1),
            content.1.min((view.size.1 * scale).round() as u32).max(1),
        );
        let destination = (
            ((source.0 as f32 / scale).round() as i32).max(1),
            ((source.1 as f32 / scale).round() as i32).max(1),
        );
        let mut damage = damage;
        if self.viewport_size != Some((source, destination)) {
            self.viewport_size = Some((source, destination));
            self.viewport
                .set_source(0., 0., source.0 as f64, source.1 as f64);
            self.viewport.set_destination(destination.0, destination.1);
            let registry = self.globals.registry.borrow();
            if let Some(compositor) = &registry.compositor {
                let opaque = compositor.create_region(&self.globals.qh, ());
                opaque.add(0, 0, destination.0, destination.1);
                self.surface.set_opaque_region(Some(&opaque));
                opaque.destroy();
            }
            damage = None;
        }
        if self.synced {
            self.subsurface.set_desync();
            self.synced = false;
        }
        self.surface.attach(Some(&buffer.buffer), 0, 0);
        let (x, y, w, h) = damage.unwrap_or((0, 0, i32::MAX, i32::MAX));
        self.surface.damage_buffer(x, y, w, h);
        if let Some(presentation) = &self.globals.registry.borrow().presentation {
            let feedback = Feedback {
                committed: monotonic_ns(),
                presented: self.presented.clone(),
            };
            presentation.feedback(&self.surface, &self.globals.qh, feedback);
        }
        self.surface.commit();
        self.mapped = true;
        self.globals.flush();
    }

    fn unmap(&mut self) {
        if self.mapped {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            self.mapped = false;
            self.globals.flush();
        }
    }
}

/// An idle inhibitor on a window's surface, held while asked for: the
/// compositor keeps the display awake while the window is shown, and says
/// which window does (see `video.rs`).
#[derive(Default)]
pub struct KeepAwake {
    held: Option<(&'static Globals, ZwpIdleInhibitorV1)>,
}

impl KeepAwake {
    /// Takes or lets go of the inhibitor on `window`'s surface. Until our
    /// globals are bound (setup starts with the first use), it can't be
    /// taken, and the next call tries again.
    pub fn set(&mut self, on: bool, window: &Window) {
        if on == self.held.is_some() {
            return;
        }
        if let Some((globals, inhibitor)) = self.held.take() {
            inhibitor.destroy();
            globals.flush();
            return;
        }
        let Ok((globals, surface)) = window_surface(window) else {
            return;
        };
        let inhibitor = {
            let registry = globals.registry.borrow();
            let Some(manager) = &registry.idle_inhibit else {
                return;
            };
            manager.create_inhibitor(&surface, &globals.qh, ())
        };
        globals.flush();
        self.held = Some((globals, inhibitor));
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some((globals, inhibitor)) = self.held.take() {
            inhibitor.destroy();
            globals.flush();
        }
    }
}

/// Our globals, on the window's connection, and its surface.
fn window_surface(window: &Window) -> Result<(&'static Globals, WlSurface), String> {
    let RawDisplayHandle::Wayland(display) =
        window.display_handle().map_err(|e| e.to_string())?.as_raw()
    else {
        return Err("not a Wayland window".into());
    };
    let RawWindowHandle::Wayland(parent) = HasWindowHandle::window_handle(window)
        .map_err(|e| e.to_string())?
        .as_raw()
    else {
        return Err("not a Wayland window".into());
    };
    let globals = Globals::get(display.display.as_ptr());
    globals.dispatch();
    // SAFETY: GPUI's window surface, alive while the window is.
    let parent =
        unsafe { ObjectId::from_ptr(WlSurface::interface(), parent.surface.as_ptr().cast()) }
            .and_then(|id| WlSurface::from_id(&globals.conn, id))
            .map_err(|_| "can't use GPUI's wl_surface".to_string())?;
    Ok((globals, parent))
}

/// GPUI's connection, for a thread of embed.rs's own, and the protocol id of
/// `window`'s surface.
pub fn connection_of(window: &Window) -> Result<(Connection, u32), String> {
    let (globals, surface) = window_surface(window)?;
    Ok((globals.conn.clone(), surface.id().protocol_id()))
}

/// Where in the window the overlay with the surface `id` (its protocol id)
/// is, in logical pixels, if it's one and shown.
pub fn overlay_origin(id: u32) -> Option<(f32, f32)> {
    OVERLAYS.with_borrow(|overlays| {
        overlays.values().filter_map(Weak::upgrade).find_map(|lifted| {
            let lifted = lifted.try_borrow().ok()?;
            let layer = lifted.layer.as_ref()?;
            if layer.surface.id().protocol_id() != id {
                return None;
            }
            let ((x, y), ..) = layer.placed?;
            Some((x as f32, y as f32))
        })
    })
}

thread_local! {
    /// Each window's overlay, by the id of its marker image.
    static OVERLAYS: RefCell<HashMap<ImageId, Weak<RefCell<Lifted>>>> = RefCell::default();
}

/// The surface of the overlay on `parent`'s window, if it has one.
fn overlay_on(parent: &WlSurface) -> Option<WlSurface> {
    OVERLAYS.with_borrow(|overlays| {
        overlays.values().filter_map(Weak::upgrade).find_map(|lifted| {
            let lifted = lifted.try_borrow().ok()?;
            let layer = lifted.layer.as_ref()?;
            (layer.parent == parent.id()).then(|| layer.surface.clone())
        })
    })
}

/// Buffers an overlay cycles through: one shown, one the compositor may
/// still be reading, one being copied into, and one spare.
const MAX_OVERLAY_BUFFERS: usize = 4;

/// What GPUI draws in one part of its window (the floating toolbar and its
/// shadow), shown in a subsurface above the page.
///
/// - Where the window paints the overlay (`paint`), GPUI's renderer copies
///   each frame it draws into a buffer of ours (`external_texture::
///   set_capture`), and what's drawn there no longer counts as covering the
///   page. So the page stays in its subsurface, and GPUI doesn't redraw for
///   page frames. In a hand-back, GPUI draws the page under the part too,
///   and the copy has it.
/// - The copy is submitted with the frame, and the buffer is attached
///   before GPUI's surface commits the frame. The subsurface is
///   synchronized, so it changes with that commit.
/// - Its subsurface sits above the pages' (`PageSurface::new` puts new ones
///   below it) and takes no input. It's transparent where GPUI draws
///   nothing, so the page shows around the toolbar and through its shadow.
///   Hyprland blurs only behind a window's bottom surface, so not behind it.
/// - A buffer is copied into again once the compositor has released it.
#[derive(Clone)]
pub struct Overlay(Rc<RefCell<Lifted>>);

struct Lifted {
    /// What the window paints where the part is; never drawn.
    marker: Arc<RenderImage>,
    layer: Option<OverlayLayer>,
    /// Where in the window the part takes the pointer's input (see
    /// `Overlay::paint`).
    input: Option<Bounds<Pixels>>,
    /// Setup failed: GPUI draws the page under the part instead.
    failed: bool,
    scale: f32,
}

struct OverlayLayer {
    globals: &'static Globals,
    parent: ObjectId,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    format: wgpu::TextureFormat,
    drm_format: u32,
    buffers: Vec<OverlayBuffer>,
    /// The buffer the next frame copies into, and the one shown.
    target: Option<usize>,
    shown: Option<usize>,
    placed: Option<Placement>,
    /// The input region last set, in the surface (embedded pages only).
    input: Option<(i32, i32, i32, i32)>,
    copies: u64,
}

/// An overlay's position, source size (pixels) and destination size, as
/// last set.
type Placement = ((i32, i32), (i32, i32), (i32, i32));

struct OverlayBuffer {
    texture: wgpu::Texture,
    buffer: WlBuffer,
    size: (u32, u32),
    /// The compositor isn't reading it.
    free: Arc<AtomicBool>,
    /// The copy it last showed.
    copy: u64,
}

impl Overlay {
    pub fn new() -> Self {
        let marker = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(1, 1),
        )]));
        external_texture::on_capture(on_capture);
        let id = marker.id;
        let lifted = Rc::new(RefCell::new(Lifted {
            marker,
            layer: None,
            input: None,
            failed: false,
            scale: 1.,
        }));
        OVERLAYS.with_borrow_mut(|overlays| overlays.insert(id, Rc::downgrade(&lifted)));
        Self(lifted)
    }

    /// Shows what GPUI draws within `bounds` above the page, from this frame
    /// on. Call while painting, in every frame the part should show.
    ///
    /// While pages are embedded (see embed.rs), the page is Chromium's and
    /// takes the pointer's input, so the part takes it where GPUI draws
    /// something to use, `input` (not the shadow around it), for GPUI.
    pub fn paint(&self, bounds: Bounds<Pixels>, input: Bounds<Pixels>, window: &mut Window) {
        let mut lifted = self.0.borrow_mut();
        let lifted = &mut *lifted;
        if lifted.failed {
            return;
        }
        lifted.input = Some(input);
        // Known once GPUI has drawn a frame.
        let Some(format) = external_texture::capture_format() else {
            return;
        };
        let scale = window.scale_factor();
        lifted.scale = scale;
        if lifted.layer.is_none() {
            match OverlayLayer::new(window, format) {
                Ok(layer) => lifted.layer = layer,
                Err(error) => lifted.fail(&error),
            }
        }
        let Some(layer) = &mut lifted.layer else {
            return;
        };
        // In whole pixels, one more for a part that starts between two.
        let size = (
            (f32::from(bounds.size.width) * scale).ceil() as u32 + 1,
            (f32::from(bounds.size.height) * scale).ceil() as u32 + 1,
        );
        if let Err(error) = layer.prepare(lifted.marker.id, size) {
            lifted.fail(&error);
            return;
        }
        let marker = lifted.marker.clone();
        let _ = window.paint_image(bounds, bounds, Corners::default(), marker, 0, false);
    }

    /// The part isn't shown: nor is the subsurface, from GPUI's next frame.
    pub fn hide(&self) {
        if let Some(layer) = &mut self.0.borrow_mut().layer {
            layer.unmap();
        }
    }
}

impl Lifted {
    fn fail(&mut self, error: &str) {
        eprintln!("brwsr: GPUI draws the page under the floating toolbar: {error}");
        self.failed = true;
        external_texture::remove_capture(self.marker.id);
        if let Some(mut layer) = self.layer.take() {
            layer.unmap();
        }
    }
}

impl Drop for Lifted {
    fn drop(&mut self) {
        external_texture::remove_capture(self.marker.id);
        let _ = OVERLAYS.try_with(|overlays| overlays.borrow_mut().remove(&self.marker.id));
    }
}

/// GPUI's renderer copied a frame's part for the overlay `id`.
fn on_capture(id: ImageId, bounds: Bounds<DevicePixels>) {
    let lifted = OVERLAYS.with_borrow(|overlays| overlays.get(&id).and_then(Weak::upgrade));
    if let Some(lifted) = lifted
        && let Ok(mut lifted) = lifted.try_borrow_mut()
    {
        let (scale, input) = (lifted.scale, lifted.input);
        if let Some(layer) = &mut lifted.layer
            && let Err(error) = layer.show(id, bounds, scale, input)
        {
            lifted.fail(&error);
        }
    }
}

impl OverlayLayer {
    /// A subsurface for the overlay, or `Ok(None)` while setup is still
    /// waiting for the compositor.
    fn new(window: &Window, format: wgpu::TextureFormat) -> Result<Option<Self>, String> {
        let drm_format = match format {
            wgpu::TextureFormat::Bgra8Unorm => DRM_FORMAT_ARGB8888,
            wgpu::TextureFormat::Rgba8Unorm => DRM_FORMAT_ABGR8888,
            other => return Err(format!("GPUI draws in {other:?}")),
        };
        let (globals, parent) = window_surface(window)?;
        let registry = globals.registry.borrow();
        if !registry.ready {
            return Ok(None);
        }
        let (Some(compositor), Some(subcompositor), Some(_), Some(viewporter)) = (
            &registry.compositor,
            &registry.subcompositor,
            &registry.dmabuf,
            &registry.viewporter,
        ) else {
            return Err("the compositor lacks subsurfaces, dmabufs or viewports".into());
        };
        if !registry.modifiers.contains(&(drm_format, DRM_FORMAT_MOD_LINEAR)) {
            return Err("the compositor doesn't read linear buffers".into());
        }
        let qh = &globals.qh;
        let surface = compositor.create_surface(qh, ());
        // Synchronized (the default), and on top of the pages.
        let subsurface = subcompositor.get_subsurface(&surface, &parent, qh, ());
        let viewport = viewporter.get_viewport(&surface, qh, ());
        // Input to GPUI's surface underneath, unless that's an embedded page
        // (see `show`).
        if crate::embed::on() {
            crate::embed::add_overlay_surface(surface.id().protocol_id());
        }
        let empty = compositor.create_region(qh, ());
        surface.set_input_region(Some(&empty));
        empty.destroy();
        surface.commit();
        drop(registry);
        globals.flush();
        Ok(Some(Self {
            globals,
            parent: parent.id(),
            surface,
            subsurface,
            viewport,
            format,
            drm_format,
            buffers: Vec::new(),
            target: None,
            shown: None,
            placed: None,
            input: None,
            copies: 0,
        }))
    }

    /// Makes sure the next frame has a buffer to copy a part of `size`
    /// pixels into.
    fn prepare(&mut self, id: ImageId, size: (u32, u32)) -> Result<(), String> {
        self.globals.dispatch();
        if self
            .buffers
            .first()
            .is_some_and(|buffer| buffer.size.0 < size.0 || buffer.size.1 < size.1)
        {
            // Too small (the window grew): new ones. The compositor keeps
            // its own hold on the one it shows.
            for buffer in self.buffers.drain(..) {
                buffer.buffer.destroy();
            }
            self.target = None;
            self.shown = None;
        }
        if self.target.is_none() {
            let target = self.free_buffer(size)?;
            self.target = Some(target);
            external_texture::set_capture(id, self.buffers[target].texture.clone());
        }
        Ok(())
    }

    /// A buffer the compositor isn't reading, made if need be, for a part
    /// of `size` pixels. New buffers have room to grow, so a window resized
    /// a little keeps its buffers.
    fn free_buffer(&mut self, size: (u32, u32)) -> Result<usize, String> {
        let shown = self.shown;
        if let Some(free) = (0..self.buffers.len())
            .find(|&i| Some(i) != shown && self.buffers[i].free.load(Ordering::Relaxed))
        {
            return Ok(free);
        }
        if self.buffers.len() < MAX_OVERLAY_BUFFERS {
            let size = self.buffers.first().map(|buffer| buffer.size).unwrap_or((
                size.0.next_multiple_of(256),
                size.1.next_multiple_of(32),
            ));
            let buffer = self.create_buffer(size)?;
            self.buffers.push(buffer);
            return Ok(self.buffers.len() - 1);
        }
        // All held: the one shown longest ago, which the compositor is
        // least likely to read still.
        Ok((0..self.buffers.len())
            .filter(|&i| Some(i) != shown)
            .min_by_key(|&i| self.buffers[i].copy)
            .unwrap_or(0))
    }

    fn create_buffer(&self, size: (u32, u32)) -> Result<OverlayBuffer, String> {
        let (device, _) = external_texture::device().ok_or("GPUI has no device yet")?;
        let exported = crate::dmabuf::exported_texture(&device, size, self.format)?;
        let registry = self.globals.registry.borrow();
        let dmabuf = registry.dmabuf.as_ref().ok_or("no dmabuf global")?;
        let params = dmabuf.create_params(&self.globals.qh, ());
        params.add(
            exported.fd.as_fd(),
            0,
            exported.offset,
            exported.stride,
            (exported.modifier >> 32) as u32,
            exported.modifier as u32,
        );
        let free = Arc::new(AtomicBool::new(true));
        let buffer = params.create_immed(
            size.0 as i32,
            size.1 as i32,
            self.drm_format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.globals.qh,
            free.clone(),
        );
        params.destroy();
        Ok(OverlayBuffer {
            texture: exported.texture,
            buffer,
            size,
            free,
            copy: 0,
        })
    }

    /// Shows the copy GPUI's renderer just made of the part at `bounds` (in
    /// the window, pixels), with the frame being presented; then gives the
    /// next frame another buffer.
    fn show(
        &mut self,
        id: ImageId,
        bounds: Bounds<DevicePixels>,
        scale: f32,
        input: Option<Bounds<Pixels>>,
    ) -> Result<(), String> {
        self.globals.dispatch();
        let Some(target) = self.target else {
            return Ok(());
        };
        let scale = scale.max(0.1);
        let logical = |pixels: i32| (pixels as f32 / scale).round() as i32;
        let position = (logical(bounds.origin.x.0), logical(bounds.origin.y.0));
        let source = (bounds.size.width.0, bounds.size.height.0);
        let destination = (logical(source.0).max(1), logical(source.1).max(1));
        if self.placed != Some((position, source, destination)) {
            if self.placed.map(|(position, ..)| position) != Some(position) {
                self.subsurface.set_position(position.0, position.1);
            }
            self.viewport
                .set_source(0., 0., f64::from(source.0), f64::from(source.1));
            self.viewport.set_destination(destination.0, destination.1);
            self.placed = Some((position, source, destination));
        }
        // Over an embedded page, the part takes the pointer where it draws
        // something to use, for GPUI (see `embed::forward_pointer`).
        if crate::embed::on() {
            let region = input.map(|input| {
                let x = f32::from(input.origin.x).round() as i32 - position.0;
                let y = f32::from(input.origin.y).round() as i32 - position.1;
                let width = f32::from(input.size.width).round() as i32;
                let height = f32::from(input.size.height).round() as i32;
                (x, y, width, height)
            });
            if region != self.input {
                self.input = region;
                let registry = self.globals.registry.borrow();
                if let Some(compositor) = &registry.compositor {
                    let wl_region = compositor.create_region(&self.globals.qh, ());
                    if let Some((x, y, width, height)) = region {
                        wl_region.add(x, y, width, height);
                    }
                    self.surface.set_input_region(Some(&wl_region));
                    wl_region.destroy();
                }
            }
        }
        self.copies += 1;
        let buffer = &mut self.buffers[target];
        buffer.free.store(false, Ordering::Relaxed);
        buffer.copy = self.copies;
        self.surface.attach(Some(&buffer.buffer), 0, 0);
        self.surface.damage_buffer(0, 0, source.0, source.1);
        self.surface.commit();
        self.shown = Some(target);
        let size = (source.0 as u32, source.1 as u32);
        let next = self.free_buffer(size);
        self.target = next.as_ref().ok().copied();
        if let Some(next) = self.target {
            external_texture::set_capture(id, self.buffers[next].texture.clone());
        }
        self.globals.flush();
        next.map(|_| ())
    }

    /// Takes the subsurface off the window with GPUI's next commit.
    fn unmap(&mut self) {
        if self.shown.take().is_some() {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            self.globals.flush();
        }
    }
}

impl Drop for OverlayLayer {
    fn drop(&mut self) {
        for buffer in self.buffers.drain(..) {
            buffer.buffer.destroy();
        }
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
        self.globals.flush();
    }
}

impl Drop for PageSurface {
    fn drop(&mut self) {
        for buffer in self.buffers.drain(..) {
            buffer.buffer.destroy();
        }
        self.viewport.destroy();
        self.subsurface.destroy();
        self.surface.destroy();
        self.globals.flush();
    }
}

impl Dispatch<WlRegistry, ()> for Registry {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wayland_client::protocol::wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_registry::Event;
        let Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" if version >= 4 => {
                state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
            }
            "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
            // Version 3 announces the supported modifiers as events.
            "zwp_linux_dmabuf_v1" if version >= 3 => {
                state.dmabuf = Some(registry.bind(name, 3, qh, ()));
            }
            "wp_viewporter" => state.viewporter = Some(registry.bind(name, 1, qh, ())),
            "wp_presentation" => state.presentation = Some(registry.bind(name, 1, qh, ())),
            "zwp_idle_inhibit_manager_v1" => {
                state.idle_inhibit = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, Sync> for Registry {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wayland_client::protocol::wl_callback::Event,
        sync: &Sync,
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match sync {
            Sync::Listed => {
                conn.display().sync(qh, Sync::Bound);
                let _ = conn.flush();
            }
            Sync::Bound => {
                state.ready = true;
            }
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for Registry {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier {
            format,
            modifier_hi,
            modifier_lo,
        } = event
        {
            state.modifiers.push((
                format,
                (u64::from(modifier_hi) << 32) | u64::from(modifier_lo),
            ));
        }
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Registry {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_buffer_params_v1::Event::Failed = event {
            eprintln!("brwsr: the compositor couldn't import a frame buffer");
        }
    }
}

impl Dispatch<WpPresentation, ()> for Registry {
    fn event(
        state: &mut Self,
        _: &WpPresentation,
        event: wayland_protocols::wp::presentation_time::client::wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::wp::presentation_time::client::wp_presentation::Event;
        if let Event::ClockId { clk_id } = event {
            state.monotonic_clock = clk_id == libc::CLOCK_MONOTONIC as u32;
        }
    }
}

impl Dispatch<WpPresentationFeedback, Feedback> for Registry {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        feedback: &Feedback,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let shown = match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                flags,
                ..
            } => {
                let flags = flags.into_result().map(|kind| kind.bits()).unwrap_or(0);
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let presented = seconds * 1_000_000_000 + u64::from(tv_nsec);
                if state.monotonic_clock {
                    let zero_copy = flags & wp_presentation_feedback::Kind::ZeroCopy.bits() != 0;
                    let shown = (presented, u64::from(refresh), zero_copy);
                    crate::perf::presented(feedback.committed, Some(shown));
                }
                // Only frames shown at a vblank tell where the vblanks are.
                if flags & wp_presentation_feedback::Kind::Vsync.bits() == 0 {
                    return;
                }
                Some((presented, u64::from(refresh)))
            }
            wp_presentation_feedback::Event::Discarded => {
                crate::perf::presented(feedback.committed, None);
                None
            }
            _ => return,
        };
        // Times on another clock than ours are no use.
        if state.monotonic_clock
            && let Ok(mut frames) = feedback.presented.lock()
        {
            if frames.len() == MAX_PRESENTED {
                frames.remove(0);
            }
            frames.push(Presented {
                committed: feedback.committed,
                shown,
            });
        }
    }
}

delegate_noop!(Registry: WlCompositor);
delegate_noop!(Registry: WlSubcompositor);
delegate_noop!(Registry: WlSubsurface);
delegate_noop!(Registry: WlRegion);
delegate_noop!(Registry: WpViewporter);
delegate_noop!(Registry: WpViewport);
delegate_noop!(Registry: ignore WlSurface);
delegate_noop!(Registry: ignore WlBuffer);
delegate_noop!(Registry: ZwpIdleInhibitManagerV1);
delegate_noop!(Registry: ZwpIdleInhibitorV1);

/// An overlay's buffer, which the compositor releases once done reading it.
impl Dispatch<WlBuffer, Arc<AtomicBool>> for Registry {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wayland_client::protocol::wl_buffer::Event,
        free: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_buffer::Event::Release = event {
            free.store(true, Ordering::Relaxed);
        }
    }
}
