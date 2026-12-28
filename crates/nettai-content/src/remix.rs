//! A game's remix recipe (docs/app.md, 5DS-style music): `remix.toml` in its pack's folder, which of Rockman EXE 5 DS's
//! instruments plays each part of its songs, and how loud.
//!
//! It is the app's alone: the battle reads none of it, and it is out of the content's hash.

use nettai_remix::Recipe;
use std::path::Path;

/// The file in a game pack's folder.
pub const FILE: &str = "remix.toml";

/// Game `game`'s recipe, from content folder `dir`; none where it states none.
pub fn of(dir: &Path, game: &str) -> Result<Option<Recipe>, String> {
    let path = dir.join(game).join(FILE);
    if !nettai_files::is_file(&path) {
        return Ok(None);
    }
    let text = nettai_files::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    Recipe::parse(&text, &path.display().to_string()).map(Some)
}

/// `nettai-content check`: each game's recipe reads.
pub fn check_games(dir: &Path, c: &nettai_battle::Content, r: &mut crate::report::Report) {
    for game in c.scripts.games() {
        if let Err(e) = of(dir, &game) {
            r.error(format!("{game}/{FILE}"), e);
        }
    }
}
