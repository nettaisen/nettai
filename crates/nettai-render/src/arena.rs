//! The perspective view: the field as a board seen from over its front edge,
//! and the battle's objects standing on it as flat cards that face the
//! camera, at the output's resolution. It draws what the flat view draws (the
//! field layer's pixels, the sprites' parts in their order, the same fades)
//! through another camera, and knows nothing of the battle past them.
//!
//! The frame under it (`Frame::pixels`) has everything else: the background
//! and the HUD, whose depth keys say where they are in front.
//!
//! The camera looks straight along the board, so all of an output row that
//! shows the board is at one distance: each row reads the field's pixels at
//! even steps.

mod relief;
pub(crate) use relief::{Panels, Relief};

use crate::compose::{self, CLEAR, Fades, Layer, Size, SpritePart};
use crate::objects::{FineProjected, Projected, View};
use crate::present::Placement;
use std::sync::{Arc, Mutex};

/// The board's print: the field layer's 240 columns, from the row its first
/// panels start on, its three rows of panels and the edge under them.
const COLUMNS: usize = 240;
const TOP: usize = 72;
const PANEL_ROWS: usize = 72;
const ROWS: usize = 80;

/// The board, about its middle: X across it, Y toward the camera and Z up, in
/// the game's pixels (its rows of panels 24 apart).
const HALF_WIDTH: f32 = 120.0;
const HALF_DEPTH: f32 = 36.0;
/// The height of the edge under it.
const EDGE: f32 = 8.0;

/// How steeply the camera looks down (the sine and cosine of its angle), and
/// how far it is from the board's middle.
const SIN: f32 = 0.56;
const COS: f32 = 0.828_492_6;
const DISTANCE: f32 = 520.0;
/// The panels are 40 pixels square seen from above, their rows 24 apart in
/// the flat view.
const ROW: f32 = 40.0 / 24.0;

/// A point about the board's middle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Point(f32, f32, f32);

impl Point {
    /// Where a battle's position is: at its whole pixels, as the flat view
    /// has it, or with the smooth motion where it truly is.
    fn of((x, y, z): (i32, i32, i32), view: &View) -> Point {
        let at = |v: i32| if view.smooth { v as f32 / 65536.0 } else { (v >> 16) as i16 as f32 };
        let x = at(x);
        Point(if view.mirror { -x } else { x }, at(y) - 28.0, at(z))
    }
}

/// How large the perspective view is and where the middle of the board is
/// down a frame of `size`: the board as wide as what of the frame is clear
/// (`Size::clear`: all of it, for most), or as tall as
/// there is room for between a navi of the back row (its head under the
/// gauge) and what the frame has at its foot (the custom screen's slide, or a
/// host's own, `Size::lift`).
fn framing(size: Size) -> (f32, f32) {
    let front = HALF_DEPTH * ROW;
    let near = DISTANCE - front * COS;
    // (How far over and under the middle the back row and the edge's foot
    // are, for each of the scale.)
    let over = SIN * 40.0 / (DISTANCE + 40.0 * COS);
    let under = (SIN * front + COS * EDGE) / (near + SIN * EDGE);
    let rows_above = size.rows_above() as f32;
    // (The back row no lower than the flat view has it.)
    let highest = (size.header as f32 + 71.0).min(rows_above + 84.0);
    let lowest = if size.lift != 0 { rows_above + 150.0 } else { size.height as f32 - crate::custom::CAMERA_TRAVEL as f32 - 1.0 };
    let scale = (near * (size.clear as f32 - 2.0) / COLUMNS as f32).min((lowest - highest) / (over + under));
    let first = highest + over * scale;
    let middle = (rows_above + 102.0).clamp(first, (lowest - under * scale).max(first));
    (scale, middle - rows_above)
}

/// The camera: a point's place on the original's screen, as X, Y and W times
/// what a pixel of the board there is worth, from columns for its X, Y and Z
/// and for the board's middle.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera([[f32; 3]; 4]);

