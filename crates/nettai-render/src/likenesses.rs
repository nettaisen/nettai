//! The art of the chips whose pictures in the game are neither redrawn in the Legacy Collection nor quite another chip's
//! in other colors (`crate::chip_pictures`): some dark chips and the capsules. Each is made from the redrawn pictures of
//! the chips it is like, with what it says on it, before it takes the chip's colors.

use crate::pictures::Image;

/// The chip whose picture this one's is most like.
pub fn source(key: &str) -> Option<&'static str> {
    Some(match key {
        "dark_bomb" => "mini_bomb",
        "dark_plus" => "attack_30",
        "dark_recovery" => "recovery_30",
        "black_capsule" | "pink_capsule" | "purple_capsule" | "yellow_capsule" => "white_capsule",
        _ => return None,
    })
}

/// A chip's picture in its source's colors, from the others' (`art`, by key); none: one of them isn't there.
pub(crate) fn drawn(key: &str, source: Image, art: impl Fn(&str) -> Option<Image>) -> Option<Image> {
    match key {
        "dark_plus" => Some(unknown_attack(source)),
        "dark_recovery" => recovery_of_1000(source, art),
        _ => Some(source),
    }
}

fn pixel(i: &Image, x: usize, y: usize) -> [f32; 3] {
    let at = 4 * (y * i.width as usize + x);
    std::array::from_fn(|c| f32::from(i.rgba[at + c]))
}

/// Pixel `x`, `y` with `much` of `color` over it.
fn over(i: &mut Image, x: usize, y: usize, color: [f32; 3], much: f32) {
    let was = pixel(i, x, y);
    let at = 4 * (y * i.width as usize + x);
    for c in 0..3 {
        i.rgba[at + c] = (was[c] + (color[c] - was[c]) * much.clamp(0.0, 1.0)).round() as u8;
    }
}

// ---- Recovery

/// The Recovery chips' pictures, each with its number in another place on the same disc.
const RECOVERIES: [&str; 8] = ["recovery_10", "recovery_30", "recovery_50", "recovery_80", "recovery_120", "recovery_150", "recovery_200", "recovery_300"];
/// The disc: its middle, and how far from it its picture is the same in all of them; and to where numbers are.
const DISC: ([f32; 2], f32, f32) = ([250.0, 163.0], 118.0, 108.0);
/// The rows the numbers are in, and the disc's red.
const NUMBER: std::ops::Range<usize> = 86..242;
const RED: [f32; 3] = [250.0, 56.0, 28.0];

/// How much of a pixel of the disc is a number's white: the disc is red and black.
fn white(c: [f32; 3]) -> f32 {
    ((c[1].min(c[2]) - 70.0) / 170.0).clamp(0.0, 1.0)
}

