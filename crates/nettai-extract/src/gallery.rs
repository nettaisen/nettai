//! The Legacy Collection's own pictures: the chips, the patch cards, the illustrations and the trophies.
//!
//! The chips: its launcher's chip gallery has most chips' art redrawn at 512 by
//! 551, the art in the top 432 rows and the chip's element and damage in a bar under it. The dark chips have none, nor
//! EXE4's and EXE5's Giga chips; but some of those have the picture of one of EXE6's (`ELSEWHERE`).
//!
//! The patch cards: every one as it was printed, in Japanese, at 800 by 450 and at 1920 by 1080, in black.
//!
//! The illustrations: its art gallery's, at 1920 by 1080, most on white and all in black. The trophies: 512 by 512, a
//! picture in a frame.
//!
//! The faces of EXE6's Crosses, of its Cross window: not the launcher's but the games' own, which draw the window's bars
//! over the ROM's, four times as large ([`Gallery::form_portraits`]).
//!
//! The others are PNG files in the launcher's archive (`<install>/launcher/data/vol2.dat`): a u32 count, then per file its
//! name's CRC-32, its offset and its length (u32 each), then the files. The archive has no names, so a file can only be
//! asked for by its name's hash, and we don't know the names. But the names of one game's chips, or of one set of
//! patch cards, differ only in the picture's number (three digits, before an extension of four), and CRC-32 is linear:
//! from the hash of one name, the hash of the same name with another number can be worked out. So one hash is kept for
//! each such group, that of its number 000 (whether or not there is one), and not one for each of the pictures.

use crate::source::Install;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// The archive, from the collection's folder.
const ARCHIVE: [&str; 3] = ["launcher", "data", "vol2.dat"];

/// The hash of the name of each game's chip picture 000.
const FIRST: [(&str, u32); 3] = [("exe4", 0x95e9_bce6), ("exe5", 0x8292_a8a5), ("exe6", 0xbb1f_9460)];

/// The sets each game's patch cards were sold in, whose pictures are numbered from 1 in each: the number in the game of
/// the set's first card, and the hash of the name of the set's picture 000, small and large.
const CARD_SETS: [(&str, &[(usize, u32, u32)]); 3] = [
    (
        "exe4",
        &[
            (1, 0x39f1_9117, 0xcd81_0379),
            (31, 0x007c_add2, 0xf40c_3fbc),
            (61, 0x1707_b991, 0xe377_2bff),
            (91, 0x7366_d458, 0x8716_4636),
            (121, 0x4b64_3835, 0xbf14_aa5b),
            (133, 0xb226_a2ea, 0x18d8_9e27),
        ],
    ),
    ("exe5", &[(1, 0xf87f_4ed7, 0x0c0f_dcb9), (51, 0xc1f2_7212, 0x3582_e07c), (101, 0x2983_ee85, 0x837d_d248)]),
    ("exe6", &[(1, 0x619d_28d6, 0x95ed_bab8), (54, 0x5810_1413, 0xac60_867d), (107, 0x5e1d_3c75, 0xf4e3_00b8)]),
];

/// The other groups of pictures, by the names we call them: the illustrations of each game, and the trophies as they are
/// once won. The hash of the name of each one's picture 000.
const SETS: [(&str, u32); 4] = [("bn4", 0xd74d_dca2), ("bn5", 0xc036_c8e1), ("bn6", 0xf9bb_f424), ("trophies", 0x52e3_ce15)];

/// The chips whose picture isn't among their game's but is elsewhere: the game and the chip's number (as
/// [`Gallery::chip`] is asked for it), and the hash of the name of picture 000 where it is, and its number there.
const ELSEWHERE: [((&str, usize), u32, usize); 6] = [
    // DeltaRay, MetrKnuk, BigHook, CrossDiv and WhiCapsl, among EXE6's.
    (("exe4", 276), FIRST[2].1, 303),
    (("exe5", 302), FIRST[2].1, 303),
    (("exe5", 304), FIRST[2].1, 307),
    (("exe5", 308), FIRST[2].1, 302),
    (("exe5", 309), FIRST[2].1, 308),
    (("exe5", 380), FIRST[2].1, 184),
];

