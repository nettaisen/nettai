//! GPU tabletop diorama. The only inputs are a snapshot
//! of the visible scene and the same clocks and fades as the 2D renderer.
//! The renderer never advances battle state or keeps a second timeline.

mod cutout;
mod relief;
pub(crate) use relief::Relief;
mod gpu;
mod hud;

use crate::Frame;
use crate::compose::{self, Fades, Layer, Size};
use crate::objects::{FineProjected, Projected, View};
use crate::present::Placement;
pub(crate) use cutout::Cutout;

// Original panel artwork and recess heights, then one atlas cell per sprite.
const ATLAS_WIDTH: usize = 512;
const FIELD_ROWS: usize = 80;

#[cfg(target_arch = "wasm32")]
pub use gpu::prepare_browser;

/// The active GPU's name, or why this system must keep the 2D view.
pub fn adapter() -> Result<String, String> {
    gpu::with(|gpu| gpu.name.clone())
}

/// Give the window the same device as the arena. All submissions
/// (including the UI sampling our last texture) then share queue ordering.
pub fn context() -> Result<(wgpu::Instance, wgpu::Adapter, wgpu::Device, wgpu::Queue), String> {
    gpu::with(|gpu| {
        (
            gpu.instance.clone(),
            gpu.adapter.clone(),
            gpu.device.clone(),
            gpu.queue.clone(),
        )
    })
}

/// Wait until the GPU has drawn everything submitted (for timing it).
#[cfg(not(target_arch = "wasm32"))]
pub fn wait() -> Result<(), String> {
    gpu::with(|gpu| gpu.device.poll(wgpu::PollType::wait_indefinitely()).map(drop).map_err(|e| e.to_string()))?
}

/// Availability for the settings UI without initializing a new device.
pub fn supported() -> bool {
    gpu::supported()
}

pub(crate) fn available() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        gpu::get().is_ok()
    }
    #[cfg(target_arch = "wasm32")]
    {
        supported()
    }
}

// World coordinates use X across the table, Y toward the camera and Z up.
// Keep the game's 24-unit row pitch here. The lens maps those units into
// screen space, including the physical 40-unit row pitch in perspective.
type Vertex = [f32; 10];
#[derive(Clone, Copy, Debug, Default)]
struct Point(f32, f32, f32);

impl Point {
    fn world((x, y, z): (i32, i32, i32), view: &View, smooth: bool) -> Self {
        let coord = |v: i32| {
            if smooth {
                v as f32 / 65536.
            } else {
                (v >> 16) as i16 as f32
            }
        };
        let x = coord(x);
        Self(if view.mirror { -x } else { x }, coord(y) - 28., coord(z))
    }
}

const HALF_DEPTH: f32 = 36.;
// Slightly longer lens so the rear row stays wide on a small display.
const SIN: f32 = 0.56;
const COS: f32 = 0.8284926;
const DISTANCE: f32 = 520.;
const ROW: f32 = 40. / 24.;
const FRONT: f32 = HALF_DEPTH * ROW;
const APRON: f32 = 8.;

/// Fit the widest part of the board just inside the viewport. On an
/// ultrawide display the limiting dimension is height. Leave room for
/// a rear fighter's held chip below the gauge and the full camera slide.
/// Use the same framing throughout the slide to avoid a zoom on entry.
fn framing(size: Size) -> (f32, f32) {
    let near = DISTANCE - FRONT * COS;
    let top = SIN * 40. / (DISTANCE + 40. * COS);
    let bottom = (SIN * FRONT + COS * APRON) / (near + SIN * APRON);
    let highest = 16. + 55.;
    let lowest = size.height as f32 - crate::custom::CAMERA_TRAVEL as f32 - 1.;
    let width_fit = near * (size.width as f32 - 2.) / 240.;
    let height_fit = (lowest - highest) / (top + bottom);
    let focal = width_fit.min(height_fit);
    let center = (size.height as f32 / 2. + 22.).clamp(
        highest + top * focal,
        (lowest - bottom * focal).max(highest + top * focal),
    );
    (focal, center - size.rows_above() as f32)
}