impl Camera {
    /// The camera part of the way (`t`) from the flat view to the perspective
    /// one, moved from its place by `offset` pixels.
    fn new(t: f32, size: Size, (dx, dy): (f32, f32)) -> Camera {
        let (cx, cy) = (120.0 + dx, 108.0 + dy);
        let flat = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [cx, cy, 1.0]];
        let (scale, middle) = framing(size);
        let (cx, cy) = (cx + (size.width % 2) as f32 * 0.5, middle + dy);
        let along = |slope: f32, w: f32| [cx * w, cy * w + scale * slope, w];
        // (Over the distance, so that both have the board's middle at a W of
        // 1 and what is between them moves evenly.)
        let seen = [[scale, 0.0, 0.0], along(SIN * ROW, -COS * ROW), along(-COS, -SIN), along(0.0, DISTANCE)];
        Camera(std::array::from_fn(|i| std::array::from_fn(|j| flat[i][j] + (seen[i][j] / DISTANCE - flat[i][j]) * t)))
    }

    /// The camera of `view`, moved as its is.
    fn of(view: &View) -> Camera {
        Camera::new(view.perspective, view.size, offset(view))
    }

    /// Where a point is on the original's screen, and the pixels one of the
    /// board takes there.
    fn project(&self, Point(x, y, z): Point) -> (f32, f32, f32) {
        let [a, b, c, d] = self.0;
        let at = |i: usize| a[i] * x + b[i] * y + c[i] * z + d[i];
        let w = at(2).max(0.0001);
        (at(0) / w, at(1) / w, a[0] / w)
    }

    /// The part of the board a row of the original's screen shows, on its top
    /// (its height 0) or down its front edge.
    fn row(&self, py: f32) -> Option<Row> {
        let [a, b, c, d] = self.0;
        let y = (d[1] - py * d[2]) / (py * b[2] - b[1]);
        let (y, z) = if y > HALF_DEPTH {
            let (y1, w1) = (b[1] * HALF_DEPTH + d[1], b[2] * HALF_DEPTH + d[2]);
            (HALF_DEPTH, (py * w1 - y1) / (c[1] - py * c[2]))
        } else {
            (y, 0.0)
        };
        let w = b[2] * y + c[2] * z + d[2];
        (y >= -HALF_DEPTH && z >= -EDGE && w > 0.0).then(|| Row { y, z, step: w / a[0], start: -(b[0] * y + c[0] * z + d[0]) / a[0] })
    }

    /// The ground a row of the original's screen shows: its Y, and the ground's
    /// X at the row's column 0 and what it goes on by a column.
    fn ground(&self, py: f32) -> (f32, f32, f32) {
        let [a, b, _, d] = self.0;
        let y = (d[1] - py * d[2]) / (py * b[2] - b[1]);
        let w = b[2] * y + d[2];
        (y, -(b[0] * y + d[0]) / a[0], w / a[0])
    }

    /// How far the board's print moves, on its own pixels, for each pixel it
    /// lies under the board's top: by where on the board (X, Y) it is, as a
    /// start and what each pixel adds. None in the flat view, which looks
    /// along it.
    fn sinking(&self) -> [[f32; 2]; 2] {
        // (The point the camera is at: the one whose X, Y and W are 0, in
        // homogeneous coordinates, by Cramer's rule.)
        let [a, b, c, d] = self.0;
        let det = |p: [f32; 3], q: [f32; 3], r: [f32; 3]| p[0] * (q[1] * r[2] - q[2] * r[1]) - q[0] * (p[1] * r[2] - p[2] * r[1]) + r[0] * (p[1] * q[2] - p[2] * q[1]);
        let (x, y, z, w) = (det(b, c, d), -det(a, c, d), det(a, b, d), -det(a, b, c));
        [[-x / z, w / z], [1.0 - y / z, w / z]]
    }
}

/// An output row's part of the board: the board's Y and Z there, its X at the
/// original's column 0, and what it goes on by a column.
struct Row {
    y: f32,
    z: f32,
    start: f32,
    step: f32,
}

/// How far a view's camera moves the picture, in pixels.
fn offset(view: &View) -> (f32, f32) {
    let (x, y, z) = view.camera;
    let part = if view.smooth { (y & 0xFFFF) as f32 / 65536.0 } else { 0.0 };
    (-(x >> 16) as f32, (z >> 16) as f32 - (y >> 16) as f32 - part)
}