/// What follows the number in a name: the extension.
const AFTER_NUMBER: usize = 4;

/// The sheets of the forms' bars: the game, the version its forms are of, and the archive in `exe/data`, which is also
/// the folder in it.
const FORM_BARS: [(&str, &str, &str); 2] = [("exe6", "gregar", "exe6"), ("exe6", "falzar", "exe6f")];
/// A sheet is a square of BGRA, this wide, at its file's end; its bars are a row this far under the last, and its second
/// column is here.
const SHEET: usize = 640;
const BAR_ROW: usize = 70;
const BAR_COLUMN: usize = 330;
/// How many forms a sheet has.
const FORMS: usize = 5;
/// A bar's face: from this far in its left (past its frame) and its top, as far as any name starts.
const FACE_LEFT: usize = 4;
const FACE: [usize; 2] = [136, 60];
/// A bar's two colors, in RGB.
const BAR: [[f32; 3]; 2] = [[208.0, 128.0, 0.0], [248.0, 184.0, 16.0]];

/// A form's face as its window's bar has it, in RGBA, clear about it: [`FormPortrait::SIZE`] pixels, four to the
/// window's one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormPortrait {
    /// Under the cursor; so once the form is used, in gray; and off the cursor, in one color.
    pub chosen: Vec<u8>,
    pub used: Vec<u8>,
    pub other: Vec<u8>,
}

impl FormPortrait {
    /// Its width and height, and how far in the bar's left it is.
    pub const SIZE: [usize; 2] = FACE;
    pub const LEFT: usize = FACE_LEFT;
}

/// The chip pictures of a collection installed.
#[derive(Debug)]
pub struct Gallery {
    /// The folder of the games' archives.
    data: PathBuf,
    archive: PathBuf,
    /// Each file's offset and length, by its name's hash.
    files: HashMap<u32, (u32, u32)>,
}

impl Gallery {
    /// The gallery of `install`; an error where its archive isn't there or isn't one.
    pub fn open(install: &Install) -> Result<Gallery, String> {
        // (`data` is `<install>/exe/data`.)
        let folder = install.data.parent().and_then(|exe| exe.parent()).ok_or("the collection's folder isn't known")?;
        let archive = ARCHIVE.iter().fold(folder.to_path_buf(), |p, part| p.join(part));
        let said = |e: std::io::Error| format!("{}: {e}", archive.display());
        let mut file = nettai_files::File::open(&archive).map_err(said)?;
        let mut count = [0; 4];
        file.read_exact(&mut count).map_err(said)?;
        let length = 12 * u64::from(u32::from_le_bytes(count));
        let mut table = Vec::new();
        (&mut file).take(length).read_to_end(&mut table).map_err(said)?;
        if table.len() as u64 != length {
            return Err(format!("{}: its table of files is cut short", archive.display()));
        }
        let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let files = table.chunks_exact(12).map(|e| (word(e), (word(&e[4..]), word(&e[8..])))).collect();
        Ok(Gallery { data: install.data.clone(), archive, files })
    }

    /// The PNG file of the picture of `game`'s chip `id` (its place among the game's chips' pictures, which is its
    /// number in the original but where that leaves numbers out); none where the gallery has none.
    pub fn chip(&self, game: &str, id: usize) -> Option<Result<Vec<u8>, String>> {
        self.file(chip(game, id)?)
    }

    /// Whether the gallery has a picture of `game`'s chip `id`.
    pub fn has_chip(&self, game: &str, id: usize) -> bool {
        chip(game, id).is_some_and(|h| self.files.contains_key(&h))
    }

    /// The PNG file of the picture of `game`'s patch card `number` (as the game numbers it, from 1), `large` or not;
    /// none where the gallery has none.
    pub fn patch_card(&self, game: &str, number: usize, large: bool) -> Option<Result<Vec<u8>, String>> {
        let sets = CARD_SETS.iter().find(|(g, _)| *g == game)?.1;
        let &(from, small, big) = sets.iter().rev().find(|(from, ..)| *from <= number)?;
        self.file(numbered(if large { big } else { small }, number - from + 1)?)
    }