/// Column-major world-to-homogeneous-pixel matrix shared by WGSL and HUD
/// anchors. Only this constructor knows which lens has been selected.
/// The viewport transform (including any widescreen margins) comes last.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Camera([[f32; 4]; 4]);

impl Camera {
    fn new(view: &View) -> Self {
        let (x, y, z) = view.camera;
        let cx = 120. - (x >> 16) as f32;
        let cy = (z >> 16) as f32 - (y >> 16) as f32;
        let ortho = Self([
            [1., 0., 0., 0.],
            [0., 1., -1. / 512., 0.],
            [0., -1., -1. / 512., 0.],
            [cx, 108. + cy, 0.5, 1.],
        ]);
        let t = view.perspective;
        if t <= 0. {
            return ortho;
        }
        let (focal, center) = framing(view.size);
        let cx = cx + (view.size.width % 2) as f32 * 0.5;
        let cy = center + cy;
        let col = |slope: f32, w: f32| [cx * w, cy * w + focal * slope, w, w];
        let perspective = Self([
            [focal, 0., 0., 0.],
            col(SIN * ROW, -COS * ROW),
            col(-COS, -SIN),
            [cx * DISTANCE, cy * DISTANCE, DISTANCE - 12., DISTANCE],
        ]);
        if t >= 1. {
            return perspective;
        }
        // Match homogeneous W at the board center before interpolating.
        // Otherwise the perspective matrix's 520x scale would overwhelm
        // the orthographic one on the very first frame.
        Self(std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                let a = ortho.0[i][j];
                a + (perspective.0[i][j] / DISTANCE - a) * t
            })
        }))
    }

    /// Where it looks from, in homogeneous world coordinates (a direction
    /// for the parallel one, W 0): the point no X, Y or W comes of.
    fn eye(self) -> [f32; 4] {
        let [a, b, c, d] = self.0;
        let det = |p: [f32; 4], q: [f32; 4], r: [f32; 4]| {
            p[0] * (q[1] * r[3] - q[3] * r[1]) - q[0] * (p[1] * r[3] - p[3] * r[1])
                + r[0] * (p[1] * q[3] - p[3] * q[1])
        };
        [det(b, c, d), -det(a, c, d), det(a, b, d), -det(a, b, c)]
    }

    fn project(self, Point(x, y, z): Point) -> (f32, f32) {
        let [a, b, c, d] = self.0;
        let dot = |i: usize| a[i] * x + b[i] * y + c[i] * z + d[i];
        let w = dot(3).max(0.0001);
        (dot(0) / w, dot(1) / w)
    }
}

/// Use the same matrix as the panels, retaining the game's whole-pixel
/// anchor and its fractional remainder separately for smooth motion.
pub(crate) fn project(pos: (i32, i32, i32), view: &View) -> (Projected, FineProjected) {
    let camera = Camera::new(view);
    let at = |smooth| {
        let p = Point::world(pos, view, smooth);
        let (x, y) = camera.project(p);
        (x, y, camera.project(Point(p.0, p.1, 0.)).1)
    };
    let (x, y, ground) = at(false);
    let whole = |v: f32| v.floor().clamp(-32768., 32767.) as i32;
    let p = Projected {
        x: whole(x),
        y: whole(y),
        ground: whole(ground),
    };
    let (x, y, g) = at(true);
    let sub = |v: f32, base: i32, c: i32| ((v - base as f32) * 65536.) as i32 - (c & 0xffff);
    let (cx, cy, cz) = view.camera;
    (
        p,
        FineProjected {
            x: sub(x, p.x, cx),
            y: sub(y, p.y, cy) + (cz & 0xffff),
            ground: sub(g, p.ground, cy),
        },
    )
}

/// One world snapshot for either projection. The board and cards use the
/// same atlas and geometry pass. The two sets of fragments stay separate
/// until the game's integer palette blend in the compositor.
#[derive(Clone, Debug)]
pub struct Scene {
    size: Size,
    camera: Camera,
    vertices: Vec<Vertex>,
    atlas: Vec<u32>,
    field_depth: u32,
    scroll: f32,
}