/// `ground` with +1000 for its number: the signs of +300 and +150, narrower, on the disc without one.
fn recovery_of_1000(mut ground: Image, art: impl Fn(&str) -> Option<Image>) -> Option<Image> {
    let all: Vec<Image> = RECOVERIES.iter().map(|k| art(k)).collect::<Option<_>>()?;
    let (w, h) = (ground.width as usize, ground.height as usize);
    if all.iter().any(|i| (i.width, i.height) != (ground.width, ground.height)) {
        return None;
    }
    let from_middle = |x: usize, y: usize| (x as f32 - DISC.0[0]).hypot(y as f32 - DISC.0[1]);
    // The disc is the darkest of them all: where one has no number's white.
    let mut under = vec![false; w * h];
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| from_middle(x, y) < DISC.1) {
        let darkest = all.iter().map(|i| pixel(i, x, y)).min_by(|a, b| a.iter().sum::<f32>().total_cmp(&b.iter().sum()))?;
        over(&mut ground, x, y, darkest, 1.0);
        if white(darkest) > 0.06 && from_middle(x, y) < DISC.2 && NUMBER.contains(&y) {
            // (With what is about it, a glow.)
            (y.saturating_sub(4)..(y + 5).min(h)).for_each(|y| under[y * w + x.saturating_sub(4)..][..9.min(w - x)].fill(true));
        }
    }
    // Where they all have some, what is round it.
    let holes: Vec<usize> = (0..w * h).filter(|&at| under[at]).collect();
    let mut colors: Vec<[f32; 3]> = (0..w * h).map(|at| if under[at] { RED } else { pixel(&ground, at % w, at / w) }).collect();
    for _ in 0..300 {
        for &at in &holes {
            colors[at] = std::array::from_fn(|c| (colors[at - 1][c] + colors[at + 1][c] + colors[at - w][c] + colors[at + w][c]) / 4.0);
        }
    }
    holes.iter().for_each(|&at| over(&mut ground, at % w, at / w, colors[at], 1.0));
    // The signs: whose, from which columns, and how wide here.
    let (of_300, of_150) = (&all[7], &all[5]);
    let signs = [(of_300, 134..184, 42), (of_150, 194..232, 32), (of_300, 294..360, 50), (of_300, 294..360, 50), (of_300, 294..360, 50)];
    let mut number = vec![0.0f32; w * h];
    let mut x = 150;
    for (of, columns, wide) in signs {
        let across = columns.len();
        let rgba = NUMBER.flat_map(|y| columns.clone().map(move |x| (x, y))).flat_map(|(x, y)| {
            // (The disc's light edges are at a zero's upper corners.)
            let (column, row) = (x - columns.start, y - NUMBER.start);
            let corner = across > 60 && row < 9 && (column < 9 || column >= across - 9);
            let v = if corner { 0 } else { (255.0 * white(pixel(of, x, y))) as u8 };
            [v, v, v, 255]
        });
        let sign = crate::chip_pictures::scaled(&Image { width: across as u32, height: NUMBER.len() as u32, rgba: rgba.collect() }, wide, NUMBER.len());
        for (row, y) in NUMBER.enumerate() {
            for column in 0..wide {
                let at = &mut number[y * w + x + column];
                *at = at.max(pixel(&sign, column, row)[0] / 255.0);
            }
        }
        x += wide - 6;
    }
    (0..w * h).for_each(|at| over(&mut ground, at % w, at / w, [255.0; 3], number[at]));
    Some(ground)
}

// ---- Attack

/// The part of Attack +30's picture its digits are in, their glow with them: left, top, width and height.
const DIGITS: [usize; 4] = [330, 214, 174, 180];
/// How many places a pixel is looked at in, each way.
const FINE: usize = 4;
/// A question mark as the lettering is drawn (its digits are 48 by 88): the hook and the dot; where the two are; and
/// how far the lettering's outline goes past it, across and down.
const HOOK: [[f32; 2]; 14] = [
    [0.0, 12.0], [12.0, 0.0], [36.0, 0.0], [48.0, 12.0], [48.0, 38.0], [32.0, 52.0], [32.0, 62.0],
    [16.0, 62.0], [16.0, 44.0], [32.0, 30.0], [32.0, 16.0], [16.0, 16.0], [16.0, 26.0], [0.0, 26.0],
];
const DOT: [[f32; 2]; 4] = [[16.0, 72.0], [32.0, 72.0], [32.0, 88.0], [16.0, 88.0]];
const MARKS: [[f32; 2]; 2] = [[356.0, 253.0], [420.0, 253.0]];
const OUTLINE: [usize; 2] = [8, 16];
/// What is behind the digits: the grid's lines across and down (at the top and the foot of the part they cross), and
/// the burst's last ray.
const ACROSS: [f32; 8] = [250.0, 260.7, 274.3, 288.0, 305.0, 321.3, 341.3, 362.0];
const DOWN: [[f32; 2]; 7] = [[292.3, 312.3], [321.7, 356.0], [350.0, 396.7], [379.0, 440.0], [408.0, 482.7], [436.7, 525.0], [467.3, 568.3]];
const DOWN_ROWS: [f32; 2] = [245.0, 370.0];
const RAY: [[f32; 2]; 6] = [[340.0, 303.3], [371.7, 319.0], [416.7, 341.0], [403.3, 338.3], [371.7, 328.3], [340.0, 318.7]];
const BLUE: [f32; 3] = [0.0, 160.0, 248.0];
const INK: [f32; 3] = [250.0; 3];
const GRID: [f32; 3] = [74.0, 160.0, 196.0];
const PINK: [f32; 3] = [255.0, 20.0, 200.0];

