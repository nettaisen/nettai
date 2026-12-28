//! Settings (docs/design/app-ui.md §6): General, Video, Enhancements, Audio, Online, Controls, About, on one scrolling page.
//! Every change is applied and kept at once (`crate::settings`). The About group's SHOW LICENSES opens About in
//! the page's place (`about`), and Back there comes back to the page.
//!
//! The match menu's Settings and Controls pages (`crate::screens::play`) change some of the same in a match: they
//! show them by `SettingsView` too ([`show_values`]), change them by the same functions ([`set_language`] and the
//! rest) and bind the controls by a [`Binding`] of their own.

mod about;

use nettai_ui::Control;
use crate::input::{Action, Acts, Bindings, KeyPress, Scroll, input_name, key_name, pad_input};
use crate::nav::{Direction, Key};
use crate::screens::{Screen, ScreenId};
use crate::settings::{MAX_INPUT_DELAY, UI_SCALES, clean_name};
use crate::shell::Shell;
use crate::sound::Cue;
use nettai_frontend::game::Enhancements;
use anypad::{Axis, Button};
use nettai_ui::{PadInput, SettingsView};
use tayne::input::Input;
use i_slint_backend_winit::winit::keyboard::KeyCode;
use slint::{ComponentHandle, ModelRc, VecModel};

/// Where a font's or a package's row is in About's list (the screenshot pass reads Slint's license).
#[cfg(any(test, feature = "tour"))]
pub(crate) use about::place_of;

/// Each group's first control, and the room over it for what the group has above it (its title; in
/// About the version's row): where the list at the left jumps to.
const GROUPS: [(Control, f32); 7] = [(Control::SetName, 40.0), (Control::SetPicture, 40.0), (Control::SetDeck, 40.0), (Control::SetMusic, 40.0), (Control::SetDelay, 40.0), (Control::SetBinding, 76.0), (Control::SetFolder, 92.0)];

/// The picture sizes offered besides the largest that fits: 1 to 8 times 240 by 160.
const SIZES: u32 = 8;

/// The group a control of the page is in.
fn group_of(id: Control) -> Option<i32> {
    Some(match id {
        Control::SetName | Control::SetLanguage | Control::SetUpdates => 0,
        Control::SetPicture | Control::SetUiScale | Control::SetFullscreen | Control::SetMotion => 1,
        Control::SetDeck | Control::SetText | Control::SetHud | Control::SetSmooth | Control::SetFill | Control::SetChips | Control::SetPerspective | Control::SetDsMusic => 2,
        Control::SetMusic | Control::SetEffects => 3,
        Control::SetDelay => 4,
        Control::SetPointer | Control::SetBinding | Control::SetReset => 5,
        Control::SetFolder | Control::SetAbout => 6,
        _ => return None,
    })
}

/// The graphics enhancement a switch is of: Settings' and the match menu's.
fn enhancement(e: &mut Enhancements, id: Control) -> Option<&mut bool> {
    Some(match id {
        Control::SetText | Control::MenuSetText => &mut e.text,
        Control::SetHud | Control::MenuSetHud => &mut e.hud,
        Control::SetSmooth | Control::MenuSetSmooth => &mut e.motion,
        Control::SetFill | Control::MenuSetFill => &mut e.fill,
        Control::SetChips | Control::MenuSetChips => &mut e.chips,
        Control::SetPerspective | Control::MenuSetPerspective => &mut e.perspective,
        _ => return None,
    })
}

/// Turn the graphics enhancement switch `id` is on or off (none: the other way, as Enter does), as the Settings
/// screen and the match's menu do.
pub fn set_enhancement(shell: &mut Shell, id: Control, on: Option<bool>) {
    let mut e = shell.settings.enhancements();
    if let Some(switch) = enhancement(&mut e, id) {
        *switch = on.unwrap_or(!*switch);
        shell.set_enhancements(e);
    }
}