    /// The PNG file of picture `number` of the illustrations or trophies `set` (`SETS`); none where the gallery has none.
    pub fn picture(&self, set: &str, number: usize) -> Option<Result<Vec<u8>, String>> {
        self.file(numbered(SETS.iter().find(|(s, _)| *s == set)?.1, number)?)
    }

    /// The faces of the forms of `game`'s version `version`, in the order the version lists them; none where the
    /// collection has none.
    pub fn form_portraits(&self, game: &str, version: &str) -> Option<Result<Vec<FormPortrait>, String>> {
        let &(.., name) = FORM_BARS.iter().find(|(g, v, _)| (*g, *v) == (game, version))?;
        let archive = self.data.join(format!("{name}.dat"));
        let read = || {
            let mut zip = crate::source::open(&archive)?;
            // (Each language's sheet has the same faces.)
            let mut file = zip.by_name(&format!("{name}/data/ui/cross_en.pak")).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            form_portraits(&bytes)
        };
        Some(read().map_err(|why| format!("{}: {why}", archive.display())))
    }

    /// The file whose name has this hash.
    fn file(&self, hash: u32) -> Option<Result<Vec<u8>, String>> {
        let &(offset, length) = self.files.get(&hash)?;
        let read = || {
            let mut file = nettai_files::File::open(&self.archive)?;
            file.seek(SeekFrom::Start(offset.into()))?;
            let mut out = Vec::with_capacity(length as usize);
            file.take(length.into()).read_to_end(&mut out)?;
            Ok(out)
        };
        Some(read().map_err(|e: std::io::Error| format!("{}: {e}", self.archive.display())))
    }
}

/// The faces on a sheet: down its first column the forms' as chosen, then their others', whose last is under the used
/// ones, which are down the second.
///
/// They are cut off the bar by the used ones: those are gray, so what orange there is in one's pixel is the bar's, and
/// says how much of the bar shows through there, in the other two as well.
fn form_portraits(file: &[u8]) -> Result<Vec<FormPortrait>, String> {
    let sheet = file.len().checked_sub(4 * SHEET * SHEET).map(|at| &file[at..]).ok_or("its sheet of forms is cut short")?;
    let [w, h] = FACE;
    let face = |column: usize, row: usize| -> Vec<[f32; 3]> {
        let lines = (BAR_ROW * row..).take(h);
        let pixels = lines.flat_map(|y| sheet[4 * (y * SHEET + column + FACE_LEFT)..][..4 * w].chunks_exact(4));
        pixels.map(|p| [p[2], p[1], p[0]].map(f32::from)).collect()
    };
    // (The first column has room for nine.)
    let other = |k: usize| if k + FORMS < 9 { face(0, k + FORMS) } else { face(BAR_COLUMN, k + FORMS - 4) };
    let used: Vec<_> = (0..FORMS).map(|k| face(BAR_COLUMN, k)).collect();
    // The bar under them all: where one shows it, it is there; under every face it is its darker color.
    let bar: Vec<[f32; 3]> = (0..w * h).map(|at| used.iter().map(|f| f[at]).find(|&p| of_the_bar(p)).unwrap_or(BAR[0])).collect();
    let cut = |k: usize| {
        let shows: Vec<f32> = used[k]
            .iter()
            .zip(&bar)
            .map(|(p, b)| match 1.0 - (p[0] - p[2]) / (b[0] - b[2]) {
                clear if clear < 0.03 => 0.0,
                whole if whole > 0.97 => 1.0,
                part => part,
            })
            .collect();
        let joined = joined(&shows);
        let of = |pixels: Vec<[f32; 3]>| -> Vec<u8> {
            let pixels = pixels.iter().zip(&bar).zip(shows.iter().zip(&joined));
            pixels
                .flat_map(|((p, b), (&a, &face))| match face {
                    true => [0, 1, 2, 3].map(|c| if c == 3 { a * 255.0 } else { (p[c] - (1.0 - a) * b[c]) / a }.round() as u8),
                    false => [0; 4],
                })
                .collect()
        };
        FormPortrait { chosen: of(face(0, k)), used: of(used[k].clone()), other: of(other(k)) }
    };
    Ok((0..FORMS).map(cut).collect())
}

