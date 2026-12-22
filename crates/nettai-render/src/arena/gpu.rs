//! One wgpu device for the window, 3D pass and final compositing.
//! Only a host requesting packed pixels needs to map a buffer and wait.
use super::hud::{Compositor, Hud, OUTPUT};
use super::{ATLAS_WIDTH, FIELD_ROWS, Scene};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, OnceLock};
use wgpu::*;

const COLOR: TextureFormat = TextureFormat::R32Uint;
const DEPTH: TextureFormat = TextureFormat::Depth24Plus;

#[cfg(not(target_arch = "wasm32"))]
static GPU: OnceLock<Result<Mutex<Gpu>, String>> = OnceLock::new();

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn supported() -> bool {
    GPU.get().is_none_or(Result::is_ok)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn get() -> Result<&'static Mutex<Gpu>, &'static str> {
    GPU.get_or_init(|| {
        pollster::block_on(Gpu::new())
            .map(Mutex::new)
            .inspect_err(|e| log::warn!("GPU compositing unavailable: {e}"))
    })
    .as_ref()
    .map_err(String::as_str)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn with<T>(f: impl FnOnce(&mut Gpu) -> T) -> Result<T, String> {
    Ok(f(&mut get()?.lock().unwrap()))
}

// Browser GPU objects belong to the page's JS realm. Replay and video
// workers running on the same Wasm memory never see the page's device.
#[cfg(target_arch = "wasm32")]
thread_local! {
    static PAGE: std::cell::OnceCell<std::cell::RefCell<Gpu>> = const { std::cell::OnceCell::new() };
}

// Workers preparing a frame for the page only need to know whether to
// send planes. The WebGPU handles themselves always stay thread-local.
#[cfg(target_arch = "wasm32")]
static PAGE_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_arch = "wasm32")]
pub async fn prepare_browser() {
    if wgpu::util::is_browser_webgpu_supported().await
        && let Ok(gpu) = Gpu::new().await
    {
        PAGE.with(|slot| {
            let _ = slot.set(std::cell::RefCell::new(gpu));
            PAGE_READY.store(true, std::sync::atomic::Ordering::Release);
        });
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn supported() -> bool {
    PAGE_READY.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn with<T>(f: impl FnOnce(&mut Gpu) -> T) -> Result<T, String> {
    PAGE.with(|slot| {
        let gpu = slot.get().ok_or("No WebGPU device on this thread")?;
        Ok(f(&mut gpu.borrow_mut()))
    })
}

pub(super) struct Gpu {
    pub name: String,
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
    pipeline: RenderPipeline,
    vertices: Buffer,
    uniforms: Buffer,
    atlas: Texture,
    bindings: BindGroup,
    target: Option<Target>,
    pub(super) compositor: Compositor,
    export: Option<Texture>,
    readback: Option<Buffer>,
}

pub(super) fn buffer(device: &Device, size: u64, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("Arena"),
        size,
        usage,
        mapped_at_creation: false,
    })
}

pub(super) fn texture(
    device: &Device,
    size: Extent3d,
    format: TextureFormat,
    sample_count: u32,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("Arena"),
        size,
        mip_level_count: 1,
        sample_count,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

// The hardware blends the top sprite with the top tile. Store their
// integer samples in two slices of one texture until that final operation.
struct Target {
    size: Extent3d,
    layers: [TextureView; 2],
    depth: TextureView,
    resolved: TextureView,
}

impl Target {
    fn new(device: &Device, size: Extent3d) -> Self {
        let depth = texture(device, size, DEPTH, 1, TextureUsages::RENDER_ATTACHMENT);
        let color = texture(
            device,
            Extent3d {
                depth_or_array_layers: 2,
                ..size
            },
            COLOR,
            1,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        );
        Self {
            size,
            layers: std::array::from_fn(|i| {
                color.create_view(&TextureViewDescriptor {
                    dimension: Some(TextureViewDimension::D2),
                    base_array_layer: i as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            }),
            depth: depth.create_view(&Default::default()),
            resolved: color.create_view(&Default::default()),
        }
    }
}

impl Gpu {
    /// The first of the system's graphics APIs with a hardware GPU. On
    /// Windows each has an instance of its own, DirectX 12 before Vulkan
    /// (wgpu's order is the reverse), so that no Vulkan driver is loaded
    /// where DirectX 12 works.
    pub(super) async fn new() -> Result<Self, String> {
        let apis: &[Backends] = if cfg!(windows) {
            &[Backends::DX12, Backends::VULKAN]
        } else {
            &[Backends::all()]
        };
        let mut failed = Vec::new();
        for &backends in apis {
            let mut wanted = InstanceDescriptor::new_without_display_handle();
            wanted.backends = backends;
            match Self::on(Instance::new(wanted)).await {
                Ok(gpu) => return Ok(gpu),
                Err(e) => failed.push(e),
            }
        }
        Err(failed.join("; "))
    }

    async fn on(instance: Instance) -> Result<Self, String> {
        let adapter = instance
            .request_adapter(&RequestAdapterOptions::default())
            .await
            .map_err(|e| e.to_string())?;
        let info = adapter.get_info();
        if info.device_type == DeviceType::Cpu {
            return Err("No hardware GPU available".into());
        }
        let name = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor::default())
            .await
            .map_err(|e| e.to_string())?;
        let shader = device.create_shader_module(include_wgsl!("arena.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Nettai arena"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<super::Vertex>() as u64,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x2],
                })],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: COLOR,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let vertices = buffer(
            &device,
            512 * 1024,
            BufferUsages::VERTEX | BufferUsages::COPY_DST,
        );
        let uniforms = buffer(&device, 80, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let atlas = texture(
            &device,
            Extent3d {
                width: ATLAS_WIDTH as u32,
                height: (FIELD_ROWS + super::cutout::SPRITE_ROWS) as u32,
                depth_or_array_layers: 1,
            },
            TextureFormat::R32Uint,
            1,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Arena materials"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&atlas.create_view(&Default::default())),
                },
            ],
        });
        #[cfg(not(target_arch = "wasm32"))]
        log::info!("GPU compositor on {name}");
        Ok(Self {
            compositor: Compositor::new(&device),
            export: None,
            readback: None,
            name,
            instance,
            adapter,
            device,
            queue,
            pipeline,
            vertices,
            uniforms,
            atlas,
            bindings,
            target: None,
        })
    }

    fn scene(&mut self, encoder: &mut CommandEncoder, scene: &Scene, size: Extent3d) {
        if self.target.as_ref().is_none_or(|t| t.size != size) {
            self.target = Some(Target::new(&self.device, size));
        }
        let t = self.target.as_ref().unwrap();
        let bytes = bytemuck::cast_slice(&scene.vertices);
        if self.vertices.size() < bytes.len() as u64 {
            self.vertices = buffer(
                &self.device,
                bytes.len().next_power_of_two() as u64,
                BufferUsages::VERTEX | BufferUsages::COPY_DST,
            );
        }
        self.queue.write_buffer(&self.vertices, 0, bytes);
        self.queue
            .write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&scene.uniforms()));
        if !scene.atlas.is_empty() {
            self.queue.write_texture(
                self.atlas.as_image_copy(),
                bytemuck::cast_slice(&scene.atlas),
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ATLAS_WIDTH as u32 * 4),
                    rows_per_image: None,
                },
                Extent3d {
                    height: (scene.atlas.len() / ATLAS_WIDTH) as u32,
                    ..self.atlas.size()
                },
            );
        }

        for (i, view) in t.layers.iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            if i == 0 {
                pass.draw(0..6, 0..240 * 72);
                pass.draw(6..12, 0..1);
            } else {
                pass.draw(12..scene.vertices.len() as u32, 0..1);
            }
        }
    }

    pub fn composite(
        &mut self,
        scene: Option<&Scene>,
        hud: &Hud,
        width: u32,
        height: u32,
        output: &mut Option<Texture>,
    ) -> Result<Texture, String> {
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        if width.max(height) > self.device.limits().max_texture_dimension_2d {
            return Err(format!("Picture {width}x{height} exceeds GPU limits"));
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let background = if let Some(scene) = scene {
            self.scene(&mut encoder, scene, size);
            self.target.as_ref().unwrap().resolved.clone()
        } else {
            // A caller supplying raw diagnostic pixels needs no geometry.
            self.atlas.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        if output.as_ref().is_none_or(|t| t.size() != size) {
            *output = Some(texture(
                &self.device,
                size,
                OUTPUT,
                1,
                TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_SRC,
            ));
        }
        let picture = output.as_ref().unwrap();
        self.compositor.draw(
            &self.device,
            &self.queue,
            &mut encoder,
            &background,
            &picture.create_view(&Default::default()),
            hud,
        )?;
        self.queue.submit([encoder.finish()]);
        Ok(picture.clone())
    }

    pub async fn export(
        &mut self,
        scene: Option<&Scene>,
        hud: &Hud,
        width: u32,
        height: u32,
        read: impl FnOnce(&[u8], usize),
    ) -> Result<(), String> {
        let mut output = self.export.take();
        let picture = self.composite(scene, hud, width, height, &mut output)?;
        self.export = output;
        self.read(&picture, read).await
    }

    async fn read(
        &mut self,
        picture: &Texture,
        read: impl FnOnce(&[u8], usize),
    ) -> Result<(), String> {
        let size = picture.size();
        let pitch = (size.width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let len = pitch as u64 * size.height as u64;
        if len > self.device.limits().max_buffer_size {
            return Err("Picture exceeds readback buffer limit".into());
        }
        if self.readback.as_ref().is_none_or(|b| b.size() < len) {
            self.readback = Some(buffer(
                &self.device,
                len,
                BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            ));
        }
        let readback = self.readback.as_ref().unwrap();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            picture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        let slice = readback.slice(..len);
        let (tx, rx) = futures_channel::oneshot::channel();
        slice.map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        #[cfg(not(target_arch = "wasm32"))]
        self.device
            .poll(PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        {
            let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
            read(&mapped, pitch as usize);
        }
        readback.unmap();
        Ok(())
    }
}