/// A picture size as the list of sizes says it (1 to [`SIZES`]).
fn size_label(size: u32) -> String {
    format!("{size}× ({} × {})", 240 * size, 160 * size)
}

/// A UI scale as the list of scales says it.
fn scale_label(scale: u32) -> String {
    format!("{scale}%")
}

/// What the settings' controls show of the settings (`SettingsView`), and the bindings as `binding` asks.
pub fn show_values(shell: &Shell, binding: &Binding) {
    let ui = shell.ui();
    let view = ui.global::<SettingsView>();
    let s = &shell.settings;
    view.set_name(s.name.as_str().into());
    view.set_language(crate::lang::name(shell.i18n.code).into());
    view.set_picture_size(if s.picture_size == 0 { Default::default() } else { size_label(s.picture_size).into() });
    view.set_ui_scale(scale_label(UI_SCALES[s.ui_scale_at()]).into());
    view.set_full_screen(s.full_screen);
    view.set_reduce_motion(shell.reduces_motion());
    view.set_check_updates(s.check_updates);
    view.set_sharp_text(s.sharp_text);
    view.set_sharp_hud(s.sharp_hud);
    view.set_smooth_motion(s.smooth_motion);
    view.set_fill_window(s.fill_window);
    view.set_hd_chip_art(s.hd_chip_art);
    view.set_perspective(s.perspective);
    view.set_music(s.music as i32);
    view.set_effects(s.effects as i32);
    view.set_battle_deck(s.battle_deck);
    view.set_custom_pointer(s.custom_pointer);
    crate::remix::show(shell);
    view.set_input_delay(s.input_delay as i32);
    view.set_data_folder(crate::paths::data().display().to_string().into());
    binding.show(shell);
}

/// The language's choices for its select (control `id`), the one shown marked.
pub fn pick_language(shell: &mut Shell, id: Control) {
    let offered = crate::lang::offered(shell.i18n.code);
    let options: Vec<String> = offered.iter().map(|(_, name)| name.to_string()).collect();
    let chosen = offered.iter().position(|(code, _)| *code == shell.i18n.code).unwrap_or(0);
    shell.pick(id, 0, options, chosen);
}

/// The language chosen from [`pick_language`]'s choices.
pub fn choose_language(shell: &mut Shell, choice: i32) {
    if let Some((code, _)) = crate::lang::offered(shell.i18n.code).get(choice.max(0) as usize) {
        set_language(shell, code);
    }
}

pub fn set_language(shell: &mut Shell, code: &'static str) {
    shell.settings.language = Some(code.to_string());
    shell.save_settings();
    shell.set_language(code);
}

/// The picture sizes for their select (control `id`): the largest that fits, then 1 to [`SIZES`] times.
pub fn pick_picture_size(shell: &mut Shell, id: Control) {
    let largest = shell.ui().global::<SettingsView>().get_largest().to_string();
    let options = std::iter::once(largest).chain((1..=SIZES).map(size_label)).collect();
    shell.pick(id, 0, options, shell.settings.picture_size as usize);
}

/// The picture size a step on from the one set, around from the largest to the last.
pub fn step_picture_size(shell: &mut Shell, by: i32) {
    set_picture_size(shell, (shell.settings.picture_size as i32 + by).rem_euclid(SIZES as i32 + 1) as u32);
}

pub fn set_picture_size(shell: &mut Shell, size: u32) {
    shell.settings.picture_size = size.min(SIZES);
    shell.save_settings();
    // (The picture on screen is fitted again at the next frame.)
    if let Some(b) = &mut shell.battle {
        b.stage.surface.stale = true;
    }
}

/// Set the UI's scale to the `at`th of those offered. (The layout is fitted to it after the next frame:
/// `Shell::refit_wanted`.)
fn set_ui_scale(shell: &mut Shell, at: i32) {
    shell.settings.ui_scale = UI_SCALES[at.clamp(0, UI_SCALES.len() as i32 - 1) as usize];
    shell.save_settings();
}

