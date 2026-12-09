//! Spike patch (not upstream): draw app-owned GPU textures through GPUI's
//! normal image path, without copying them through the CPU.
//!
//! The app registers a texture under the [`ImageId`] of a placeholder
//! `RenderImage` and paints that placeholder as usual (`window.paint_image`
//! or `img()`). For a registered id, the atlas skips uploading the
//! placeholder's pixels and hands out a tile that covers the registered
//! texture. Registering a new texture under the same id bumps a generation
//! counter, so the renderer rebuilds its bind group on the next frame.
//!
//! An app that also shows a texture's content another way, above the window
//! (a Wayland subsurface, say), can learn from [`on_occlusion_change`] when
//! GPUI draws something over the texture (a tooltip), and let GPUI draw the
//! texture meanwhile.
//!
//! Such an app can also show part of the window above the textures, the
//! same way: it registers a texture of its own under the id of a marker
//! image ([`set_capture`]) and paints the marker over that part. The marker
//! isn't drawn; instead each frame copies what it draws within the marker's
//! bounds into the texture, and whatever lies entirely within those bounds
//! doesn't count as drawn over a texture, as the app shows it above.

use gpui::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, DevicePixels, DrawOrder,
    ImageId, Point, PrimitiveBatch, ScaledPixels, Scene, Size, TileId,
};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};

/// Atlas texture indices at or above this value refer to external textures.
/// Regular atlas textures are numbered from 0, so the ranges never meet.
pub(crate) const EXTERNAL_INDEX_BASE: u32 = 0x8000_0000;

struct Entry {
    index: u32,
    view: wgpu::TextureView,
    content_size: Size<DevicePixels>,
    generation: u64,
    /// Whether the last drawn frame drew something over the texture.
    covered: bool,
    // Keeps the texture alive while it is registered.
    _texture: wgpu::Texture,
}

/// Where frames copy what they draw within a marker image's bounds.
struct Capture {
    index: u32,
    target: Option<wgpu::Texture>,
}

#[derive(Default)]
struct Registry {
    gpu: Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)>,
    entries: HashMap<ImageId, Entry>,
    captures: HashMap<ImageId, Capture>,
    next_index: u32,
    next_generation: u64,
    occlusion_hook: Option<fn(ImageId, bool)>,
    capture_hook: Option<fn(ImageId, Bounds<DevicePixels>)>,
    /// The format frames are copied in, if the window's frames can be
    /// copied from.
    capture_format: Option<wgpu::TextureFormat>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

/// The device and queue GPUI renders with. Textures passed to [`set`] must
/// be created on this device. `None` until the first window has a renderer.
pub fn device() -> Option<(Arc<wgpu::Device>, Arc<wgpu::Queue>)> {
    REGISTRY.lock().gpu.clone()
}

/// Shows `texture` wherever the image `id` is painted, from the next frame
/// on. `content_size` is the part of the texture to show, measured from its
/// top-left corner (CEF pads some frames beyond their visible size).
pub fn set(id: ImageId, texture: wgpu::Texture, content_size: (u32, u32)) {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let content_size = Size {
        width: DevicePixels(content_size.0.min(texture.width()) as i32),
        height: DevicePixels(content_size.1.min(texture.height()) as i32),
    };
    let mut registry = REGISTRY.lock();
    let generation = registry.next_generation;
    registry.next_generation += 1;
    let (index, covered) = match registry.entries.get(&id) {
        Some(entry) => (entry.index, entry.covered),
        None => {
            let index = EXTERNAL_INDEX_BASE + registry.next_index;
            registry.next_index += 1;
            (index, false)
        }
    };
    registry.entries.insert(
        id,
        Entry {
            index,
            view,
            content_size,
            generation,
            covered,
            _texture: texture,
        },
    );
}

/// Stops showing a texture for `id`.
pub fn remove(id: ImageId) {
    REGISTRY.lock().entries.remove(&id);
}

/// From the next frame on, copies what a frame draws within the bounds of
/// the image `id` into `target`, at its top-left corner, instead of drawing
/// the image; and what's drawn entirely within those bounds doesn't count as
/// drawn over a texture (see [`on_occlusion_change`]). `target` must be on
/// GPUI's device, in [`capture_format`] and with `COPY_DST` usage; frames
/// copy as much as fits.
pub fn set_capture(id: ImageId, target: wgpu::Texture) {
    let mut registry = REGISTRY.lock();
    if let Some(capture) = registry.captures.get_mut(&id) {
        capture.target = Some(target);
        return;
    }
    let index = EXTERNAL_INDEX_BASE + registry.next_index;
    registry.next_index += 1;
    registry.captures.insert(
        id,
        Capture {
            index,
            target: Some(target),
        },
    );
}

