//! What GPUI draws over the page, in subsurfaces of its window, and the
//! window's idle inhibitor.
//!
//! Chromium draws the page into a subsurface of GPUI's window (see
//! embed.rs), above GPUI's own surface, so whatever GPUI draws over the page
//! (the floating toolbar, menus, suggestions) would be hidden under it.
//! GPUI's renderer copies those parts of each frame it draws into buffers
//! of ours, and they're shown in a subsurface of their own above the page
//! (`Overlay`), committed with GPUI's frame.
//!
//! It shares GPUI's Wayland connection (libwayland), on an event queue of
//! its own, dispatched here. Nothing here blocks on the compositor: setup
//! waits for replies across frames instead of round trips.

use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::AsFd,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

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
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

/// GPUI's BGRA and RGBA frames, with alpha, for the overlay.
const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// Wayland objects shared by the overlays and the idle inhibitor, on GPUI's
/// connection.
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
    idle_inhibit: Option<ZwpIdleInhibitManagerV1>,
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
        if QUITTING.load(Ordering::Relaxed) {
            return;
        }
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

/// Buffers an overlay cycles through: one shown, one the compositor may
/// still be reading, one being copied into, and one spare.
const MAX_OVERLAY_BUFFERS: usize = 4;

/// What GPUI draws in one part of its window (the floating toolbar and its
/// shadow), shown in a subsurface above the page.
///
/// - Where the window paints the overlay (`paint`), GPUI's renderer copies
///   each frame it draws into a buffer of ours (`external_texture::
///   set_capture`).
/// - The copy is submitted with the frame, and the buffer is attached
///   before GPUI's surface commits the frame. The subsurface is
///   synchronized, so it changes with that commit.
/// - Its subsurface sits above the page's, and takes the pointer's input
///   only where GPUI draws something to use. It's transparent where GPUI
///   draws nothing, so the page shows around the toolbar and through its
///   shadow.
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
    /// What of the window the part shows, while shown (see `Overlay::shown`).
    shown: Option<Bounds<Pixels>>,
    /// Where other parts, cut short where this one shows them, take the
    /// pointer's input in it, for the next frame (see `Overlay::lend_input`).
    lent: Vec<Bounds<Pixels>>,
}

struct OverlayLayer {
    globals: &'static Globals,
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
    /// The input region last set, in the surface.
    input: Option<Vec<(i32, i32, i32, i32)>>,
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
            shown: None,
            lent: Vec::new(),
        }));
        OVERLAYS.with_borrow_mut(|overlays| overlays.insert(id, Rc::downgrade(&lifted)));
        Self(lifted)
    }

    /// Shows what GPUI draws within `bounds` above the page, from this frame
    /// on. Call while painting, in every frame the part should show.
    ///
    /// The page is Chromium's and takes the pointer's input, so the part
    /// takes it where GPUI draws something to use, `input` (not the shadow
    /// around it), for GPUI.
    pub fn paint(&self, bounds: Bounds<Pixels>, input: Bounds<Pixels>, window: &mut Window) {
        let mut lifted = self.0.borrow_mut();
        let lifted = &mut *lifted;
        if lifted.failed {
            return;
        }
        lifted.input = Some(input);
        lifted.shown = Some(bounds);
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
        let mut lifted = self.0.borrow_mut();
        lifted.shown = None;
        if let Some(layer) = &mut lifted.layer {
            layer.unmap();
        }
    }

    /// Another part shows `input` in this one's place (see
    /// `browser::clear_of`): this one takes the pointer's input there too,
    /// in the frame being painted.
    pub fn lend_input(&self, input: Bounds<Pixels>) {
        self.0.borrow_mut().lent.push(input);
    }

    /// What of the window the part showed, as last painted; `None` while
    /// hidden.
    pub fn shown(&self) -> Option<Bounds<Pixels>> {
        self.0.borrow().shown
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
        let scale = lifted.scale;
        let input: Vec<_> = lifted.input.into_iter().chain(lifted.lent.drain(..)).collect();
        if let Some(layer) = &mut lifted.layer
            && let Err(error) = layer.show(id, bounds, scale, &input)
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
        // No input until `show` says where; then the pointer's input over
        // the part goes to GPUI, through embed.rs.
        crate::embed::add_overlay_surface(surface.id().protocol_id());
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
        input: &[Bounds<Pixels>],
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
        // Over the page, the part takes the pointer where it draws
        // something to use, for GPUI (see `embed::forward_pointer`).
        let region: Vec<_> = input
            .iter()
            .map(|input| {
                let x = f32::from(input.origin.x).round() as i32 - position.0;
                let y = f32::from(input.origin.y).round() as i32 - position.1;
                let width = f32::from(input.size.width).round() as i32;
                let height = f32::from(input.size.height).round() as i32;
                (x, y, width, height)
            })
            .collect();
        if self.input.as_ref() != Some(&region) {
            self.input = Some(region.clone());
            let registry = self.globals.registry.borrow();
            if let Some(compositor) = &registry.compositor {
                let wl_region = compositor.create_region(&self.globals.qh, ());
                for &(x, y, width, height) in &region {
                    wl_region.add(x, y, width, height);
                }
                self.surface.set_input_region(Some(&wl_region));
                wl_region.destroy();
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

/// brwsr is quitting: see `quitting`.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// brwsr is quitting: from now on, what's dropped leaves its Wayland objects
/// be. GPUI disconnects from the display before it drops the window's
/// views, and destroying an overlay's objects on the closed connection then
/// crashed brwsr on quit (SIGSEGV in `wl_proxy_destroy`). The process ends
/// right after, and the compositor frees them with the connection.
pub fn quitting() {
    QUITTING.store(true, Ordering::Relaxed);
}

impl Drop for OverlayLayer {
    fn drop(&mut self) {
        if QUITTING.load(Ordering::Relaxed) {
            return;
        }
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
