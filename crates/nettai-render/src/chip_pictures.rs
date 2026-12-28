//! The chips' pictures redrawn at a high resolution, beside a game's graphics, and the elements' icons. What they are
//! is their maker's to say (`nettai_extract::chip_art`); here they are kept to be drawn, and scaled.
//!
//! One is made the first time it is asked for, and the last used are kept; a battle's are asked for before they show
//! ([`ChipPictures::want`]).

use crate::pictures::Image;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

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

/// Makes a chip's picture by the chip's key in its game; none: it has none.
type Make = dyn Fn(&str) -> Option<Result<Image, String>> + Send + Sync;
/// An element's icon off a chip's picture, by the chip's key; none: it has none.
type Icon = dyn Fn(&str) -> Option<Image> + Send + Sync;
type Slot = Arc<OnceLock<Option<Picture>>>;

/// A game's chips' pictures.
pub struct ChipPictures {
    make: Box<Make>,
    icon: Box<Icon>,
    /// The elements' icons, by element: each one's chips, whose pictures have it, and it.
    elements: BTreeMap<u8, (Vec<String>, Slot)>,
    /// The least recently used first.
    kept: Mutex<VecDeque<(Arc<str>, Slot)>>,
}

impl std::fmt::Debug for ChipPictures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChipPictures")
    }
}

impl ChipPictures {
    /// `elements`: the chips of each element, by their keys.
    pub fn new(
        elements: BTreeMap<u8, Vec<String>>,
        make: impl Fn(&str) -> Option<Result<Image, String>> + Send + Sync + 'static,
        icon: impl Fn(&str) -> Option<Image> + Send + Sync + 'static,
    ) -> ChipPictures {
        let elements = elements.into_iter().map(|(element, keys)| (element, (keys, Slot::default()))).collect();
        ChipPictures { make: Box::new(make), icon: Box::new(icon), elements, kept: Default::default() }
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
        // (One asked for on two threads is made on one.)
        slot.get_or_init(|| {
            let image = (self.make)(&key)?.map_err(|why| log::warn!("the picture of chip {key}: {why}")).ok()?;
            Some(Picture { key: key.clone(), image: Arc::new(image) })
        })
        .clone()
    }

    /// An element's icon, square; none: no chip of that element has it.
    pub fn element(&self, element: u8) -> Option<Picture> {
        let (keys, slot) = self.elements.get(&element)?;
        slot.get_or_init(|| {
            let icon = keys.iter().find_map(|key| (self.icon)(key))?;
            Some(Picture { key: format!("element {element}").into(), image: Arc::new(icon) })
        })
        .clone()
    }

    /// Unpack the elements' icons, before they are shown.
    pub fn unpack_elements(&self) {
        self.elements.keys().for_each(|&e| drop(self.element(e)));
    }

    /// Unpack the pictures of `keys` and the elements' icons on a thread of their own, before they are shown.
    pub fn want(self: &Arc<Self>, keys: Vec<String>) {
        let pictures = self.clone();
        if let Err(why) = nettai_threads::spawn("chip pictures", move || {
            keys.iter().for_each(|k| drop(pictures.get(k)));
            pictures.unpack_elements();
        }) {
            log::warn!("unpacking the chips' pictures: {why}");
        }
    }
}

/// A picture at `width` by `height`, each pixel the mean of what it covers (what is clear of it with no color): a large picture drawn small by its
/// nearest pixels, or the four about each, would shimmer.
pub fn scaled(i: &Image, width: usize, height: usize) -> Image {
    let (w, h) = (i.width as usize, i.height as usize);
    let across = shares(w, width);
    // Each row narrowed, then the rows brought together.
    let narrow: Vec<[f32; 4]> = (0..h)
        .flat_map(|y| {
            let row = &i.rgba[4 * y * w..][..4 * w];
            across.iter().map(move |s| s.iter().fold([0.0; 4], |sum, &(x, k)| {
                    let a = k * f32::from(row[4 * x + 3]) / 255.0;
                    std::array::from_fn(|c| sum[c] + if c == 3 { a } else { a * f32::from(row[4 * x + c]) })
                }))
        })
        .collect();
    let mut rgba = Vec::with_capacity(4 * width * height);
    for s in shares(h, height) {
        for x in 0..width {
            let sum: [f32; 4] = s.iter().fold([0.0; 4], |sum, &(y, k)| std::array::from_fn(|c| sum[c] + k * narrow[y * width + x][c]));
            let a = sum[3];
            rgba.extend([0, 1, 2, 3].map(|c| if c == 3 { a * 255.0 } else { sum[c] / a.max(1.0 / 512.0) }.round() as u8));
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

    /// A picture is made once, and a chip without one has none; an element's icon is its first chip's that has it.
    #[test]
    fn a_picture_is_made_once() {
        let one = Image { width: 1, height: 1, rgba: vec![1, 2, 3, 255] };
        let (picture, icon) = (one.clone(), one.clone());
        let elements = BTreeMap::from([(3, vec!["ours".to_string(), "cannon".to_string()])]);
        let pictures = ChipPictures::new(elements, move |key| (key == "cannon").then(|| Ok(picture.clone())), move |key| (key == "cannon").then(|| icon.clone()));
        let p = pictures.get("cannon").unwrap();
        assert_eq!((&*p.image, pictures.get("cannon")), (&one, Some(p.clone())));
        assert_eq!(pictures.get("bass"), None);
        assert!(pictures.element(4).is_none() && pictures.element(3).is_some_and(|i| *i.image == one));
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
        let edge = Image { width: 2, height: 1, rgba: vec![200, 100, 40, 255, 9, 9, 9, 0] };
        assert_eq!(scaled(&edge, 1, 1).rgba, [200, 100, 40, 128], "the clear one's color isn't in it");
    }
}
