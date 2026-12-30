//! Pictures of a gallery's illustrations at the size they are shown: a scene as it is, or a figure without the paper it
//! was drawn on, on stripes of a color.

use crate::chip_pictures::scaled;
use crate::pictures::Image;

/// How far above black a pixel of white paper with something light on it (a glow, smoke, water) is at least: under it
/// it is the figure's own; and where the figure has none such, but light parts with no line about them.
const LIGHT: f32 = 110.0;
const SOLID: f32 = 243.0;

/// The same of a figure in dark smoke: the smoke is as clear as it is light, nearly down to black. It is told from the
/// figure by having no lines: over `LIT`, or no more than `SMOOTH` from any pixel beside it.
const SMOKE: f32 = 12.0;
const LIT: f32 = 60.0;
const SMOOTH: f32 = 24.0;

/// The least of an enclosed piece of paper (between an arm and the body) taken out, in pixels.
const PIECE: usize = 250;

/// The least of a figure apart from the rest (a spark), in pixels.
const SPECK: usize = 40;

/// The most of a bit of paper between the tips of its lines, in pixels.
const TIP: usize = 12;

/// The part of `i` from `left` and `top`, `width` by `height`; past its sides, clear.
pub fn part(i: &Image, left: i32, top: i32, width: u32, height: u32) -> Image {
    let mut rgba = vec![0; 4 * (width * height) as usize];
    for (y, row) in rgba.chunks_exact_mut(4 * width as usize).enumerate() {
        for (x, p) in row.chunks_exact_mut(4).enumerate() {
            let (x, y) = (x as i32 + left, y as i32 + top);
            if (0..i.width as i32).contains(&x) && (0..i.height as i32).contains(&y) {
                p.copy_from_slice(&i.rgba[4 * (y as usize * i.width as usize + x as usize)..][..4]);
            }
        }
    }
    Image { width, height, rgba }
}

/// The strip of a picture that is the shape of a place `width` by `height`, all its width, `focus` of the way down what
/// is over; at the place's size (a small picture by its nearest pixels, as the game's is drawn).
pub fn strip(i: &Image, width: u32, height: u32, focus: f32) -> Image {
    let high = (i.width * height).div_ceil(width).clamp(1, i.height);
    let top = ((i.height - high) as f32 * focus).round() as i32;
    fitted(&part(i, 0, top, i.width, high), i.width >= 200, width, height)
}

/// A part of a picture at a size: smooth, or by its nearest pixels.
fn fitted(strip: &Image, smooth: bool, width: u32, height: u32) -> Image {
    if smooth {
        return scaled(strip, width as usize, height as usize);
    }
    let mut out = Image { width, height, rgba: Vec::with_capacity(4 * (width * height) as usize) };
    for y in 0..height {
        for x in 0..width {
            let (x, y) = (x * strip.width / width, y * strip.height / height);
            out.rgba.extend_from_slice(&strip.rgba[4 * (y * strip.width + x) as usize..][..4]);
        }
    }
    out
}

/// An opaque picture without its bottom right corner, `corner` of it, at 45 degrees.
pub fn cornered(i: Image, corner: u32) -> Image {
    cut(i, Shape { corner, ..Default::default() })
}

/// A picture on a chip's telop: clear by degrees over the last of it, at its right where it is the player's (`mine`), else at its
/// left.
pub fn faded(i: &Image, mine: bool) -> Image {
    /// The part of the width that isn't whole.
    const FADES: f32 = 0.3;
    let mut out = i.clone();
    for (n, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        let x = ((n as u32 % i.width) as f32 + 0.5) / i.width as f32;
        let inner = if mine { 1.0 - x } else { x };
        p[3] = (f32::from(p[3]) * (inner / FADES).min(1.0)).round() as u8;
    }
    out
}

/// An illustration without the black it is in: its left, top, width and height.
fn paper(i: &Image) -> (usize, usize, usize, usize) {
    let (w, h) = (i.width as usize, i.height as usize);
    let light = |x: usize, y: usize| i.rgba[4 * (y * w + x)..][..3].iter().any(|&v| v > 12);
    let (mut l, mut t, mut r, mut b) = (w, h, 0, 0);
    for y in 0..h {
        for x in (0..w).filter(|&x| light(x, y)) {
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
        }
    }
    // (Its own edge is a mix of it and the black.)
    let edge = 4;
    (l + edge, t + edge, r.saturating_sub(l + 2 * edge), b.saturating_sub(t + 2 * edge))
}

/// How a figure is drawn on its paper.
#[derive(Clone, Copy, Debug, Default)]
pub struct Drawn<'a> {
    /// It has nothing the paper shows through, but light parts with no line about them.
    pub solid: bool,
    /// It is in dark smoke.
    pub smoke: bool,
    /// Pixels in white parts of its own with lines about them, which would be taken for the paper behind it.
    pub white: &'a [[u32; 2]],
    /// Pixels in the paper within it that has no lines about it (a glow's), which would be taken for its own white.
    pub paper: &'a [[u32; 2]],
}

