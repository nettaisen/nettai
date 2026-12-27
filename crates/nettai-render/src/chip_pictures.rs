//! The chips' pictures redrawn at a high resolution, beside a game's graphics: the Legacy Collection's, where its
//! install is what the game was loaded from (`nettai_extract::gallery`). A chip it has none of keeps the game's own.
//!
//! A picture is read and unpacked the first time it is asked for, and the last used are kept; a battle's are asked for
//! before they show ([`ChipPictures::want`]).

use crate::pictures::Image;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

/// How much of a gallery's picture is the art: its bar of the chip's element and damage is under it. As wide as the
/// original's 56 by 48 is, the columns past that left off both sides.
const ART: [usize; 2] = [504, 432];

/// The element's icon in that bar: its left and top, and how large it is; and how round its frame's corners are.
const ELEMENT: [usize; 3] = [138, 438, 108];
const ELEMENT_CORNER: f32 = 13.0;

/// How many are kept: two folders' and more.
const KEPT: usize = 64;

/// A chip's picture; the same one is the same allocation.
#[derive(Clone)]
pub struct Picture {
    pub key: Arc<str>,
    pub image: Arc<Image>,
}

impl PartialEq for Picture {
    fn eq(&self, o: &Picture) -> bool {
        self.key == o.key && Arc::ptr_eq(&self.image, &o.image)
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({})", self.key)
    }
}

/// Reads a chip's picture's PNG file by the chip's key in its game; none: it has none.
type Read = dyn Fn(&str) -> Option<Result<Vec<u8>, String>> + Send + Sync;
type Slot = Arc<OnceLock<Option<Picture>>>;

/// A game's chips' pictures.
pub struct ChipPictures {
    read: Box<Read>,
    /// The least recently used first.
    kept: Mutex<VecDeque<(Arc<str>, Slot)>>,
}

impl std::fmt::Debug for ChipPictures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChipPictures")
    }
}

impl ChipPictures {
    pub fn new(read: impl Fn(&str) -> Option<Result<Vec<u8>, String>> + Send + Sync + 'static) -> ChipPictures {
        ChipPictures { read: Box::new(read), kept: Default::default() }
    }

    /// The picture of the chip with this key in its game.
    pub fn get(&self, key: &str) -> Option<Picture> {
        let (key, slot) = {
            let mut kept = nettai_threads::lock(&self.kept).unwrap_or_else(|e| e.into_inner());
            let entry = match kept.iter().position(|(k, _)| **k == *key) {
                Some(i) => kept.remove(i).expect("it was found there"),
                None => (Arc::from(key), Slot::default()),
            };
            kept.push_back(entry.clone());
            while kept.len() > KEPT {
                kept.pop_front();
            }
            entry
        };
        // (One asked for on two threads is unpacked on one.)
        slot.get_or_init(|| {
            let image = (self.read)(&key)?.and_then(|png| unpacked(&png)).map_err(|why| log::warn!("the picture of chip {key}: {why}")).ok()?;
            Some(Picture { key: key.clone(), image: Arc::new(image) })
        })
        .clone()
    }

    /// The icon of the element of the chip with this key, `width` pixels wide: the gallery's, clear past its frame.
    pub fn element(&self, key: &str, width: usize) -> Option<Image> {
        let icon = (self.read)(key)?.and_then(|png| element(&png, width.max(1)));
        icon.map_err(|why| log::warn!("the element's icon of chip {key}: {why}")).ok()
    }

    /// Unpack the pictures of `keys` on a thread of their own, before they are shown.
    pub fn want(self: &Arc<Self>, keys: Vec<String>) {
        let pictures = self.clone();
        if let Err(why) = nettai_threads::spawn("chip pictures", move || keys.iter().for_each(|k| drop(pictures.get(k)))) {
            log::warn!("unpacking the chips' pictures: {why}");
        }
    }
}

/// A gallery's PNG file's art.
fn unpacked(file: &[u8]) -> Result<Image, String> {
    cut(file, |w, h| (w >= ART[0] && h >= ART[1]).then(|| ((w - ART[0]) / 2, 0, ART[0], ART[1])))
}

/// A gallery's PNG file's element's icon.
fn element(file: &[u8], width: usize) -> Result<Image, String> {
    let [left, top, size] = ELEMENT;
    let icon = cut(file, |w, h| (w >= left + size && h >= top + size).then_some((left, top, size, size)))?;
    let mut out = scaled(&icon, width, width);
    let (side, corner) = (width as f32, ELEMENT_CORNER * width as f32 / size as f32);
    for (at, p) in out.rgba.chunks_exact_mut(4).enumerate() {
        // (How far past the middle of its corner's circle.)
        let past = |v: usize| (corner - (v as f32 + 0.5).min(side - v as f32 - 0.5)).max(0.0);
        p[3] = (255.0 * (corner - past(at % width).hypot(past(at / width)) + 0.5).clamp(0.0, 1.0)).round() as u8;
    }
    Ok(out)
}