/// A battle's position on the original's screen in the perspective view, as
/// `objects::project` and `objects::project_fine` have it in the flat one.
pub(crate) fn project(pos: (i32, i32, i32), view: &View) -> (Projected, FineProjected) {
    let camera = Camera::of(view);
    let p = Point::of(pos, view);
    let (x, y, _) = camera.project(p);
    let (_, ground, _) = camera.project(Point(p.0, p.1, 0.0));
    let whole = |v: f32| v.floor().clamp(-32768.0, 32767.0);
    let sub = |v: f32| ((v - whole(v)) * 65536.0) as i32;
    (Projected { x: whole(x) as i32, ground: whole(ground) as i32, y: whole(y) as i32 }, FineProjected { x: sub(x), ground: sub(ground), y: sub(y) })
}

/// Where a sprite stands: its place on the board, and on the flat view's
/// screen, which its parts' places are from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stand {
    at: Point,
    x: i32,
    y: i32,
    ground: i32,
}

impl Stand {
    pub(crate) fn at(pos: (i32, i32, i32), view: &View) -> Stand {
        let p = crate::objects::project(pos, view);
        Stand { at: Point::of(pos, view), x: p.x, y: p.y, ground: p.ground }
    }
}

/// A sprite's part in the arena: a card that faces the camera, or a shadow
/// flat on the board.
#[derive(Clone)]
pub(crate) struct Card<'a> {
    part: SpritePart<'a>,
    stand: Stand,
    flat: bool,
    /// Its place in the hardware order of the frame's parts.
    pub(crate) order: usize,
}

impl<'a> Card<'a> {
    pub(crate) fn new(part: SpritePart<'a>, stand: Stand, flat: bool) -> Card<'a> {
        Card { part, stand, flat, order: 0 }
    }
}

/// A card ready to draw: its pixels in the output's colors, its place, and
/// its depth key.
#[derive(Clone, Debug)]
struct Cutout {
    at: Point,
    flat: bool,
    /// Its top left from where it stands, and its columns and rows.
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    /// None where it is clear.
    pixels: Vec<Option<u32>>,
    /// The sixteenths of it and of what is behind it, blended.
    weights: Option<(u16, u16)>,
    key: u32,
}

impl Cutout {
    fn new(card: Card, fades: &Fades) -> Cutout {
        let (p, s) = (&card.part, &card.stand);
        let (w, h) = (p.width as i32, p.height as i32);
        // (Mosaic's blocks are the original screen's, the last one whole.)
        let block = p.mosaic.map_or(1, |m| m.min(15) as i32 + 1);
        let span = (p.x + w + block - 1).div_euclid(block) * block - p.x;
        let fade = p.fade.unwrap_or(fades.sprites);
        let mut pixels = Vec::with_capacity((span * h) as usize);
        for y in 0..h {
            let ty = (y - (p.y + y).rem_euclid(block)).max(0);
            for x in 0..span {
                let tx = (x - (p.x + x).rem_euclid(block)).clamp(0, w - 1);
                let color = p.texel(tx, ty).filter(|&c| c != CLEAR);
                pixels.push(color.map(|c| compose::to_rgb(compose::apply_fade(compose::apply_fade(c, fade), fades.screen))));
            }
        }
        let mut at = s.at;
        if card.flat {
            at.2 = 0.0;
        }
        Cutout {
            at,
            flat: card.flat,
            left: p.x - s.x,
            top: p.y - if card.flat { s.ground } else { s.y },
            width: span as usize,
            height: h as usize,
            pixels,
            weights: p.alpha.map(compose::blend_weights),
            key: compose::sprite_depth(p.priority, card.order),
        }
    }
}

/// What the perspective view shows: the board and the cards on it.
#[derive(Clone, Debug)]
pub struct Scene {
    size: Size,
    perspective: f32,
    offset: (f32, f32),
    /// The board's print, 240 by 80, in the output's colors; none where it is
    /// clear.
    print: Vec<Option<u32>>,
    /// How deep the print lies at the corners of the panels' pixels.
    depths: Vec<u8>,
    key: u32,
    /// Front first.
    cards: Vec<Cutout>,
    board: Board,
}

impl Scene {
    pub(crate) fn new(view: &View, field: &Layer, panels: &Panels, cards: Vec<Card>, fades: &Fades, board: Board) -> Scene {
        let (ox, oy) = field.origin();
        let color = |c: u16| (c != CLEAR).then(|| compose::to_rgb(compose::apply_fade(compose::apply_fade(c, fades.stage), fades.screen)));
        let mut print = vec![None; COLUMNS * ROWS];
        for (y, line) in print.chunks_exact_mut(COLUMNS).enumerate() {
            // (A lifted field's first rows may be over the frame's top.)
            let row = oy + (TOP + y) as i32;
            if (0..field.height as i32).contains(&row) {
                let at = row as usize * field.width + ox as usize;
                for (out, &c) in line.iter_mut().zip(&field.pixels[at..at + COLUMNS]) {
                    *out = color(c);
                }
            }
        }
        let mut cards: Vec<Cutout> = cards.into_iter().map(|c| Cutout::new(c, fades)).collect();
        cards.sort_by_key(|c| c.key);
        Scene { size: view.size, perspective: view.perspective, offset: offset(view), print, depths: relief::corners(panels), key: compose::layer_depth(field), cards, board }
    }