/// The figure of an illustration, where it is in it: clear where its paper was, and part clear where the paper showed
/// through (a glow, smoke, the edge of a line). The paper is white, or gray by rows.
pub fn figure(i: &Image, Drawn { solid, smoke, white, paper: within }: Drawn) -> Image {
    let light = match (solid, smoke) {
        (true, _) => SOLID,
        (_, true) => SMOKE,
        _ => LIGHT,
    };
    let (left, top, w, h) = paper(i);
    let width = i.width as usize;
    let mut out = Image { width: i.width, height: i.height, rgba: vec![0; i.rgba.len()] };
    if w < 32 || h < 32 {
        return out;
    }
    let pixel = |at: usize| -> [f32; 3] { std::array::from_fn(|c| f32::from(i.rgba[4 * ((top + at / w) * width + left + at % w) + c])) };
    // Each row's paper: the middle one of its ends' pixels.
    let ground: Vec<f32> = (0..h)
        .map(|y| {
            let mut ends: Vec<f32> = (0..12).chain(w - 12..w).map(|x| pixel(y * w + x).iter().sum::<f32>() / 3.0).collect();
            ends.sort_by(f32::total_cmp);
            ends[ends.len() / 2]
        })
        .collect();
    // How much of a pixel covers the paper; none where it can't be told from the figure.
    let covers = |at: usize| -> Option<f32> {
        let (p, g) = (pixel(at), ground[at / w]);
        let (least, most) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        if g > 245.0 {
            return (least > light).then(|| ((g - least).max(0.0) / (g - light)).min(1.0));
        }
        // (On gray, the light is yellow, and nearly white where it is brightest: lightning.)
        let bare = most - g < 7.0 && g - least < 7.0;
        let yellow = p[0] - p[2] > 5.0 && p[1] - p[2] > 5.0 && (p[0] - p[1]).abs() < 46.0 && p[0].min(p[1]) > g - 8.0;
        (bare || yellow).then(|| ((most - least - 4.0) / 190.0).max((least - g - 7.0) / (248.0 - g)).clamp(0.0, 1.0))
    };
    let bare = |at: usize| pixel(at).iter().all(|v| (v - ground[at / w]).abs() < 4.0);
    let beside = |at: usize| {
        let (x, y) = (at % w, at / w);
        [(x > 0).then(|| at - 1), (x + 1 < w).then_some(at + 1), (y > 0).then(|| at - w), (y + 1 < h).then_some(at + w)].into_iter().flatten()
    };
    let least = |at: usize| pixel(at).into_iter().fold(f32::MAX, f32::min);
    let smooth = |at: usize| {
        let (x, y, p) = (at % w, at / w, pixel(at));
        (y.saturating_sub(1)..=(y + 1).min(h - 1)).flat_map(|y| (x.saturating_sub(1)..=(x + 1).min(w - 1)).map(move |x| y * w + x)).all(|n| pixel(n).iter().zip(p).all(|(a, b)| (a - b).abs() <= SMOOTH))
    };
    let mut seen = vec![false; w * h];
    let mut cover = vec![1.0f32; w * h];
    let flood = |from: Vec<usize>, seen: &mut Vec<bool>, cover: &mut Vec<f32>| {
        let mut next = from;
        while let Some(at) = next.pop() {
            if std::mem::replace(&mut seen[at], true) {
                continue;
            }
            let Some(c) = covers(at) else { continue };
            if smoke && least(at) <= LIT && !smooth(at) {
                seen[at] = false;
                continue;
            }
            cover[at] = c;
            next.extend(beside(at).filter(|&n| !seen[n]));
        }
    };
    flood((0..w).chain((h - 1) * w..h * w).chain((0..h).flat_map(|y| [y * w, y * w + w - 1])).collect(), &mut seen, &mut cover);
    if smoke {
        // (And up to the line beside it, which is darker by each pixel.)
        for _ in 0..3 {
            let more: Vec<usize> = (0..w * h).filter(|&at| !seen[at] && beside(at).any(|n| seen[n] && cover[n] < 1.0 && least(at) <= least(n) + 2.0)).collect();
            for at in more {
                seen[at] = true;
                cover[at] = covers(at).unwrap_or(1.0);
            }
        }
    }
    // The pixels at most two from one.
    let around = |at: usize| {
        let (x, y) = (at % w, at / w);
        (y.saturating_sub(2)..=(y + 2).min(h - 1)).flat_map(move |y| (x.saturating_sub(2)..=(x + 2).min(w - 1)).map(move |x| y * w + x))
    };
    let corners = |at: usize| around(at).filter(move |&n| (n % w).abs_diff(at % w) == 1 && (n / w).abs_diff(at / w) == 1);
    // The paper within the figure's lines: bare, and with dark lines about most of it (white of the figure's own is
    // shaded somewhere).
    let mut looked = seen.clone();
    // (And a few pixels of it between the tips of the lines, corner to corner with the paper about the figure:
    // white of its own has a line between.)
    let mut tips = Vec::new();
    for start in 0..w * h {
        if looked[start] || !bare(start) {
            continue;
        }
        let (mut piece, mut next, mut lines, mut edges) = (Vec::new(), vec![start], 0, 0);
        looked[start] = true;
        while let Some(at) = next.pop() {
            piece.push(at);
            for n in beside(at) {
                if bare(n) {
                    if !std::mem::replace(&mut looked[n], true) {
                        next.push(n);
                    }
                    continue;
                }
                // (A line's middle is a few pixels past its edge.)
                let step = n as isize - at as isize;
                edges += 1;
                lines += (1..=4).any(|k| usize::try_from(at as isize + k * step).is_ok_and(|far| far < w * h && pixel(far).iter().all(|&v| v < 110.0))) as usize;
            }
        }
        let holds = |of: &[[u32; 2]]| of.iter().any(|&[x, y]| piece.iter().any(|&at| (left + at % w, top + at / w) == (x as usize, y as usize)));
        if holds(within) || !holds(white) && piece.len() > PIECE && 20 * lines > 17 * edges {
            flood(piece, &mut seen, &mut cover);
        } else if !smoke && piece.len() < TIP && piece.iter().any(|&at| corners(at).any(|n| seen[n] && bare(n))) {
            tips.extend(piece);
        }
    }
    for at in tips {
        cover[at] = 0.0;
        seen[at] = true;
    }
    // Specks of the paper that aren't quite its color.
    let mut looked: Vec<bool> = cover.iter().map(|&c| c < 0.02).collect();
    let mut specks = Vec::new();
    for start in 0..w * h {
        if std::mem::replace(&mut looked[start], true) {
            continue;
        }
        let mut piece = vec![start];
        let mut next = 0;
        while let Some(&at) = piece.get(next) {
            next += 1;
            for n in beside(at) {
                if !std::mem::replace(&mut looked[n], true) {
                    piece.push(n);
                }
            }
        }
        if piece.len() < SPECK {
            specks.extend(piece);
        }
    }
    for at in specks {
        cover[at] = 0.0;
        seen[at] = true;
    }
    // A pixel on the edge of a dark line is some of the line's and some of the paper's: the line's color, part clear. (In
    // smoke, what is beside the line is the smoke.)
    let line = |at: usize| -> Option<(f32, [f32; 3])> {
        let (p, g) = (pixel(at), ground[at / w]);
        if smoke || bare(at) || !(seen[at] || beside(at).any(|n| seen[n])) {
            return None;
        }
        // (Such an edge is two pixels at most.)
        let dark = around(at).map(pixel).min_by(|a, b| a.iter().sum::<f32>().total_cmp(&b.iter().sum()))?;
        let share = ((3.0 * g - p.iter().sum::<f32>()) / (3.0 * g - dark.iter().sum::<f32>())).clamp(0.0, 1.0);
        let mixed = (0..3).all(|c| (g + (dark[c] - g) * share - p[c]).abs() < 24.0);
        // (A gray one has bare paper beside it: gray smoke fades into it.)
        let lined = dark.iter().all(|&v| v < 70.0) || dark.iter().all(|&v| v < 150.0) && around(at).any(bare);
        (lined && share < 0.95 && mixed).then_some((share, dark))
    };
    for (at, &c) in cover.iter().enumerate() {
        let (p, g) = (pixel(at), ground[at / w]);
        if c == 0.0 {
            continue;
        }
        if let Some((share, dark)) = line(at) {
            out.rgba[4 * ((top + at / w) * width + left + at % w)..][..4].copy_from_slice(&[dark[0] as u8, dark[1] as u8, dark[2] as u8, (share * 255.0).round() as u8]);
            continue;
        }
        let to = &mut out.rgba[4 * ((top + at / w) * width + left + at % w)..][..4];
        if c > 0.0 {
            let own = p.map(|v| ((v - g * (1.0 - c)) / c).clamp(0.0, 255.0).round() as u8);
            to.copy_from_slice(&[own[0], own[1], own[2], (c * 255.0).round() as u8]);
        }
    }
    out
}

