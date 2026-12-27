//! A chip's picture out of the Legacy Collection's trophy that has it: as large on it as the game draws it, which is
//! wider than the trophy's frame is. The rays behind the chip go on from where the frame's shadow begins to the
//! picture's edges; only where a point of the chip is in the shadow is the picture there kept, with the shadow taken off.

use crate::pictures::Image;

/// How large a trophy is.
pub(crate) const SIZE: usize = 512;
/// The picture's sides in the frame, and what its two cut corners' `x + y` are.
const SIDES: [f32; 2] = [52.0, 477.5];
const CORNERS: [f32; 2] = [165.0, 911.5];
/// The middle the rays are from.
const MIDDLE: [f32; 2] = [252.0, 257.0];
/// The part that is what the game's picture shows: left, top, width and height.
const SHOWN: [i32; 4] = [29, 79, 450, 386];
/// How far in from the frame its shadow goes; how much of each color it takes at the frame, and besides.
const SHADOW: f32 = 26.0;
const TAKEN: [f32; 3] = [0.60, 0.50, 0.33];
const BESIDES: [f32; 3] = [4.0, 0.0, 15.0];
/// How far in from the frame the picture begins to be clear of it, and is clear of its shadow.
const CLEAR: f32 = 1.5;
const LIT: f32 = 30.0;
/// The lightest a chip's outline is, how many ways about the middle it is looked for, and how many of those on either
/// side of a point of the chip are kept, and pass into the rays.
const LINE: u8 = 60;
const WAYS: usize = 720;
const KEPT: usize = 16;
const PASSING: usize = 12;

/// How far in from the frame a place is; less than nothing: it is under it.
fn depth([x, y]: [f32; 2]) -> f32 {
    let corner = (x + y - CORNERS[0]).min(CORNERS[1] - x - y) / std::f32::consts::SQRT_2;
    corner.min(x - SIDES[0]).min(SIDES[1] - x).min(y - SIDES[0]).min(SIDES[1] - y)
}

fn place(at: usize) -> [f32; 2] {
    [(at % SIZE) as f32 + 0.5, (at / SIZE) as f32 + 0.5]
}

/// Which of the ways about the middle a place is.
fn way([x, y]: [f32; 2]) -> f32 {
    let turn = (y - MIDDLE[1]).atan2(x - MIDDLE[0]) / std::f32::consts::TAU;
    turn.rem_euclid(1.0) * WAYS as f32
}

/// A place turned about the middle.
fn turned([x, y]: [f32; 2], by: f32) -> [f32; 2] {
    let (x, y, (sin, cos)) = (x - MIDDLE[0], y - MIDDLE[1], by.sin_cos());
    [MIDDLE[0] + x * cos - y * sin, MIDDLE[1] + x * sin + y * cos]
}

/// The color of `i` on the ray to `to`, as far out as is `deep` in from the frame.
fn inward(i: &Image, to: [f32; 2], deep: f32) -> [f32; 3] {
    let along = |much: f32| -> [f32; 2] { std::array::from_fn(|k| MIDDLE[k] + (to[k] - MIDDLE[k]) * much) };
    let (mut clear, mut under) = (0.0, 1.0);
    for _ in 0..12 {
        let half = (clear + under) / 2.0;
        *(if depth(along(half)) >= deep { &mut clear } else { &mut under }) = half;
    }
    let [x, y] = along(clear).map(|v| v - 0.5);
    let (left, top, right, down) = (x as usize, y as usize, x.fract(), y.fract());
    std::array::from_fn(|c| {
        let of = |x: usize, y: usize| f32::from(i.rgba[4 * (y * SIZE + x) + c]);
        let row = |y: usize| of(left, y) * (1.0 - right) + of(left + 1, y) * right;
        row(top) * (1.0 - down) + row(top + 1) * down
    })
}

