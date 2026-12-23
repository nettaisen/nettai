//! A second, single-sample GPU pass. The small frame stores foreground
//! colors, blend weights and priority. Independently moving sprites and
//! the cached sharp HUD rasters are drawn at the output's resolution.
//! Drawing colors come from the current frame's palette, so the GPU can
//! reuse the same coverage through flashes, fades and banner animations.
use super::gpu::{buffer, texture};
use crate::Frame;
use crate::compose::{Fade, Planes, to_rgb};
use crate::present::Placement;
use crate::rasters::Image;
use crate::smooth::Reading;
use crate::vfont::{Artwork, Blit, TextRenderer};
use nettai_assets::shapes::Raster;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use wgpu::*;

pub(super) const OUTPUT: TextureFormat = TextureFormat::Rgba8Unorm;

// The words of the frame's data before its planes.
const HEADER: usize = 16;

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, Default)]
#[repr(C)]
struct Quad {
    bounds: [f32; 4],
    // Source kind, depth key, offset and row length in the per-frame data.
    source: [u32; 4],
    origin: [f32; 4],
    transform: [f32; 4],
    mask: [i32; 2],
    fades: [i32; 2],
}

pub(super) struct Hud {
    // The frame's data as the shaders' one buffer has it: the header, room
    // for what the compute pass writes (never uploaded), the plane stacks,
    // and the rest, from `rest_at` on.
    header: [u32; HEADER],
    planes: Vec<Planes>,
    planes_at: usize,
    rest: Vec<u32>,
    rest_at: usize,
    draws: Vec<(Quad, Option<Source>)>,
}

impl Hud {
    pub fn new(frame: &Frame, text: Option<&mut TextRenderer>, place: &Placement) -> Self {
        // All coordinates here are local to the target, even for an export
        // centered in a larger buffer.
        let place = Placement {
            x: 0,
            y: 0,
            ..*place
        };
        let s = place.scale;
        let scene = frame.arena.as_deref();
        // Shared storage layout for layers.wgsl and hud.wgsl:
        // 0..7 grid, gauge, reserved, scale and output dimensions;
        // 7..12 lift and scroll parameters; 12..16 field depth and
        // offsets of the base, nudged and lifted plane stacks. Then
        // two words (color, depth) per original pixel of each stack.
        let mut header = [
            frame.width() as u32,
            frame.height() as u32,
            frame.nudge.as_ref().map_or(0, |n| n.sub as u32),
            0,
            s.to_bits(),
            place.width as u32,
            place.height as u32,
            0,
            0,
            0,
            0,
            0,
            scene.map_or(u32::MAX, |a| a.field_depth),
            0,
            0,
            0,
        ];
        let span = frame.size.pixels() * 2;
        let planes_at = HEADER + span * frame.planes.len();
        let mut rest_at = planes_at;
        let mut rest = Vec::new();
        if !frame.planes.is_empty() {
            if let Some(l) = &frame.lift {
                header[7] = (HEADER + span * (1 + usize::from(frame.nudge.is_some()))) as u32;
                header[8] = l.sub as u32;
            }
            for (index, stack) in frame.planes.iter().enumerate() {
                header[13 + index] = rest_at as u32;
                rest_at += stack.0.len();
            }
        } else {
            for (&key, &color) in frame.depth.iter().zip(&frame.pixels) {
                rest.extend([to_rgb(color), key]);
            }
            if let Some(n) = &frame.nudge {
                for (&key, &color) in n.depth.iter().zip(&n.pixels) {
                    rest.extend([to_rgb(color), key]);
                }
            }
            if let Some(l) = &frame.lift {
                header[7] = (rest_at + rest.len()) as u32;
                header[8] = l.sub as u32;
                for (&key, &color) in l.depth.iter().zip(&l.pixels) {
                    rest.extend([to_rgb(color), key]);
                }
            }
        }
        if let Some(g) = &frame.glide {
            header[9] = (rest_at + rest.len()) as u32;
            header[10] = g.depth;
            header[11] = g.sub.0 as u32 | (g.sub.1 as u32) << 8;
            rest.extend(g.pixels.iter().map(|&c| to_rgb(c)));
        }
        let mut hud = Self {
            header,
            planes: frame.planes.clone(),
            planes_at,
            rest,
            rest_at,
            draws: Vec::new(),
        };
        let base = Quad {
            bounds: [0., 0., place.width as f32, place.height as f32],
            source: [0, u32::MAX, 0, 0],
            ..Default::default()
        };
        hud.draws.push((base, None));
        for o in frame.overlays.iter().rev() {
            let (kind, transform) = match o.reading {
                Reading::Plain => (2, [0.; 4]),
                Reading::Squashed(n) => (3, [0., 0., 0., n as f32]),
                Reading::Turned(m) => (4, [m.pa, m.pb, m.pc, m.pd].map(|a| a as f32)),
            };
            let x = o.x as f32 + o.fine.0 as f32 / 65536.;
            let y = o.y as f32 + o.fine.1 as f32 / 65536.;
            let w = o.width as f32;
            let h = o.height as f32;
            let quad = Quad {
                bounds: [
                    (x * s).floor(),
                    (y * s).floor(),
                    ((x + w) * s).ceil(),
                    ((y + h) * s).ceil(),
                ],
                source: [kind, o.depth, hud.next(), o.texture_width as u32],
                origin: [x, y, w, h],
                transform,
                mask: [o.texture_width, o.texels.len() as i32 / o.texture_width],
                ..Default::default()
            };
            hud.rest.extend(
                o.texels
                    .iter()
                    .map(|c| c.map_or(0, |v| to_rgb(v) | 0xff000000)),
            );
            hud.draws.push((quad, None));
        }
        if let Some(t) = text
            && !frame.text.is_empty()
        {
            if let Some(d) = &frame.drawings {
                t.rasters.prepare_all(d, s);
            }
            t.images_at(&frame.text, &place, true, |blit| hud.image(blit, &place));
        }
        // A nearer sprite hides the text behind it. At equal depth the
        // original text wins. Stable sorting preserves both tie rules.
        hud.draws
            .sort_by_key(|(q, _)| std::cmp::Reverse(q.source[1]));
        hud
    }