pub fn set_full_screen(shell: &mut Shell, on: bool) {
    shell.settings.full_screen = on;
    shell.save_settings();
    shell.ui().window().set_fullscreen(on);
}

/// The controls' rows (bindings.slint's groups, `SettingsView.acts`' names): what each binds. The hand's chips by number,
/// last, are the number row's and bind nothing.
const ROWS: [Acts; 16] = [
    Acts::WAYS,
    Acts::SWITCH_LEFT,
    Acts::SWITCH_RIGHT,
    Acts::BUILDS,
    Acts::USE_CHIP,
    Acts::BUSTER,
    Acts::OPEN_CUSTOM,
    Acts::MENU,
    Acts::CHOOSE,
    Acts::TAKE_BACK,
    Acts::OK,
    Acts::DETAILS,
    Acts::CROSSES,
    Acts::SPECIAL,
    Acts::RUN,
    Acts::empty(),
];

/// The ways Move asks for, one after another.
const WAYS: [(Acts, Direction); 4] = [(Acts::UP, Direction::Up), (Acts::DOWN, Direction::Down), (Acts::LEFT, Direction::Left), (Acts::RIGHT, Direction::Right)];

/// Which half of a controls' row a cell is: its keys, then a pad's inputs.
fn is_pads(cell: i32) -> bool {
    cell % 2 == 1
}

/// What a cell of the controls binds.
fn asked(cell: i32) -> Acts {
    ROWS[(cell / 2).clamp(0, ROWS.len() as i32 - 1) as usize]
}

/// One thing a cell shows, and takes away as one: an input and what it does; or all four ways of a D-pad or a stick.
struct Shown {
    inputs: Vec<(Acts, Input)>,
}

/// The D-pad's four ways, and each stick's.
fn wholes() -> [Vec<(Acts, Input)>; 3] {
    use tayne::input::{Dir, direction};
    let pads = [Button::DPadUp, Button::DPadDown, Button::DPadLeft, Button::DPadRight];
    let of = |dir| WAYS.into_iter().find(|(_, way)| *way == dir).map(|(act, _)| act).unwrap_or_default();
    let right = |act| match act {
        Acts::UP => (Axis::RightY, Dir::Negative),
        Acts::DOWN => (Axis::RightY, Dir::Positive),
        Acts::LEFT => (Axis::RightX, Dir::Negative),
        _ => (Axis::RightX, Dir::Positive),
    };
    [
        pads.into_iter().filter_map(|button| Some((of(direction(button)?), Input::Button(button)))).collect(),
        WAYS.into_iter().map(|(act, dir)| (act, Input::left_stick(dir))).collect(),
        WAYS.into_iter().map(|(act, _)| (act, right(act))).map(|(act, (axis, dir))| (act, Input::Axis { axis, dir })).collect(),
    ]
}

/// What a cell shows, in order.
fn bound(bindings: &Bindings, cell: i32) -> Vec<Shown> {
    let mut inputs: Vec<(Acts, Input)> = Vec::new();
    for act in asked(cell).iter() {
        inputs.extend(bindings.of(act).iter().filter(|input| input.is_key() != is_pads(cell)).map(|input| (act, input.clone())));
    }
    let mut out = Vec::new();
    if asked(cell) == Acts::WAYS {
        for whole in wholes() {
            if whole.iter().all(|one| inputs.contains(one)) {
                inputs.retain(|one| !whole.contains(one));
                out.push(Shown { inputs: whole });
            }
        }
    }
    out.extend(inputs.into_iter().map(|one| Shown { inputs: vec![one] }));
    out
}

impl Shown {
    /// How a pad's is drawn: a whole one without a way.
    fn drawn(&self) -> PadInput {
        let one = pad_input(&self.inputs[0].1);
        if self.inputs.len() > 1 { PadInput { way: -1, ..one } } else { one }
    }

