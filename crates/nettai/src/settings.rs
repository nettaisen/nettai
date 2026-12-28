//! The player's settings, kept between runs: a TOML file in the app's data folder (`crate::paths::settings`),
//! written each time one changes and read as the app starts. A setting the file leaves out (or one it can't
//! read) is the app's own default.
//!
//! A screen that remembers something of its own (the builds Practice last used, the rounds last played) keeps
//! it by a key in [`Settings::remembered`], so it adds no field here.

use crate::input::Bindings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most a name is, as the lobby carries it.
pub const NAME_LENGTH: usize = nettai_frontend::lobby::NAME_LENGTH;

/// The UI scales offered, in percent: at 100 the layout's reference window fills the window (docs/app.md §9,
/// "Scaling").
pub const UI_SCALES: [u32; 10] = [50, 60, 70, 80, 90, 100, 125, 150, 175, 200];

/// What the file keeps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The player's name, shown to their opponent.
    pub name: String,
    /// The language, by its code (`ja`); none: the system's.
    pub language: Option<String>,
    /// The game last used: the one the app opens on.
    pub game: Option<String>,
    /// The most the battle's picture is, in multiples of 240 by 160; 0: the largest that fits.
    pub picture_size: u32,
    /// How large the UI is, in percent ([`UI_SCALES`]); a phone's app has no use for it.
    pub ui_scale: u32,
    pub full_screen: bool,
    /// Motion turned down: everything is a cut. None: as the system asks.
    pub reduce_motion: Option<bool>,
    /// An installed app asks nettai's GitHub releases at start whether a newer one is out (kickup).
    pub check_updates: bool,
    /// The graphics enhancements battles are drawn with (`Enhancements`), each on or off; all off, as the game
    /// draws them. Sharp text: the strings in a font at the window's resolution.
    pub sharp_text: bool,
    /// Sharp HUD: the HUD's and the custom screen's frames, words and numbers redrawn at the window's resolution.
    pub sharp_hud: bool,
    /// Smooth motion: what the game moves in whole pixels drawn between them (the background's glide, the gauge's
    /// fill, the banners' squash, the custom screen's slide).
    pub smooth_motion: bool,
    /// Fill the window: the picture as wide and as tall as the window at its multiple, the HUD to its edges.
    pub fill_window: bool,
    /// HD chip art: the chips' pictures as the Legacy Collection has them redrawn, where it does.
    pub hd_chip_art: bool,
    /// Perspective view: the field seen from over its front edge, not from the game's flat view.
    pub perspective: bool,
    /// 0 to 100.
    pub music: u32,
    pub effects: u32,
    /// Netplay's input delay, in frames: the value the lobby starts with (the library's
    /// `NetOptions::input_delay`).
    pub input_delay: u32,
    /// Battles are played on the battle deck (docs/design/battle-deck.md): the cards and the buttons round the picture,
    /// always there. Off, the game's own screens, over the picture.
    pub battle_deck: bool,
    /// The player was asked for a battle style ([`Style`]), as the app does once, the first time it starts.
    #[serde(default = "asked")]
    pub style_chosen: bool,
    /// The custom screen takes the mouse and touch (docs/design/custom-screen-actions.md §5).
    pub custom_pointer: bool,
    /// The folder the player chose the Legacy Collection's install in, where Steam doesn't list it (docs/app.md
    /// §17); none: Steam's alone.
    pub legacy_collection: Option<std::path::PathBuf>,
    /// 5DS-style music: the games' music as Rockman EXE 5 DS would play it (`crate::remix`).
    pub ds_music: bool,
    /// What presses each of the battle's buttons, by the button's name; left out while they are the usual ones.
    #[serde(skip_serializing_if = "Bindings::are_usual")]
    pub bindings: Bindings,
    /// What screens remember, by their own keys (`play.build.<game>`).
    pub remembered: BTreeMap<String, String>,
}

/// (Settings that say nothing of it are a player's who has been playing.)
fn asked() -> bool {
    true
}

/// How battles look, as the first start offers it: what it sets is [`Settings::battle_deck`] and the enhancements,
/// each its own setting after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// The battle deck, with every enhancement and the 5DS-style music.
    Modern,
    /// The game's own screens, enhanced.
    Classic,
    /// The game's own screens, as it draws them.
    Original,
}

impl Style {
    pub const ALL: [Style; 3] = [Style::Modern, Style::Classic, Style::Original];

    pub fn deck(self) -> bool {
        self == Style::Modern
    }

    /// The music is the 5DS-style's.
    pub fn ds_music(self) -> bool {
        self == Style::Modern
    }