/// The chip's picture of trophy `i`.
pub(crate) fn picture(mut i: Image) -> Image {
    let mut lit = i.clone();
    let mut points = [false; WAYS];
    for (at, p) in lit.rgba.chunks_exact_mut(4).enumerate() {
        let deep = depth(place(at));
        let shade = (1.0 - deep / SHADOW).clamp(0.0, 1.0).powf(1.36);
        (0..3).for_each(|c| p[c] = ((f32::from(p[c]) + BESIDES[c] * (2.5 * shade).min(1.0)) / (1.0 - TAKEN[c] * shade)).round() as u8);
        if (2.0..LIT + 6.0).contains(&deep) && p[..3].iter().all(|&v| v < LINE) {
            points[way(place(at)) as usize % WAYS] = true;
        }
    }
    let about = |w: usize, by: usize| (w + WAYS - by..=w + WAYS + by).map(|w| w % WAYS);
    let kept: Vec<f32> = (0..WAYS).map(|w| f32::from(about(w, KEPT).any(|w| points[w]))).collect();
    let kept: Vec<f32> = (0..WAYS).map(|w| about(w, PASSING).map(|w| kept[w]).sum::<f32>() / (2 * PASSING + 1) as f32).collect();
    let rays = i.clone();
    for (at, p) in i.rgba.chunks_exact_mut(4).enumerate() {
        let (to, w) = (place(at), way(place(at)));
        let deep = depth(to);
        if deep >= LIT {
            continue;
        }
        let keep = kept[w as usize % WAYS] * (1.0 - w.fract()) + kept[(w as usize + 1) % WAYS] * w.fract();
        let ray = inward(&rays, to, LIT);
        if keep == 0.0 {
            (0..3).for_each(|c| p[c] = ray[c].round() as u8);
            continue;
        }
        // (Behind a point, between the nearest rays on both sides that are clear of it.)
        let free = |step: usize| (0..WAYS).find(|by| kept[(w as usize + by * step) % WAYS] == 0.0).unwrap_or(0) as f32;
        let (before, after) = (free(WAYS - 1), free(1));
        let [one, other] = [-before, after].map(|by| inward(&rays, turned(to, by / WAYS as f32 * std::f32::consts::TAU), LIT));
        let past: [f32; 3] = std::array::from_fn(|c| (one[c] * after + other[c] * before) / (before + after).max(1.0));
        let here: [f32; 3] = std::array::from_fn(|c| f32::from(lit.rgba[4 * at + c]));
        // (The chip's own is unlike them.)
        let unlike = (0..3).map(|c| (here[c] - past[c]).powi(2)).sum::<f32>().sqrt();
        let seen = ((unlike - 60.0) / 50.0).max(deep / LIT).clamp(0.0, 1.0) * ((deep - CLEAR) / 1.5).clamp(0.0, 1.0);
        let own: [f32; 3] = std::array::from_fn(|c| past[c] + (here[c] - past[c]) * seen);
        (0..3).for_each(|c| p[c] = (ray[c] + (own[c] - ray[c]) * keep).round() as u8);
    }
    let [left, top, width, height] = SHOWN;
    crate::figures::part(&i, left, top, width as u32, height as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing of the frame or its shadow is in the picture, but a point of the chip in the shadow is.
    #[test]
    fn a_trophys_frame_is_not_in_its_picture() {
        let ground = [200u8, 120, 60];
        let point = |[x, y]: [f32; 2]| (60.0..90.0).contains(&x) && (255.0..259.0).contains(&y);
        let rgba = (0..SIZE * SIZE).flat_map(|at| match depth(place(at)) {
            deep if deep < 0.0 => [0, 255, 255, 255],
            _ if point(place(at)) => [0, 0, 0, 255],
            deep if deep < SHADOW => [90, 60, 40, 255],
            _ => [ground[0], ground[1], ground[2], 255],
        });
        let made = picture(Image { width: SIZE as u32, height: SIZE as u32, rgba: rgba.collect() });
        assert_eq!((made.width, made.height), (450, 386));
        let of = |x: i32, y: i32| made.rgba[4 * ((y - SHOWN[1]) * SHOWN[2] + x - SHOWN[0]) as usize..][..3].to_vec();
        for (x, y) in [(30, 100), (55, 400), (478, 300), (250, 464), (470, 80)] {
            assert_eq!(of(x, y), ground, "{x}, {y}");
        }
        assert!(of(70, 257).iter().all(|&v| v < LINE));
    }
}
