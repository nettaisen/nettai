//! The pages a battle's menu opens over itself (`ui/screens/battle-pages.slint`): the settings a player may want in
//! a battle, and the controls. The match menu (`crate::screens::play`) and the practice menu
//! (`crate::screens::practice`) each keep a [`Pages`], which hears their controls. The values and what changes them
//! are the Settings screen's (`crate::screens::settings`).

use crate::battle::Battle;
use crate::input::KeyPress;
use crate::screens::settings;
use crate::shell::Shell;
use nettai_ui::{BattlePage, BattlePages, Control};
use slint::ComponentHandle;
use tayne::input::Input;

/// The page a battle's menu shows.
pub struct Pages {
    page: BattlePage,
    /// The page the controls were opened from, which their Back goes to.
    from: BattlePage,
    /// The controls' page changing a binding.
    binding: settings::Binding,
}

impl Default for Pages {
    fn default() -> Pages {
        Pages { page: BattlePage::Menu, from: BattlePage::Menu, binding: Default::default() }
    }
}

impl Pages {
    /// Whether one is over the menu.
    pub fn is_open(&self) -> bool {
        self.page != BattlePage::Menu
    }

    /// The page and its values, told to the UI.
    pub fn show(&self, shell: &Shell) {
        settings::show_values(shell, &self.binding);
        shell.ui().global::<BattlePages>().set_page(self.page);
    }

    fn open(&mut self, shell: &mut Shell, page: BattlePage) {
        let left = std::mem::replace(&mut self.page, page);
        self.binding.stop(shell);
        self.show(shell);
        // (A page is come to on its Back; what opened a page, on what opened it.)
        let to = match (left, page) {
            (BattlePage::Controls, BattlePage::Menu | BattlePage::Settings) => Control::MenuControls,
            (_, BattlePage::Menu) => Control::MenuSettings,
            _ => Control::MenuBack,
        };
        shell.nav.focus(to, 0);
    }

    /// The menu's own page again, for the next time it opens.
    pub fn close(&mut self, shell: &Shell) {
        if self.is_open() {
            self.binding.stop(shell);
            self.page = BattlePage::Menu;
            shell.ui().global::<BattlePages>().set_page(BattlePage::Menu);
        }
    }

    /// Each frame: a menu that closed opens on its own page.
    pub fn frame(&mut self, shell: &Shell) {
        if !shell.battle.as_ref().is_some_and(Battle::menu_open) {
            self.close(shell);
        }
    }

    /// A control pressed: whether it is one of these pages', or opens one.
    pub fn activate(&mut self, shell: &mut Shell, id: Control, index: i32) -> bool {
        match id {
            Control::MenuSettings => self.open(shell, BattlePage::Settings),
            Control::MenuControls => {
                self.from = self.page;
                self.open(shell, BattlePage::Controls);
            }
            Control::MenuBack => {
                let to = if self.page == BattlePage::Controls { self.from } else { BattlePage::Menu };
                self.open(shell, to);
            }
            Control::MenuSetLanguage => settings::pick_language(shell, id),
            Control::MenuSetPicture => settings::pick_picture_size(shell, id),
            Control::MenuSetFullscreen => {
                settings::set_full_screen(shell, !shell.settings.full_screen);
                self.show(shell);
            }
            Control::MenuKeysBinding => settings::pick_binding(shell, id, index),
            Control::MenuReset => self.binding.reset(shell),
            _ if settings::is_enhancement(id) => {
                settings::set_enhancement(shell, id, None);
                self.show(shell);
            }
            _ => return false,
        }
        true
    }

    /// A control stepped by `by`: whether it is one of these pages'.
    pub fn step(&mut self, shell: &mut Shell, id: Control, by: i32) -> bool {
        let (music, effects) = (shell.settings.music as i32, shell.settings.effects as i32);
        match id {
            Control::MenuSetDelay => settings::set_input_delay(shell, shell.settings.input_delay as i32 + by),
            Control::MenuSetMusic => settings::set_levels(shell, music + 5 * by, effects),
            Control::MenuSetEffects => settings::set_levels(shell, music, effects + 5 * by),
            Control::MenuSetLanguage => settings::set_language(shell, crate::lang::step(shell.i18n.code, by)),
            Control::MenuSetPicture => settings::step_picture_size(shell, by),
            Control::MenuSetFullscreen => settings::set_full_screen(shell, by > 0),
            _ if settings::is_enhancement(id) => settings::set_enhancement(shell, id, Some(by > 0)),
            _ => return false,
        }
        self.show(shell);
        true
    }

    /// A choice of a control's: whether it is one of these pages'.
    pub fn choose(&mut self, shell: &mut Shell, id: Control, index: i32, choice: i32) -> bool {
        match id {
            Control::MenuKeysBinding => self.binding.choose(shell, index, choice),
            Control::MenuSetMusic => settings::set_levels(shell, choice, shell.settings.effects as i32),
            Control::MenuSetEffects => settings::set_levels(shell, shell.settings.music as i32, choice),
            Control::MenuSetLanguage => settings::choose_language(shell, choice),
            Control::MenuSetPicture => settings::set_picture_size(shell, choice.max(0) as u32),
            Control::MenuSetFullscreen => settings::set_full_screen(shell, choice == 1),
            _ if settings::is_enhancement(id) => settings::set_enhancement(shell, id, Some(choice == 1)),
            _ => return false,
        }
        self.show(shell);
        true
    }

    /// The focus on a control: a binding asked for is asked no more once it moves.
    pub fn focused(&mut self, shell: &Shell, id: Control, index: i32) {
        self.binding.focused(shell, id, index);
    }

    /// A key pressed: whether a binding asked for took it.
    pub fn key(&mut self, shell: &mut Shell, key: &KeyPress) -> bool {
        self.binding.key(shell, key)
    }

    /// What a pad did: whether a binding asked for took it.
    pub fn bind(&mut self, shell: &mut Shell, meant: &[Input]) -> bool {
        self.binding.pad(shell, meant)
    }
}
