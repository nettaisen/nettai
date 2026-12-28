//! The chips' pictures redrawn at a high resolution, beside a game's graphics: the Legacy Collection's, where its
//! install is what the game was loaded from (`nettai_extract::gallery`). A chip it has none of, whose picture in the game is
//! another's in other colors (a dark chip's), has the other's redrawn in them ([`Recolor`]), and those whose are not
//! quite have theirs made (`crate::likenesses`); else it keeps the game's own.
//!
//! A picture is read and unpacked the first time it is asked for, and the last used are kept; a battle's are asked for
//! before they show ([`ChipPictures::want`]).

use crate::pictures::Image;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

/// How much of a gallery's picture is the art: its bar of the chip's element and damage is under it. As wide as the
/// original's 56 by 48 is, the columns past that left off both sides.
const ART: [usize; 2] = [504, 432];

/// The element's icon in that bar: its left and top, and how large it is; and how round its frame's corners are.
const ELEMENT: [usize; 3] = [138, 438, 108];
const ELEMENT_CORNER: f32 = 13.0;

/// The PNG file of the picture we have ourselves of chip `key` of `game`; none: we have none. They are Giga chips'
/// official art, which the Legacy Collection hasn't, made as large as its own (`docs/design/battle-deck.md`).
pub fn bundled(game: &str, key: &str) -> Option<&'static [u8]> {
    macro_rules! art {
        ($name:literal) => {
            include_bytes!(concat!("../art/", $name, ".png"))
        };
    }
    Some(match (game, key) {
        // (EXE5 has these with the same pictures.)
        ("exe4" | "exe5", "bug_charge") => art!("bug_charge"),
        ("exe4" | "exe5", "bug_curse") => art!("bug_curse"),
        ("exe4" | "exe5", "holy_dream") => art!("holy_dream"),
        ("exe4", "bass") => art!("bass"),
        ("exe4", "bass_anomaly") => art!("bass_anomaly"),
        ("exe4", "black_barrier") => art!("black_barrier"),
        ("exe4", "blue_moon") => art!("blue_moon"),
        ("exe4", "duo") => art!("duo"),
        ("exe4", "prix_power") => art!("prix_power"),
        ("exe4", "red_sun") => art!("red_sun"),
        ("exe4", "signal_red") => art!("signal_red"),
        ("exe5", "bass") => art!("exe5_bass"),
        ("exe5", "bass_anomaly") => art!("exe5_bass_anomaly"),
        ("exe5", "chaos_lord") => art!("chaos_lord"),
        ("exe5", "death_phoenix") => art!("death_phoenix"),
        ("exe5", "leader_raid") => art!("leader_raid"),
        ("exe5", "omega_rocket") => art!("omega_rocket"),
        ("exe5", "phoenix") => art!("phoenix"),
        _ => return None,
    })
}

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
/// Finds another chip whose picture in the game this one's is, or nearly, but for its colors: its key, and how they differ.
type Alike = dyn Fn(&str) -> Option<(String, Recolor)> + Send + Sync;
type Slot = Arc<OnceLock<Option<Picture>>>;