/// Attack +30's picture, saying +??.
fn unknown_attack(mut i: Image) -> Image {
    let [left, top, width, height] = DIGITS;
    if (i.width as usize) < left + width || (i.height as usize) < top + height {
        return i;
    }
    let (fw, fh) = (width * FINE, height * FINE);
    let place = |x: usize, y: usize| [left as f32 + (x as f32 + 0.5) / FINE as f32, top as f32 + (y as f32 + 0.5) / FINE as f32];
    let fine = |is: &dyn Fn([f32; 2]) -> bool| -> Vec<bool> { (0..fw * fh).map(|at| is(place(at % fw, at / fw))).collect() };
    let coverage = |m: &[bool]| -> Vec<f32> {
        let mut out = vec![0.0; width * height];
        m.iter().enumerate().filter(|(_, m)| **m).for_each(|(at, _)| out[at / fw / FINE * width + at % fw / FINE] += 1.0 / (FINE * FINE) as f32);
        out
    };
    let marks = fine(&|[x, y]| MARKS.iter().any(|[mx, my]| within(&HOOK, [x - mx, y - my]) || within(&DOT, [x - mx, y - my])));
    let outline = coverage(&grown(&marks, fw, OUTLINE.map(|by| by * FINE)));
    let marks = coverage(&marks);
    let lines = coverage(&fine(&|[x, y]| {
        let down = (y - DOWN_ROWS[0]) / (DOWN_ROWS[1] - DOWN_ROWS[0]);
        y > DOWN_ROWS[0] && (ACROSS.iter().any(|a| (y - a).abs() < 1.0) || DOWN.iter().any(|[a, b]| (x - a - (b - a) * down).abs() < 1.2))
    }));
    let ray = coverage(&fine(&|at| within(&RAY, at)));
    let glow = blurred(&outline, width, 5);
    // (Each row's ground is its darkest at the picture's right edge, past the digits.)
    let edge = i.width as usize;
    let ground: Vec<[f32; 3]> = (top..top + height)
        .map(|y| {
            let mut row: Vec<[f32; 3]> = (if y < 246 { edge - 20..edge - 14 } else { edge - 34..edge }).map(|x| pixel(&i, x, y)).collect();
            row.sort_by(|a, b| a.iter().sum::<f32>().total_cmp(&b.iter().sum()));
            let n = row.len() / 3;
            std::array::from_fn(|c| row[..n].iter().map(|p| p[c]).sum::<f32>() / n as f32)
        })
        .collect();
    let even = |y: usize, c: usize| {
        let near = if top + y < 246 { y..y + 1 } else { y.saturating_sub(6).max(246 - top)..(y + 7).min(height) };
        let n = near.len() as f32;
        near.map(|y| ground[y][c]).sum::<f32>() / n
    };
    for y in 0..height {
        let row: [f32; 3] = std::array::from_fn(|c| even(y, c));
        for x in 0..width {
            let (at, px, py) = (y * width + x, left + x, top + y);
            // (The old digits' place, soft at its edges but by the sign before them.)
            let inside = ((px as f32 - 346.0) / 2.0).min((484.0 - px as f32) / 4.0).min((py as f32 - 231.0) / 4.0).min((367.0 - py as f32) / 4.0).clamp(0.0, 1.0);
            let mut behind = row;
            for (color, much) in [(GRID, lines[at]), (PINK, ray[at])] {
                behind = std::array::from_fn(|c| behind[c] + (color[c] - behind[c]) * much);
            }
            over(&mut i, px, py, behind, inside);
            if px >= 344 {
                over(&mut i, px, py, BLUE, 0.75 * glow[at]);
            }
            over(&mut i, px, py, BLUE, outline[at]);
            over(&mut i, px, py, INK, marks[at]);
        }
    }
    i
}