/// Whether a color is the bar's: one of its two, or between them.
fn of_the_bar(p: [f32; 3]) -> bool {
    let [dark, light] = BAR;
    let t = ((p[0] - dark[0]) / (light[0] - dark[0])).clamp(0.0, 1.0);
    (0..3).all(|c| (p[c] - dark[c] - t * (light[c] - dark[c])).abs() <= 4.0)
}

/// Which of a face's pixels are the face: those that show and are joined to its left edge (not the bar's name).
fn joined(shows: &[f32]) -> Vec<bool> {
    let [w, h] = FACE;
    let mut face = vec![false; w * h];
    let mut next: Vec<usize> = (0..h).map(|y| y * w).collect();
    while let Some(at) = next.pop() {
        if shows[at] == 0.0 || std::mem::replace(&mut face[at], true) {
            continue;
        }
        let (x, y) = (at % w, at / w);
        next.extend([(x > 0).then(|| at - 1), (x + 1 < w).then_some(at + 1), (y > 0).then(|| at - w), (y + 1 < h).then_some(at + w)].into_iter().flatten());
    }
    face
}

/// The hash of the name of the picture of `game`'s chip `id`.
fn chip(game: &str, id: usize) -> Option<u32> {
    match ELSEWHERE.iter().find(|(of, ..)| *of == (game, id)) {
        Some(&(_, first, n)) => numbered(first, n),
        None => hash(game, number(game, id)?),
    }
}

/// The number of the picture of chip `id`: its own, but in EXE4 the gallery leaves the dark chips' (187 to 194) out and
/// has those after them from 201.
fn number(game: &str, id: usize) -> Option<usize> {
    match (game, id) {
        (_, 0) => None,
        ("exe4", 187..=194) => None,
        ("exe4", 195..) => Some(id + 6),
        _ => Some(id),
    }
}

/// The hash of the name of `game`'s picture `number`.
fn hash(game: &str, number: usize) -> Option<u32> {
    numbered(FIRST.iter().find(|(g, _)| *g == game)?.1, number)
}

/// The hash of the name with `number` where the one whose hash is `first` has 000.
fn numbered(first: u32, number: usize) -> Option<u32> {
    let digits = [number / 100, number / 10 % 10, number % 10];
    (number < 1000).then(|| digits.iter().enumerate().fold(first, |h, (i, &d)| h ^ changed(d as u8, AFTER_NUMBER + 2 - i)))
}

