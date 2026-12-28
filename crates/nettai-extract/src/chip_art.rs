//! The chips' pictures redrawn at a high resolution, made as they are asked for: each what its game's recipe says it is
//! (`ChipArt::redrawn`), a file of the content's, one of the Legacy Collection's gallery or another's in other colors
//! ([`Recolor`]). And what is cut out of the gallery's other PNG files.

use crate::gallery::Gallery;
use nettai_assets::picture::{self, Image};
use nettai_assets::{CustomScreen, Palette, Picture, Redrawn, Tiles};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// How much of a gallery's picture is the art: its bar of the chip's element and damage is under it. As wide as the
/// original's 56 by 48 is, the columns past that left off both sides.
const ART: [usize; 2] = [504, 432];

/// The element's icon in that bar: its left and top, and how large it is; and how round its frame's corners are.
const ELEMENT: [usize; 3] = [138, 438, 108];
const ELEMENT_CORNER: f32 = 13.0;

/// A game's chips' pictures redrawn, by the chips' keys.
pub struct ChipArts {
    gallery: Arc<Gallery>,
    chips: HashMap<String, Arc<Redrawn>>,
}

impl ChipArts {
    /// Those a game's graphics state (`screen`), the gallery's being `gallery`'s.
    pub fn new(gallery: Arc<Gallery>, screen: &CustomScreen) -> ChipArts {
        ChipArts { gallery, chips: screen.chip_art.iter().filter_map(|a| Some((a.key.clone(), a.redrawn.clone()?))).collect() }
    }

    /// The picture of the chip with this key; none: it has none.
    pub fn picture(&self, key: &str) -> Option<Result<Image, String>> {
        Some(self.made(self.chips.get(key)?))
    }

    /// The icon of its element, off the bar under the gallery's picture of the chip; none: its picture isn't the
    /// gallery's own.
    pub fn icon(&self, key: &str) -> Option<Image> {
        match **self.chips.get(key)? {
            Redrawn::Gallery(hash) => icon(&self.gallery.file(hash)?.ok()?).ok(),
            _ => None,
        }
    }

    fn made(&self, redrawn: &Redrawn) -> Result<Image, String> {
        match redrawn {
            Redrawn::File(_) | Redrawn::Gallery(_) => unpacked(&png(&self.gallery, redrawn)?),
            Redrawn::Recolored { of, from, to } => {
                let recolor = small(from).zip(small(to)).and_then(|(from, to)| Recolor::between(&from, &to));
                Ok(recolor.ok_or("its picture in the game is no other's in other colors")?.of(self.made(of)?))
            }
        }
    }
}

/// The PNG file a picture is, `gallery` the gallery it may be in.
fn png(gallery: &Gallery, picture: &Redrawn) -> Result<Vec<u8>, String> {
    match picture {
        Redrawn::File(path) => nettai_files::read(path).map_err(|e| format!("reading {}: {e}", path.display())),
        Redrawn::Gallery(hash) => gallery.file(*hash).ok_or("the gallery has no such picture")?,
        Redrawn::Recolored { .. } => Err("it is made of another".into()),
    }
}

/// A chip's picture in the game.
fn small(p: &Picture) -> Option<Image> {
    picture::image(&p.tiles, 7, 6, &p.palette)
}

/// Whether a chip's picture in the game, these tiles in the palette `to_colors`, is `from` in `from_colors` but for its
/// colors. (Looked at without making either: a recipe asks it of every two that may be.)
pub(crate) fn recolors((from, from_colors): (&Tiles, &Palette), (to, to_colors): (&Tiles, &Palette)) -> bool {
    let size = 7 * 6 * Tiles::TILE;
    let (Some(from), Some(to)) = (from.pixels.get(..size), to.pixels.get(..size)) else { return false };
    // (What each color becomes, by the first of its numbers in the palette; clear is as black.)
    let colors = |p: &Palette| -> [u16; 16] { std::array::from_fn(|i| if i == 0 { 0 } else { p[i] & 0x7FFF }) };
    let (from_colors, to_colors) = (colors(from_colors), colors(to_colors));
    let first: [usize; 16] = std::array::from_fn(|i| from_colors.iter().position(|c| *c == from_colors[i]).unwrap_or(i));
    let mut becomes = [None; 16];
    for (&f, &t) in from.iter().zip(to) {
        let color = to_colors[t as usize & 15];
        if *becomes[first[f as usize & 15]].get_or_insert(color) != color {
            return false;
        }
    }
    becomes.iter().flatten().collect::<std::collections::BTreeSet<_>>().len() >= COLORS
}

/// The fewest colors two pictures of the game are told alike by: a plain one is like any.
const COLORS: usize = 6;