    /// `perspective`: the perspective view is offered here.
    pub fn enhancements(self, perspective: bool) -> nettai_frontend::game::Enhancements {
        let on = self != Style::Original;
        nettai_frontend::game::Enhancements { text: on, hud: on, motion: on, fill: on, chips: on, perspective: self == Style::Modern && perspective }
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            name: system_name(),
            language: None,
            game: None,
            picture_size: 0,
            ui_scale: 100,
            full_screen: false,
            reduce_motion: None,
            check_updates: true,
            sharp_text: true,
            sharp_hud: true,
            smooth_motion: true,
            fill_window: true,
            hd_chip_art: true,
            perspective: false,
            music: 80,
            effects: 100,
            input_delay: nettai_frontend::netplay::DEFAULT_INPUT_DELAY,
            battle_deck: true,
            style_chosen: false,
            custom_pointer: false,
            ds_music: false,
            bindings: Bindings::default(),
            legacy_collection: None,
            remembered: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Where the UI's scale is among those offered: the nearest one, whatever the file says.
    pub fn ui_scale_at(&self) -> usize {
        (0..UI_SCALES.len()).min_by_key(|&i| UI_SCALES[i].abs_diff(self.ui_scale)).unwrap_or(0)
    }

    /// The graphics enhancements battles are drawn with.
    pub fn enhancements(&self) -> nettai_frontend::game::Enhancements {
        nettai_frontend::game::Enhancements { text: self.sharp_text, hud: self.sharp_hud, motion: self.smooth_motion, fill: self.fill_window, chips: self.hd_chip_art, perspective: self.perspective }
    }

    pub fn set_enhancements(&mut self, e: nettai_frontend::game::Enhancements) {
        (self.sharp_text, self.sharp_hud, self.smooth_motion, self.fill_window, self.hd_chip_art, self.perspective) = (e.text, e.hud, e.motion, e.fill, e.chips, e.perspective);
    }
}

/// The most the input delay can be set to: the library's.
pub const MAX_INPUT_DELAY: u32 = *nettai_frontend::netplay::INPUT_DELAY.end();

/// Whether the system asks for less motion (its accessibility setting), where that can be asked without a
/// library of its own: macOS's and GNOME's.
pub fn system_reduces_motion() -> bool {
    let said = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if cfg!(target_os = "macos") {
        said("defaults", &["read", "com.apple.universalaccess", "reduceMotion"]).is_some_and(|v| v == "1")
    } else if cfg!(all(unix, not(target_os = "macos"))) {
        said("gsettings", &["get", "org.gnome.desktop.interface", "enable-animations"]).is_some_and(|v| v == "false")
    } else {
        false
    }
}

/// The name a player has before they choose one: their account's on this machine.
fn system_name() -> String {
    let name = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
    clean_name(&name)
}

/// A name as it is kept: no control characters, 16 at most.
pub fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(NAME_LENGTH).collect()
}

impl Settings {
    /// The settings as the file has them (the defaults where it isn't there or doesn't read).
    pub fn load() -> Settings {
        let mut s: Settings = nettai_files::read_to_string(crate::paths::settings()).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        s.name = clean_name(&s.name);
        s.music = s.music.min(100);
        s.effects = s.effects.min(100);
        s.input_delay = s.input_delay.min(MAX_INPUT_DELAY);
        s
    }

    /// Write the settings to the file.
    pub fn save(&self) -> Result<(), String> {
        let path = crate::paths::settings();
        if let Some(dir) = path.parent() {
            nettai_files::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        nettai_files::write(&path, format!("# nettai's settings (docs/app.md §9).\n\n{text}")).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Buttons;
    use tayne::input::Input;

    /// The UI's scale is one of those offered, whatever the file says, and at first the window's fit.
    #[test]
    fn a_ui_scale_is_one_offered() {
        let at = |ui_scale| UI_SCALES[Settings { ui_scale, ..Settings::default() }.ui_scale_at()];
        assert_eq!(UI_SCALES[Settings::default().ui_scale_at()], 100);
        for scale in UI_SCALES {
            assert_eq!(at(scale), scale);
        }
        assert_eq!((at(0), at(130), at(1000)), (50, 125, 200));
    }

    /// Settings read back as written; a file of other keys, or none, is the defaults.
    #[test]
    fn settings_read_back() {
        let mut s = Settings {
            name: "Lan".into(),
            language: Some("ja".into()),
            music: 30,
            full_screen: true,
            input_delay: 2,
            ds_music: true,
            legacy_collection: Some("Steam Library/Legacy Collection Vol. 2".into()),
            ..Settings::default()
        };
        s.remembered.insert("play.build.exe6".into(), "Falzar heat".into());
        s.bindings.add(Buttons::A, Input::key("KeyJ"));
        s.bindings.remove(Buttons::SWITCH_LEFT, 1);
        let text = toml::to_string(&s).unwrap();
        assert_eq!(toml::from_str::<Settings>(&text).unwrap(), s);
        let other: Settings = toml::from_str("music = 40\nunknown = 1\n").unwrap();
        assert_eq!(other, Settings { music: 40, style_chosen: true, ..Settings::default() });
        assert!(!Settings::default().style_chosen, "without a file, the first start asks for a style");
        assert_eq!(Settings::default().input_delay, 4, "the input delay is 4 until the player sets another");
        assert!(!Settings::default().custom_pointer, "the custom screen takes no pointer until the player turns it on");
    }
}