    fn name(&self, ui: &nettai_ui::AppWindow) -> String {
        let view = ui.global::<SettingsView>();
        match &self.inputs[..] {
            [(_, input)] => input_name(ui, input),
            [(_, Input::Button(_)), ..] => view.invoke_dpad("".into()).trim().into(),
            [(_, input), ..] if *input == Input::left_stick(Direction::Up) => view.invoke_left_stick("".into()).trim().into(),
            _ => view.invoke_right_stick("".into()).trim().into(),
        }
    }
}

/// The list of what a cell of the controls (`index`) has, opened by it: one to add, then each there is, to take away.
/// [`Binding::choose`] hears the choice.
pub fn pick_binding(shell: &mut Shell, id: Control, index: i32) {
    if asked(index).is_empty() {
        return shell.sound.play(Cue::Refused);
    }
    let ui = shell.ui();
    let view = ui.global::<SettingsView>();
    let add = if is_pads(index) { view.get_add_button() } else { view.get_add_key() };
    let mut options = vec![add.to_string()];
    options.extend(bound(&shell.bindings, index).iter().map(|one| view.invoke_remove_binding(one.name(&ui).into()).to_string()));
    let apart = (options.len() > 1).then_some(1);
    shell.pick_menu(id, index, &Key::new(id, index), options, apart);
}

/// The controls' bindings being changed. A cell's list ([`pick_binding`]) adds or takes away: to add, the cell asks, and
/// the next key, or the next button, stick or trigger of a pad, is it; Esc, the other of the two or the focus moving asks
/// no more. Move asks for its four ways in turn, unless a pad's D-pad or stick says them all.
#[derive(Default)]
pub struct Binding {
    /// The cell that asks.
    asking: Option<i32>,
    /// What Move's ways asked for so far are.
    ways: Vec<Input>,
}

impl Binding {
    /// The choice from a cell's list: ask for the one to add, or take one away.
    pub fn choose(&mut self, shell: &mut Shell, index: i32, choice: i32) {
        self.ways.clear();
        if choice <= 0 {
            self.asking = Some(index);
        } else if let Some(one) = bound(&shell.bindings, index).get(choice as usize - 1) {
            let mut bindings = shell.bindings.clone();
            for (act, input) in &one.inputs {
                if let Some(at) = bindings.of(*act).iter().position(|of| of == input) {
                    bindings.remove(*act, at);
                }
            }
            shell.set_bindings(bindings);
        }
        self.show(shell);
    }

    /// Ask no more.
    pub fn stop(&mut self, shell: &Shell) {
        self.ways.clear();
        if self.asking.take().is_some() {
            self.show(shell);
        }
    }

    /// The focus is on a control: another than the cell that asks, and it asks no more.
    pub fn focused(&mut self, shell: &Shell, id: Control, index: i32) {
        if !matches!(id, Control::SetBinding | Control::MenuKeysBinding) || self.asking != Some(index) {
            self.stop(shell);
        }
    }

    /// The bindings back to their defaults.
    pub fn reset(&mut self, shell: &mut Shell) {
        self.asking = None;
        self.ways.clear();
        shell.set_bindings(Bindings::default());
        self.show(shell);
    }

    /// The bindings, as the controls' cells show them.
    pub fn show(&self, shell: &Shell) {
        let ui = shell.ui();
        let view = ui.global::<SettingsView>();
        show_bindings(shell, [shell.keys.held, shell.pad.held(&shell.bindings)]);
        view.set_asking(self.asking.unwrap_or(-1));
        view.set_asking_way(if self.asking.is_some_and(|cell| asked(cell) == Acts::WAYS) { self.ways.len() as i32 } else { -1 });
    }

    /// A key pressed while asking: bound, or, Esc or where a pad's is asked for, the asking given up. False: it isn't
    /// asking.
    pub fn key(&mut self, shell: &mut Shell, key: &KeyPress) -> bool {
        let Some(cell) = self.asking else { return false };
        if key.code == KeyCode::Escape || is_pads(cell) && !key.repeat {
            self.stop(shell);
        } else if !key.repeat {
            self.add(shell, cell, Input::Key(key_name(key.code)));
        }
        true
    }