/// What a CRC-32 changes by where the byte `after` bytes from the end is changed by `bits`.
fn changed(bits: u8, after: usize) -> u32 {
    let step = |crc: u32| (0..8).fold(crc, |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 });
    (0..after).fold(step(bits.into()), |c, _| step(c & 0xFF) ^ c >> 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |c, &b| changed((c as u8) ^ b, 0) ^ c >> 8)
    }

    /// A name's hash from another's that differs in its digits.
    #[test]
    fn a_names_hash_follows_from_its_digits() {
        assert_eq!(crc(b"123456789"), 0xCBF4_3926);
        let from = |n: [u8; 3]| n.iter().enumerate().fold(crc(b"a/chip6_000.png"), |h, (i, &d)| h ^ changed(d, AFTER_NUMBER + 2 - i));
        assert_eq!(from([2, 7, 9]), crc(b"a/chip6_279.png"));
    }

    /// A form's face is cut off its bar, soft edges and all, in each of its looks, and without the bar's name.
    #[test]
    fn a_forms_face_is_cut_off_its_bar() {
        // Each bar: a face 40 wide, a column half through, the bar, and a name past it.
        let looks = |column: usize, row: usize| match (column, row) {
            (0, 0..5) => [248.0, 0.0, 0.0],
            (1, 0..5) => [96.0; 3],
            _ => [0.0, 248.0, 0.0],
        };
        let mut file = vec![9; 16];
        for i in 0..SHEET * SHEET {
            let (x, y) = (i % SHEET, i / SHEET);
            let column = usize::from(x >= BAR_COLUMN);
            let (x, face) = ((x - BAR_COLUMN * column).saturating_sub(FACE_LEFT), looks(column, y / BAR_ROW));
            let p = match x {
                0..40 => face,
                40 => std::array::from_fn(|c| (face[c] + BAR[0][c]) / 2.0),
                100..120 => [144.0, 160.0, 168.0],
                _ => BAR[0],
            };
            file.extend([p[2], p[1], p[0], 255.0].map(|v| v as u8));
        }
        let faces = form_portraits(&file).unwrap();
        assert_eq!(faces.len(), FORMS);
        for face in &faces {
            for (look, color) in [(&face.chosen, [248, 0, 0]), (&face.used, [96; 3]), (&face.other, [0, 248, 0])] {
                assert_eq!(look.len(), 4 * FACE[0] * FACE[1]);
                let at = |x: usize| &look[4 * (FACE[0] * 30 + x)..][..4];
                assert_eq!(at(10), [color[0], color[1], color[2], 255]);
                assert!((0..3).all(|c| at(40)[c].abs_diff(color[c]) <= 2) && at(40)[3].abs_diff(128) <= 1, "{:?}", at(40));
                assert_eq!((at(60), at(110)), (&[0; 4][..], &[0; 4][..]), "the bar, and its name");
            }
        }
        assert!(form_portraits(&file[17 + 16..]).is_err());
    }

    /// A gallery's picture by its chip's number, and none for a chip it has none of.
    #[test]
    fn a_picture_is_found_by_its_chips_number() {
        let dir = tempfile::tempdir().unwrap();
        let (data, launcher) = (dir.path().join("exe/data"), dir.path().join("launcher/data"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&launcher).unwrap();
        let files: [(u32, &[u8]); 5] = [
            (hash("exe6", 1).unwrap(), b"cannon"),
            (hash("exe4", 201).unwrap(), b"aura"),
            (hash("exe6", 302).unwrap(), b"hook"),
            // (The archive's own hashes of EXE4's cards 32 and, large, 1.)
            (0x7abc_feb2, b"card"),
            (0xf0e1_2ac9, b"large card"),
        ];
        let mut out = (files.len() as u32).to_le_bytes().to_vec();
        let mut at = 4 + 12 * files.len() as u32;
        for (h, bytes) in files {
            out.extend([h, at, bytes.len() as u32].iter().flat_map(|w| w.to_le_bytes()));
            at += bytes.len() as u32;
        }
        out.extend(files.iter().flat_map(|f| f.1));
        std::fs::write(launcher.join("vol2.dat"), out).unwrap();
        let gallery = Gallery::open(&Install { data, archives: Vec::new() }).unwrap();
        assert_eq!(gallery.chip("exe6", 1), Some(Ok(b"cannon".to_vec())));
        assert_eq!(gallery.chip("exe4", 195), Some(Ok(b"aura".to_vec())));
        assert_eq!((gallery.chip("exe5", 308), gallery.has_chip("exe5", 308)), (Some(Ok(b"hook".to_vec())), true), "another game's, the same");
        assert_eq!(gallery.patch_card("exe4", 32, false), Some(Ok(b"card".to_vec())));
        assert_eq!(gallery.patch_card("exe4", 1, true), Some(Ok(b"large card".to_vec())));
        assert_eq!((gallery.patch_card("exe4", 0, false), gallery.patch_card("exe4", 2, false), gallery.patch_card("exe5", 1, false)), (None, None, None));
        assert_eq!((gallery.chip("exe4", 187), gallery.chip("exe5", 1), gallery.chip("exe6", 2)), (None, None, None));
    }
}