impl Scene {
    fn uniforms(&self) -> [[f32; 4]; 6] {
        let [a, b, c, mut d] = self.camera.0;
        // World anchors and camera shake are rounded independently. Only
        // the custom screen's smooth slide has a fractional camera offset.
        d[1] -= self.scroll * d[3];
        let mut b = b;
        let mut c = c;
        b[1] -= self.scroll * b[3];
        c[1] -= self.scroll * c[3];
        [
            a,
            b,
            c,
            d,
            [
                self.size.width as f32,
                self.size.height as f32,
                self.size.columns_left() as f32,
                self.size.rows_above() as f32,
            ],
            self.camera.eye(),
        ]
    }

    pub(crate) fn battle(
        view: &View,
        field: &Layer,
        cutouts: Vec<Cutout>,
        relief: relief::Panels,
        fades: Fades,
        smooth: bool,
    ) -> Self {
        let mut scene = Self {
            size: field.size(),
            camera: Camera::new(view),
            vertices: Vec::with_capacity(12 + 6 * cutouts.len()),
            atlas: vec![0; ATLAS_WIDTH * FIELD_ROWS],
            field_depth: compose::layer_depth(field),
            scroll: if smooth {
                (view.camera.1 & 65535) as f32 / 65536.
            } else {
                0.
            },
        };
        // Lift the entire field print, including the eight-pixel apron.
        let (ox, oy) = field.origin();
        for y in 0..FIELD_ROWS {
            let src = (oy as usize + 72 + y) * field.width + ox as usize;
            let dest = y * ATLAS_WIDTH;
            for (dst, &c) in scene.atlas[dest..dest + 240]
                .iter_mut()
                .zip(&field.pixels[src..src + 240])
            {
                if c != compose::CLEAR {
                    *dst = 0x8000 | compose::apply_fade(c, fades.stage) as u32;
                }
            }
        }
        scene.board(relief);
        scene.objects(cutouts, fades.sprites);
        scene
    }

    fn textured(
        &mut self,
        corners: [Point; 4],
        uv: [[f32; 2]; 4],
        material: f32,
        offsets: [[f32; 2]; 4],
        key: u32,
    ) {
        for i in [0, 1, 2, 0, 2, 3] {
            let Point(x, y, z) = corners[i];
            let [u, v] = uv[i];
            let [dx, dy] = offsets[i];
            self.vertices.push([
                x,
                y,
                z,
                material,
                dx,
                dy,
                (key >> 24) as f32,
                (key & 0xffff) as f32,
                u,
                v,
            ]);
        }
    }
}

/// Upload the largest assets while the battle loads. Missing cache
/// entries are retried on use, just like a renderer opened mid-match.
pub(crate) fn warm(rasters: &crate::rasters::Rasters, images: &crate::rasters::Images) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Err(e) = gpu::with(|g| g.compositor.warm(&g.device, &g.queue, rasters, images))
        .and_then(|result| result)
    {
        log::warn!("HUD preload failed: {e}");
    }
    #[cfg(target_arch = "wasm32")]
    let _ = gpu::with(|g| g.compositor.warm(&g.device, &g.queue, rasters, images));
}

/// The two pictures belonging to one live surface. The main view and
/// a replay inset never overwrite each other's texture.
#[derive(Default)]
pub struct Surface {
    pictures: [Option<wgpu::Texture>; 2],
    turn: usize,
}

/// A snapshot ready for submission, including the text raster references.
/// A Web Worker can make one without touching the window's GPU handles.
pub struct Picture {
    hud: hud::Hud,
    scene: Option<std::sync::Arc<Scene>>,
    width: u32,
    height: u32,
}

impl Picture {
    pub fn prepare(
        frame: &Frame,
        text: Option<&mut crate::vfont::TextRenderer>,
        width: usize,
        height: usize,
    ) -> Result<Self, String> {
        let place = Placement::fit(frame.width(), frame.height(), width, height);
        if (place.width as usize, place.height as usize) != (width, height) {
            return Err("Window picture does not match its frame".into());
        }
        Ok(Self {
            hud: hud::Hud::new(frame, text, &place),
            scene: frame.arena.clone(),
            width: width as u32,
            height: height as u32,
        })
    }
}