/// A figure as large as `shape`, on stripes of `ground` and cut to it. (The stripes are drawn at that size: made larger
/// with the figure, their edges would have steps.)
pub fn striped(i: &Image, ground: u32, shape: Shape) -> Image {
    cut(on_stripes(&scaled(i, shape.width.max(1) as usize, shape.height.max(1) as usize), ground), shape)
}

/// `i` on diagonal stripes of `ground` (0xRRGGBB) and a lighter one, opaque.
fn on_stripes(i: &Image, ground: u32) -> Image {
    let dark: [f32; 3] = [ground >> 16, ground >> 8, ground].map(|v| (v & 0xFF) as f32);
    let light = dark.map(|v| (v + 30.0).min(255.0));
    let pitch = (i.height as f32 * 0.55).max(2.0);
    // (A pixel on an edge is partly of each: along x + y, one is the root of two wide.)
    let edge = |far: f32| (far / std::f32::consts::SQRT_2 + 0.5).clamp(0.0, 1.0);
    let rgba = i.rgba.chunks_exact(4).enumerate().flat_map(|(at, p)| {
        let (x, y) = (at % i.width as usize, at / i.width as usize);
        let along = (x + y + 1) as f32 % pitch;
        let lit = pitch * 4.0 / 9.0;
        let share = if along < (lit + pitch) / 2.0 { edge(along).min(edge(lit - along)) } else { edge(along - pitch) };
        let a = f32::from(p[3]) / 255.0;
        let [r, g, b] = std::array::from_fn(|c| (f32::from(p[c]) * a + (dark[c] + (light[c] - dark[c]) * share) * (1.0 - a)).round() as u8);
        [r, g, b, 0xFF]
    });
    Image { width: i.width, height: i.height, rgba: rgba.collect() }
}

/// How a picture is cut to its place, in display pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    /// Its left side slants, from this far in at the top to its corner at the foot.
    pub slant: u32,
    /// Its bottom right corner is cut off at 45 degrees, this much of it.
    pub corner: u32,
    /// Nearly without color, and dark: one not chosen.
    pub faint: bool,
}

/// An opaque picture as large as `shape` and cut to it.
pub fn shaped(i: &Image, shape: Shape) -> Image {
    cut(scaled(i, shape.width.max(1) as usize, shape.height.max(1) as usize), shape)
}

fn cut(mut out: Image, shape: Shape) -> Image {
    let (w, h) = (out.width, out.height);
    for (at, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((at as u32 % w) as f32 + 0.5, (at as u32 / w) as f32 + 0.5);
        if shape.faint {
            let gray = p[..3].iter().map(|&v| f32::from(v)).sum::<f32>() / 3.0;
            for v in &mut p[..3] {
                *v = (0.4 * (0.75 * gray + 0.25 * f32::from(*v))).round() as u8;
            }
        }
        let side = x - shape.slant as f32 * (1.0 - y / h as f32) + 0.5;
        let corner = (w as f32 - x) + (h as f32 - y) - shape.corner as f32 + 0.5;
        p[3] = (255.0 * side.clamp(0.0, 1.0) * corner.clamp(0.0, 1.0)).round() as u8;
    }
    out
}

/// The middle of a picture that is the shape of a place `width` by `height`, all its width or all its height, at the
/// place's size.
pub fn filling(i: &Image, width: u32, height: u32) -> Image {
    let wide = (i.height * width).div_ceil(height.max(1)).clamp(1, i.width);
    if wide == i.width {
        return strip(i, width, height, 0.5);
    }
    fitted(&part(i, ((i.width - wide) / 2) as i32, 0, wide, i.height), i.width >= 200, width, height)
}

/// Pictures side by side in one, `w` by `h`: each as much of the width, the edges between them leaning by `lean` with a
/// `gap` of `ground` (0xRRGGBB) there. `of`: picture `k` cut to a size.
pub fn abreast(count: usize, of: impl Fn(usize, u32, u32) -> Image, [w, h, lean, gap]: [u32; 4], ground: u32) -> Image {
    let [_, r, g, b] = ground.to_be_bytes();
    let mut out = Image { width: w, height: h, rgba: [r, g, b, 0xFF].repeat((w * h) as usize) };
    let (each, lean, half) = (w as f32 / count.max(1) as f32, lean as f32, gap as f32 / 2.0);
    for k in 0..count {
        let (first, last) = (k == 0, k + 1 == count);
        let from = if first { 0 } else { (each * k as f32 - lean / 2.0).max(0.0) as u32 };
        let to = if last { w } else { ((each * (k + 1) as f32 + lean / 2.0).ceil() as u32).min(w) };
        let own = of(k, (to - from).max(1), h);
        for y in 0..h {
            let by = lean * (0.5 - (y as f32 + 0.5) / h as f32);
            for x in from..to {
                let at = x as f32 + 0.5;
                let left = if first { 1.0 } else { (at - (each * k as f32 + by + half) + 0.5).clamp(0.0, 1.0) };
                let right = if last { 1.0 } else { (each * (k + 1) as f32 + by - half - at + 0.5).clamp(0.0, 1.0) };
                let (p, q) = (4 * (y * w + x) as usize, 4 * (y * own.width + x - from) as usize);
                for c in 0..3 {
                    let was = f32::from(out.rgba[p + c]);
                    out.rgba[p + c] = (was + (f32::from(own.rgba[q + c]) - was) * left * right).round() as u8;
                }
            }
        }
    }
    out
}

/// A picture the other way about, left and right.
pub fn mirrored(i: &Image) -> Image {
    let row = |row: &[u8]| row.rchunks_exact(4).flatten().copied().collect::<Vec<u8>>();
    Image { width: i.width, height: i.height, rgba: i.rgba.chunks_exact(4 * i.width.max(1) as usize).flat_map(row).collect() }
}

/// A figure and where its head is in it.
pub struct Headed {
    pub image: Image,
    pub middle: [f32; 2],
    pub tall: f32,
}

