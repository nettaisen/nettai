//! A game's own HD chip art (docs/content.md): `chip_art/<chip's key>.png` in its pack's folder, 504 by 432, of the
//! chips whose art the Legacy Collection has none of and nothing it has can be made into. The game's recipe says where
//! each is shown (`art.file`). No module of the battle's names them, so they are out of the content's hash.

use nettai_files as fs;
use nettai_extract::CHIP_ART as FOLDER;
use std::path::Path;

/// A picture's width and height.
const SIZE: (u32, u32) = (504, 432);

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
