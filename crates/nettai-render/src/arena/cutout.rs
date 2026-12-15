//! World-space sprites. Attached parts use their owner's pivot. The
//! ground shadow is on the board, and the other parts face the camera.
use super::{ATLAS_WIDTH, Point, Scene};
use crate::compose::{self, Fade, SpritePart};
use crate::objects::{Fine, View, project};

// A 64-pixel part can extend through the end of its last 16-pixel mosaic block.
const CELL_WIDTH: usize = 80;
const CELL_HEIGHT: usize = 64;
pub(super) const SPRITE_ROWS: usize =
    crate::objects::MAX_PARTS.div_ceil(ATLAS_WIDTH / CELL_WIDTH) * CELL_HEIGHT;

pub(crate) struct Cutout<'a> {
    origin: Point,
    anchor: (i32, i32),
    flat: bool,
    pub order: usize,
    part: SpritePart<'a>,
}

impl<'a> Cutout<'a> {
    pub(crate) fn add(
        out: &mut Vec<Self>,
        owner: (i32, i32, i32),
        view: &View,
        group: &[(usize, i32, SpritePart<'a>, Fine)],
    ) {
        let base = project(owner, view);
        for &(layer, _, ref part, _) in group {
            let part = part.clone();
            let flat = layer == 3;
            let smooth = view.smooth && part.alpha.is_none() && part.mosaic.is_none();
            let mut origin = Point::world(owner, view, smooth);
            let ground = if flat { base.ground } else { base.y };
            let anchor = (base.x, ground);
            if flat {
                origin.2 = 0.;
            }
            if !smooth && view.smooth {
                origin.1 += (view.camera.1 & 65535) as f32 / 65536.;
            }
            out.push(Self {
                origin,
                anchor,
                flat,
                order: 0,
                part,
            });
        }
    }
}

impl Scene {
    pub(super) fn objects(&mut self, parts: Vec<Cutout>, fade: Fade) {
        let first = self.atlas.len() / ATLAS_WIDTH;
        let across = ATLAS_WIDTH / CELL_WIDTH;
        self.atlas.resize(
            (first + parts.len().div_ceil(across) * CELL_HEIGHT) * ATLAS_WIDTH,
            0,
        );
        for (i, s) in parts.into_iter().enumerate() {
            let (u, v) = (i % across * CELL_WIDTH, first + i / across * CELL_HEIGHT);
            let p = s.part;
            let (w, h) = (i32::from(p.width), i32::from(p.height));
            // Mosaic blocks align to the game's screen before projection.
            // Only the horizontal span extends through the final block.
            let x0 = compose::sprite_x(p.x, w, self.size);
            let y0 = compose::sprite_y(p.y, h, self.size);
            let block = i32::from(p.mosaic.unwrap_or(0).min(15)) + 1;
            let span = (x0 + w + block - 1).div_euclid(block) * block - x0;
            let key = compose::sprite_depth(p.priority, s.order);
            // The integer target carries the exact five-bit channels, the
            // part's order and priority, and both hardware alpha weights.
            let alpha = p.alpha.map_or(63, |a| u32::from(a & 31));
            let flags = (key & 255) << 15 | u32::from(p.priority) << 23 | alpha << 25;
            for y in 0..h {
                let row = (v + y as usize) * ATLAS_WIDTH + u;
                let sy = if self.size.height == compose::HEIGHT {
                    (p.y + y) & 255
                } else {
                    p.y + y
                };
                let ty = (y - sy.rem_euclid(block)).max(0);
                for x in 0..span {
                    let tx = (x - (x0 + x).rem_euclid(block)).clamp(0, w - 1);
                    if let Some(c) = p.texel(tx, ty)
                        && c != compose::CLEAR
                    {
                        self.atlas[row + x as usize] = flags | compose::apply_fade(c, fade) as u32;
                    }
                }
            }
            let corners = [(0, 0), (span, 0), (span, h), (0, h)];
            let uv = corners.map(|(x, y)| [(u + x as usize) as f32, (v + y as usize) as f32]);
            let offsets =
                corners.map(|(x, y)| [(x0 - s.anchor.0 + x) as f32, (y0 - s.anchor.1 + y) as f32]);
            self.textured(
                [s.origin; 4],
                uv,
                if s.flat { 3. } else { 4. },
                offsets,
                key,
            );
        }
    }
}