/// How a picture of the game's differs from another that is the same but for its colors: what each color is in it.
struct Recolor(Vec<Change>);

struct Change {
    from: [f32; 3],
    to: [f32; 3],
    /// How much of the picture it is.
    much: f32,
}

impl Recolor {
    /// From `one` to `other`, a picture like it: each color what it is most often there.
    fn between(one: &Image, other: &Image) -> Option<Recolor> {
        let pixels = |i: &Image| -> Vec<[u8; 3]> { i.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect() };
        if (one.width, one.height) != (other.width, other.height) {
            return None;
        }
        let mut seen: BTreeMap<[u8; 3], BTreeMap<[u8; 3], usize>> = BTreeMap::new();
        for (from, to) in pixels(one).into_iter().zip(pixels(other)) {
            let becomes = seen.entry(from).or_default();
            *becomes.entry(to).or_default() += 1;
        }
        let colors: BTreeMap<[u8; 3], ([u8; 3], usize)> =
            seen.into_iter().filter_map(|(from, becomes)| Some((from, (*becomes.iter().max_by_key(|(_, n)| **n)?.0, becomes.values().sum())))).collect();
        let shown: std::collections::BTreeSet<_> = colors.values().map(|(to, _)| to).collect();
        if shown.len() < COLORS {
            return None;
        }
        Some(Recolor(colors.iter().map(|(from, (to, n))| Change { from: lab(*from), to: lab(*to), much: (*n as f32).powf(0.25) }).collect()))
    }

    /// A redrawn picture of the one in the other's colors: each pixel between what the colors near its own become, as
    /// light or as dark past them as it was.
    fn of(&self, mut i: Image) -> Image {
        if self.0.iter().all(|c| c.from == c.to) {
            return i;
        }
        for p in i.rgba.chunks_exact_mut(4) {
            let at = lab([p[0], p[1], p[2]]);
            let (mut all, mut from, mut to) = (0.0, 0.0, [0.0; 3]);
            for c in &self.0 {
                let [l, a, b]: [f32; 3] = std::array::from_fn(|k| (at[k] - c.from[k]).powi(2));
                let near = c.much / (l + 1.6 * (a + b) + 3e-4).powi(2);
                all += near;
                from += near * c.from[0];
                (0..3).for_each(|k| to[k] += near * c.to[k]);
            }
            let [l, a, b] = to.map(|v| v / all);
            p[..3].copy_from_slice(&rgb([l + 0.75 * (at[0] - from / all), a, b]));
        }
        i
    }
}

/// A color in Oklab, where how far two are is how different they look.
fn lab(c: [u8; 3]) -> [f32; 3] {
    let [r, g, b] = c.map(|v| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    });
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s, 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s, 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s]
}

/// An Oklab color as a pixel has it.
fn rgb([l, a, b]: [f32; 3]) -> [u8; 3] {
    let x = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let y = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let z = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_94 * z, -1.268_438 * x + 2.609_757_4 * y - 0.341_319_4 * z, -0.004_196_086_3 * x - 0.703_418_6 * y + 1.707_614_7 * z].map(|v| {
        let v = v.clamp(0.0, 1.0);
        (255.0 * if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }).round() as u8
    })
}

/// A gallery's PNG file's art.
fn unpacked(file: &[u8]) -> Result<Image, String> {
    cut(file, |w, h| (w >= ART[0] && h >= ART[1]).then(|| ((w - ART[0]) / 2, 0, ART[0], ART[1])))
}

/// A gallery's PNG file's element's icon.
fn icon(file: &[u8]) -> Result<Image, String> {
    let [left, top, size] = ELEMENT;
    let mut out = cut(file, |w, h| (w >= left + size && h >= top + size).then_some((left, top, size, size)))?;
    let (side, corner) = (size as f32, ELEMENT_CORNER);
    for (at, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        // (How far past the middle of its corner's circle.)
        let past = |v: usize| (corner - (v as f32 + 0.5).min(side - v as f32 - 0.5)).max(0.0);
        p[3] = (255.0 * (corner - past(at % size).hypot(past(at / size)) + 0.5).clamp(0.0, 1.0)).round() as u8;
    }
    Ok(out)
}

/// A patch card's picture's card, without the black it is in.
pub fn patch_card(gallery: &Gallery, picture: &Redrawn) -> Result<Image, String> {
    card(&png(gallery, picture)?)
}

fn card(file: &[u8]) -> Result<Image, String> {
    cut(file, |w, h| {
        let (left, top) = (w * 39 / 400, h * 3 / 50);
        Some((left, top, w - 2 * left, h - 2 * top))
    })
}

/// A PNG file's picture, opaque.
pub fn whole(file: &[u8]) -> Result<Image, String> {
    cut(file, |w, h| Some((0, 0, w, h)))
}

