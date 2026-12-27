//! 5DS-style music (Settings, Audio): the games' music arranged for Rockman EXE 5 DS's instruments (`nettai-remix`), in
//! place of their own in battles, replays, exported videos and on the menus.
//!
//! The instruments are the player's own: the first time the setting is turned on it asks for their ROM of that game, and
//! keeps the ROM's sound archive (4.5 MB of its 32) in the app's data folder, on every system alike. The ROM itself is
//! not needed again.

use crate::games::{Games, Ready};
use crate::shell::{Dialog, Shell, button};
use crate::sound::Cue;
use nettai_audio::{BankRemixes, Remixer};
use nettai_ui::{ButtonKind, SettingsView};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use tayne::files::Filter;

/// The dialog that says a file isn't the DS game's ROM.
pub const DIALOG: &str = "ds rom";

/// The sound archive kept of the player's ROM.
fn kept() -> PathBuf {
    crate::paths::data().join("exe5ds-sound.sdat")
}

/// The DS game's instruments, once read, and the music arranged for them.
#[derive(Default)]
pub struct Remixing {
    remixer: Option<Remixer>,
    /// The remixes made, by their games' banks.
    made: RefCell<Vec<BankRemixes>>,
}

impl Remixing {
    /// Read the archive kept: whether there is one, and it reads.
    pub fn read(&mut self) -> bool {
        if self.remixer.is_none() && nettai_files::exists(kept()) {
            match nettai_files::read(kept()).map_err(|e| e.to_string()).and_then(|a| Remixer::new(&a).map_err(|e| e.to_string())) {
                Ok(remixer) => self.remixer = Some(remixer),
                Err(why) => crate::errors::log("reading the DS game's sound archive", &why),
            }
        }
        self.remixer.is_some()
    }

    /// The remixes of the games read and of `ready` (whose content may be a replay's own); none before the archive is
    /// read.
    fn of(&self, games: &Games, ready: &Ready) -> Vec<BankRemixes> {
        let Some(remixer) = &self.remixer else { return Vec::new() };
        let mut made = self.made.borrow_mut();
        // (A bank held here alone is of a content let go.)
        made.retain(|(bank, _)| Arc::strong_count(bank) > 1);
        let mut make = |ready: &Ready| {
            let Some(sound) = &ready.loaded.sound else { return };
            if !made.iter().any(|(bank, _)| Arc::ptr_eq(bank, &sound.bank)) {
                made.push((sound.bank.clone(), Arc::new(remixer.remix(ready.content().game(), &sound.bank))));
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

/// Whether the setting is on, as its switch shows it: with no archive to play from it is off.
fn is_on(shell: &Shell) -> bool {
    shell.settings.ds_music && shell.remixing.remixer.is_some()
}

pub fn toggle(shell: &mut Shell) {
    set(shell, !is_on(shell));
}

/// Turn the setting on or off. With no archive kept, on asks for the ROM, and is on once there is one.
pub fn set(shell: &mut Shell, on: bool) {
    if on && !shell.remixing.read() {
        return choose(shell);
    }
    shell.settings.ds_music = on;
    shell.save_settings();
    show(shell);
    // The menus' music changes at once.
    if let Some((_, ready)) = shell.ready() {
        let remixes = remixes(shell, &ready);
        shell.sound.set_remixes(remixes);
    }
}

/// The setting as its row shows it.
pub fn show(shell: &Shell) {
    let ui = shell.ui();
    let view = ui.global::<SettingsView>();
    view.set_ds_music(is_on(shell));
    view.set_ds_rom_known(shell.remixing.remixer.is_some() || nettai_files::exists(kept()));
}

/// Ask for the ROM, in the system's dialog.
pub fn choose(shell: &Shell) {
    let kind = shell.ui().global::<SettingsView>().get_ds_rom();
    let chosen = tayne::files::open(Filter { kind: &kind, extensions: &["nds"] });
    let read = async move {
        match chosen.await?.into_iter().next() {
            Some(file) => file.read().await.map(Some),
            None => Ok(None),
        }
    };
    crate::when(read, |app, rom| match rom {
        Ok(Some(rom)) => given(&mut app.shell, &rom),
        Ok(None) => {}
        Err(why) => {
            crate::errors::log("reading the DS game's ROM", &why);
            refuse(&mut app.shell);
        }
    });
}

/// The file the player chose: its sound archive kept and the setting on, if it is the DS game's ROM; else said.
fn given(shell: &mut Shell, rom: &[u8]) {
    let read = nettai_audio::sound_archive(rom).and_then(|archive| Ok((archive, Remixer::new(archive)?)));
    match read {
        Ok((archive, remixer)) => {
            // (Not kept, it plays till the app ends, and is asked for again.)
            if let Err(why) = nettai_files::write(kept(), archive) {
                crate::errors::log("keeping the DS game's sound archive", &why);
            }
            shell.remixing.remixer = Some(remixer);
            set(shell, true);
        }
        Err(why) => {
            crate::errors::log("reading the DS game's ROM", &why);
            refuse(shell);
        }
    }
}

/// Say that the file isn't the DS game's ROM, with the way to choose another ([`answered`]).
fn refuse(shell: &mut Shell) {
    let ui = shell.ui();
    let (title, message) = crate::errors::UserError::NotDsRom.dialog(&ui);
    let errors = ui.global::<nettai_ui::Errors>();
    let buttons = vec![button(&errors.invoke_choose_file(), ButtonKind::Main), button(&errors.invoke_ok(), ButtonKind::Plain)];
    shell.sound.play(Cue::Refused);
    shell.open_dialog(Dialog { tag: DIALOG, title, message, buttons, focus: 0, cancel: 1 }, None, true);
}

/// That dialog's answer.
pub fn answered(shell: &Shell, choice: usize) {
    if choice == 0 {
        choose(shell);
    }
}