/// Whether a place is in the shape with these corners.
fn within(corners: &[[f32; 2]], [x, y]: [f32; 2]) -> bool {
    let before = corners.iter().cycle().skip(corners.len() - 1);
    corners.iter().zip(before).filter(|([ax, ay], [bx, by])| (*ay > y) != (*by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax).count() % 2 == 1
}

/// What is set, and all as near it as `by` across and down.
fn grown(m: &[bool], width: usize, by: [usize; 2]) -> Vec<bool> {
    let spread = |m: &[bool], step: usize, by: usize, along: &dyn Fn(usize) -> (usize, usize)| {
        let mut out = vec![false; m.len()];
        for at in (0..m.len()).filter(|&at| m[at]) {
            let (before, after) = along(at);
            (at - before.min(by) * step..=at + after.min(by) * step).step_by(step).for_each(|k| out[k] = true);
        }
        out
    };
    let across = spread(m, 1, by[0], &|at| (at % width, width - 1 - at % width));
    let rows = m.len() / width;
    spread(&across, width, by[1], &|at| (at / width, rows - 1 - at / width))
}

/// Each the mean of those about it, three times over.
fn blurred(m: &[f32], width: usize, by: usize) -> Vec<f32> {
    let mut out = m.to_vec();
    let height = m.len() / width;
    for _ in 0..3 {
        for (step, size, starts) in [(1, width, (0..height).map(|y| y * width).collect::<Vec<_>>()), (width, height, (0..width).collect())] {
            for start in starts {
                let line: Vec<f32> = (0..size).map(|k| out[start + k * step]).collect();
                for k in 0..size {
                    let near = &line[k.saturating_sub(by)..(k + by + 1).min(size)];
                    out[start + k * step] = near.iter().sum::<f32>() / near.len() as f32;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mark's outline is as far past it as the lettering's, across and down; and its shape has its hollow.
    #[test]
    fn a_marks_shape() {
        assert!(within(&HOOK, [40.0, 20.0]) && within(&HOOK, [24.0, 55.0]));
        assert!(!within(&HOOK, [24.0, 22.0]) && !within(&HOOK, [8.0, 50.0]));
        let mut one = vec![false; 81];
        one[4 * 9 + 4] = true;
        let made = grown(&one, 9, [1, 3]);
        let set: Vec<(usize, usize)> = (0..81).filter(|&at| made[at]).map(|at| (at % 9, at / 9)).collect();
        assert_eq!((set.len(), set[0], set[20]), (21, (3, 1), (5, 7)));
    }

    /// Only the digits of an Attack's picture change; and a Recovery's needs all the others'.
    #[test]
    fn a_dark_chips_picture_is_its_sources_but_for_its_number() {
        let plain = Image { width: 504, height: 432, rgba: [20, 20, 60, 255].repeat(504 * 432) };
        let made = drawn("dark_plus", plain.clone(), |_| None).unwrap();
        let [left, top, width, height] = DIGITS;
        let changed = |at: usize| made.rgba[4 * at..][..4] != plain.rgba[4 * at..][..4];
        assert!((0..504 * 432).filter(|&at| changed(at)).all(|at| (left..left + width).contains(&(at % 504)) && (top..top + height).contains(&(at / 504))));
        assert_eq!(pixel(&made, 356 + 24, 253 + 80), INK);
        assert_eq!(drawn("dark_bomb", plain.clone(), |_| None), Some(plain.clone()));
        assert_eq!(drawn("dark_recovery", plain.clone(), |_| None), None);
        assert_eq!(drawn("dark_recovery", plain.clone(), |_| Some(plain.clone())), Some(plain));
    }
}