    /// Draw it into `out` (`w` pixels a row), where the frame's picture is
    /// drawn as `place` puts it, behind what `keys` (the depth keys of a
    /// frame's row, by output column) says is in front; and in `cover` (as
    /// large as `out`) the depth key of what it drew.
    pub(crate) fn draw(&self, place: &Placement, keys: impl Fn(usize, &mut [u32]), out: &mut [u32], cover: &mut [u32], w: usize) {
        let camera = Camera::new(self.perspective, self.size, self.offset);
        let origin = (self.size.columns_left() as f32, self.size.rows_above() as f32);
        let map = self.board.map(self, place);
        // (A shake and the custom screen's slide move the whole picture.)
        let shift = (self.offset.0 * place.scale, self.offset.1 * place.scale);
        let (shift_x, shift_y) = (shift.0.round() as i32, shift.1.round() as i32);
        let cards: Vec<Laid> = self.cards.iter().map(|c| Laid::new(c, &camera)).collect();
        let width = place.width as usize;
        let (mut front, mut of) = (vec![0; width], None);
        for dy in 0..place.height {
            let at = (place.y + dy) as usize * w + place.x as usize;
            let (line, cover) = (&mut out[at..at + width], &mut cover[at..at + width]);
            let row = (dy * place.rows / place.height) as usize;
            if of != Some(row) {
                keys(row, &mut front);
                of = Some(row);
            }
            if let Some((start, reads)) = map.row(dy - shift_y) {
                let start = start as i32 + shift_x;
                let (skip, start) = ((-start).max(0) as usize, start.max(0) as usize);
                let to = line.iter_mut().zip(cover.iter_mut()).zip(&front).skip(start);
                for (((o, k), &front), &read) in to.zip(reads.iter().skip(skip)) {
                    if front > self.key
                        && let Some(c) = self.print[read as usize]
                    {
                        (*o, *k) = (c, self.key);
                    }
                }
            }
            // (Front first: a pixel is the first card's that has one there, and
            // a blended card's is mixed with the board, as the original mixes a
            // sprite with the layers and not with another sprite.)
            let py = (dy as f32 + 0.5) / place.scale - origin.1;
            let ground = camera.ground(py);
            for card in &cards {
                card.draw_row(py, ground, (place.scale, origin.0), line, cover, &front);
            }
        }
    }
}

/// A card where the camera sees it.
struct Laid<'c> {
    card: &'c Cutout,
    x: f32,
    y: f32,
    /// The original's pixels one of its takes.
    scale: f32,
}