/// What `part` says of a PNG file's picture (its left, top, width and height, of the picture's width and height; none:
/// it isn't one of these).
fn cut(file: &[u8], part: impl Fn(usize, usize) -> Option<(usize, usize, usize, usize)>) -> Result<Image, String> {
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut bytes = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut bytes).map_err(|e| e.to_string())?;
    let (w, h, samples) = (info.width as usize, info.height as usize, info.color_type.samples());
    let Some((left, top, width, height)) = part(w, h).filter(|_| samples >= 3) else {
        return Err(format!("{w} by {h} in {:?} isn't a picture of the gallery's", info.color_type));
    };
    let rgba = (top..top + height)
        .flat_map(|y| bytes[y * info.line_size + left * samples..][..width * samples].chunks_exact(samples))
        .flat_map(|p| [p[0], p[1], p[2], 0xFF])
        .collect();
    Ok(Image { width: width as u32, height: height as u32, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&(0..w * h).flat_map(|i| [(i % w / 4) as u8, (i / w / 4) as u8, 7]).collect::<Vec<_>>()).unwrap();
        out
    }

    /// The art without its bar and as wide as the original's.
    #[test]
    fn a_picture_is_its_art_alone() {
        let p = unpacked(&png(512, 551)).unwrap();
        assert_eq!((p.width, p.height), (504, 432));
        assert_eq!((p.rgba[0], p.rgba[p.rgba.len() - 3]), (1, 107));
    }

    /// A recolor has each color as it is in the other; each is what it most often becomes; and there is none to a plain picture.
    #[test]
    fn a_recolor_has_the_others_picture() {
        let small = |colors: [[u8; 3]; 8]| Image { width: 16, height: 1, rgba: (0..16).flat_map(|i| [colors[i / 2][0], colors[i / 2][1], colors[i / 2][2], 255]).collect() };
        let bright: [[u8; 3]; 8] = std::array::from_fn(|i| [30 * i as u8, 20 * i as u8, 7]);
        let (one, other) = (small(bright), small(bright.map(|[r, g, b]| [g, b, r])));
        assert!(Recolor::between(&one, &small([[9; 3]; 8])).is_none(), "a plain picture");
        let mut more = other.clone();
        more.rgba[0] ^= 0xFF;
        assert!(Recolor::between(&one, &more).is_some(), "but for a pixel");
        // Each color becomes what it is in the other.
        let made = Recolor::between(&one, &other).unwrap().of(one.clone());
        assert!(made.rgba.iter().zip(&other.rgba).all(|(a, b)| a.abs_diff(*b) <= 12), "{:?}", made.rgba);
        let same = Recolor::between(&one, &one).unwrap().of(one.clone());
        assert_eq!(same, one);
    }

    /// A picture is another's in other colors where each of its colors is always the same one there, and it isn't plain.
    #[test]
    fn a_recolor_is_told_by_its_tiles() {
        let tiles = |change: usize| Tiles { pixels: (0..7 * 6 * Tiles::TILE).map(|i| ((i % 8) + usize::from(i == change)) as u8).collect() };
        let (one, other): (Palette, Palette) = (std::array::from_fn(|i| i as u16), std::array::from_fn(|i| 0x100 + i as u16));
        let same = tiles(usize::MAX);
        assert!(recolors((&same, &one), (&same, &other)));
        assert!(!recolors((&same, &one), (&tiles(9), &other)), "a pixel is another");
        assert!(!recolors((&same, &one), (&same, &[5; 16])), "a plain picture");
        assert!(!recolors((&Tiles::default(), &one), (&same, &other)), "none");
    }

    /// An element's icon at its size, clear past its frame's corners and nowhere else; none in a picture without a bar.
    #[test]
    fn an_elements_icon_is_cut_out() {
        assert!(icon(&png(504, 432)).is_err());
        let icon = icon(&png(512, 551)).unwrap();
        let (size, clear) = (ELEMENT[2], |x: usize, y: usize| icon.rgba[4 * (y * ELEMENT[2] + x) + 3]);
        assert_eq!((icon.width as usize, icon.height as usize), (size, size));
        let (end, middle) = (size - 1, size / 2);
        assert_eq!([clear(0, 0), clear(end, end), clear(middle, 0), clear(0, middle), clear(middle, middle)], [0, 0, 255, 255, 255]);
    }

    /// A card without the black it is in, small and large in one shape.
    #[test]
    fn a_patch_card_is_cut_out() {
        let [small, large] = [(800, 450), (1920, 1080)].map(|(w, h)| card(&png(w, h)).unwrap());
        assert_eq!((small.width, small.height), (644, 396));
        assert!((small.width * large.height).abs_diff(large.width * small.height) < 2 * large.width);
    }
}
