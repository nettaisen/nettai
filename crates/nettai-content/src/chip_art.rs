//! A game's own chip art: pictures of its chips at the size the Legacy Collection's gallery has them, for chips the
//! gallery hasn't. Each is `chip_art/<chip's key>.png` in the game's pack's folder, 504 by 432, and is drawn where the
//! gallery's would be (the HD chip art setting). No module names them, so they are out of the content's hash.

use nettai_files as fs;
use std::path::{Path, PathBuf};

/// The folder in a game pack's.
pub const FOLDER: &str = "chip_art";

/// A picture's width and height.
const SIZE: (u32, u32) = (504, 432);

/// The file of the art of game `game`'s chip `key`, in content folder `dir`, whether or not there is one.
fn path(dir: &Path, game: &str, key: &str) -> PathBuf {
    dir.join(game).join(FOLDER).join(format!("{key}.png"))
}

/// Whether game `game` has art of its own of chip `key`.
pub fn has(dir: &Path, game: &str, key: &str) -> bool {
    fs::is_file(path(dir, game, key))
}

/// The PNG file of game `game`'s own art of chip `key`; none: it has none.
pub fn read(dir: &Path, game: &str, key: &str) -> Option<Result<Vec<u8>, String>> {
    let path = path(dir, game, key);
    fs::is_file(&path).then(|| fs::read(&path).map_err(|e| format!("reading {}: {e}", path.display())))
}

/// `nettai-content check`: each file is a picture of one of the game's chips, of the right size.
pub fn check_games(dir: &Path, c: &nettai_battle::Content, r: &mut crate::report::Report) {
    for game in c.scripts.games() {
        let folder = dir.join(&game).join(FOLDER);
        if !fs::is_dir(&folder) {
            continue;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) => {
                r.error(format!("{game}/{FOLDER}"), e.to_string());
                continue;
            }
        };
        let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != ".DS_Store").collect();
        names.sort();
        for name in names {
            let at = format!("{game}/{FOLDER}/{name}");
            let Some(key) = name.strip_suffix(".png") else {
                r.error(at, "not a .png file");
                continue;
            };
            if !c.defs.chips.iter().any(|chip| nettai_content_api::keys::local(&chip.key) == key) {
                r.error(&at, format!("no chip has the key {key}"));
            }
            match fs::read(folder.join(&name)).map_err(|e| e.to_string()).and_then(|png| size(&png)) {
                Ok(SIZE) => {}
                Ok((w, h)) => r.error(at, format!("{w} by {h}, not {} by {}", SIZE.0, SIZE.1)),
                Err(e) => r.error(at, e),
            }
        }
    }
}

fn size(file: &[u8]) -> Result<(u32, u32), String> {
    let reader = png::Decoder::new(file).read_info().map_err(|e| format!("not a PNG ({e})"))?;
    Ok((reader.info().width, reader.info().height))
}