impl Laid<'_> {
    fn new<'c>(card: &'c Cutout, camera: &Camera) -> Laid<'c> {
        let (x, y, scale) = camera.project(card.at);
        Laid { card, x, y, scale }
    }

    /// Draw what an output row shows of it: the row at `py` of the original's
    /// screen, which shows `ground` ([`Camera::ground`]), an output pixel
    /// being the original's over `scale`, from its column `-left`.
    fn draw_row(&self, py: f32, ground: (f32, f32, f32), (scale, left): (f32, f32), line: &mut [u32], cover: &mut [u32], front: &[u32]) {
        let c = self.card;
        // (Its row, its column at the original's column 0, and how many a
        // column of the original's goes on by.)
        let (y, x0, step) = match c.flat {
            true => (ground.0 - c.at.1, ground.1 - c.at.0, ground.2),
            false => ((py - self.y) / self.scale, -self.x / self.scale, 1.0 / self.scale),
        };
        let y = (y - c.top as f32).floor();
        if !(0.0..c.height as f32).contains(&y) {
            return;
        }
        let pixels = &c.pixels[y as usize * c.width..][..c.width];
        let step = step / scale;
        let x0 = x0 - c.left as f32 + (0.5 - left * scale) * step;
        let from = (-x0 / step).ceil().max(0.0) as usize;
        let to = (((c.width as f32 - x0) / step).ceil().max(0.0) as usize).min(line.len());
        for dx in from..to {
            let Some(color) = pixels.get((x0 + dx as f32 * step) as usize).copied().flatten() else { continue };
            if front[dx] < c.key || cover[dx] < c.key {
                continue;
            }
            line[dx] = match c.weights {
                Some(weights) => mixed(color, line[dx], weights),
                None => color,
            };
            cover[dx] = c.key;
        }
    }
}

/// Two of the output's colors in sixteenths, as `compose::blend` mixes the
/// original's.
fn mixed(a: u32, b: u32, (ea, eb): (u16, u16)) -> u32 {
    [16, 8, 0].into_iter().map(|s| (((a >> s & 0xFF) * ea as u32 + (b >> s & 0xFF) * eb as u32) >> 4).min(0xFF) << s).sum()
}

/// Which of the print's pixels each output pixel of the board shows, kept
/// from frame to frame: it changes with the picture's size, with the camera
/// as it goes from one view to the other, and with the panels.
#[derive(Clone, Debug, Default)]
pub(crate) struct Board(Arc<Mutex<Option<Arc<Map>>>>);

impl Board {
    fn map(&self, scene: &Scene, place: &Placement) -> Arc<Map> {
        let mut kept = self.0.lock().unwrap();
        if let Some(m) = kept.as_ref().filter(|m| m.is_of(scene, place)) {
            return m.clone();
        }
        let map = Arc::new(Map::new(scene, place));
        *kept = Some(map.clone());
        map
    }
}

#[derive(Debug)]
struct Map {
    size: Size,
    perspective: f32,
    place: Placement,
    depths: Vec<u8>,
    /// By output row: the first column that shows the board, and where its
    /// columns' are in `reads`.
    rows: Vec<Option<(usize, std::ops::Range<usize>)>>,
    reads: Vec<u16>,
}

impl Map {
    fn is_of(&self, scene: &Scene, place: &Placement) -> bool {
        self.size == scene.size && self.perspective == scene.perspective && self.place == *place && self.depths == scene.depths
    }

    fn row(&self, dy: i32) -> Option<(usize, &[u16])> {
        let (start, reads) = self.rows.get(usize::try_from(dy).ok()?)?.as_ref()?;
        Some((*start, &self.reads[reads.clone()]))
    }

    fn new(scene: &Scene, place: &Placement) -> Map {
        let camera = Camera::new(scene.perspective, scene.size, (0.0, 0.0));
        let sinking = camera.sinking();
        let scale = place.scale;
        let (left, above) = (scene.size.columns_left() as f32, scene.size.rows_above() as f32);
        // (Made anew for each picture while the camera moves: one step will do.)
        let steps = if scene.perspective < 1.0 { 1 } else { 2 };
        let mut reads = Vec::new();
        let rows = (0..place.height)
            .map(|dy| {
                let row = camera.row((dy as f32 + 0.5) / scale - above)?;
                let step = row.step / scale;
                // (From the board's left edge.)
                let x0 = row.start + HALF_WIDTH + (0.5 - left * scale) * step;
                let from = (-x0 / step).ceil().max(0.0) as usize;
                let to = (((COLUMNS as f32 - x0) / step).ceil().max(0.0) as usize).min(place.width as usize);
                let first = reads.len();
                if row.z < 0.0 {
                    let v = PANEL_ROWS + (-row.z as usize).min(ROWS - PANEL_ROWS - 1);
                    reads.extend((from..to).map(|dx| (v * COLUMNS + ((x0 + dx as f32 * step) as usize).min(COLUMNS - 1)) as u16));
                } else {
                    let v = row.y + HALF_DEPTH;
                    let down = sinking[1][0] + sinking[1][1] * row.y;
                    reads.extend((from..to).map(|dx| {
                        let u = x0 + dx as f32 * step;
                        let across = sinking[0][0] + sinking[0][1] * (u - HALF_WIDTH);
                        read(&scene.depths, (u, v), (across, down), steps)
                    }));
                }
                Some((from, first..reads.len()))
            })
            .collect();
        Map { size: scene.size, perspective: scene.perspective, place: *place, depths: scene.depths.clone(), rows, reads }
    }
}