/// A patch card's PNG file's card, without the black it is in.
pub fn patch_card(file: &[u8]) -> Result<Image, String> {
    cut(file, |w, h| {
        let (left, top) = (w * 39 / 400, h * 3 / 50);
        Some((left, top, w - 2 * left, h - 2 * top))
    })
}

/// What `part` says of a PNG file's picture (its left, top, width and height, of the picture's width and height; none:
/// it isn't one of these).
pub(crate) fn cut(file: &[u8], part: impl Fn(usize, usize) -> Option<(usize, usize, usize, usize)>) -> Result<Image, String> {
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

/// An opaque picture at `width` by `height`, each pixel the mean of what it covers: a large picture drawn small by its
/// nearest pixels, or the four about each, would shimmer.
pub fn scaled(i: &Image, width: usize, height: usize) -> Image {
    let (w, h) = (i.width as usize, i.height as usize);
    let across = shares(w, width);
    // Each row narrowed, then the rows brought together.
    let narrow: Vec<[f32; 3]> = (0..h)
        .flat_map(|y| {
            let row = &i.rgba[4 * y * w..][..4 * w];
            across.iter().map(move |s| s.iter().fold([0.0; 3], |sum, &(x, k)| std::array::from_fn(|c| sum[c] + k * f32::from(row[4 * x + c]))))
        })
        .collect();
    let mut rgba = Vec::with_capacity(4 * width * height);
    for s in shares(h, height) {
        for x in 0..width {
            let sum: [f32; 3] = s.iter().fold([0.0; 3], |sum, &(y, k)| std::array::from_fn(|c| sum[c] + k * narrow[y * width + x][c]));
            rgba.extend(sum.map(|v| v.round() as u8));
            rgba.push(0xFF);
        }
    }
    Image { width: width as u32, height: height as u32, rgba }
}

/// What each of `to` pixels takes of `from`: which, and how much of each. Made larger, a pixel is between the two
/// nearest its middle.
fn shares(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let step = from as f32 / to as f32;
    (0..to)
        .map(|i| {
            if step < 1.0 {
                let at = ((i as f32 + 0.5) * step - 0.5).clamp(0.0, from as f32 - 1.0);
                let (first, past) = (at as usize, at.fract());
                return vec![(first, 1.0 - past), ((first + 1).min(from - 1), past)];
            }
            let (a, b) = (i as f32 * step, (i as f32 + 1.0) * step);
            (a as usize..(b.ceil() as usize).min(from)).map(|x| (x, ((x as f32 + 1.0).min(b) - (x as f32).max(a)).max(0.0) / step)).collect()
        })
        .collect()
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

    /// The art without its bar and as wide as the original's, unpacked once, and none for a chip without one.
    #[test]
    fn a_picture_is_its_art_alone() {
        let pictures = ChipPictures::new(|key| (key == "cannon").then(|| Ok(png(512, 551))));
        let p = pictures.get("cannon").unwrap();
        assert_eq!((p.image.width, p.image.height), (504, 432));
        assert_eq!((p.image.rgba[0], p.image.rgba[p.image.rgba.len() - 3]), (1, 107));
        assert_eq!(pictures.get("cannon"), Some(p));
        assert_eq!(pictures.get("bass"), None);
    }

    /// An element's icon at its size, clear past its frame's corners and nowhere else.
    #[test]
    fn an_elements_icon_is_cut_out() {
        let icon = ChipPictures::new(|_| Some(Ok(png(512, 551)))).element("cannon", 32).unwrap();
        let clear = |x: usize, y: usize| icon.rgba[4 * (y * 32 + x) + 3];
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!([clear(0, 0), clear(31, 31), clear(16, 0), clear(0, 16), clear(16, 16)], [0, 0, 255, 255, 255]);
    }

    /// A card without the black it is in, small and large in one shape.
    #[test]
    fn a_patch_card_is_cut_out() {
        let [small, large] = [(800, 450), (1920, 1080)].map(|(w, h)| patch_card(&png(w, h)).unwrap());
        assert_eq!((small.width, small.height), (644, 396));
        assert!((small.width * large.height).abs_diff(large.width * small.height) < 2 * large.width);
    }

    /// Made smaller or larger, a flat picture stays flat, and half as large each pixel is the mean of its four.
    #[test]
    fn a_picture_is_scaled_by_what_each_pixel_covers() {
        let flat = Image { width: 9, height: 6, rgba: [90, 91, 92, 255].repeat(54) };
        for (w, h) in [(4, 3), (9, 6), (20, 13)] {
            assert_eq!(scaled(&flat, w, h).rgba, [90, 91, 92, 255].repeat(w * h));
        }
        let four = Image { width: 2, height: 2, rgba: [0u8, 100, 40, 60].iter().flat_map(|&v| [v, v, v, 255]).collect() };
        assert_eq!(scaled(&four, 1, 1).rgba, [50, 50, 50, 255]);
    }
}