impl Surface {
    pub fn picture(
        &mut self,
        frame: &Frame,
        text: Option<&mut crate::vfont::TextRenderer>,
        width: usize,
        height: usize,
    ) -> Result<wgpu::Texture, String> {
        self.submit(Picture::prepare(frame, text, width, height)?)
    }

    pub fn submit(&mut self, picture: Picture) -> Result<wgpu::Texture, String> {
        let texture = gpu::with(|gpu| {
            gpu.composite(
                picture.scene.as_deref(),
                &picture.hud,
                picture.width,
                picture.height,
                &mut self.pictures[self.turn],
            )
        })??;
        self.turn ^= 1;
        Ok(texture)
    }
}

/// Only packed-pixel consumers (video, stills and tools) wait on the GPU.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn present(
    frame: &Frame,
    text: Option<&mut crate::vfont::TextRenderer>,
    place: &Placement,
    out: &mut [u32],
    stride: usize,
) -> Result<(), String> {
    let hud = hud::Hud::new(frame, text, place);
    pollster::block_on(export(
        &mut gpu::get()?.lock().unwrap(),
        frame,
        &hud,
        place,
        out,
        stride,
    ))
}

/// WebGPU handles are local to one JS realm. Export runs on its own worker
/// and awaits readback there, so the page's queue never waits for an encoder.
#[cfg(target_arch = "wasm32")]
pub struct BrowserCapture(gpu::Gpu);

#[cfg(target_arch = "wasm32")]
impl BrowserCapture {
    pub async fn new() -> Option<Self> {
        if !wgpu::util::is_browser_webgpu_supported().await {
            return None;
        }
        gpu::Gpu::new().await.ok().map(Self)
    }

    pub async fn present(
        &mut self,
        frame: &Frame,
        text: Option<&mut crate::vfont::TextRenderer>,
        out: &mut [u32],
        width: usize,
        height: usize,
    ) -> Result<(), String> {
        let place = Placement::fit(frame.width(), frame.height(), width, height);
        let hud = hud::Hud::new(frame, text, &place);
        if place.width as usize != width || place.height as usize != height {
            out.fill(0);
        }
        export(&mut self.0, frame, &hud, &place, out, width).await
    }
}