/// The print's pixel seen at (`u`, `v`) of the board's top, the print moving
/// by `shift` for each pixel it lies under it: where the line of sight meets
/// it, which two `steps` find for a print a pixel deep at most.
fn read(depths: &[u8], (u, v): (f32, f32), shift: (f32, f32), steps: usize) -> u16 {
    let kept = |u: f32, v: f32| (u.clamp(0.0, COLUMNS as f32 - 0.001), v.clamp(0.0, PANEL_ROWS as f32 - 0.001));
    let mut at = kept(u, v);
    for _ in 0..steps {
        let (x, y) = (at.0 as usize, at.1 as usize);
        let (fx, fy) = (at.0 - x as f32, at.1 - y as f32);
        let corner = |x: usize, y: usize| depths[y * relief::CORNERS_ACROSS + x] as f32;
        let along = |y: usize| corner(x, y) + (corner(x + 1, y) - corner(x, y)) * fx;
        let deep = (along(y) + (along(y + 1) - along(y)) * fy) / 255.0;
        at = kept(u + shift.0 * deep, v + shift.1 * deep);
    }
    (at.1 as usize * COLUMNS + at.0 as usize) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{Anchor, Fade};

    fn view(perspective: f32, size: Size) -> View {
        View { perspective, size, ..View::default() }
    }

    /// At the flat end the camera is the original's: for both consoles, with
    /// a shake and in the air.
    #[test]
    fn the_flat_end_is_the_flat_view() {
        for mirror in [false, true] {
            let view = View { mirror, camera: (3 << 16, -0x1_8000, 0), smooth: true, ..View::default() };
            for (col, row) in (1..=6).flat_map(|c| (1..=3).map(move |r| (c, r))) {
                let (x, y) = nettai_battle::kinds::player::panel_coordinates(col, row);
                for pos in [(x, y, 0), (x + 0x4000, y + 0xC000, 0x2C_8000)] {
                    let ((p, f), (q, g)) = (project(pos, &view), (crate::objects::project(pos, &view), crate::objects::project_fine(pos, &view)));
                    let near = |a: i32, fa: i32, b: i32, fb: i32| ((a << 16) + fa).abs_diff((b << 16) + fb) < 64;
                    assert!(near(p.x, f.x, q.x, g.x) && near(p.y, f.y, q.y, g.y) && near(p.ground, f.ground, q.ground, g.ground), "{pos:?}: {p:?} {f:?}, {q:?} {g:?}");
                }
            }
        }
    }

    #[test]
    fn the_camera_moves_evenly_from_one_end_to_the_other() {
        for size in [Size::ORIGINAL, Size::new(284, 160)] {
            for p in [Point(-120.0, -36.0, 0.0), Point(120.0, 36.0, -8.0), Point(-60.0, -24.0, 32.0)] {
                let at = |t: f32| Camera::new(t, size, (0.0, 0.0)).project(p);
                let (a, b) = (at(0.0), at(1.0));
                let mut last = a;
                for k in 1..=100 {
                    let now = at(k as f32 / 100.0);
                    for (start, before, after, end) in [(a.0, last.0, now.0, b.0), (a.1, last.1, now.1, b.1)] {
                        assert!((after - before) * (end - start) >= -0.001);
                        assert!((after - before).abs() <= 0.012 * (end - start).abs() + 0.001);
                    }
                    last = now;
                }
            }
        }
    }

    /// The board is in the frame whole, the custom screen's slide too, and
    /// over what a host has at the frame's foot.
    #[test]
    fn the_board_fits_the_frame() {
        let plain = [(240, 160), (256, 160), (284, 160), (320, 180), (382, 160), (240, 427)].map(|(w, h)| Size::new(w, h));
        let deck = [Size::new(320, 200).with_room(20, 38), Size::new(427, 240).with_room(18, 60)];
        let clear = Size::new(589, 267).with_room(0, 15).with_clear(252);
        for size in plain.into_iter().chain(deck).chain([clear]) {
            let camera = Camera::of(&view(1.0, size));
            let (ox, oy) = (size.columns_left() as f32, size.rows_above() as f32);
            let (left, front, _) = camera.project(Point(-HALF_WIDTH, HALF_DEPTH, 0.0));
            let (right, foot, _) = camera.project(Point(HALF_WIDTH, HALF_DEPTH, -EDGE));
            let (_, back, _) = camera.project(Point(0.0, -HALF_DEPTH, 0.0));
            let edge = (size.width - size.clear) as f32 / 2.0;
            assert!(left + ox >= edge + 0.99 && right + ox <= size.width as f32 - edge, "{size:?}: {left} to {right}");
            assert!(back < front && front < foot);
            let room = if size.lift != 0 { oy + 150.0 } else { size.height as f32 - crate::custom::CAMERA_TRAVEL as f32 };
            assert!(foot + oy <= room + 0.01, "{size:?}: its foot at {foot}");
        }
    }

    const RED: u16 = 0x001F;
    const GREEN: u16 = 0x03E0;
    const BLUE: u16 = 0x7C00;

    /// A scene of a green field with two cards of 8 by 8 on its middle, the
    /// front one blended.
    fn drawn(perspective: f32, front: u32, scale: usize) -> (Vec<u32>, Vec<u32>) {
        let view = view(perspective, Size::ORIGINAL);
        let mut field = Layer::new(2, 2);
        field.pixels.fill(GREEN);
        let tiles = nettai_assets::Tiles { pixels: vec![1; 64] };
        let part = |ink, alpha| SpritePart {
            x: 116,
            y: 104,
            width: 8,
            height: 8,
            tiles: &tiles,
            first_tile: 0,
            hflip: false,
            vflip: false,
            palette: [ink; 16],
            priority: 2,
            alpha,
            mosaic: None,
            vscale: None,
            affine: None,
            fade: None,
            clip: None,
            anchor: Anchor::CENTER,
        };
        let stand = Stand::at((0, 28 << 16, 0), &view);
        let cards = vec![Card { order: 1, ..Card::new(part(RED, None), stand, false) }, Card::new(part(BLUE, Some(8)), stand, false)];
        let scene = Scene::new(&view, &field, &[[None; 6]; 3], cards, &Fades { screen: Fade::None, ..Fades::default() }, Board::default());
        let (w, h) = (240 * scale, 160 * scale);
        let (mut out, mut cover) = (vec![0; w * h], vec![u32::MAX; w * h]);
        scene.draw(&Placement::fit(240, 160, w, h), |_, keys| keys.fill(front), &mut out, &mut cover, w);
        (out, cover)
    }

    /// A blended card is mixed with the board, not with the card behind it,
    /// and at the flat end everything is where the flat view has it.
    #[test]
    fn cards_and_the_board_are_put_together_as_the_flat_view_is() {
        let (green, mix) = (compose::to_rgb(GREEN), mixed(compose::to_rgb(BLUE), compose::to_rgb(GREEN), (8, 8)));
        let (flat, cover) = drawn(0.0, u32::MAX, 1);
        for (i, &c) in flat.iter().enumerate() {
            let (x, y) = (i % 240, i / 240);
            let card = (116..124).contains(&x) && (104..112).contains(&y);
            let want = if card { mix } else if (TOP..TOP + ROWS).contains(&y) { green } else { 0 };
            assert_eq!(c, want, "({x}, {y})");
            assert_eq!(cover[i] == u32::MAX, want == 0);
        }
        let (seen, _) = drawn(1.0, u32::MAX, 3);
        assert!(seen.contains(&mix) && seen.contains(&green) && !seen.contains(&compose::to_rgb(RED)));
    }

    #[test]
    fn what_is_in_front_of_the_arena_keeps_its_pixels() {
        assert!(drawn(1.0, 0, 2).0.iter().all(|&c| c == 0));
    }
}