/// The dark shade of `tint` (0xRRGGBB) that figures shown in it are on.
pub fn shade(tint: u32) -> u32 {
    let [_, tint @ ..] = tint.to_be_bytes();
    tint.map(|v| f32::from(v) / 255.0).map(|v| (112.0 * v * v) as u32).into_iter().fold(0, |all, v| all << 8 | v)
}

/// Stripes of the shade of `tint` with nothing on them.
pub fn stripes(tint: u32, w: u32, h: u32) -> Image {
    on_stripes(&Image { width: w, height: h, rgba: vec![0; 4 * (w * h) as usize] }, shade(tint))
}

/// A figure's head and shoulders, the head in the middle and `share` of the height, on stripes of the shade of `tint`.
pub fn bust(f: &Headed, share: f32, tint: u32, w: u32, h: u32) -> Image {
    let ph = f.tall / share;
    let pw = ph * w as f32 / h.max(1) as f32;
    let at = |middle: f32, of: f32| (middle - of / 2.0).round() as i32;
    let part = part(&f.image, at(f.middle[0], pw), at(f.middle[1], ph), pw.round().max(1.0) as u32, ph.round().max(1.0) as u32);
    striped(&part, shade(tint), Shape { width: w, height: h, ..Default::default() })
}

/// A plate's head is drawn at this size first: as wide as an HP plate has it for its height.
pub const PLATE: (u32, u32) = (384, 204);

/// A figure's head and shoulders alone, [`PLATE`] large, `zoom` times as large as a plate has them: in the middle, and
/// near the top.
pub fn plate(f: &Headed, zoom: f32) -> Image {
    let (w, h) = PLATE;
    let high = f.tall * 51.0 / 36.0 / zoom;
    let wide = high * w as f32 / h as f32;
    let part = part(&f.image, (f.middle[0] - wide / 2.0).round() as i32, (f.middle[1] - high * 19.0 / 51.0).round() as i32, wide.round().max(1.0) as u32, high.round().max(1.0) as u32);
    scaled(&part, w as usize, h as usize)
}

/// A figure on black: its light is its own, and it is as clear as it is dark.
pub fn on_black(i: &Image) -> Image {
    let mut out = i.clone();
    for p in out.rgba.chunks_exact_mut(4) {
        let own: [f32; 3] = std::array::from_fn(|c| 255.0 * (f32::from(p[c]) / 255.0).powf(1.9));
        let cover = (own.iter().copied().fold(1.0, f32::max) * 2.2).min(255.0);
        for (v, own) in p.iter_mut().zip(own) {
            *v = (own * 255.0 / cover).min(255.0) as u8;
        }
        p[3] = (cover * f32::from(p[3]) / 255.0) as u8;
    }
    out
}

/// A figure over `ground`, all of it opaque.
pub fn grounded(i: &Image, ground: [u8; 3]) -> Image {
    let mut out = i.clone();
    for p in out.rgba.chunks_exact_mut(4) {
        let cover = f32::from(p[3]) / 255.0;
        for (v, g) in p.iter_mut().zip(ground) {
            *v = (f32::from(*v) * cover + f32::from(g) * (1.0 - cover)) as u8;
        }
        p[3] = 255;
    }
    out
}

/// A figure without its smoke: what is less than all but there is not.
pub fn unsmoked(i: &Image) -> Image {
    let mut out = i.clone();
    for p in out.rgba.chunks_exact_mut(4) {
        p[3] = (((f32::from(p[3]) / 255.0 - 0.9) / 0.1).max(0.0) * 255.0) as u8;
    }
    out
}

/// Where an eye is: the middle of its oval, and half its width and its height.
pub type Oval = [f32; 4];

/// The colors of a plate's head by how light it is, from dark to light.
pub type Ramp = [(f32, [f32; 3])];

/// Full Synchro's blues.
pub const BLUES: &Ramp = &[(0.0, [16.0, 6.0, 74.0]), (70.0, [10.0, 60.0, 150.0]), (150.0, [24.0, 160.0, 226.0]), (255.0, [214.0, 252.0, 255.0])];

/// A critical navi's pinks, the emotion window's own.
pub const PINKS: &Ramp = &[
    (0.0, [48.0, 0.0, 32.0]),
    (45.0, [112.0, 24.0, 80.0]),
    (85.0, [152.0, 40.0, 96.0]),
    (125.0, [216.0, 72.0, 112.0]),
    (165.0, [248.0, 120.0, 144.0]),
    (210.0, [248.0, 184.0, 200.0]),
    (255.0, [248.0, 224.0, 240.0]),
];

/// A worn-out navi's oranges, the emotion window's own.
pub const ORANGES: &Ramp = &[
    (0.0, [24.0, 24.0, 0.0]),
    (43.0, [74.0, 41.0, 41.0]),
    (85.0, [107.0, 33.0, 57.0]),
    (128.0, [165.0, 57.0, 57.0]),
    (170.0, [206.0, 90.0, 66.0]),
    (213.0, [239.0, 132.0, 82.0]),
    (255.0, [247.0, 165.0, 115.0]),
];

/// A plate's head in the shade of a color, so much of it.
pub fn shaded(i: &Image, color: [f32; 3], much: f32) -> Image {
    let mut out = i.clone();
    for p in out.rgba.chunks_exact_mut(4) {
        for c in 0..3 {
            p[c] = (f32::from(p[c]) * (1.0 - much + much * color[c] / 255.0)).round() as u8;
        }
    }
    out
}

/// A plate's head turned evil: its skin purple, and the rest a little.
pub fn evil(i: &Image) -> Image {
    let mut out = i.clone();
    for p in out.rgba.chunks_exact_mut(4) {
        let [r, g, b] = [p[0], p[1], p[2]].map(f32::from);
        let skin = r > 170.0 && g > 110.0 && g < 235.0 && b > 60.0 && b < 215.0 && r - g > 18.0 && g - b > 12.0 && b > 0.42 * r;
        let to = if skin {
            let light = (r + g + b) / 3.0 / 205.0;
            [196.0 * light, 112.0 * light, 200.0 * light]
        } else {
            [r * 0.88 + 16.0, g * 0.76, b * 0.86 + 34.0]
        };
        for c in 0..3 {
            p[c] = to[c].min(255.0) as u8;
        }
    }
    out
}

