//! The Legacy Collection's own pictures of the chips: its launcher's chip gallery has most chips' art redrawn at 512 by
//! 551, the art in the top 432 rows and the chip's element and damage in a bar under it. The dark chips have none, nor
//! EXE4's and EXE5's Giga chips.
//!
//! They are PNG files in the launcher's archive (`<install>/launcher/data/vol2.dat`): a u32 count, then per file its
//! name's CRC-32, its offset and its length (u32 each), then the files. The names are not known, but where each game's
//! differ is: their last eight bytes are the game's number, a separator, the picture's number in three digits and an
//! extension of four. CRC-32 being linear, the hash of any of a game's follows from the hash of its first (000, the
//! picture of no data) and the digits, so a picture is found by its number with no table of them.

use crate::source::Install;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

/// The archive, from the collection's folder.
const ARCHIVE: [&str; 3] = ["launcher", "data", "vol2.dat"];

/// The hash of each game's picture 000.
const FIRST: [(&str, u32); 3] = [("exe4", 0x95e9_bce6), ("exe5", 0x8292_a8a5), ("exe6", 0xbb1f_9460)];

/// What follows the number in a name: the extension.
const AFTER_NUMBER: usize = 4;

/// The chip pictures of a collection installed.
#[derive(Debug)]
pub struct Gallery {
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
        Ok(Gallery { archive, files })
    }

    /// The PNG file of the picture of `game`'s chip `id` (its number in the original); none where the gallery has none.
    pub fn chip(&self, game: &str, id: usize) -> Option<Result<Vec<u8>, String>> {
        let &(offset, length) = self.files.get(&hash(game, number(game, id)?)?)?;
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
    let first = FIRST.iter().find(|(g, _)| *g == game)?.1;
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

    /// A gallery's picture by its chip's number, and none for a chip it has none of.
    #[test]
    fn a_picture_is_found_by_its_chips_number() {
        let dir = tempfile::tempdir().unwrap();
        let (data, launcher) = (dir.path().join("exe/data"), dir.path().join("launcher/data"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&launcher).unwrap();
        let files: [(u32, &[u8]); 2] = [(hash("exe6", 1).unwrap(), b"cannon"), (hash("exe4", 201).unwrap(), b"aura")];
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
        assert_eq!((gallery.chip("exe4", 187), gallery.chip("exe5", 1), gallery.chip("exe6", 2)), (None, None, None));
    }
}
