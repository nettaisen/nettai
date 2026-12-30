//! 5DS-style music (Settings): the games' music as Rockman EXE 5 DS would play it (`nettai-remix`), in place of their
//! own in battles, replays, exported videos and on the menus.

use crate::games::{Games, Ready};
use crate::shell::Shell;
use nettai_audio::BankRemixes;
use nettai_ui::SettingsView;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::sync::Arc;

/// The remixes made, by their games' banks.
#[derive(Default)]
pub struct Remixing(RefCell<Vec<BankRemixes>>);

impl Remixing {
    /// The remixes of the games read and of `ready` (whose content may be a replay's own).
    fn of(&self, games: &Games, ready: &Ready) -> Vec<BankRemixes> {
        let mut made = self.0.borrow_mut();
        // (A bank held here alone is of a content let go.)
        made.retain(|(bank, _)| Arc::strong_count(bank) > 1);
        let mut make = |ready: &Ready| {
            let Some(sound) = &ready.loaded.sound else { return };
            if !made.iter().any(|(bank, _)| Arc::ptr_eq(bank, &sound.bank)) {
                let game = &ready.loaded.game;
                let recipe = nettai_content::remix::of(&game.dir, &game.name).unwrap_or_else(|why| {
                    crate::errors::log("reading the game's remix recipe", &why);
                    None
                });
                if let Some(recipe) = recipe {
                    made.push((sound.bank.clone(), Arc::new(nettai_audio::remix(&recipe, &sound.bank))));
                }
            }
        };
        make(ready);
        games.playable().iter().filter_map(|id| games.read(id)).for_each(|r| make(&r));
        made.clone()
    }
}

/// What a sound made now for a battle or a replay of game `ready` is to play as remixed: nothing with the setting off.
pub fn remixes(shell: &Shell, ready: &Ready) -> Vec<BankRemixes> {
    if shell.settings.ds_music { shell.remixing.of(&shell.games, ready) } else { Vec::new() }
}

/// Turn the setting on or off.
pub fn set(shell: &mut Shell, on: bool) {
    shell.settings.ds_music = on;
    shell.save_settings();
    show(shell);
    // The menus' music changes at once, and a battle's.
    if let Some((_, ready)) = shell.ready() {
        let remixes = remixes(shell, &ready);
        shell.sound.set_remixes(remixes);
    }
    if let Some(ready) = shell.battle.as_ref().and_then(|b| shell.games.ready(&b.game)) {
        let remixes = remixes(shell, &ready);
        if let Some(b) = &mut shell.battle {
            b.stage.player.set_remixes(remixes);
        }
    }
}

/// The setting as its row shows it.
pub fn show(shell: &Shell) {
    shell.ui().global::<SettingsView>().set_ds_music(shell.settings.ds_music);
}