async fn export(
    gpu: &mut gpu::Gpu,
    frame: &Frame,
    hud: &hud::Hud,
    place: &Placement,
    out: &mut [u32],
    stride: usize,
) -> Result<(), String> {
    gpu.export(
        frame.arena.as_deref(),
        hud,
        place.width as u32,
        place.height as u32,
        |picture, pitch| {
            let start = place.y as usize * stride + place.x as usize;
            let w = place.width as usize;
            for (dst, row) in out[start..]
                .chunks_mut(stride)
                .zip(picture.chunks_exact(pitch))
            {
                for (d, c) in dst[..w].iter_mut().zip(row[..w * 4].as_chunks::<4>().0) {
                    *d = u32::from_be_bytes(*c) >> 8;
                }
            }
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Enhancements, Projection};

    #[test]
    fn projection_is_independent_of_other_enhancements() {
        for name in ["enhanced", "original", "all", "font", "none"] {
            assert_eq!(
                name.parse::<Enhancements>().unwrap().projection,
                Projection::Orthographic
            );
        }
        let perspective = Enhancements {
            projection: Projection::Perspective,
            ..Enhancements::ALL
        };
        for name in ["perspective,enhanced", "enhanced,perspective"] {
            assert_eq!(name.parse(), Ok(perspective));
        }
        assert_eq!("enhanced,orthographic".parse(), Ok(Enhancements::ALL));
        assert_eq!("orthographic".parse(), Ok(Enhancements::NONE));
    }

    #[test]
    fn original_projection_matches_both_consoles_including_shake_and_jumps() {
        for mirror in [false, true] {
            let view = View {
                mirror,
                camera: (3 << 16, -0x18000, 0),
                ..View::default()
            };
            for col in 1..=6 {
                for row in 1..=3 {
                    let (x, y) = nettai_battle::kinds::player::panel_coordinates(col, row);
                    for pos in [(x, y, 0), (x + 0x4000, y + 0xc000, 0x2c8000)] {
                        let (whole, fine) = project(pos, &view);
                        assert_eq!(whole, crate::objects::project(pos, &view));
                        assert_eq!(fine, crate::objects::project_fine(pos, &view));
                    }
                }
            }
        }
    }

    #[test]
    fn the_projection_moves_continuously_without_a_jump_at_either_end() {
        for size in [Size::ORIGINAL, Size::new(284, 160)] {
            let at = |t: f32| {
                Camera::new(&View {
                    perspective: t,
                    size,
                    ..View::default()
                })
            };
            for p in [
                Point(-120., -36., 0.),
                Point(120., 36., -8.),
                Point(-60., -24., 32.),
            ] {
                let a = at(0.).project(p);
                let b = at(1.).project(p);
                let mut last = a;
                for step in 1..=100 {
                    let now = at(step as f32 / 100.).project(p);
                    for (start, prev, next, end) in
                        [(a.0, last.0, now.0, b.0), (a.1, last.1, now.1, b.1)]
                    {
                        assert!((next - prev) * (end - start) >= -0.001);
                        assert!((next - prev).abs() <= 0.012 * (end - start).abs() + 0.001);
                    }
                    last = now;
                }
            }
        }
    }

    #[test]
    fn perspective_recedes_and_fits_the_frame() {
        let camera = Camera::new(&View {
            perspective: 1.,
            ..View::default()
        });
        let mut previous = 0.;
        for y in [-24., 0., 24.] {
            let width = camera.project(Point(40., y, 0.)).0 - 120.;
            let height =
                camera.project(Point(0., y + 12., 0.)).1 - camera.project(Point(0., y - 12., 0.)).1;
            assert!(width > previous);
            assert!((1.65..2.).contains(&(width / height)));
            previous = width;
            for x in [-120., 120.] {
                for z in [-8., 0.] {
                    let (x, y) = camera.project(Point(x, y + 12., z));
                    assert!((0.0..240.0).contains(&x) && (0.0..160.0).contains(&y));
                }
            }
        }
    }

    #[test]
    fn perspective_fills_the_width_until_limited_by_the_hud_and_slide() {
        for (w, h) in [
            (240, 160),
            (256, 160),
            (265, 160),
            (284, 160),
            (320, 180),
            (382, 160),
            (240, 427),
        ] {
            let size = Size::new(w, h);
            let camera = Camera::new(&View {
                perspective: 1.,
                size,
                ..View::default()
            });
            let left = camera.project(Point(-120., HALF_DEPTH, 0.)).0 + size.columns_left() as f32;
            let right = camera.project(Point(120., HALF_DEPTH, 0.)).0 + size.columns_left() as f32;
            assert!((left + right - w as f32).abs() < 0.001);
            assert!(left >= 0.99);
            if w * 9 <= h * 16 {
                assert!(left <= 1.01, "{w}x{h} left margin {left}");
            }
            let rear = camera.project(Point(0., -24., 0.)).1 + size.rows_above() as f32;
            let apron = camera.project(Point(0., HALF_DEPTH, -APRON)).1 + size.rows_above() as f32;
            assert!(rear - 55. >= 15.99);
            assert!(apron + (crate::custom::CAMERA_TRAVEL as f32) < h as f32);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod hardware {
        use super::*;
        use crate::compose::{Anchor, Fade, SpritePart};

        fn picture(projection: Projection, fades: Fades) -> Frame {
            let view = View {
                perspective: projection.perspective(),
                scene: true,
                ..View::default()
            };
            let mut field = Layer::new(2, 2);
            field.pixels.fill(0x03e0);
            let tiles = nettai_assets::Tiles {
                pixels: vec![1; 64],
            };
            let part = |priority, ink, alpha| SpritePart {
                x: 116,
                y: 104,
                width: 8,
                height: 8,
                tiles: &tiles,
                first_tile: 0,
                hflip: false,
                vflip: false,
                palette: [ink; 16],
                priority,
                alpha,
                mosaic: None,
                vscale: None,
                affine: None,
                fade: None,
                clip: None,
                anchor: Anchor::CENTER,
            };
            let mut cards = vec![];
            // A translucent blue sprite over a red one must blend with the
            // field directly. It cannot see the lower-priority sprite.
            Cutout::add(
                &mut cards,
                (0, 28 << 16, 0),
                &view,
                &[
                    (2, 0, part(2, 0x001f, None), (0, 0)),
                    (2, 0, part(1, 0x7c00, Some(8)), (0, 0)),
                ],
            );
            cards[1].order = 1;
            let scene = Scene::battle(&view, &field, cards, [[None; 6]; 3], fades, false);
            Frame {
                arena: Some(scene.into()),
                planes: vec![compose::planes(Size::ORIGINAL, 0x001f, &[], &[], fades)],
                ..Frame::default()
            }
        }

        fn draw(f: &Frame, w: usize, h: usize) -> Vec<u32> {
            let mut out = vec![0xdddddd; w * h];
            crate::present::try_present(f, None, &mut out, w, h).unwrap();
            out
        }

        #[test]
        #[ignore = "requires a native GPU"]
        fn changing_only_the_matrix_projects_the_same_panel_and_sprite_mesh() {
            let ortho = picture(Projection::Orthographic, Fades::default());
            let perspective = picture(Projection::Perspective, Fades::default());
            let a = ortho.arena.as_ref().unwrap();
            let b = perspective.arena.as_ref().unwrap();
            assert_eq!(a.atlas, b.atlas);
            assert_eq!(a.vertices, b.vertices);
            assert_ne!(a.uniforms(), b.uniforms());
            let mut swapped = ortho.clone();
            std::sync::Arc::make_mut(swapped.arena.as_mut().unwrap()).camera = b.camera;
            let original = draw(&ortho, 720, 480);
            let tabletop = draw(&perspective, 720, 480);
            assert_ne!(original, tabletop);
            assert_eq!(draw(&swapped, 720, 480), tabletop);
            let mixed = compose::to_rgb(compose::blend(0x7c00, 0x03e0, 8));
            for (pixels, y) in [(&original, 108), (&tabletop, 102)] {
                assert_eq!(pixels[y * 3 * 720 + 360], mixed);
                assert_eq!(pixels[y * 3 * 720 + 300], 0x00ff00);
            }
            // The full panel, including its apron, is exactly 240x80.
            for y in 0..480 {
                for x in [0, 719] {
                    assert_eq!(
                        original[y * 720 + x],
                        if (72 * 3..152 * 3).contains(&y) {
                            0x00ff00
                        } else {
                            0xff0000
                        }
                    );
                }
            }
        }

        #[test]
        #[ignore = "requires a native GPU"]
        fn screen_fades_and_letterboxing_cover_both_cameras() {
            for projection in [Projection::Orthographic, Projection::Perspective] {
                let faded = picture(
                    projection,
                    Fades {
                        screen: Fade::Black(16),
                        ..Fades::default()
                    },
                );
                assert!(draw(&faded, 484, 322).iter().all(|&p| p == 0));
                let normal = draw(&picture(projection, Fades::default()), 484, 322);
                assert_eq!(normal[0], 0);
                for y in [1, 101, 320] {
                    assert_eq!(normal[y * 484 + 2], 0xff0000);
                }
            }
        }

        #[test]
        #[ignore = "requires a native GPU"]
        fn scrolling_preserves_the_original_pixel_edges() {
            let mut frame = picture(Projection::Orthographic, Fades::default());
            let mut pixels = vec![0u16; 241 * 161];
            for row in pixels.chunks_exact_mut(241) {
                row[1] = 0x7fff;
                row[240] = 0x7fff;
            }
            for n in [0, 4, 8, 12] {
                frame.glide = Some(crate::Glide {
                    pixels: pixels.clone(),
                    width: 241,
                    sub: (n, 0),
                    depth: compose::BACKDROP_DEPTH,
                });
                let rgba = draw(&frame, 960, 640);
                let first = 4 - (n as usize / 4);
                assert_eq!(rgba[first - 1], 0);
                assert_eq!(rgba[first], 0xffffff);
                assert_eq!(rgba[first + 3], 0xffffff);
                assert_eq!(rgba[first + 4], 0);
                assert_eq!(rgba[3], rgba[959]);
            }
        }
    }
}