/// Stops copying for `id`; the image is still not drawn.
pub fn remove_capture(id: ImageId) {
    if let Some(capture) = REGISTRY.lock().captures.get_mut(&id) {
        capture.target = None;
    }
}

/// The format frames are copied in, or `None` until a window has drawn, or
/// if its frames can't be copied from.
pub fn capture_format() -> Option<wgpu::TextureFormat> {
    REGISTRY.lock().capture_format
}

/// Calls `hook(id, bounds)` once a frame's copy for `id` is submitted, with
/// the part of the window copied (`bounds`, in device pixels), before the
/// frame is presented, on the thread that renders the window.
pub fn on_capture(hook: fn(ImageId, Bounds<DevicePixels>)) {
    REGISTRY.lock().capture_hook = Some(hook);
}

pub(crate) fn set_device(device: Arc<wgpu::Device>, queue: Arc<wgpu::Queue>) {
    let mut registry = REGISTRY.lock();
    let same = registry
        .gpu
        .as_ref()
        .is_some_and(|(current, _)| Arc::ptr_eq(current, &device));
    if !same {
        // Textures from another (for example lost) device can't be drawn.
        registry.entries.clear();
        registry.gpu = Some((device, queue));
    }
}

pub(crate) fn tile(id: ImageId) -> Option<AtlasTile> {
    let registry = REGISTRY.lock();
    // A capture's marker has no texture to draw (see `view`).
    let (index, size) = match registry.entries.get(&id) {
        Some(entry) => (entry.index, entry.content_size),
        None => (registry.captures.get(&id)?.index, Size::new(DevicePixels(1), DevicePixels(1))),
    };
    Some(AtlasTile {
        texture_id: AtlasTextureId {
            index,
            kind: AtlasTextureKind::Polychrome,
        },
        tile_id: TileId(0),
        padding: 0,
        bounds: Bounds {
            origin: Point::default(),
            size,
        },
    })
}

pub(crate) fn view(id: AtlasTextureId) -> Option<(wgpu::TextureView, u64)> {
    let registry = REGISTRY.lock();
    registry
        .entries
        .values()
        .find(|entry| entry.index == id.index)
        .map(|entry| (entry.view.clone(), entry.generation))
}

/// Calls `hook(id, covered)` when a frame that draws the texture for `id`
/// starts or stops drawing something over it, such as a tooltip. Called
/// while rendering, just before that frame is presented, on the thread that
/// renders the window.
pub fn on_occlusion_change(hook: fn(ImageId, bool)) {
    REGISTRY.lock().occlusion_hook = Some(hook);
}

/// Checks, for each external texture `scene` draws, whether anything is
/// drawn over it, and reports changes to the occlusion hook. Frames are
/// copied in `capture_format`, if they can be.
pub(crate) fn update_occlusion(scene: &Scene, capture_format: Option<wgpu::TextureFormat>) {
    let mut changes = Vec::new();
    let hook = {
        let mut registry = REGISTRY.lock();
        registry.capture_format = capture_format;
        let Some(hook) = registry.occlusion_hook else {
            return;
        };
        let lifted = Lifted::new(&registry, scene);
        for (ix, sprite) in scene.polychrome_sprites.iter().enumerate() {
            let index = sprite.tile.texture_id.index;
            if index < EXTERNAL_INDEX_BASE || lifted.markers.contains(&index) {
                continue;
            }
            let Some(shown) = visible(sprite.bounds, &sprite.content_mask) else {
                continue;
            };
            let covered = covered_after(scene, ix, sprite.order, shown, &lifted);
            if let Some((id, entry)) = registry
                .entries
                .iter_mut()
                .find(|(_, entry)| entry.index == index)
                && entry.covered != covered
            {
                entry.covered = covered;
                changes.push((*id, covered));
            }
        }
        hook
    };
    for (id, covered) in changes {
        hook(id, covered);
    }
}

/// The capture markers a scene paints, and the parts of the window they
/// lift above the textures: those whose frames are copied.
struct Lifted {
    markers: Vec<u32>,
    bounds: Vec<Bounds<ScaledPixels>>,
}

impl Lifted {
    fn new(registry: &Registry, scene: &Scene) -> Self {
        let mut lifted = Lifted {
            markers: registry.captures.values().map(|capture| capture.index).collect(),
            bounds: Vec::new(),
        };
        let Some(format) = registry.capture_format else {
            return lifted;
        };
        for sprite in &scene.polychrome_sprites {
            let copied = registry.captures.values().any(|capture| {
                capture.index == sprite.tile.texture_id.index
                    && capture.target.as_ref().is_some_and(|target| target.format() == format)
            });
            if copied && let Some(bounds) = visible(sprite.bounds, &sprite.content_mask) {
                lifted.bounds.push(bounds);
            }
        }
        lifted
    }