/// A plate's head ([`plate`]) in the colors of `ramp`, by how light it is. The eyes in the ovals `eyes`, those of their
/// pixels that `theirs` takes, keep their colors.
pub fn ramped(i: &Image, ramp: &Ramp, eyes: &[Oval], theirs: impl Fn([i32; 3]) -> bool) -> Image {
    /// What a head's lightness is raised to at least, and by what power at most: a dark one is to be told from its plate.
    const LEAST: f32 = 105.0;
    let (w, h) = (i.width as usize, i.height as usize);
    let light = |p: &[u8]| 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]);
    let (mut sum, mut count) = (0.0, 0.0);
    for y in h * 8 / 204..h * 148 / 204 {
        for p in i.rgba[4 * (y * w + w * 120 / 384)..4 * (y * w + w * 264 / 384)].chunks_exact(4).filter(|p| p[3] > 0) {
            (sum, count) = (sum + light(p), count + 1.0);
        }
    }
    let power = (sum / f32::max(count, 1.0) / LEAST).clamp(0.62, 1.0);
    // The eyes' pixels, and the pupil and the shine within them.
    let mut mask = vec![0.0f32; w * h];
    let scale = w as f32 / PLATE.0 as f32;
    for [x, y, rx, ry] in eyes.iter().map(|e| e.map(|v| v * scale)) {
        for py in (y - ry).max(0.0) as usize..((y + ry) as usize + 1).min(h) {
            for px in (x - rx).max(0.0) as usize..((x + rx) as usize + 1).min(w) {
                let p = &i.rgba[4 * (py * w + px)..];
                let within = ((px as f32 - x) / rx).powi(2) + ((py as f32 - y) / ry).powi(2) <= 1.0;
                if within && theirs([p[0], p[1], p[2]].map(i32::from)) {
                    mask[py * w + px] = 1.0;
                }
            }
        }
    }
    if !eyes.is_empty() {
        let about = |m: &[f32], far: usize, of: fn(f32, f32) -> f32| -> Vec<f32> {
            (0..w * h)
                .map(|at| {
                    let (x, y) = (at % w, at / w);
                    (y.saturating_sub(far)..=(y + far).min(h - 1)).flat_map(|y| (x.saturating_sub(far)..=(x + far).min(w - 1)).map(move |x| y * w + x)).map(|n| m[n]).fold(m[at], of)
                })
                .collect()
        };
        // (The pupil and the shine have no color; what is beside an eye does.)
        let own: Vec<bool> = mask.iter().map(|&m| m > 0.0).collect();
        mask = about(&mask, 2, f32::max);
        for (at, m) in mask.iter_mut().enumerate() {
            let p = &i.rgba[4 * at..4 * at + 3];
            let plain = p.iter().max().unwrap_or(&0) - p.iter().min().unwrap_or(&0) < 60;
            *m = if own[at] || *m > 0.0 && plain { 1.0 } else { 0.0 };
        }
    }
    // (Its edge soft.)
    let soft = |at: usize| {
        let (x, y) = (at % w, at / w);
        if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
            return mask[at];
        }
        let row = |at: usize| 0.18 * (mask[at - 1] + mask[at + 1]) + 0.64 * mask[at];
        0.18 * (row(at - w) + row(at + w)) + 0.64 * row(at)
    };
    let mut out = i.clone();
    for (at, p) in out.rgba.chunks_exact_mut(4).enumerate().filter(|(_, p)| p[3] > 0) {
        let v = 255.0 * (light(p) / 255.0).powf(power);
        let k = ramp[1..ramp.len() - 1].iter().filter(|(from, _)| v > *from).count();
        let ((from, a), (to, b)) = (ramp[k], ramp[k + 1]);
        let own = soft(at);
        for c in 0..3 {
            let colored = a[c] + (b[c] - a[c]) * ((v - from) / (to - from)).clamp(0.0, 1.0);
            let kept = (f32::from(p[c]) * 1.12 + 6.0).min(255.0);
            p[c] = (colored + (kept - colored) * own).round() as u8;
        }
    }
    out
}

/// A figure in a place of this shape, its head `share` of the height and `above` of it above the middle, on stripes
/// of `ground`.
pub fn about(f: &Headed, share: f32, above: f32, ground: u32, shape: Shape) -> Image {
    let ph = f.tall / share;
    let pw = ph * shape.width.max(1) as f32 / shape.height.max(1) as f32;
    let (x, y) = (f.middle[0] - pw / 2.0, f.middle[1] + above * ph - ph / 2.0);
    let part = part(&f.image, x.round() as i32, y.round() as i32, pw.round().max(1.0) as u32, ph.round().max(1.0) as u32);
    striped(&part, ground, shape)
}

/// Where a head is, of a picture's width and of its height, and how tall, of the lesser.
pub type Spot = ([f32; 2], f32);

/// A navi's in its player's half of the window (the lobby's, and a match's result).
pub const HALF: Spot = ([0.56, 0.37], 0.34);
/// Those behind it there, at the left and, or alone, at the right; and in a picture that is all there is.
const HALF_BEHIND: [Spot; 2] = [([0.27, 0.15], 0.18), ([0.845, 0.17], 0.165)];
/// Its navi's in a build's overview, tall and narrow, and those behind it there.
const SHEET: Spot = ([0.54, 0.34], 0.52);
const SHEET_BEHIND: [Spot; 2] = [([0.20, 0.215], 0.27), ([0.79, 0.165], 0.27)];
const BEHIND: [Spot; 2] = [([0.185, 0.135], 0.18), ([0.70, 0.215], 0.165)];

/// A navi in its player's half of the window, `w` by `h`, on stripes of the shade of `tint` (0xRRGGBB): its head at
/// `spot`, before up to two partners, `behind`, in shades of `tint`.
pub fn half(front: &Headed, spot: Spot, behind: &[&Headed], tint: u32, w: u32, h: u32) -> Image {
    together(front, spot, behind_at(spot, w, h), behind, (tint, shade(tint)), w, h)
}

/// Where those behind a front at `spot` of a half are: about it as about [`HALF`], where they are at [`HALF_BEHIND`].
fn behind_at(spot: Spot, w: u32, h: u32) -> [Spot; 2] {
    if spot == HALF {
        return HALF_BEHIND;
    }
    let ([x, y], tall) = spot;
    let (scale, less) = (tall / HALF.1, w.min(h) as f32);
    HALF_BEHIND.map(|([bx, by], share)| ([x + (bx - HALF.0[0]) * scale * less / w as f32, y + (by - HALF.0[1]) * scale * less / h as f32], share * scale))
}