    /// Where the next word of the rest goes in the buffer.
    fn next(&self) -> u32 {
        (self.rest_at + self.rest.len()) as u32
    }

    fn image(&mut self, blit: Blit<'_>, place: &Placement) {
        let (x, y) = blit.origin;
        let (width, height) = match &blit.image {
            Artwork::Pixels(i) => (i.w, i.h),
            Artwork::Drawing { raster, scale, .. } => {
                let scaled = |n: usize, k: f32| ((n as f32 * k).ceil() as usize).max(1);
                (scaled(raster.w, scale[0]), scaled(raster.h, scale[1]))
            }
        };
        let clip = blit.clip;
        let edge = |n, width, columns| (n as u32 * width as u32).div_ceil(columns as u32) as i32;
        let x0 = x.max(edge(clip.x, place.width, place.columns));
        let y0 = y.max(edge(clip.y, place.height, place.rows));
        let x1 = (x + width as i32).min(edge(clip.x + clip.w, place.width, place.columns));
        let y1 = (y + height as i32).min(edge(clip.y + clip.h, place.height, place.rows));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (from, to) = blit.cut.unwrap_or((0., width as f32));
        let mut q = Quad {
            bounds: [x0, y0, x1, y1].map(|v| v as f32),
            source: [1, blit.depth, 0, 0],
            origin: [x as f32, y as f32, from, to],
            fades: blit.fades.map(|f| match f {
                Fade::None => 0,
                Fade::Black(n) => -(n.min(16) as i32),
                Fade::White(n) => n.min(16) as i32,
            }),
            ..Default::default()
        };
        if let Some(on) = blit.cells {
            // Restrict irregular masks to the part of the clip touched by
            // this piece. One flag per original pixel, never per display pixel.
            let left = x0 * place.columns / place.width;
            let top = y0 * place.rows / place.height;
            let right = (x1 - 1) * place.columns / place.width + 1;
            let bottom = (y1 - 1) * place.rows / place.height + 1;
            q.mask = [left, top];
            q.source[2] = self.next();
            q.source[3] = (right - left) as u32;
            for y in top..bottom {
                self.rest.extend((left..right).map(|x| u32::from(on(x, y))));
            }
        }
        let source = match blit.image {
            Artwork::Pixels(i) => Source::Text(i),
            Artwork::Drawing {
                raster,
                colors,
                scale,
                flip,
            } => {
                q.source[0] = 5;
                q.transform = [scale[0], scale[1], flip.0 as u8 as f32, flip.1 as u8 as f32];
                // These colors already include the two fades. Reuse the
                // fade fields for the start and length of the palette.
                q.fades = [
                    self.next() as i32,
                    colors.len().min(raster.shares.len()) as i32,
                ];
                self.rest
                    .extend(colors.into_iter().take(q.fades[1] as usize));
                // Match the host's f32 division at half-coverage boundaries.
                // Each stretched row shares a single source coordinate.
                if scale[1] != 1. {
                    self.rest
                        .extend((0..height).map(|y| ((y as f32 + 0.5) / scale[1] - 0.5).to_bits()));
                }
                Source::Drawing(raster)
            }
        };
        self.draws.push((q, Some(source)));
    }
}

