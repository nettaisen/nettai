//! Pictures as RGBA images, out of their tiles and palettes.

use crate::{Palette, Tiles};

/// An RGBA image, row by row; index 0 of a palette is see-through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// `tiles` laid out row by row, `w` by `h` tiles, in `palette`; none if
/// there are fewer tiles.
pub fn image(tiles: &Tiles, w: usize, h: usize, palette: &Palette) -> Option<Image> {
    if tiles.len() < w * h {
        return None;
    }
    let (pw, ph) = (w * 8, h * 8);
    let mut rgba = vec![0u8; pw * ph * 4];
    for t in 0..w * h {
        let tile = tiles.get(t)?;
        let (tx, ty) = (t % w * 8, t / w * 8);
        for (i, &p) in tile.iter().enumerate() {
            if p == 0 {
                continue;
            }
            let (x, y) = (tx + i % 8, ty + i / 8);
            rgba[(y * pw + x) * 4..][..4].copy_from_slice(&color(palette[p as usize]));
        }
    }
    Some(Image { width: pw as u32, height: ph as u32, rgba })
}

/// A palette's color (BGR555) as an image's pixel.
pub fn color(c: u16) -> [u8; 4] {
    // (Each 5-bit channel widened as `v << 3 | v >> 2`.)
    let wide = |shift: u16| ((c >> shift & 31) << 3 | (c >> shift & 31) >> 2) as u8;
    [wide(0), wide(5), wide(10), 0xFF]
}
