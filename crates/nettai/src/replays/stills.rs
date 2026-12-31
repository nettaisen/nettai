//! The replays' stills kept between the app's runs, so that a tile's picture isn't played to again each time the app
//! starts: a folder of PNGs beside the outcomes' cache, each named for the replay's bytes, the content it was played
//! on and what it was drawn with. One that can't be read is made again; those of files no longer listed go.

use super::cache::Id;
use crate::battle::shots::Shown;
use nettai_render::pictures::Image;
use std::hash::Hasher;
use std::path::{Path, PathBuf};

/// How many times the original's frame a still is.
pub const SCALE: usize = 3;

pub struct Stills {
    dir: PathBuf,
}

/// A still's file: its replay's hash first (`Stills::keep` reads it back).
pub fn name(id: &Id, side: u8, moment: u32, shown: &Shown, language: &str) -> String {
    let mut h = nettai_battle::digest::StableHasher::new();
    h.write(format!("{:?} {} {language}", shown.game.enhancements, shown.game.font.is_some()).as_bytes());
    if shown.deck.is_some() {
        h.write(b" deck");
    }
    format!("{:016x}-{:016x}-{side}-{moment}-{:016x}.png", id.file, id.content, h.finish())
}

fn file_of(name: &str) -> Option<u64> {
    u64::from_str_radix(name.strip_suffix(".png")?.split('-').next()?, 16).ok()
}

impl Stills {
    /// The stills kept beside `cache`, the outcomes' file.
    pub fn beside(cache: &Path) -> Stills {
        Stills { dir: cache.with_file_name("replay-stills") }
    }

    pub fn read(&self, name: &str) -> Option<Image> {
        let bytes = nettai_files::read(self.dir.join(name)).ok()?;
        let mut reader = png::Decoder::new(bytes.as_slice()).read_info().ok()?;
        let mut rgb = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut rgb).ok()?;
        if (info.color_type, info.bit_depth) != (png::ColorType::Rgb, png::BitDepth::Eight) {
            return None;
        }
        let rgba = rgb[..info.buffer_size()].chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 0xFF]).collect();
        Some(Image { width: info.width, height: info.height, rgba })
    }

    /// Keep `picture` as `name`, in place of what was kept of the same replay.
    pub fn write(&self, id: &Id, name: &str, picture: &Image) {
        self.keep(|file| file != id.file);
        let written = encoded(picture).map_err(|e| e.to_string()).and_then(|bytes| {
            let part = self.dir.join(format!("{name}.part"));
            nettai_files::create_dir_all(&self.dir).and_then(|()| nettai_files::write(&part, bytes)).and_then(|()| nettai_files::rename(&part, self.dir.join(name))).map_err(|e| e.to_string())
        });
        if let Err(why) = written {
            crate::errors::log(&format!("keeping a replay's picture in {}", self.dir.display()), &why);
        }
    }

    /// Drop the stills of every replay but those `listed` (by their bytes' hash).
    pub fn keep(&self, listed: impl Fn(u64) -> bool) {
        let Ok(files) = nettai_files::read_dir(&self.dir) else { return };
        for path in files.flatten().map(|f| f.path()) {
            let of = path.file_name().and_then(|n| file_of(&n.to_string_lossy()));
            if of.is_some_and(|file| !listed(file))
                && let Err(why) = nettai_files::remove_file(&path)
            {
                crate::errors::log(&format!("removing {}", path.display()), &why);
            }
        }
    }
}

fn encoded(i: &Image) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, i.width, i.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let rgb: Vec<u8> = i.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A still reads back as it was written; another of the same replay takes its place; one of a replay not listed goes.
    #[test]
    fn a_still_is_kept_until_its_replay_goes() {
        let dir = std::env::temp_dir().join(format!("nettai-replay-stills-{}", std::process::id()));
        let _ = nettai_files::remove_dir_all(&dir);
        let stills = Stills::beside(&dir.join("replays-played.toml"));
        let id = |file| Id { file, content: 7 };
        let named = |file: u64, end: &str| format!("{file:016x}-{end}.png");
        let picture = Image { width: 2, height: 1, rgba: vec![1, 2, 3, 255, 4, 5, 6, 255] };
        stills.write(&id(1), &named(1, "a"), &picture);
        stills.write(&id(2), &named(2, "a"), &picture);
        assert_eq!(stills.read(&named(1, "a")).map(|i| i.rgba), Some(picture.rgba.clone()));
        stills.write(&id(1), &named(1, "b"), &picture);
        assert!(stills.read(&named(1, "a")).is_none() && stills.read(&named(1, "b")).is_some());
        stills.keep(|file| file == 1);
        assert!(stills.read(&named(2, "a")).is_none() && stills.read(&named(1, "b")).is_some());
        let _ = nettai_files::remove_dir_all(&dir);
    }
}
