//! The pages a battle's menu opens over itself (`ui/screens/battle-pages.slint`): the Settings screen's
//! settings, and the controls. The match menu (`crate::screens::play`) and the practice menu
//! (`crate::screens::practice`) each keep a [`Pages`], which hears their controls. The values and what changes them
//! are the Settings screen's (`crate::screens::settings`).

use crate::battle::Battle;
use crate::control::ControlExt;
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
            Control::MenuKeysBinding => settings::pick_binding(shell, id, index),
            Control::MenuReset => self.binding.reset(shell),
            _ if is_setting(id) => {
                settings::activate(shell, id);
                self.show(shell);
            }
            _ => return false,
        }
        true
    }

    /// A control stepped by `by`: whether it is one of these pages'.
    pub fn step(&mut self, shell: &mut Shell, id: Control, by: i32) -> bool {
        let ours = is_setting(id) && settings::step(shell, id, by);
        if ours {
            self.show(shell);
        }
        ours
    }

    /// A choice of a control's: whether it is one of these pages'.
    pub fn choose(&mut self, shell: &mut Shell, id: Control, index: i32, choice: i32) -> bool {
        if id == Control::MenuKeysBinding {
            self.binding.choose(shell, index, choice);
        } else if !is_setting(id) || !settings::choose(shell, id, choice) {
            return false;
        }
        self.show(shell);
        true
    }

    /// A field of these pages' typed in, or done with.
    pub fn edit(&self, shell: &mut Shell, id: Control, text: &str, done: bool) {
        if is_setting(id) {
            settings::edit(shell, id, text, done);
        }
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

/// Whether it is a setting of these pages': it stands for one of the Settings screen's.
fn is_setting(id: Control) -> bool {
    id.off_menu() != id
}