    /// What a pad did while asking: the first of `meant` is bound, or, where a key is asked for, the asking given up.
    /// (The guide button isn't: it is nettai's menu.) False: it isn't asking.
    pub fn pad(&mut self, shell: &mut Shell, meant: &[Input]) -> bool {
        let Some(cell) = self.asking else { return false };
        if let Some(input) = meant.iter().find(|input| **input != Input::Button(Button::Guide)) {
            match is_pads(cell) {
                true => self.add(shell, cell, input.clone()),
                false => self.stop(shell),
            }
        }
        true
    }

    fn add(&mut self, shell: &mut Shell, cell: i32, input: Input) {
        let mut added = vec![(asked(cell), input.clone())];
        if asked(cell) == Acts::WAYS {
            let whole = wholes().into_iter().find(|whole| self.ways.is_empty() && whole.iter().any(|(_, of)| *of == input));
            if let Some(whole) = whole {
                added = whole;
            } else {
                // (A stick or a D-pad held on from the way before isn't the next one.)
                if !self.ways.contains(&input) {
                    self.ways.push(input);
                    shell.sound.play(Cue::Cursor);
                }
                if self.ways.len() < WAYS.len() {
                    return self.show(shell);
                }
                added = WAYS.into_iter().map(|(act, _)| act).zip(self.ways.drain(..)).collect();
            }
        }
        self.asking = None;
        let mut bindings = shell.bindings.clone();
        for (act, input) in added {
            bindings.add(act, input);
        }
        shell.set_bindings(bindings);
        shell.sound.play(Cue::Pick);
        self.show(shell);
    }
}