enum Source {
    Text(Arc<Image>),
    Drawing(Arc<Raster>),
}

impl Source {
    fn id(&self) -> usize {
        match self {
            Self::Text(i) => Arc::as_ptr(i) as usize,
            Self::Drawing(r) => Arc::as_ptr(r) as usize,
        }
    }
}

// One descriptor per coverage channel, with the alpha channel first.
// Keep the original cropped boxes and pack four byte samples per word.
fn coverage(device: &Device, r: &Raster) -> Result<Buffer, String> {
    let header = 2 + (1 + r.shares.len()) * 5;
    let count = header
        + r.alpha.len().div_ceil(4)
        + r.shares
            .iter()
            .map(|s| s.v.len().div_ceil(4))
            .sum::<usize>();
    if count * 4 > device.limits().max_storage_buffer_binding_size as usize {
        return Err("HUD drawing exceeds device limits".into());
    }
    // Immutable until the next resize. Write once directly into a mapped
    // buffer, avoiding a second output-sized allocation and staging copy.
    let buf = device.create_buffer(&BufferDescriptor {
        label: Some("HUD coverage"),
        size: count as u64 * 4,
        usage: BufferUsages::STORAGE,
        mapped_at_creation: true,
    });
    {
        let mut view = buf
            .slice(..)
            .get_mapped_range_mut()
            .map_err(|e| e.to_string())?;
        let mut words = Vec::with_capacity(header);
        words.extend([r.w as u32, r.h as u32]);
        let mut offset = header;
        let mut append = |area: [usize; 4], bytes: &[u8]| {
            words.extend(area.map(|n| n as u32));
            words.push(offset as u32);
            if !bytes.is_empty() {
                view.slice(offset * 4..offset * 4 + bytes.len())
                    .copy_from_slice(bytes);
            }
            offset += bytes.len().div_ceil(4);
        };
        append(r.area, &r.alpha);
        for s in &r.shares {
            append(s.area, &s.v);
        }
        view.slice(..header * 4)
            .copy_from_slice(bytemuck::cast_slice(&words));
    }
    buf.unmap();
    Ok(buf)
}

// Weak references make a raster's address a stable identity without
// keeping a big host cache alive after a match or a scale change.
struct Cached {
    image: Weak<dyn Send + Sync>,
    binding: BindGroup,
}

pub(super) struct Compositor {
    layers: ComputePipeline,
    pipeline: RenderPipeline,
    data: Buffer,
    quads: Buffer,
    cache: HashMap<usize, Cached>,
    blank: TextureView,
    empty: Buffer,
}

