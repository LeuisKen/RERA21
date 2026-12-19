//! Native GPU present path: upload fixed 1280x960 RGBA8 sRGB frames to a
//! letterboxed, nearest-filtered fullscreen triangle on a wgpu surface.

use std::sync::Arc;

use winit::window::Window;

/// Fixed content width in logical canvas pixels.
pub const CONTENT_WIDTH: u32 = 1280;
/// Fixed content height in logical canvas pixels.
pub const CONTENT_HEIGHT: u32 = 960;

const CONTENT_BYTES: usize = (CONTENT_WIDTH as usize) * (CONTENT_HEIGHT as usize) * 4;

const SHADER: &str = r#"
struct VOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var pos = array<vec2f, 3>(
        vec2f(-1.0, -1.0),
        vec2f(3.0, -1.0),
        vec2f(-1.0, 3.0),
    );
    let p = pos[i];
    var out: VOut;
    out.clip = vec4f(p, 0.0, 1.0);
    // Clip y-up → texture y-down (row 0 at top of content).
    out.uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var tex: texture_2d<f32>;

@fragment
fn fs(in: VOut) -> @location(0) vec4f {
    return textureSampleLevel(tex, samp, in.uv, 0.0);
}
"#;

/// Aspect-fit destination rect inside a physical window (offset + size).
fn fit(width: u32, height: u32) -> Option<(f64, f64, f64, f64)> {
    if width == 0 || height == 0 {
        return None;
    }
    let cw = f64::from(CONTENT_WIDTH);
    let ch = f64::from(CONTENT_HEIGHT);
    let ww = f64::from(width);
    let wh = f64::from(height);
    let scale = (ww / cw).min(wh / ch);
    let draw_w = cw * scale;
    let draw_h = ch * scale;
    if draw_w < 1.0 || draw_h < 1.0 {
        return None;
    }
    let ox = (ww - draw_w) * 0.5;
    let oy = (wh - draw_h) * 0.5;
    Some((ox, oy, draw_w, draw_h))
}

/// Map a physical pointer into content pixels, excluding letterbox bars.
///
/// `width`/`height` are the physical surface size; `x`/`y` are physical
/// coordinates in the same space. Returns `None` when the point lies on a
/// black bar or the surface has no drawable content area.
pub fn logical(width: u32, height: u32, x: f64, y: f64) -> Option<(i32, i32)> {
    let (ox, oy, dw, dh) = fit(width, height)?;
    if x < ox || y < oy || x >= ox + dw || y >= oy + dh {
        return None;
    }
    let lx = ((x - ox) / dw) * f64::from(CONTENT_WIDTH);
    let ly = ((y - oy) / dh) * f64::from(CONTENT_HEIGHT);
    let ix = lx.floor() as i32;
    let iy = ly.floor() as i32;
    if ix < 0 || iy < 0 || ix >= CONTENT_WIDTH as i32 || iy >= CONTENT_HEIGHT as i32 {
        None
    } else {
        Some((ix, iy))
    }
}

/// Metal / Vulkan / DX12 presenter for the fixed-size game canvas.
pub struct Presenter {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    content: wgpu::Texture,
    width: u32,
    height: u32,
}