/// A game's chips' pictures.
pub struct ChipPictures {
    read: Box<Read>,
    alike: Box<Alike>,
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
        read: impl Fn(&str) -> Option<Result<Vec<u8>, String>> + Send + Sync + 'static,
        alike: impl Fn(&str) -> Option<(String, Recolor)> + Send + Sync + 'static,
    ) -> ChipPictures {
        let elements = elements.into_iter().map(|(element, keys)| (element, (keys, Slot::default()))).collect();
        ChipPictures { read: Box::new(read), alike: Box::new(alike), elements, kept: Default::default() }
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
            let image = match (self.read)(&key) {
                Some(png) => png.and_then(|png| unpacked(&png)),
                None => {
                    let (other, recolor) = (self.alike)(&key)?;
                    let art = |key: &str| (self.read)(key)?.and_then(|png| unpacked(&png)).map_err(|why| log::warn!("the picture of chip {key}: {why}")).ok();
                    Ok(recolor.of(crate::likenesses::drawn(&key, art(&other)?, art)?))
                }
            };
            let image = image.map_err(|why| log::warn!("the picture of chip {key}: {why}")).ok()?;
            Some(Picture { key: key.clone(), image: Arc::new(image) })
        })
        .clone()
    }

    /// An element's icon, square: the gallery's, clear past its frame; none: it has no picture of a chip of that element.
    pub fn element(&self, element: u8) -> Option<Picture> {
        let (keys, slot) = self.elements.get(&element)?;
        slot.get_or_init(|| {
            // (Those we have ourselves are without the bar it is in.)
            let icon = keys.iter().find_map(|key| icon(&(self.read)(key)?.ok()?).ok())?;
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

/// The fewest colors two pictures of the game are told alike by: a plain one is like any.
const COLORS: usize = 6;

/// How a picture of the game's differs from another that is the same but for its colors: what each color is in it.
pub struct Recolor(Vec<Change>);

struct Change {
    from: [f32; 3],
    to: [f32; 3],
    /// How much of the picture it is.
    much: f32,
}

impl Recolor {
    /// From `one` to `other`; none: they differ in more than their colors.
    pub fn between(one: &Image, other: &Image) -> Option<Recolor> {
        Recolor::made(one, other, true)
    }

    /// From `one` to `other`, a picture like it: each color what it is most often there.
    pub fn mostly(one: &Image, other: &Image) -> Option<Recolor> {
        Recolor::made(one, other, false)
    }

    fn made(one: &Image, other: &Image, exact: bool) -> Option<Recolor> {
        let pixels = |i: &Image| -> Vec<[u8; 3]> { i.rgba.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect() };
        if (one.width, one.height) != (other.width, other.height) {
            return None;
        }
        let mut seen: BTreeMap<[u8; 3], BTreeMap<[u8; 3], usize>> = BTreeMap::new();
        for (from, to) in pixels(one).into_iter().zip(pixels(other)) {
            let becomes = seen.entry(from).or_default();
            *becomes.entry(to).or_default() += 1;
            if exact && becomes.len() > 1 {
                return None;
            }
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

    /// The pictures we have ourselves are of the gallery's size, and are only the game's that has them.
    #[test]
    fn the_bundled_pictures_are_chips() {
        for key in ["bass", "bug_charge", "duo", "red_sun"] {
            let art = unpacked(bundled("exe4", key).unwrap()).unwrap();
            assert_eq!([art.width as usize, art.height as usize], ART, "{key}");
        }
        assert_ne!(bundled("exe5", "bass"), bundled("exe4", "bass"), "EXE5's is another picture");
        assert!(bundled("exe4", "cannon").is_none());
    }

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
        let pictures = ChipPictures::new(Default::default(), |key| (key == "cannon").then(|| Ok(png(512, 551))), |_| None);
        let p = pictures.get("cannon").unwrap();
        assert_eq!((p.image.width, p.image.height), (504, 432));
        assert_eq!((p.image.rgba[0], p.image.rgba[p.image.rgba.len() - 3]), (1, 107));
        assert_eq!(pictures.get("cannon"), Some(p));
        assert_eq!(pictures.get("bass"), None);
    }

    /// A chip without a picture has that of the chip its own in the game is a recolor of, in its colors; a picture that
    /// differs in more, or a plain one, is no recolor.
    #[test]
    fn a_recolor_has_the_others_picture() {
        let small = |colors: [[u8; 3]; 8]| Image { width: 16, height: 1, rgba: (0..16).flat_map(|i| [colors[i / 2][0], colors[i / 2][1], colors[i / 2][2], 255]).collect() };
        let bright: [[u8; 3]; 8] = std::array::from_fn(|i| [30 * i as u8, 20 * i as u8, 7]);
        let (one, other) = (small(bright), small(bright.map(|[r, g, b]| [g, b, r])));
        assert!(Recolor::between(&one, &small([[9; 3]; 8])).is_none(), "a plain picture");
        let mut more = other.clone();
        more.rgba[0] ^= 0xFF;
        assert!(Recolor::between(&one, &more).is_none(), "a pixel is another");
        assert!(Recolor::mostly(&one, &more).is_some(), "but most are not");
        // Each color becomes what it is in the other.
        let made = Recolor::between(&one, &other).unwrap().of(one.clone());
        assert!(made.rgba.iter().zip(&other.rgba).all(|(a, b)| a.abs_diff(*b) <= 12), "{:?}", made.rgba);
        let same = Recolor::between(&one, &one).unwrap().of(one.clone());
        assert_eq!(same, one);
        let pictures = ChipPictures::new(
            Default::default(),
            |key| (key == "sword").then(|| Ok(png(512, 551))),
            move |key| (key == "dark_sword").then(|| ("sword".to_string(), Recolor::between(&one, &other).unwrap())),
        );
        assert_ne!(pictures.get("dark_sword").unwrap().image, pictures.get("sword").unwrap().image);
        assert_eq!(pictures.get("bass"), None);
    }

    /// An element's icon at its size, clear past its frame's corners and nowhere else.
    #[test]
    fn an_elements_icon_is_cut_out() {
        let icon = {
            let elements = BTreeMap::from([(3, vec!["ours".to_string(), "cannon".to_string()])]);
            let pictures = ChipPictures::new(elements, |key| Some(Ok(png(512, if key == "ours" { 432 } else { 551 }))), |_| None);
            assert!(pictures.element(4).is_none());
            scaled(&pictures.element(3).unwrap().image, 32, 32)
        };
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
        let edge = Image { width: 2, height: 1, rgba: vec![200, 100, 40, 255, 9, 9, 9, 0] };
        assert_eq!(scaled(&edge, 1, 1).rgba, [200, 100, 40, 128], "the clear one's color isn't in it");
    }
}
