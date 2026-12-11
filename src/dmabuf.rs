//! Textures on GPUI's device that the compositor reads as dmabufs: the
//! overlays' buffers (see `subsurface::Overlay`).

use ash::vk;
use gpui_wgpu::wgpu::{self, hal::api::Vulkan};
use std::os::fd::{FromRawFd, OwnedFd};

const DRM_FORMAT_MOD_LINEAR: u64 = 0;

/// A texture on GPUI's device that the compositor can read: a dmabuf, for a
/// `wl_buffer` (see `subsurface::Overlay`).
pub struct ExportedTexture {
    pub texture: wgpu::Texture,
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
    pub modifier: u64,
}

/// A texture of `size` pixels in `format` (BGRA or RGBA), written only by
/// copies. Linear: it's small, and every compositor reads that layout. Its
/// memory holds whatever was there until the first copy.
pub fn exported_texture(
    device: &wgpu::Device,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> Result<ExportedTexture, String> {
    let vk_format = match format {
        wgpu::TextureFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        wgpu::TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        other => return Err(format!("can't export {other:?}")),
    };
    let extent = wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    };
    let (hal_texture, fd, layout) = unsafe {
        let hal_device = device
            .as_hal::<Vulkan>()
            .ok_or("GPUI's device is not using Vulkan")?;
        let raw = hal_device.raw_device();
        let instance = hal_device.shared_instance().raw_instance();
        let modifiers = [DRM_FORMAT_MOD_LINEAR];
        let mut modifier_list =
            vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&modifiers);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image_info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width: size.0,
                height: size.1,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_DST)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut modifier_list)
            .push_next(&mut external);
        let image = raw
            .create_image(&image_info, None)
            .map_err(|e| format!("create exported image: {e:?}"))?;
        let requirements = raw.get_image_memory_requirements(image);
        let properties =
            instance.get_physical_device_memory_properties(hal_device.raw_physical_device());
        // Video memory where it may be: the compositor reads it every frame.
        let memory_type = (0..properties.memory_type_count)
            .filter(|i| requirements.memory_type_bits & (1 << i) != 0)
            .min_by_key(|&i| {
                !properties.memory_types[i as usize]
                    .property_flags
                    .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            });
        let Some(memory_type) = memory_type else {
            raw.destroy_image(image, None);
            return Err("no memory type for an exported image".into());
        };
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type)
            .push_next(&mut export)
            .push_next(&mut dedicated);
        let memory = match raw.allocate_memory(&allocate, None) {
            Ok(memory) => memory,
            Err(e) => {
                raw.destroy_image(image, None);
                return Err(format!("allocate exported memory: {e:?}"));
            }
        };
        let cleanup = || {
            raw.destroy_image(image, None);
            raw.free_memory(memory, None);
        };
        if let Err(e) = raw.bind_image_memory(image, memory, 0) {
            cleanup();
            return Err(format!("bind exported memory: {e:?}"));
        }
        let layout = raw.get_image_subresource_layout(
            image,
            vk::ImageSubresource {
                aspect_mask: vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
                mip_level: 0,
                array_layer: 0,
            },
        );
        let external_fd = ash::khr::external_memory_fd::Device::new(instance, raw);
        let fd = match external_fd.get_memory_fd(
            &vk::MemoryGetFdInfoKHR::default()
                .memory(memory)
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
        ) {
            // SAFETY: a new fd, ours.
            Ok(fd) => OwnedFd::from_raw_fd(fd),
            Err(e) => {
                cleanup();
                return Err(format!("export memory: {e:?}"));
            }
        };
        // wgpu destroys the image and frees the memory when dropped.
        let hal_texture = hal_device.texture_from_raw(
            image,
            &wgpu::hal::TextureDescriptor {
                label: Some("exported"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUses::COPY_DST,
                memory_flags: wgpu::hal::MemoryFlags::empty(),
                view_formats: vec![],
            },
            None,
            wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
        );
        (hal_texture, fd, layout)
    };
    let texture = unsafe {
        device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("exported"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    Ok(ExportedTexture {
        texture,
        fd,
        offset: layout.offset as u32,
        stride: layout.row_pitch as u32,
        modifier: DRM_FORMAT_MOD_LINEAR,
    })
}