    /// Whether `bounds` is shown above the textures, or not shown at all
    /// (a marker).
    fn holds(&self, index: Option<u32>, bounds: Bounds<ScaledPixels>) -> bool {
        index.is_some_and(|index| self.markers.contains(&index))
            || self.bounds.iter().any(|lifted| {
                bounds.origin.x >= lifted.origin.x
                    && bounds.origin.y >= lifted.origin.y
                    && bounds.right() <= lifted.right()
                    && bounds.bottom() <= lifted.bottom()
            })
    }
}

/// Copies, for each capture marker `scene` paints, what the frame drew
/// within it from `frame` into the capture's target, and reports each copy
/// to the capture hook.
pub(crate) fn capture(scene: &Scene, device: &wgpu::Device, queue: &wgpu::Queue, frame: &wgpu::Texture) {
    let (copies, hook) = {
        let registry = REGISTRY.lock();
        let Some(hook) = registry.capture_hook else {
            return;
        };
        let mut copies = Vec::new();
        for sprite in &scene.polychrome_sprites {
            let Some((id, target)) = registry.captures.iter().find_map(|(id, capture)| {
                (capture.index == sprite.tile.texture_id.index)
                    .then(|| capture.target.clone())
                    .flatten()
                    .filter(|target| target.format() == frame.format())
                    .map(|target| (*id, target))
            }) else {
                continue;
            };
            let Some(shown) = visible(sprite.bounds, &sprite.content_mask) else {
                continue;
            };
            // Out to whole pixels, within the frame and the target.
            let left = shown.origin.x.0.floor().max(0.) as u32;
            let top = shown.origin.y.0.floor().max(0.) as u32;
            let right = (shown.right().0.ceil().max(0.) as u32)
                .min(frame.width())
                .min(left + target.width());
            let bottom = (shown.bottom().0.ceil().max(0.) as u32)
                .min(frame.height())
                .min(top + target.height());
            if right > left && bottom > top {
                let bounds = Bounds {
                    origin: Point::new(DevicePixels(left as i32), DevicePixels(top as i32)),
                    size: Size::new(
                        DevicePixels((right - left) as i32),
                        DevicePixels((bottom - top) as i32),
                    ),
                };
                copies.push((id, target, bounds));
            }
        }
        (copies, hook)
    };
    if copies.is_empty() {
        return;
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("capture"),
    });
    for (_, target, bounds) in &copies {
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: frame,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: bounds.origin.x.0 as u32,
                    y: bounds.origin.y.0 as u32,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: bounds.size.width.0 as u32,
                height: bounds.size.height.0 as u32,
                depth_or_array_layers: 1,
            },
        );
    }
    queue.submit(std::iter::once(encoder.finish()));
    for (id, _, bounds) in copies {
        hook(id, bounds);
    }
}

fn visible(
    bounds: Bounds<ScaledPixels>,
    mask: &ContentMask<ScaledPixels>,
) -> Option<Bounds<ScaledPixels>> {
    let bounds = bounds.intersect(&mask.bounds);
    (!bounds.is_empty()).then_some(bounds)
}

/// Whether anything drawn after polychrome sprite `sprite_ix` (of draw
/// order `order`) overlaps `target`, other than what's `lifted` above it.
fn covered_after(
    scene: &Scene,
    sprite_ix: usize,
    order: DrawOrder,
    target: Bounds<ScaledPixels>,
    lifted: &Lifted,
) -> bool {
    let over = |other: DrawOrder,
                index: Option<u32>,
                bounds: Bounds<ScaledPixels>,
                mask: &ContentMask<ScaledPixels>| {
        other > order
            && visible(bounds, mask)
                .is_some_and(|b| b.intersects(&target) && !lifted.holds(index, b))
    };
    scene
        .shadows
        .iter()
        .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || scene
            .quads
            .iter()
            .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || scene
            .underlines
            .iter()
            .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || scene
            .monochrome_sprites
            .iter()
            .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || scene
            .subpixel_sprites
            .iter()
            .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || scene.polychrome_sprites.iter().any(|p| {
            over(p.order, Some(p.tile.texture_id.index), p.bounds, &p.content_mask)
        })
        || scene
            .surfaces
            .iter()
            .any(|p| over(p.order, None, p.bounds, &p.content_mask))
        || (!scene.paths.is_empty() && paths_after(scene, sprite_ix))
}

/// Paths don't expose their bounds, so any path batch drawn after the
/// sprite counts as covering it.
fn paths_after(scene: &Scene, sprite_ix: usize) -> bool {
    let mut seen = false;
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::PolychromeSprites { range, .. } if range.contains(&sprite_ix) => {
                seen = true
            }
            PrimitiveBatch::Paths(_) if seen => return true,
            _ => {}
        }
    }
    false
}
