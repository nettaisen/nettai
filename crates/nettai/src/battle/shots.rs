//! Pictures of a replay at a tick, as the window shows a battle (the settings' style, with the battle deck round it in the
//! Modern one), made on a thread that isn't the window's: the seek bar's previews and the replays' tiles.

use super::pictured::{DeckPictures, Style};
use crate::games::Ready;
use crate::shell::Shell;
use nettai_frontend::game::Loaded;
use nettai_frontend::replay::Replay;
use nettai_frontend::video::{Over, Sides, present_under};
use nettai_frontend::viewer::Viewer;

/// How a battle is shown, for a thread to show one so: the game, silent; and with the battle deck, how the window shows it
/// and the game for it.
pub struct Shown {
    pub game: Loaded,
    pub deck: Option<(Style, Loaded)>,
}

impl Shown {
    /// The window's now, of game `id` as `ready` has it.
    pub fn of(shell: &Shell, id: &str, ready: &Ready) -> Shown {
        let game = || crate::screens::replays::export::game_for_thread(shell, ready, false);
        Shown { game: game(), deck: shell.settings.style().deck().then(|| (Style::of(shell, id), game())) }
    }
}

/// A replay whose pictures are made, all of one size.
pub struct Shots {
    pub viewer: Viewer,
    deck: Option<DeckPictures>,
    size: (usize, usize),
}

impl Shots {
    /// `replay`'s, `size` each, from `side`'s console (none: the one that recorded it). With the battle deck, `both`
    /// consoles are on the one screen in all of them.
    pub fn open(shown: Shown, replay: &Replay, side: Option<u8>, both: bool, size: (usize, usize)) -> Result<Shots, String> {
        let mut viewer = Viewer::open(&shown.game, replay, side).map_err(|e| e.to_string())?;
        viewer.set_paused(true);
        viewer.set_both(both);
        let sides = if both { Sides::Both } else { Sides::One };
        let deck = shown.deck.map(|(style, game)| DeckPictures::start(style, game, &mut viewer, sides, (size.0 as u32, size.1 as u32))).transpose()?;
        Ok(Shots { viewer, deck, size })
    }

    /// The picture of the tick the viewer is at, 0x00RRGGBB.
    pub fn take(&mut self) -> Vec<u32> {
        let Shots { viewer, deck, size: (width, height) } = self;
        if let Some(deck) = deck {
            deck.start(viewer);
            let over = deck.draw(viewer).remove(0);
            return present_under(viewer, &deck.picture(), &over);
        }
        let mut pixels = vec![0; *width * *height];
        viewer.present(&mut pixels, *width, *height);
        pixels
    }
}