impl Compositor {
    pub fn new(device: &Device) -> Self {
        let layers = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("Tile and sprite planes"),
            layout: None,
            module: &device.create_shader_module(include_wgsl!("layers.wgsl")),
            entry_point: Some("compose"),
            compilation_options: Default::default(),
            cache: None,
        });
        let shader = device.create_shader_module(include_wgsl!("hud.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Arena HUD"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: size_of::<Quad>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0=>Float32x4,1=>Uint32x4,2=>Float32x4,3=>Float32x4,4=>Sint32x2,5=>Sint32x2],
                })],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: OUTPUT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            layers,
            pipeline,
            data: buffer(
                device,
                1024 * 1024,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            ),
            quads: buffer(
                device,
                64 * 1024,
                BufferUsages::VERTEX | BufferUsages::COPY_DST,
            ),
            cache: HashMap::new(),
            blank: texture(
                device,
                Extent3d::default(),
                OUTPUT,
                1,
                TextureUsages::TEXTURE_BINDING,
            )
            .create_view(&Default::default()),
            empty: buffer(device, 4, BufferUsages::STORAGE),
        }
    }

    fn cache_sources<'a>(
        &mut self,
        device: &Device,
        queue: &Queue,
        sources: impl Iterator<Item = &'a Source>,
    ) -> Result<BindGroup, String> {
        let limits = device.limits();
        let layout = self.pipeline.get_bind_group_layout(1);
        let bind = |view: &TextureView, coverage: &Buffer| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("HUD image"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: coverage.as_entire_binding(),
                    },
                ],
            })
        };

        self.cache.retain(|_, c| c.image.strong_count() > 0);
        for source in sources {
            let std::collections::hash_map::Entry::Vacant(entry) = self.cache.entry(source.id())
            else {
                continue;
            };
            entry.insert(match source {
                Source::Drawing(raster) => {
                    let buf = coverage(device, raster)?;
                    Cached {
                        image: Arc::downgrade(raster) as Weak<dyn Send + Sync>,
                        binding: bind(&self.blank, &buf),
                    }
                }
                Source::Text(image) => {
                    if image.w.max(image.h) > limits.max_texture_dimension_2d as usize {
                        return Err("HUD raster exceeds device limits".into());
                    }
                    let size = Extent3d {
                        width: image.w as u32,
                        height: image.h as u32,
                        depth_or_array_layers: 1,
                    };
                    let tex = texture(
                        device,
                        size,
                        OUTPUT,
                        1,
                        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    );
                    let rgba: Vec<_> = image
                        .px
                        .iter()
                        .map(|&(c, a)| [(c >> 16) as u8, (c >> 8) as u8, c as u8, a])
                        .collect();
                    queue.write_texture(
                        tex.as_image_copy(),
                        bytemuck::cast_slice(&rgba),
                        TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(size.width * 4),
                            rows_per_image: None,
                        },
                        size,
                    );
                    Cached {
                        image: Arc::downgrade(image) as Weak<dyn Send + Sync>,
                        binding: bind(&tex.create_view(&Default::default()), &self.empty),
                    }
                }
            });
        }
        Ok(bind(&self.blank, &self.empty))
    }

    pub fn warm(
        &mut self,
        device: &Device,
        queue: &Queue,
        rasters: &crate::rasters::Rasters,
        images: &crate::rasters::Images,
    ) -> Result<(), String> {
        let drawings = rasters
            .prepared()
            .filter(|r| nettai_assets::shapes::Parsed::bytes(r) >= 128 * 1024)
            .cloned()
            .map(Source::Drawing);
        let text = images.prepared().cloned().map(Source::Text);
        let sources: Vec<_> = drawings.chain(text).collect();
        self.cache_sources(device, queue, sources.iter())?;
        queue.submit([]);
        Ok(())
    }

    pub fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        scene: &TextureView,
        output: &TextureView,
        hud: &Hud,
    ) -> Result<(), String> {
        let grow = |buf: &mut Buffer, size: u64| {
            if buf.size() < size {
                *buf = buffer(device, size.next_power_of_two(), buf.usage());
            }
        };
        let limits = device.limits();
        let size = (hud.rest_at + hud.rest.len()) as u64 * 4;
        if size > limits.max_storage_buffer_binding_size as u64 {
            return Err("HUD exceeds device limits".into());
        }
        grow(&mut self.data, size);
        let write = |at: usize, words: &[u32]| {
            queue.write_buffer(&self.data, at as u64 * 4, bytemuck::cast_slice(words));
        };
        write(0, &hud.header);
        let mut at = hud.planes_at;
        for stack in &hud.planes {
            write(at, &stack.0);
            at += stack.0.len();
        }
        write(hud.rest_at, &hud.rest);
        if !hud.planes.is_empty() {
            let binding = device.create_bind_group(&BindGroupDescriptor {
                label: Some("Original game planes"),
                layout: &self.layers.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: self.data.as_entire_binding(),
                }],
            });
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
            pass.set_pipeline(&self.layers);
            pass.set_bind_group(0, &binding, &[]);
            pass.dispatch_workgroups((hud.header[0] * hud.header[1]).div_ceil(64), hud.planes.len() as u32, 1);
        }
        let quads: Vec<_> = hud.draws.iter().map(|(q, _)| *q).collect();
        let quads: &[u8] = bytemuck::cast_slice(&quads);
        grow(&mut self.quads, quads.len() as u64);
        queue.write_buffer(&self.quads, 0, quads);
        let frame = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Arena foreground"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(scene),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: self.data.as_entire_binding(),
                },
            ],
        });
        let plain = self.cache_sources(
            device,
            queue,
            hud.draws.iter().filter_map(|(_, s)| s.as_ref()),
        )?;
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Diorama composite"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: output,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &frame, &[]);
        pass.set_vertex_buffer(0, self.quads.slice(..));
        for (i, (_, image)) in hud.draws.iter().enumerate() {
            let binding = image
                .as_ref()
                .map_or(&plain, |img| &self.cache[&img.id()].binding);
            pass.set_bind_group(1, binding, &[]);
            pass.draw(0..6, i as u32..i as u32 + 1);
        }
        Ok(())
    }
}