/// The game's own faces, by their pixels, in place of [`half`]'s art: the navi's, and under it in a row up to two partners',
/// `behind`, each half as large, the block of them about `spot`.
pub fn faces(front: &Image, spot: Spot, behind: &[&Image], tint: u32, w: u32, h: u32) -> Image {
    /// How wide the block is, of how tall the head it stands for is; and between the navi's face and the partners', in their pixels.
    const WIDE: f32 = 1.2;
    const APART: i32 = 2;
    let mut out = stripes(tint, w, h);
    // (A head's place in a half has its body under it: the block is in the middle.)
    let ([x, y], tall) = if spot == HALF { ([0.5, 0.5], spot.1) } else { spot };
    let (fw, fh) = (front.width as i32, front.height as i32);
    let unit = ((WIDE * tall * w.min(h) as f32 / (2 * fw) as f32).round() as i32).max(1);
    let partners = &behind[..behind.len().min(2)];
    let high = 2 * fh + if partners.is_empty() { 0 } else { APART + fh };
    let (middle, top) = ((x * w as f32) as i32, (y * h as f32) as i32 - high * unit / 2);
    let row = partners.len() as i32 * fw;
    let under = partners.iter().enumerate().map(|(n, &i)| (i, middle + (n as i32 * fw - row / 2) * unit, top + (2 * fh + APART) * unit, unit));
    for (i, left, top, scale) in under.chain([(front, middle - fw * unit, top, 2 * unit)]) {
        for py in top.max(0)..(top + i.height as i32 * scale).min(h as i32) {
            for px in left.max(0)..(left + i.width as i32 * scale).min(w as i32) {
                let from = &i.rgba[4 * (((py - top) / scale) as usize * i.width as usize + ((px - left) / scale) as usize)..][..4];
                if from[3] > 0 {
                    out.rgba[4 * (py as usize * w as usize + px as usize)..][..4].copy_from_slice(from);
                }
            }
        }
    }
    out
}

/// An opaque picture at the right of stripes of the shade of `tint`, `w` wide, coming out of them by degrees.
pub fn beside(i: &Image, tint: u32, w: u32) -> Image {
    /// How much of the picture's width it takes to be all there.
    const COMES: f32 = 0.4;
    let mut out = stripes(tint, w, i.height);
    let (own, from) = (i.width.min(w) as usize, w.saturating_sub(i.width) as usize);
    for (to, row) in out.rgba.chunks_exact_mut(4 * w.max(1) as usize).zip(i.rgba.chunks_exact(4 * i.width.max(1) as usize)) {
        for (x, (to, p)) in to[4 * from..].chunks_exact_mut(4).zip(row.chunks_exact(4)).enumerate() {
            let t = (x as f32 / (COMES * own as f32)).min(1.0);
            let share = t * t * (3.0 - 2.0 * t);
            for (v, p) in to[..3].iter_mut().zip(p) {
                *v = (f32::from(*v) + (f32::from(*p) - f32::from(*v)) * share).round() as u8;
            }
        }
    }
    out
}

/// A party's picture, `w` by `h`: `front` in its own colors, and up to two of `behind` it in shades of `tint`
/// (0xRRGGBB), on stripes of `ground`. `beside`: it is a half of the window, where `front` is at [`HALF`] with or without
/// them; else, with none behind it, it is larger.
pub fn party(front: &Headed, behind: &[&Headed], beside: bool, (tint, ground): (u32, u32), w: u32, h: u32) -> Image {
    let spot = if beside { HALF } else if behind.is_empty() { ([0.42, 0.36], 0.38) } else { ([0.40, 0.335], 0.30) };
    together(front, spot, if beside { HALF_BEHIND } else { BEHIND }, behind, (tint, ground), w, h)
}

/// A build's navi as its overview has it, `w` by `h`, before up to two partners, `behind`, in shades of `tint`, on stripes
/// of it.
pub fn sheet(front: &Headed, behind: &[&Headed], tint: u32, w: u32, h: u32) -> Image {
    together(front, SHEET, SHEET_BEHIND, behind, (tint, tint), w, h)
}

fn together(front: &Headed, spot: Spot, [left, right]: [Spot; 2], behind: &[&Headed], (tint, ground): (u32, u32), w: u32, h: u32) -> Image {
    const LARGE: u32 = 1000;
    let place = |f: &Headed, ([x, y], tall): ([f32; 2], f32), w: u32, h: u32| {
        let scale = tall * w.min(h) as f32 / f.tall;
        let (pw, ph) = (w as f32 / scale, h as f32 / scale);
        let at = |middle: f32, share: f32, of: f32| (middle - share * of).round() as i32;
        let part = part(&f.image, at(f.middle[0], x, pw), at(f.middle[1], y, ph), pw.round().max(1.0) as u32, ph.round().max(1.0) as u32);
        scaled(&part, w as usize, h as usize)
    };
    let mut out = on_stripes(&Image { width: w, height: h, rgba: vec![0; 4 * (w * h) as usize] }, ground);
    let [_, tint @ ..] = tint.to_be_bytes();
    let full = tint.map(|v| f32::from(v) / 255.0);
    // (Darker, it is purer.)
    let shades = [full.map(|v| 56.0 * v * v), full.map(|v| 166.0 * v * v), full.map(|v| 255.0 * (v + 0.3 * (1.0 - v)))];
    let spots: &[_] = if behind.len() > 1 { &[right, left] } else { &[right] };
    // (The first of them is at the left, over the other.)
    // (In a large window they are far larger than in their pictures: half of it has all there is of them, far quicker.)
    let less = if w.min(h) > LARGE { 2 } else { 1 };
    for (f, &spot) in behind.iter().take(2).rev().zip(spots) {
        let mut placed = place(f, spot, w.div_ceil(less), h.div_ceil(less));
        for p in placed.rgba.chunks_exact_mut(4) {
            let light = (0.3 * f32::from(p[0]) + 0.59 * f32::from(p[1]) + 0.11 * f32::from(p[2])) / 127.5;
            let (from, to, share) = if light < 1.0 { (shades[0], shades[1], light) } else { (shades[1], shades[2], light - 1.0) };
            for c in 0..3 {
                p[c] = (from[c] + (to[c] - from[c]) * share).round() as u8;
            }
        }
        over(&mut out, &placed);
    }
    let front = place(front, spot, w, h);
    // A dark glow about it, to stand out from them.
    // (It is soft: a quarter as large is enough of it.)
    let (gw, gh) = (w.div_ceil(4) as usize, h.div_ceil(4) as usize);
    let alpha = |x: usize, y: usize| f32::from(front.rgba[4 * ((4 * y + 2).min(h as usize - 1) * w as usize + (4 * x + 2).min(w as usize - 1)) + 3]) / 255.0;
    let mut glow: Vec<f32> = (0..gw * gh).map(|n| alpha(n % gw, n / gw)).collect();
    let reach = (w.min(h) / 180).max(1) as usize;
    for _ in 0..2 {
        blur(&mut glow, gw, reach);
    }
    for (n, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        let ((l, r, x), (t, b, y)) = (between(n % w as usize, w as usize, gw), between(n / w as usize, h as usize, gh));
        let row = |y: usize| glow[y * gw + l] * (1.0 - x) + glow[y * gw + r] * x;
        let g = row(t) * (1.0 - y) + row(b) * y;
        for (v, dark) in p.iter_mut().zip(shades[0]) {
            *v = (f32::from(*v) + (dark - f32::from(*v)) * 0.8 * g).round() as u8;
        }
    }
    over(&mut out, &front);
    out
}