/// What the controls' cells show, lit where what they bind is held (`held`: by the keys, by the pads), to see a binding
/// work.
pub fn show_bindings(shell: &Shell, held: [Acts; 2]) {
    let rows = (0..ROWS.len() as i32).map(|row| {
        let act = asked(2 * row);
        let mut keys: Vec<slint::SharedString> = bound(&shell.bindings, 2 * row).iter().map(|one| input_name(&shell.ui(), &one.inputs[0].1).into()).collect();
        if act == Acts::MENU {
            // (Whatever is bound.)
            keys.insert(0, "Esc".into());
        } else if act.is_empty() {
            keys.push("1–0".into());
        }
        let pads: Vec<PadInput> = bound(&shell.bindings, 2 * row + 1).iter().map(Shown::drawn).collect();
        nettai_ui::Binding {
            keys: ModelRc::new(VecModel::from(keys)),
            pads: ModelRc::new(VecModel::from(pads)),
            key_held: held[0].intersects(act),
            pad_held: held[1].intersects(act),
        }
    });
    shell.ui().global::<SettingsView>().set_bindings(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
}

#[derive(Default)]
pub struct Settings {
    /// The controls' bindings being changed.
    binding: Binding,
    /// About, shown in the page's place while it is open.
    about: about::About,
}

impl Settings {

    fn set_reduce_motion(&mut self, shell: &mut Shell, reduce: bool) {
        shell.set_reduce_motion(reduce);
        self.show(shell);
    }

    /// The check for updates on or off: turned on, the games' content is checked now, and the app at its next start
    /// (its loading screen is where it updates: kickup).
    fn set_check_updates(&mut self, shell: &mut Shell, on: bool) {
        shell.settings.check_updates = on;
        shell.save_settings();
        if on {
            shell.games.download(true);
        }
        self.show(shell);
    }

    fn set_battle_deck(&mut self, shell: &mut Shell, on: bool) {
        shell.settings.battle_deck = on;
        shell.save_settings();
        self.show(shell);
    }

    fn set_custom_pointer(&mut self, shell: &mut Shell, on: bool) {
        shell.settings.custom_pointer = on;
        shell.save_settings();
        self.show(shell);
    }

    fn set_enhancement(&mut self, shell: &mut Shell, id: Control, on: Option<bool>) {
        set_enhancement(shell, id, on);
        self.show(shell);
    }

    fn set_levels(&mut self, shell: &mut Shell, music: u32, effects: u32) {
        (shell.settings.music, shell.settings.effects) = (music.min(100), effects.min(100));
        shell.set_sound_levels(shell.settings.music, shell.settings.effects);
        shell.save_settings();
        self.show(shell);
    }
}

impl Screen for Settings {
    fn main(&self) -> Control {
        Control::SetName
    }

    fn show(&mut self, shell: &mut Shell) {
        show_values(shell, &self.binding);
        if self.about.is_open() {
            self.about.show(shell);
        }
    }

    fn hide(&mut self, shell: &mut Shell) {
        self.binding.stop(shell);
        // (Shown again, Settings show their page, the focus on SHOW LICENSES.)
        if self.about.is_open() {
            self.about.close(shell);
        }
    }

    fn activate(&mut self, shell: &mut Shell, id: Control, index: i32) {
        if self.about.is_open() {
            return self.about.activate(shell, id, index);
        }
        match id {
            Control::Group => shell.nav.focus(GROUPS[index.clamp(0, GROUPS.len() as i32 - 1) as usize].0, 0),
            Control::SetLanguage => pick_language(shell, id),
            Control::SetPicture => pick_picture_size(shell, id),
            Control::SetUiScale => shell.pick(id, 0, UI_SCALES.into_iter().map(scale_label).collect(), shell.settings.ui_scale_at()),
            Control::SetFullscreen => {
                set_full_screen(shell, !shell.settings.full_screen);
                self.show(shell);
            }
            Control::SetMotion => self.set_reduce_motion(shell, !shell.reduces_motion()),
            Control::SetUpdates => self.set_check_updates(shell, !shell.settings.check_updates),
            Control::SetDsMusic => crate::remix::toggle(shell),
            Control::SetDeck => self.set_battle_deck(shell, !shell.settings.battle_deck),
            Control::SetPointer => self.set_custom_pointer(shell, !shell.settings.custom_pointer),
            Control::SetText | Control::SetHud | Control::SetSmooth | Control::SetFill | Control::SetChips | Control::SetPerspective => self.set_enhancement(shell, id, None),
            Control::SetBinding => pick_binding(shell, id, index),
            Control::SetReset => self.binding.reset(shell),
            Control::SetFolder => show_folder(&crate::paths::data()),
            Control::SetAbout => self.about.open(shell),
            _ => {}
        }
    }

    fn step(&mut self, shell: &mut Shell, id: Control, _index: i32, by: i32) {
        match id {
            Control::SetLanguage => set_language(shell, crate::lang::step(shell.i18n.code, by)),
            Control::SetPicture => {
                step_picture_size(shell, by);
                self.show(shell);
            }
            Control::SetUiScale => {
                set_ui_scale(shell, shell.settings.ui_scale_at() as i32 + by);
                self.show(shell);
            }
            Control::SetFullscreen => {
                set_full_screen(shell, by > 0);
                self.show(shell);
            }
            Control::SetMotion => self.set_reduce_motion(shell, by > 0),
            Control::SetUpdates => self.set_check_updates(shell, by > 0),
            Control::SetDsMusic => crate::remix::set(shell, by > 0),
            Control::SetDeck => self.set_battle_deck(shell, by < 0),
            Control::SetPointer => self.set_custom_pointer(shell, by > 0),
            Control::SetText | Control::SetHud | Control::SetSmooth | Control::SetFill | Control::SetChips | Control::SetPerspective => self.set_enhancement(shell, id, Some(by > 0)),
            Control::SetMusic => self.set_levels(shell, (shell.settings.music as i32 + 5 * by).clamp(0, 100) as u32, shell.settings.effects),
            Control::SetEffects => {
                self.set_levels(shell, shell.settings.music, (shell.settings.effects as i32 + 5 * by).clamp(0, 100) as u32);
                shell.sound.play(Cue::Cursor);
            }
            Control::SetDelay => {
                shell.settings.input_delay = (shell.settings.input_delay as i32 + by).clamp(0, MAX_INPUT_DELAY as i32) as u32;
                shell.save_settings();
                self.show(shell);
            }
            _ => {}
        }
    }

    fn choose(&mut self, shell: &mut Shell, id: Control, index: i32, choice: i32) {
        match id {
            Control::SetLanguage => choose_language(shell, choice),
            Control::SetBinding => self.binding.choose(shell, index, choice),
            Control::SetPicture => {
                set_picture_size(shell, choice.max(0) as u32);
                self.show(shell);
            }
            Control::SetUiScale => {
                set_ui_scale(shell, choice);
                self.show(shell);
            }
            Control::SetFullscreen => {
                set_full_screen(shell, choice == 1);
                self.show(shell);
            }
            Control::SetMotion => self.set_reduce_motion(shell, choice == 1),
            Control::SetUpdates => self.set_check_updates(shell, choice == 1),
            Control::SetDsMusic => crate::remix::set(shell, choice == 1),
            Control::SetDeck => self.set_battle_deck(shell, choice == 0),
            Control::SetPointer => self.set_custom_pointer(shell, choice == 1),
            Control::SetText | Control::SetHud | Control::SetSmooth | Control::SetFill | Control::SetChips | Control::SetPerspective => self.set_enhancement(shell, id, Some(choice == 1)),
            Control::SetMusic => self.set_levels(shell, choice.clamp(0, 100) as u32, shell.settings.effects),
            Control::SetEffects => self.set_levels(shell, shell.settings.music, choice.clamp(0, 100) as u32),
            _ => {}
        }
    }

    fn edit(&mut self, shell: &mut Shell, id: Control, _index: i32, text: &str, done: bool) {
        if id != Control::SetName {
            return;
        }
        let name = clean_name(text);
        let ui = shell.ui();
        ui.global::<SettingsView>().set_name(name.as_str().into());
        if done {
            shell.set_name(&name);
        }
    }

    fn focused(&mut self, shell: &mut Shell, id: Control, index: i32) {
        if self.about.is_open() {
            return self.about.focused(shell, id, index);
        }
        let ui = shell.ui();
        let view = ui.global::<SettingsView>();
        if id == Control::Group {
            // The list's row under the cursor: its group comes to the page's top.
            view.set_group(index);
            let (first, room) = GROUPS[index.clamp(0, GROUPS.len() as i32 - 1) as usize];
            shell.nav.reveal_at_top(&ui, first, 0, room);
        } else if let Some(group) = group_of(id) {
            view.set_group(group);
        }
        self.binding.focused(shell, id, index);
    }

    fn key(&mut self, shell: &mut Shell, key: &KeyPress) -> bool {
        self.binding.key(shell, key)
    }

    fn scroll(&mut self, shell: &mut Shell, action: Action) -> bool {
        self.about.is_open() && self.about.scroll(shell, action)
    }

    fn scroll_view(&mut self, shell: &mut Shell, by: Scroll) -> Option<bool> {
        self.about.is_open().then(|| self.about.scroll_view(shell, by)).flatten()
    }

    /// Back in About: within it, else to the settings, the focus back on SHOW LICENSES.
    fn back(&mut self, shell: &mut Shell) -> bool {
        if !self.about.is_open() {
            return false;
        }
        if !self.about.back(shell) {
            self.about.close(shell);
            shell.nav.enter(ScreenId::Settings.name(), self.main());
        }
        true
    }

    fn bind(&mut self, shell: &mut Shell, meant: &[Input]) -> bool {
        self.binding.pad(shell, meant)
    }
}

/// Show a folder in the system's file manager.
fn show_folder(path: &std::path::Path) {
    let _ = nettai_files::create_dir_all(path);
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(why) = std::process::Command::new(program).arg(path).spawn() {
        crate::errors::log("showing the data folder", &why);
    }
}