impl Presenter {
    /// Synchronously initialize a safe `'static` surface for `window`.
    pub fn new(window: Arc<Window>) -> Result<Self, String> {
        let size = window.inner_size();
        let instance = wgpu::Instance::default();
        let surface = instance
            .create_surface(window)
            .map_err(|e| format!("create surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .map_err(|e| format!("request adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rera21-desktop"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| format!("request device: {e}"))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| "surface has no texture formats".to_string())?;
        let alpha_mode = caps
            .alpha_modes
            .iter()
            .copied()
            .find(|m| *m == wgpu::CompositeAlphaMode::Opaque)
            .or_else(|| caps.alpha_modes.first().copied())
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);

        let width = size.width.max(1);
        let height = size.height.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            // Vsync on; latency 1 keeps the present queue short.
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present-pipeline-layout"),
            bind_group_layouts: &[&bind_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let content = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("content"),
            size: wgpu::Extent3d {
                width: CONTENT_WIDTH,
                height: CONTENT_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let content_view = content.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("content-nearest"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present-bind"),
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&content_view),
                },
            ],
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group,
            content,
            width: size.width,
            height: size.height,
        })
    }

    /// Update the swapchain to the physical window size.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Upload a full 1280x960 RGBA8 frame and present it letterboxed.
    pub fn present(&mut self, rgba: &[u8]) -> Result<(), String> {
        if rgba.len() != CONTENT_BYTES {
            return Err(format!(
                "rgba length {} != expected {}",
                rgba.len(),
                CONTENT_BYTES
            ));
        }
        if self.width == 0 || self.height == 0 {
            return Ok(());
        }

        self.queue.write_texture(
            self.content.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(CONTENT_WIDTH * 4),
                rows_per_image: Some(CONTENT_HEIGHT),
            },
            wgpu::Extent3d {
                width: CONTENT_WIDTH,
                height: CONTENT_HEIGHT,
                depth_or_array_layers: 1,
            },
        );

        let frame = self.acquire()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("present"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if let Some((ox, oy, dw, dh)) = fit(self.width, self.height) {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.set_viewport(ox as f32, oy as f32, dw as f32, dh as f32, 0.0, 1.0);
                let sx = ox.max(0.0).floor() as u32;
                let sy = oy.max(0.0).floor() as u32;
                let sr = (ox + dw).ceil().min(f64::from(self.width)) as u32;
                let sb = (oy + dh).ceil().min(f64::from(self.height)) as u32;
                if sr > sx && sb > sy {
                    pass.set_scissor_rect(sx, sy, sr - sx, sb - sy);
                    pass.draw(0..3, 0..1);
                }
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        frame.present();
        Ok(())
    }

    fn reconfigure(&mut self) {
        if self.config.width == 0 || self.config.height == 0 {
            self.config.width = self.width.max(1);
            self.config.height = self.height.max(1);
        }
        self.surface.configure(&self.device, &self.config);
    }

    fn acquire(&mut self) -> Result<wgpu::SurfaceTexture, String> {
        match self.surface.get_current_texture() {
            Ok(frame) => Ok(frame),
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.reconfigure();
                self.surface
                    .get_current_texture()
                    .map_err(|e| format!("surface after recover: {e}"))
            }
            Err(wgpu::SurfaceError::Timeout) => self
                .surface
                .get_current_texture()
                .map_err(|e| format!("surface timeout retry: {e}")),
            Err(e) => Err(format!("surface: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CONTENT_HEIGHT, CONTENT_WIDTH, logical};

    #[test]
    fn logical_maps_exact_content_window() {
        assert_eq!(
            logical(CONTENT_WIDTH, CONTENT_HEIGHT, 0.0, 0.0),
            Some((0, 0))
        );
        assert_eq!(
            logical(CONTENT_WIDTH, CONTENT_HEIGHT, 1279.9, 959.9),
            Some((1279, 959))
        );
        assert_eq!(logical(CONTENT_WIDTH, CONTENT_HEIGHT, -0.1, 0.0), None);
        assert_eq!(logical(CONTENT_WIDTH, CONTENT_HEIGHT, 1280.0, 0.0), None);
    }

    #[test]
    fn logical_excludes_side_letterbox() {
        // 2x wide, height matches → scale 1, bars of 640px each side.
        let w = CONTENT_WIDTH * 2;
        let h = CONTENT_HEIGHT;
        assert_eq!(logical(w, h, 639.0, 10.0), None);
        assert_eq!(logical(w, h, 640.0, 0.0), Some((0, 0)));
        assert_eq!(logical(w, h, 640.0 + 1279.0, 100.0), Some((1279, 100)));
        assert_eq!(logical(w, h, 640.0 + 1280.0, 0.0), None);
    }

    #[test]
    fn logical_excludes_top_bottom_letterbox() {
        let w = CONTENT_WIDTH;
        let h = CONTENT_HEIGHT * 2;
        assert_eq!(logical(w, h, 10.0, 479.0), None);
        assert_eq!(logical(w, h, 0.0, 480.0), Some((0, 0)));
        assert_eq!(logical(w, h, 100.0, 480.0 + 959.0), Some((100, 959)));
        assert_eq!(logical(w, h, 0.0, 480.0 + 960.0), None);
    }

    #[test]
    fn logical_scales_down_preserving_aspect() {
        let w = CONTENT_WIDTH / 2;
        let h = CONTENT_HEIGHT / 2;
        assert_eq!(logical(w, h, 0.0, 0.0), Some((0, 0)));
        assert_eq!(logical(w, h, 639.9, 479.9), Some((1279, 959)));
        assert_eq!(logical(w, h, 640.0, 0.0), None);
    }

    #[test]
    fn logical_rejects_empty_surface() {
        assert_eq!(logical(0, CONTENT_HEIGHT, 1.0, 1.0), None);
        assert_eq!(logical(CONTENT_WIDTH, 0, 1.0, 1.0), None);
    }
}