/// Which two of `of` pixels one of `to` is between, and how far past the first.
fn between(n: usize, to: usize, of: usize) -> (usize, usize, f32) {
    let at = ((n as f32 + 0.5) * of as f32 / to as f32 - 0.5).clamp(0.0, of as f32 - 1.0);
    (at as usize, (at as usize + 1).min(of - 1), at.fract())
}

/// Draw `top` over the opaque `under`, made as large as it.
fn over(under: &mut Image, top: &Image) {
    let (w, h, tw, th) = (under.width as usize, under.height as usize, top.width as usize, top.height as usize);
    let across: Vec<_> = (0..w).map(|x| between(x, w, tw)).collect();
    for (y, row) in under.rgba.chunks_exact_mut(4 * w).enumerate() {
        let (t, b, down) = between(y, h, th);
        for (u, &(l, r, along)) in row.chunks_exact_mut(4).zip(&across) {
            let four = [(t, l, (1.0 - down) * (1.0 - along)), (t, r, (1.0 - down) * along), (b, l, down * (1.0 - along)), (b, r, down * along)];
            let mut sum = [0.0f32; 4];
            for (y, x, share) in four {
                let p = &top.rgba[4 * (y * tw + x)..][..4];
                if share == 0.0 || p[3] == 0 {
                    continue;
                }
                let a = share * f32::from(p[3]) / 255.0;
                for c in 0..3 {
                    sum[c] += a * f32::from(p[c]);
                }
                sum[3] += a;
            }
            for c in 0..3 {
                u[c] = (f32::from(u[c]) * (1.0 - sum[3]) + sum[c]).round() as u8;
            }
        }
    }
}

/// Each value the mean of those `reach` about it, along the rows of `width` and then down them.
fn blur(values: &mut [f32], width: usize, reach: usize) {
    let height = values.len() / width;
    let mut line = Vec::new();
    for (lines, long, step, next) in [(height, width, 1, width), (width, height, width, 1)] {
        for l in 0..lines {
            line.clear();
            line.extend((0..long).map(|n| values[l * next + n * step]));
            let at = |n: isize| line[n.clamp(0, long as isize - 1) as usize];
            let reach = reach as isize;
            let mut sum: f32 = (-reach..=reach).map(at).sum();
            for n in 0..long {
                values[l * next + n * step] = sum / (2 * reach + 1) as f32;
                sum += at(n as isize + reach + 1) - at(n as isize - reach);
            }
        }
    }
}

/// The edge of a poster that leans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leans {
    /// The right one, in at the foot.
    Right,
    /// The left one, in at the top.
    Left,
    /// The foot, up at the right.
    Foot,
    /// The top one, up at the right: the one under a poster's foot.
    Head,
}

