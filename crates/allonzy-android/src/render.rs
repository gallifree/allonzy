//! wgpu renderer for egui over an Android `ANativeWindow`.
//!
//! Split in three parts so the GPU device outlives windows:
//! - [`Gpu`]: instance / adapter / device / queue, created once per process;
//! - [`Painter`]: the egui-wgpu renderer (pipelines + egui textures), tied to
//!   the device and the output format, **not** to a window, so it survives
//!   surface destruction (app going to background) without re-uploading icons;
//! - [`WindowSurface`]: one `wgpu::Surface` per native window.

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
};

#[derive(Debug)]
// fields are for the log
#[allow(dead_code)]
pub enum RenderError {
    Surface(wgpu::CreateSurfaceError),
    Adapter(wgpu::RequestAdapterError),
    Device(wgpu::RequestDeviceError),
    /// The surface reports no usable configuration.
    Unsupported,
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Process-wide GPU objects.
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

/// A wgpu surface bound to one native window.
pub struct WindowSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

/// egui-wgpu renderer shared by all surfaces of the same format.
pub struct Painter {
    renderer: egui_wgpu::Renderer,
    format: wgpu::TextureFormat,
}

/// Build a wgpu surface target from a raw `ANativeWindow*`.
///
/// # Safety
/// `window` must be a valid `ANativeWindow*` that outlives the surface: the
/// caller keeps a reference (`NativeWindow` / `ANativeWindow_acquire`) for as
/// long as the [`WindowSurface`] exists.
unsafe fn surface_target(window: NonNull<c_void>) -> wgpu::SurfaceTargetUnsafe {
    wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::Android(AndroidDisplayHandle::new())),
        raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(window)),
    }
}

impl Gpu {
    /// Create the GPU device, choosing an adapter compatible with `window`.
    /// Returns the surface for that first window as well.
    ///
    /// # Safety
    /// See [`surface_target`].
    pub unsafe fn new(
        window: NonNull<c_void>,
    ) -> Result<(Self, wgpu::Surface<'static>), RenderError> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        // Force GLES: the Samsung Vulkan driver leaks VA space on every
        // AllocateCommandBuffers call, OOMing the process within minutes.
        // OpenGL ES avoids that driver entirely.
        desc.backends = wgpu::Backends::GL;
        let instance = wgpu::Instance::new(desc);

        let surface = unsafe { instance.create_surface_unsafe(surface_target(window)) }
            .map_err(RenderError::Surface)?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // a mostly idle 2D UI: favour the battery.
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(RenderError::Adapter)?;
        log::info!("GPU adapter: {:?}", adapter.get_info());

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("allonzy"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(RenderError::Device)?;

        Ok((
            Self {
                instance,
                adapter,
                device,
                queue,
            },
            surface,
        ))
    }

    /// Create a surface for an additional window.
    ///
    /// # Safety
    /// See [`surface_target`].
    pub unsafe fn create_surface(
        &self,
        window: NonNull<c_void>,
    ) -> Result<wgpu::Surface<'static>, RenderError> {
        unsafe { self.instance.create_surface_unsafe(surface_target(window)) }
            .map_err(RenderError::Surface)
    }
}

impl WindowSurface {
    /// Configure `surface`. If `preferred_format` is given (format of an
    /// existing [`Painter`]) and supported, it is used so the painter can be
    /// shared.
    pub fn new(
        gpu: &Gpu,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        preferred_format: Option<wgpu::TextureFormat>,
    ) -> Result<Self, RenderError> {
        let caps = surface.get_capabilities(&gpu.adapter);
        // egui-wgpu wants a non-sRGB target (it outputs gamma-space colours).
        let format = preferred_format
            .filter(|f| caps.formats.contains(f))
            .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
            .or_else(|| caps.formats.first().copied())
            .ok_or(RenderError::Unsupported)?;

        let mut config = surface
            .get_default_config(&gpu.adapter, width.max(1), height.max(1))
            .ok_or(RenderError::Unsupported)?;
        config.format = format;
        // Fifo = vsync: frames are paced by the display and the CPU sleeps.
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&gpu.device, &config);
        log::info!("Surface {width}x{height} format={format:?}");

        Ok(Self { surface, config })
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    pub fn resize(&mut self, gpu: &Gpu, width: u32, height: u32) {
        if width == 0 || height == 0 || [width, height] == self.size() {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&gpu.device, &self.config);
    }
}

impl Painter {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        let renderer =
            egui_wgpu::Renderer::new(&gpu.device, format, egui_wgpu::RendererOptions::default());
        Self { renderer, format }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Draw one egui frame into `target` and present it.
    pub fn paint(
        &mut self,
        gpu: &Gpu,
        target: &mut WindowSurface,
        delta: &egui::TexturesDelta,
        primitives: &[egui::ClippedPrimitive],
        pixels_per_point: f32,
    ) {
        // Textures must be updated even if this frame ends up being skipped.
        self.upload(gpu, delta);

        let frame = match target.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                // Window resized or recreated under us: reconfigure, draw next frame.
                target.surface.configure(&gpu.device, &target.config);
                self.free(delta);
                return;
            }
            other => {
                log::debug!("Skipping frame: {other:?}");
                self.free(delta);
                return;
            }
        };

        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: target.size(),
            pixels_per_point,
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("egui"),
            });
        let user_cmds = self.renderer.update_buffers(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            primitives,
            &screen,
        );

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer
                .render(&mut pass.forget_lifetime(), primitives, &screen);
        }

        gpu.queue
            .submit(user_cmds.into_iter().chain([encoder.finish()]));
        gpu.queue.present(frame);
        self.free(delta);
        // Non-blocking: lets wgpu reclaim finished submissions (command buffers,
        // staging memory). Without it the Samsung Vulkan driver runs the
        // process out of memory within seconds of continuous drawing.
        if let Err(e) = gpu.device.poll(wgpu::PollType::Poll) {
            log::warn!("device.poll: {e}");
        }
    }

    fn upload(&mut self, gpu: &Gpu, delta: &egui::TexturesDelta) {
        // Each texture may receive several partial updates in one frame.
        for (id, image_deltas) in &delta.set {
            for image_delta in image_deltas {
                self.renderer
                    .update_texture(&gpu.device, &gpu.queue, *id, image_delta);
            }
        }
    }

    fn free(&mut self, delta: &egui::TexturesDelta) {
        for id in &delta.free {
            self.renderer.free_texture(id);
        }
    }
}