/// An opaque picture as a winner's poster: clear past its edge `leans`, which goes `by` pixels over its length, and
/// colored `tint` (0xRRGGBB) by degrees toward its foot, `much` of it there.
pub fn poster(i: &Image, leans: Leans, by: u32, (tint, much): (u32, f32)) -> Image {
    /// The part of the height from the foot that is colored.
    const TINTED: f32 = 0.4;
    let mut out = i.clone();
    let (w, h, by) = (i.width as f32, i.height as f32, by as f32);
    let [_, tint @ ..] = tint.to_be_bytes();
    for (n, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((n as u32 % i.width) as f32 + 0.5, (n as u32 / i.width) as f32 + 0.5);
        let within = match leans {
            Leans::Right => w - by * y / h - x,
            Leans::Left => x - by * (1.0 - y / h),
            Leans::Foot => h - by * x / w - y,
            Leans::Head => y - by * (1.0 - x / w),
        };
        let share = much * (1.0 - (h - y) / (TINTED * h)).max(0.0);
        for (v, t) in p.iter_mut().zip(tint) {
            *v = (f32::from(*v) * (1.0 - share) + f32::from(t) * share).round() as u8;
        }
        p[3] = (f32::from(p[3]) * (within + 0.5).clamp(0.0, 1.0)).round() as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture beside stripes: nothing of it over them, by degrees all of it at its far edge.
    #[test]
    fn a_picture_comes_out_of_the_stripes_beside_it() {
        let white = Image { width: 40, height: 10, rgba: vec![255; 4 * 400] };
        let (bare, both) = (stripes(0xFF0000, 100, 10), beside(&white, 0xFF0000, 100));
        let at = |i: &Image, x: usize| i.rgba[4 * (500 + x)..][..4].to_vec();
        assert_eq!((both.width, both.height), (100, 10));
        assert!((0..=60).all(|x| at(&both, x) == at(&bare, x)));
        // (The stripes are lighter and darker themselves.)
        assert!((60..100).all(|x| at(&both, x)[1] >= at(&bare, x)[1]));
        assert!((65..75).all(|x| (at(&bare, x)[1] + 1..255).contains(&at(&both, x)[1])));
        assert_eq!(at(&both, 99), [255; 4]);
    }

    /// White paper in black, with a black ring on it that has a half clear red about it.
    fn ring() -> Image {
        let (w, h) = (160usize, 120usize);
        let rgba = (0..w * h).flat_map(|at| {
            let (x, y) = (at % w, at / w);
            let far = ((x as f32 - 80.0).powi(2) + (y as f32 - 60.0).powi(2)).sqrt();
            match far {
                _ if x < 20 || x >= 140 => [0, 0, 0, 255],
                f if (20.0..26.0).contains(&f) => [10, 10, 10, 255],
                f if (26.0..32.0).contains(&f) => [255, 180, 180, 255],
                _ => [255, 255, 255, 255],
            }
        });
        Image { width: w as u32, height: h as u32, rgba: rgba.collect() }
    }

    fn at(i: &Image, x: usize, y: usize) -> [u8; 4] {
        i.rgba[4 * (y * i.width as usize + x)..][..4].try_into().unwrap()
    }

    /// The paper is clear about the figure and within it, its lines aren't, and light on the paper is in part.
    #[test]
    fn a_figure_is_without_its_paper() {
        let f = figure(&ring(), Drawn::default());
        assert_eq!((at(&f, 30, 20)[3], at(&f, 80, 60)[3], at(&f, 2, 2)[3]), (0, 0, 0));
        assert_eq!(at(&f, 80 + 23, 60), [10, 10, 10, 255]);
        let glow = at(&f, 80 + 29, 60);
        assert!((100..160).contains(&glow[3]) && glow[0] == 255 && glow[1] < 120, "{glow:?}");
        assert_eq!(at(&figure(&ring(), Drawn { solid: true, ..Default::default() }), 80 + 29, 60), [255, 180, 180, 255]);
    }

    /// Dark smoke about a figure is as clear as it is light, and the figure in it is whole.
    /// White of a figure's own with a line about it stays, where a gap in the figure doesn't.
    #[test]
    fn a_figure_keeps_its_own_white() {
        // A square with a black line, 60 wide, and a white one within it with another.
        let mut i = Image { width: 100, height: 100, rgba: vec![255; 40_000] };
        for (at, p) in i.rgba.chunks_exact_mut(4).enumerate() {
            let far = (at % 100).abs_diff(50).max((at / 100).abs_diff(50));
            if (12..30).contains(&far) {
                p[..3].fill(0);
            }
        }
        let alpha = |i: &Image| i.rgba[4 * (50 * 100 + 50) + 3];
        assert_eq!(alpha(&figure(&i, Drawn::default())), 0);
        let kept = figure(&i, Drawn { white: &[[50, 50]], ..Default::default() });
        assert_eq!(alpha(&kept), 255);
        assert_eq!(kept.rgba[4 * (2 * 100 + 2) + 3], 0);
    }

    #[test]
    fn smoke_is_clear_as_it_is_light() {
        let (w, h) = (200usize, 200usize);
        let gray = |at: usize| {
            let far = ((at % w) as f32 - 100.0).hypot((at / w) as f32 - 100.0);
            match far {
                f if f < 20.0 => 90.0,
                f if f < 26.0 => 5.0,
                f => (40.0 + (f - 26.0) * 5.0).min(255.0),
            }
        };
        let i = Image { width: w as u32, height: h as u32, rgba: (0..w * h).flat_map(|at| [gray(at) as u8, gray(at) as u8, gray(at) as u8, 255]).collect() };
        let f = figure(&i, Drawn { smoke: true, ..Default::default() });
        assert_eq!((at(&f, 100, 100), at(&f, 100 + 23, 100)), ([90, 90, 90, 255], [5, 5, 5, 255]));
        let (dark, light) = (at(&f, 100 + 32, 100)[3], at(&f, 100 + 55, 100)[3]);
        assert!((180..250).contains(&dark) && (20..110).contains(&light), "{dark} {light}");
    }

    /// A party's front navi keeps its colors, and those behind it are in the tint's; it is as large as asked, and opaque.
    #[test]
    fn a_party_is_behind_its_front() {
        let of = |color: [u8; 3]| Headed { image: Image { width: 40, height: 40, rgba: (0..1600).flat_map(|_| [color[0], color[1], color[2], 255]).collect() }, middle: [20.0, 20.0], tall: 20.0 };
        let (front, green) = (of([0, 200, 0]), of([0, 200, 0]));
        let p = party(&front, &[&green, &green], false, (0xFF0000, shade(0xFF0000)), 200, 200);
        assert_eq!((p.width, p.height), (200, 200));
        assert!(p.rgba.chunks_exact(4).all(|p| p[3] == 255));
        assert_eq!(at(&p, 80, 67), [0, 200, 0, 255]);
        for (x, y) in [(8, 15), (150, 30)] {
            let [r, g, b, _] = at(&p, x, y);
            assert!(r > 60 && g < 60 && b < 60, "{r} {g} {b}");
        }
    }

    /// The game's faces are drawn by their pixels, the partners' in a row under the navi's.
    #[test]
    fn faces_are_by_their_pixels() {
        let of = |v: u8| Image { width: 32, height: 16, rgba: [v, v, v, 255].repeat(512) };
        let (front, one, two) = (of(1), of(2), of(3));
        let made = faces(&front, HALF, &[&one, &two], 0xFF0000, 400, 400);
        for ((x, y), v) in [((200, 190), 1), ((160, 240), 2), ((240, 240), 3)] {
            assert_eq!(at(&made, x, y), [v, v, v, 255]);
        }
        let alone = faces(&front, HALF, &[], 0xFF0000, 400, 400);
        assert_eq!(at(&alone, 200, 200), [1, 1, 1, 255]);
        assert_eq!(at(&alone, 160, 260), at(&stripes(0xFF0000, 400, 400), 160, 260));
    }

    /// Mirrored, a picture's rows are the other way about and in their order.
    #[test]
    fn a_picture_is_mirrored() {
        let i = Image { width: 2, height: 2, rgba: (0..16).collect() };
        assert_eq!(mirrored(&i).rgba, [4, 5, 6, 7, 0, 1, 2, 3, 12, 13, 14, 15, 8, 9, 10, 11]);
    }

    /// A poster is clear past the edge that leans and opaque before it, and its color comes in toward the foot.
    #[test]
    fn a_poster_leans() {
        let gray = Image { width: 100, height: 100, rgba: [90, 90, 90, 255].repeat(100 * 100) };
        for (leans, shown, clear) in [(Leans::Right, (95, 2), (95, 97)), (Leans::Left, (5, 97), (5, 2)), (Leans::Foot, (2, 95), (97, 95))] {
            let made = poster(&gray, leans, 40, (0xFF0000, 0.45));
            assert_eq!((at(&made, shown.0, shown.1)[3], at(&made, clear.0, clear.1)[3]), (255, 0), "{leans:?}");
            assert_eq!(at(&made, 50, 30), [90, 90, 90, 255]);
        }
        let foot = at(&poster(&gray, Leans::Right, 40, (0xFF0000, 0.45)), 10, 99);
        assert!(foot[0] > 150 && foot[1] < 60, "{foot:?}");
    }

    /// A place's shape: clear past its slant and its corner, opaque between.
    #[test]
    fn a_picture_is_cut_to_its_place() {
        let s = striped(&figure(&ring(), Drawn::default()), 0x804020, Shape { width: 60, height: 30, slant: 12, corner: 8, faint: false });
        assert_eq!((s.width, s.height), (60, 30));
        assert_eq!((at(&s, 0, 0)[3], at(&s, 59, 29)[3], at(&s, 30, 15)[3], at(&s, 59, 0)[3]), (0, 0, 255, 255));
    }
}
