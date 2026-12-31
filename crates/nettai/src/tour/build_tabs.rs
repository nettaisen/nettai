//! The screenshot pass's steps for the build editor's NaviCust, Patch cards and Auto battle tabs (docs/app.md
//! §13): each tab in the game the pass walks, with pairs a focus move apart, a piece moved, turned, put down,
//! refused and put back, a program placed twice, cards put in and refused, a card's bug (the Patch cards tab's, not
//! the NaviCust's), places filled, a build's problems said on its tabs (two programs over each other, a card of the
//! other version); and the motion probe's bursts of what the tabs move. A tab the game hasn't (auto battle data: EXE6's setup takes none) is passed over: a step names the tab by
//! what it is, and `on_tab` reports a picture taken on another.
//!
//! The walk makes a build of its own (the pass's builds folder, `paths::keep_builds_in`), as a player makes one.

use nettai_ui::Control;
use crate::control::{ControlExt, Part};
use super::{Pair, SETTLE, Step};
use crate::builds::auto::{self, Holds};
use crate::builds::store;
use crate::input::{Action, KeyPress};
use nettai_battle::content::ChipClass;
use crate::screens::ScreenId;
use crate::shell::App;
use nettai_ui::{BuildsView, EditorTab, NavicustView, SheetView};
use i_slint_backend_winit::winit::keyboard::KeyCode;
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
use std::rc::Rc;

type Shot<'a> = &'a dyn Fn(&mut dyn FnMut(u64, Step), &'static str, Pair);

/// The walk is on tab `tab` of the editor; if it isn't, the report says so (as a text the pass counts against the
/// picture).
fn on_tab(tab: EditorTab, name: &'static str) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let view = ui.global::<BuildsView>();
        if app.borrow().shell.screen() != ScreenId::Builds || view.get_shown() != tab {
            ui.global::<nettai_ui::Audit>().invoke_clipped(format!("(the walk isn't on the editor's {name} tab: this picture is of something else)").into());
        }
    })
}

// What the walk does: an action, the focus put on a control, a call of the screen's own module. Each does
// nothing while the pass passes by a tab the game hasn't (`to_tab`).
fn act(action: Action) -> Step {
    Box::new(move |_, app, tour| {
        if !tour.passing.get() {
            app.borrow_mut().act(action);
        }
    })
}
fn focus(id: Control, index: i32) -> Step {
    Box::new(move |_, app, tour| {
        if !tour.passing.get() {
            app.borrow_mut().shell.nav.focus(id, index);
        }
    })
}
fn press(id: Control, index: i32) -> Step {
    Box::new(move |_, app, tour| {
        if tour.passing.get() {
            return;
        }
        let mut app = app.borrow_mut();
        app.shell.nav.focus(id, index);
        app.act(Action::Confirm);
    })
}
fn screen(f: impl Fn(&mut dyn crate::screens::Screen, &mut crate::shell::Shell) + 'static) -> Step {
    Box::new(move |_, app, tour| {
        if !tour.passing.get() {
            app.borrow_mut().with_screen(ScreenId::Builds, &f);
        }
    })
}
/// A key pressed on the editor, as the window's keys reach it (before the menus read it).
fn key(code: KeyCode, text: &'static str) -> Step {
    screen(move |s, shell| {
        s.key(shell, &KeyPress { code, text: Some(text.into()), repeat: false, shift: false });
    })
}

/// Out of whatever of the builds is open, back to Play's builds.
fn leave(app: &mut App) {
    super::builds::leave(app);
}

/// A build of the game's first version, made through Play in an emptied builds folder, and open in the editor.
pub(super) fn open_build(add: &mut dyn FnMut(u64, Step)) {
    add(SETTLE, super::builds::fresh());
    super::builds::make(add, "Tab tour", 0);
    // (Where making it hasn't opened it: Enter in the editor would open a phone's navis.)
    add(SETTLE, Box::new(|_, app, _| {
        let mut app = app.borrow_mut();
        if app.shell.screen() != ScreenId::Builds {
            app.shell.nav.focus(Control::Edit, 0);
            app.act(Action::Confirm);
        }
    }));
}

/// Go to the editor's tab of kind `tab` as a tap on its word in the bar does, the tab found by its word (a tab's place
/// in the bar is its game's: EXE5's PARTY is after NAVI). Not by the focus put on the word and Enter: on a phone the
/// bar is a window on the tabs, a word outside it can't take the focus, and Enter would act on whatever has it. False
/// where the game hasn't the tab, it can't be gone to, or the editor isn't shown.
pub(super) fn go_to_tab(ui: &nettai_ui::AppWindow, app: &Rc<RefCell<App>>, tab: EditorTab) -> bool {
    let view = ui.global::<BuildsView>();
    let word = view.invoke_tab_name(tab);
    let at = view.get_tabs().iter().position(|t| t.text == word && t.enabled);
    let mut app = app.borrow_mut();
    let Some(at) = at.filter(|_| app.shell.screen() == ScreenId::Builds) else { return false };
    app.with_screen(ScreenId::Builds, |s, shell| s.activate(shell, Control::Tab, at as i32));
    true
}

/// The editor's tab of kind `tab` (`go_to_tab`). A tab the game hasn't is passed by: the steps after this do
/// nothing and take no picture, until the next tab is gone to or the walk ends. (Off the editor, the report says so.)
pub(super) fn to_tab(tab: EditorTab) -> Step {
    Box::new(move |ui, app, tour| {
        if app.borrow().shell.screen() != ScreenId::Builds {
            ui.global::<nettai_ui::Audit>().invoke_clipped("(the walk isn't on the editor: it goes to none of its tabs)".into());
        }
        tour.passing.set(!go_to_tab(ui, app, tab));
    })
}

/// The NaviCust's programs, as their cards say them.
fn programs_of(ui: &nettai_ui::AppWindow) -> Vec<nettai_ui::ProgramRow> {
    ui.global::<NavicustView>().get_programs().iter().collect()
}

/// Take in hand the `nth` program of the NaviCust's list (from 0) that `which` picks, as Enter on its row does.
pub(super) fn take(nth: usize, which: fn(&nettai_ui::ProgramRow) -> bool) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let rows = programs_of(ui);
        let Some(at) = rows.iter().enumerate().filter(|(_, r)| which(r)).nth(nth).map(|(i, _)| i) else { return };
        take_row(&mut app.borrow_mut(), at);
    })
}

/// The NaviCust's list's row `at` taken in hand, as Enter on it does: a phone's list is a sheet, which may be shut, so
/// there the row is chosen as Enter on it would be, the sheet or not.
fn take_row(app: &mut App, at: usize) {
    if app.shell.scale.phone {
        app.with_screen(ScreenId::Builds, |s, shell| s.activate(shell, Control::Programs, at as i32));
    } else {
        app.shell.nav.focus(Control::Programs, at as i32);
        app.act(Action::Confirm);
    }
}

/// On a phone, the NaviCust's programs' sheet opened by PROGRAMS, where it is shut and no piece is in hand, so the
/// list's rows are there for the steps after it (a desktop's list is beside the board).
fn programs() -> Step {
    Box::new(|ui, app, tour| {
        let view = ui.global::<NavicustView>();
        let mut app = app.borrow_mut();
        if tour.passing.get() || !app.shell.scale.phone || ui.global::<SheetView>().get_open() == EditorTab::Navicust || view.get_holding() {
            return;
        }
        app.shell.nav.focus(Control::OpenPrograms, 0);
        app.act(Action::Confirm);
    })
}

/// Where the piece in hand may go: off the command line, on the out-of-bounds ring, over another piece, or anywhere
/// on the board itself.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Spot {
    OffTheLine,
    Ring,
    Over,
    Free,
}

/// Put the piece in hand down at the first cell where it would be at `spot` (and, but `Spot::Over`, fit), as the
/// cursor moved there and Enter does: found from what the view shows of the board, whatever the game's shapes.
pub(super) fn put(spot: Spot) -> Step {
    Box::new(move |ui, app, tour| {
        if !tour.passing.get() {
            put_now(ui, app, spot);
        }
    })
}

/// `put`'s work, done at once. (No board shown, the report says so: `Board::shown`.)
fn put_now(ui: &nettai_ui::AppWindow, app: &Rc<RefCell<App>>, spot: Spot) {
    let Some(board) = Board::shown(ui) else { return };
    let view = ui.global::<NavicustView>();
    let (n, command) = (board.n, view.get_command());
    let held: Vec<(i32, i32)> = view.get_held().iter().map(|c| (c.x, c.y)).collect();
    let at = |x: i32, y: i32| board.at(x, y);
    let fits = |gx: i32, gy: i32, ring: bool| -> bool {
        let on: Vec<Option<&nettai_ui::BoardCell>> = held.iter().map(|&(dx, dy)| at(gx + dx, gy + dy)).collect();
        let real = on.iter().all(|c| c.is_some_and(|c| c.kind != nettai_ui::CellKind::None));
        let out = on.iter().flatten().filter(|c| c.kind == nettai_ui::CellKind::Out).count();
        let over = on.iter().flatten().any(|c| c.filled);
        let line = held.iter().any(|&(_, dy)| gy + dy == command);
        real && out < held.len()
            && match spot {
                Spot::OffTheLine => !over && !line && (ring || out == 0),
                Spot::Ring => !over && out > 0,
                Spot::Over => over,
                Spot::Free => !over && out == 0,
            }
    };
    // (Off the command line on the board itself where the piece has the room, else jutting onto the ring.)
    let places = || (0..n).flat_map(|y| (0..n).map(move |x| (x, y))).filter(|&(x, y)| at(x, y).is_some_and(|c| c.kind != nettai_ui::CellKind::None));
    let found = places().find(|&(x, y)| fits(x, y, false)).or_else(|| places().find(|&(x, y)| fits(x, y, true)));
    let Some((gx, gy)) = found else { return };
    let mut app = app.borrow_mut();
    app.shell.nav.focus(Control::Cell, gy * n + gx);
    app.act(Action::Confirm);
}

/// The next pair's second shot may differ in the strip too (the program under the cursor, which a focus move
/// changes), on a desktop: it is the tab's top, above the board, 104 tall and 12 above the board's panel, whose
/// cells start 16 under its header, 44 tall. (A phone has no strip.)
fn strip_may_differ() -> Step {
    Box::new(|ui, app, tour| {
        let app = app.borrow();
        if tour.passing.get() || app.shell.scale.phone {
            return;
        }
        let n = ui.global::<NavicustView>().get_columns();
        let registry = app.shell.nav.registry();
        let registry = registry.borrow();
        // (The board's top, from any of its cells: they are 3 apart.)
        let Some(top) = (0..n * n).find_map(|k| registry.rect(&crate::nav::Key::new(Control::Cell, k)).map(|r| r.y - (k / n) as f32 * (r.h + 3.0))) else { return };
        let bottom = top - 16.0 - 44.0 - 12.0;
        // (`compare` lets a pair differ 12 around what it is given: this stops 13 short of the strip's bottom.)
        tour.may_differ(crate::nav::Rect { x: 0.0, y: bottom - 104.0, w: 10_000.0, h: 104.0 - 13.0 });
    })
}

/// The cursor on the first cell of the board a placed piece covers.
fn on_placed() -> Step {
    Box::new(|ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let cells = ui.global::<NavicustView>().get_cells();
        let Some(at) = cells.iter().position(|c| c.filled) else { return };
        app.borrow_mut().shell.nav.focus(Control::Cell, at as i32);
    })
}

fn plus(r: &nettai_ui::ProgramRow) -> bool {
    r.plus
}
pub(super) fn program(r: &nettai_ui::ProgramRow) -> bool {
    !r.plus
}

/// The NaviCust tab's steps.
fn navicust(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::Navicust));
    // The programs' search: a name typed, the list those it finds; cleared. (On a phone in their sheet, which a
    // program taken shuts.)
    add(SETTLE, programs());
    add(SETTLE, focus(Control::ProgramsSearch, 0));
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::ProgramsSearch, 0, "custom", false)));
    shot(add, "tabs-navicust-search", Pair::None);
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::ProgramsSearch, 0, "", true)));
    add(SETTLE, focus(Control::Programs, 0));
    shot(add, "tabs-navicust", Pair::First);
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
    add(SETTLE, act(Action::Down));
    add(SETTLE, strip_may_differ());
    shot(add, "tabs-navicust-focus", Pair::Second);
    // A program taken in hand (it is on the board's middle, the command line's row), moved a cell and turned a
    // quarter; turned back and put down a row lower, on the command line still.
    add(SETTLE, take(0, program));
    shot(add, "tabs-navicust-held", Pair::None);
    add(SETTLE, act(Action::Right));
    add(SETTLE, key(KeyCode::KeyS, "s"));
    shot(add, "tabs-navicust-turned", Pair::None);
    add(SETTLE, key(KeyCode::KeyA, "a"));
    add(SETTLE, act(Action::Down));
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-navicust-placed", Pair::None);
    // A plus part at the left; another program at the top, off the command line, which brings its bug (purple,
    // with its level).
    add(SETTLE, take(0, plus));
    add(SETTLE, act(Action::Left));
    add(SETTLE, act(Action::Left));
    add(SETTLE, act(Action::Down));
    add(SETTLE, act(Action::Confirm));
    add(SETTLE, take(1, program));
    add(SETTLE, put(Spot::OffTheLine));
    shot(add, "tabs-navicust-bugs", Pair::None);
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
    // A program put over another: refused, and why; put back.
    add(SETTLE, take(2, program));
    add(SETTLE, put(Spot::Over));
    // (Enter again where it is: the focus's move to the cell, told after the first, said nothing of why.)
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-navicust-refused", Pair::None);
    add(SETTLE, act(Action::Back));
    // A plus part on the ring, where the game's board has one (EXE6's: out of bounds, which is no error); a game
    // without one shows the piece in hand, at the board's middle.
    add(SETTLE, take(1, plus));
    add(SETTLE, put(Spot::Ring));
    shot(add, "tabs-navicust-ring", Pair::None);
    // A placed program under the cursor (the hints say Del takes it off), picked up (In hand), and put away into the
    // list with Back (no longer placed). (The piece in hand where it found no ring put away first: with none in
    // hand, Back would leave the editor.)
    add(SETTLE, Box::new(|ui, app, tour| {
        if !tour.passing.get() && ui.global::<NavicustView>().get_holding() {
            app.borrow_mut().act(Action::Back);
        }
    }));
    add(SETTLE, on_placed());
    shot(add, "tabs-navicust-on-piece", Pair::None);
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-navicust-picked-up", Pair::None);
    add(SETTLE, act(Action::Back));
    add(SETTLE, expect(|_, app| (!app.shell.scale.phone && app.shell.nav.focused().is_none_or(|k| k.id != Control::Programs)).then(|| "a piece put away: the cursor isn't on its card".to_string())));
    shot(add, "tabs-navicust-put-away", Pair::None);
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
    // A placed program's row under the cursor (its hints: Enter takes another copy, Del takes the last one off), and
    // Enter: a second copy in hand, put down where it fits. Two copies on the board, which the row counts. (A plus
    // part's, a small piece that finds room: one is placed first where none is.)
    add(SETTLE, Box::new(|ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let rows = programs_of(ui);
        if rows.iter().any(|r| r.plus && r.state == nettai_ui::ProgramState::Placed) {
            return;
        }
        let Some(at) = rows.iter().position(|r| r.plus) else { return };
        take_row(&mut app.borrow_mut(), at);
        put_now(ui, app, Spot::Free);
    }));
    add(SETTLE, programs());
    add(SETTLE, row(|r| r.plus && r.state == nettai_ui::ProgramState::Placed));
    shot(add, "tabs-navicust-row-placed", Pair::None);
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-navicust-row-taken", Pair::None);
    add(SETTLE, put(Spot::Free));
    add(SETTLE, programs());
    add(SETTLE, row(|r| r.copies > 1));
    shot(add, "tabs-navicust-twice", Pair::None);
    add(SETTLE, expect(|ui, _| {
        let rows = programs_of(ui);
        (!rows.iter().any(|r| r.copies == 2)).then(|| "Enter on a placed program's row, and the copy put down: no program has two copies on the board".to_string())
    }));
    // Del on the row: its last copy off the board.
    add(SETTLE, act(Action::Delete));
    shot(add, "tabs-navicust-row-taken-off", Pair::None);
}

/// The NaviCust's board by the mouse's clicks (docs/app.md §8; the user: "dragging navicust piece is confusing because
/// usually it's click to drop"): the first placed piece clicked up and carried over the list, shot there (the remove
/// look: the piece faded on the board, the list washed under CLICK TO PUT AWAY), and a click on the list puts it away
/// (a program fewer on the board); the next clicked up, carried off the board elsewhere (the effects' panel), shot
/// there, and a click there puts it back where it was (the board as it was). A desktop's: a touch has no hover.
fn carries(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::Navicust));
    let kept: Rc<RefCell<(i32, Vec<(i32, i32)>)>> = Rc::default();
    let keep = |kept: &Rc<RefCell<(i32, Vec<(i32, i32)>)>>| -> Step {
        let kept = kept.clone();
        Box::new(move |ui, _, _| *kept.borrow_mut() = (ui.global::<NavicustView>().get_placed(), Board::of(ui).filled()))
    };
    let first = |b: &Board| b.filled().first().map(|&(x, y)| Point::Cell(x as f32, y as f32));
    add(SETTLE, keep(&kept));
    add(SETTLE, mouse_on(first, true));
    add(SETTLE, mouse_on(|_| Some(Point::Row(1)), false));
    add(SETTLE, expect(|ui, _| {
        let view = ui.global::<NavicustView>();
        (!view.get_holding() || !view.get_over_list()).then(|| format!("a placed piece clicked up and carried over the list: in hand {}, the list's remove look {}", view.get_holding(), view.get_over_list()))
    }));
    shot(add, "tabs-navicust-over-list", Pair::None);
    add(SETTLE, mouse_on(|_| Some(Point::Row(1)), true));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let view = ui.global::<NavicustView>();
        let (placed, before) = (view.get_placed(), was.borrow().0);
        (view.get_holding() || view.get_over_list() || placed + 1 != before).then(|| format!("a click on the list with a piece in hand: {placed} programs placed (were {before}), in hand {}", view.get_holding()))
    }));
    shot(add, "tabs-navicust-clicked-away", Pair::None);
    add(SETTLE, keep(&kept));
    add(SETTLE, mouse_on(first, true));
    add(SETTLE, mouse_on(|_| Some(Point::Off), false));
    shot(add, "tabs-navicust-carried-off", Pair::None);
    add(SETTLE, mouse_on(|_| Some(Point::Off), true));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let view = ui.global::<NavicustView>();
        let was = was.borrow();
        let filled = Board::of(ui).filled();
        (view.get_holding() || view.get_placed() != was.0 || filled != was.1).then(|| format!("a click off the board and the list with a piece in hand: in hand {}, {} placed (were {}), the board's cells {}", view.get_holding(), view.get_placed(), was.0, if filled == was.1 { "as they were" } else { "changed" }))
    }));
    shot(add, "tabs-navicust-put-back", Pair::None);
}

/// The pointer as the window has it, now, at the point `place` finds on the board as the view shows it (or any
/// point it names): the left button pressed and let go there (`click`), else the pointer moved there.
fn mouse_on(place: fn(&Board) -> Option<Point>, click: bool) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(board) = Board::shown(ui) else { return };
        let Some(position) = place(&board).and_then(|p| locate(ui, app, p)) else {
            tour.key_wrong("the pointer on the NaviCust: no place for it (no piece on the board?)".to_string());
            return;
        };
        use slint::platform::{PointerEventButton as Button, WindowEvent as W};
        let events = if click { vec![W::PointerPressed { position, button: Button::Left }, W::PointerReleased { position, button: Button::Left }] } else { vec![W::PointerMoved { position }] };
        for event in events {
            ui.window().dispatch_event(event);
        }
    })
}

/// A patch card that brings a bug, put in as Enter on its library row does, where the build's cards bring none yet:
/// the first of the library's cards the build can take that brings one (by what the cards add up to: Together's
/// bugs, the build's without its NaviCust). One tried that brings none is taken out again. Its number is kept in
/// `put`, for `on_bug_card`.
fn bug_card(put: Rc<RefCell<Option<slint::SharedString>>>) -> Step {
    use nettai_ui::PatchCardsView;
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let view = ui.global::<PatchCardsView>();
        if view.get_bugs().row_count() != 0 {
            return;
        }
        let rows: Vec<nettai_ui::PatchCardRow> = view.get_rows().iter().collect();
        let mut app = app.borrow_mut();
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| !r.refused && r.note.is_empty()) {
            app.shell.nav.focus(Control::LibRows, i as i32);
            app.act(Action::Confirm);
            if view.get_bugs().row_count() != 0 {
                *put.borrow_mut() = Some(row.number.clone());
                return;
            }
            app.act(Action::Confirm);
        }
        tour.key_wrong("no card of the library that the build can take brings a bug".into());
    })
}

/// The cursor on the build's card `bug_card` put in.
fn on_bug_card(put: Rc<RefCell<Option<slint::SharedString>>>) -> Step {
    use nettai_ui::PatchCardsView;
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let cards = ui.global::<PatchCardsView>().get_installed();
        let Some(at) = cards.iter().position(|c| c.there && Some(&c.number) == put.borrow().as_ref()) else { return };
        app.borrow_mut().shell.nav.focus(Control::Card, at as i32);
    })
}

/// The bugs a build's patch cards bring are the Patch cards tab's (each card's bug lines, and Together's) and not
/// the NaviCust tab's, whose bugs are the NaviCust's own.
fn card_bugs(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, library());
    let put = Rc::new(RefCell::new(None));
    add(SETTLE, bug_card(put.clone()));
    add(SETTLE, out_of_library());
    add(SETTLE, on_bug_card(put));
    shot(add, "tabs-cards-bug", Pair::None);
    add(90, on_tab(EditorTab::PatchCards, "Patch cards"));
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, focus(Control::Programs, 0));
    shot(add, "tabs-navicust-card-bug", Pair::None);
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
}

/// The cursor on the first row of the NaviCust's list that `which` picks.
fn row(which: fn(&nettai_ui::ProgramRow) -> bool) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let rows = programs_of(ui);
        let Some(at) = rows.iter().position(which) else { return };
        app.borrow_mut().shell.nav.focus(Control::Programs, at as i32);
    })
}

/// Where one of the motion probe's pointer events is: a cell of the NaviCust's drawn grid (by its column and row; a
/// fraction is between cells), a row of its list, off the board and the list (the effects' panel), or where the
/// piece in hand would fit nearest the board's middle (found when the event is due); or any control, by its key.
#[derive(Clone, Copy, Debug)]
enum Point {
    Cell(f32, f32),
    Row(i32),
    Off,
    Fit,
    Control(Control, i32),
    /// A control's middle, so far down from it (up, below 0).
    Below(Control, i32, f32),
    /// A list's (or a page's) view, so far down from its middle (up, below 0): wherever it is scrolled to.
    Middle(Control, f32),
    /// The first auto battle place shown that holds a chip.
    Filled,
}

/// One of the probe's pointer events: the left button pressed or let go, the pointer moved (no button held unless
/// one is), a right click, the wheel (its delta), or a key pressed and let go as the window's keys come.
#[derive(Clone, Copy, Debug)]
enum Ev {
    Press(Point),
    Release(Point),
    Move(Point),
    Right(Point),
    Wheel(Point, f32),
    Key(KeyCode),
}

/// The NaviCust's board as the view shows it, for a pointer script to find its pieces on.
struct Board {
    n: i32,
    cells: Vec<nettai_ui::BoardCell>,
}

impl Board {
    /// The board as the view shows it, or one of no cells where the view shows none: its cells are emptied while the
    /// NaviCust tab isn't the one shown (its columns kept), and nothing is read past them.
    fn of(ui: &nettai_ui::AppWindow) -> Board {
        let view = ui.global::<NavicustView>();
        let (n, cells): (i32, Vec<nettai_ui::BoardCell>) = (view.get_columns(), view.get_cells().iter().collect());
        match n > 0 && cells.len() >= (n * n) as usize {
            true => Board { n, cells },
            false => Board { n: 0, cells: Vec::new() },
        }
    }

    /// The board as the view shows it, for a step that acts on it: none where the editor shows another tab (the view's
    /// board is the NaviCust's as it was last shown) or the view has no board (none until the tab is first shown).
    /// The report says so, as `on_tab` says of a picture of another tab.
    fn shown(ui: &nettai_ui::AppWindow) -> Option<Board> {
        let board = Board::of(ui);
        if ui.global::<BuildsView>().get_shown() != EditorTab::Navicust || board.n == 0 {
            ui.global::<nettai_ui::Audit>().invoke_clipped("(the walk isn't on the editor's NaviCust tab: there is no board to act on)".into());
            return None;
        }
        Some(board)
    }

    fn at(&self, x: i32, y: i32) -> Option<&nettai_ui::BoardCell> {
        ((0..self.n).contains(&x) && (0..self.n).contains(&y)).then(|| &self.cells[(y * self.n + x) as usize])
    }

    /// The placed cells, in reading order.
    fn filled(&self) -> Vec<(i32, i32)> {
        (0..self.n * self.n).filter(|&i| self.cells[i as usize].filled).map(|i| (i % self.n, i / self.n)).collect()
    }

    /// A piece: the filled cells of one color joined to `start`.
    fn piece_of(&self, start: (i32, i32)) -> Vec<(i32, i32)> {
        let tone = self.at(start.0, start.1).map(|c| c.tone);
        let mut piece = vec![start];
        let mut i = 0;
        while i < piece.len() {
            let (x, y) = piece[i];
            for next in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
                if self.at(next.0, next.1).is_some_and(|c| c.filled && Some(c.tone) == tone) && !piece.contains(&next) {
                    piece.push(next);
                }
            }
            i += 1;
        }
        piece
    }

    /// The first piece wholly on the board that has the room `ks` cells on one way, each: a cell of it, and the way.
    fn movable(&self, ks: &[i32]) -> Option<((i32, i32), (i32, i32))> {
        let board = |x: i32, y: i32| self.at(x, y).is_some_and(|c| c.kind == nettai_ui::CellKind::Board);
        self.filled().into_iter().find_map(|start| {
            let piece = self.piece_of(start);
            let room = |(dx, dy): (i32, i32), k: i32| piece.iter().all(|&(x, y)| board(x + k * dx, y + k * dy) && self.at(x + k * dx, y + k * dy).is_some_and(|c| !c.filled || piece.contains(&(x + k * dx, y + k * dy))));
            let way = [(-1, 0), (1, 0), (0, 1), (0, -1)].into_iter().find(|&way| ks.iter().all(|&k| room(way, k)))?;
            piece.iter().all(|&(x, y)| board(x, y)).then_some((start, way))
        })
    }
}

/// `(x, y)` gone `k` cells `way`, as a point.
fn cell_on((x, y): (i32, i32), (dx, dy): (i32, i32), k: f32) -> Point {
    Point::Cell(x as f32 + k * dx as f32, y as f32 + k * dy as f32)
}

/// Where the piece in hand fits nearest the drawn grid's middle (over no other, on the board, or jutting onto EXE6's
/// ring, which is no error): the cell it would be held by.
fn fit(ui: &nettai_ui::AppWindow) -> Option<(i32, i32)> {
    let board = Board::of(ui);
    let held: Vec<(i32, i32)> = ui.global::<NavicustView>().get_held().iter().map(|c| (c.x, c.y)).collect();
    let mid = board.n / 2;
    let on = |gx: i32, gy: i32, kind: nettai_ui::CellKind| held.iter().any(|&(dx, dy)| board.at(gx + dx, gy + dy).is_some_and(|c| c.kind == kind));
    let fits = |gx: i32, gy: i32| on(gx, gy, nettai_ui::CellKind::Board) && held.iter().all(|&(dx, dy)| board.at(gx + dx, gy + dy).is_some_and(|c| c.kind != nettai_ui::CellKind::None && !c.filled));
    (0..board.n).flat_map(|y| (0..board.n).map(move |x| (x, y))).filter(|&(x, y)| fits(x, y)).min_by_key(|&(x, y)| (x - mid).abs() + (y - mid).abs())
}

/// Where `point` is in the window, from where the view lays its controls out.
fn locate(ui: &nettai_ui::AppWindow, app: &Rc<RefCell<App>>, point: Point) -> Option<slint::LogicalPosition> {
    if let Point::Fit = point {
        let (x, y) = fit(ui)?;
        return locate(ui, app, Point::Cell(x as f32, y as f32));
    }
    let registry = app.borrow().shell.nav.registry();
    let registry = registry.borrow();
    let rect = |id: Control, i: i32| registry.rect(&crate::nav::Key::new(id, i));
    match point {
        Point::Cell(x, y) => {
            let n = Board::of(ui).n;
            // (Two cells side by side give the grid's pitch: EXE6's corners are no cells.)
            let (i, a, b) = (0..n * n).filter(|i| i % n + 1 < n).find_map(|i| Some((i, rect(Control::Cell, i)?, rect(Control::Cell, i + 1)?)))?;
            let pitch = b.x - a.x;
            let (x0, y0) = (a.x - (i % n) as f32 * pitch, a.y - (i / n) as f32 * pitch);
            Some(slint::LogicalPosition::new(x0 + x * pitch + a.w / 2.0, y0 + y * pitch + a.h / 2.0))
        }
        Point::Row(r) => rect(Control::Programs, r).map(|r| slint::LogicalPosition::new(r.x + r.w / 2.0, r.y + r.h / 2.0)),
        // (Each box 22 wide, from 98 in, their middle 18 over the card's foot: navicust.slint's ProgramCardView.)
        Point::Off => rect(Control::Programs, 0).map(|r| slint::LogicalPosition::new(r.x - 40.0, r.y + if app.borrow().shell.scale.handheld() { 200.0 } else { 400.0 })),
        Point::Control(id, i) => rect(id, i).filter(|r| r.h > 0.0).map(|r| slint::LogicalPosition::new(r.x + r.w / 2.0, r.y + r.h / 2.0)),
        Point::Below(id, i, dy) => rect(id, i).filter(|r| r.h > 0.0).map(|r| slint::LogicalPosition::new(r.x + r.w / 2.0, r.y + r.h / 2.0 + dy)),
        Point::Middle(id, dy) => registry.view(id).filter(|r| r.h > 0.0).map(|r| slint::LogicalPosition::new(r.x + r.w / 2.0, r.y + r.h / 2.0 + dy)),
        Point::Filled => ui
            .global::<nettai_ui::AutoBattleView>()
            .get_boxes()
            .iter()
            .filter(|l| l.there)
            .find_map(|l| rect(Control::PlacesPlace, l.place).filter(|r| r.h > 0.0 && registry.view(Control::PlacesPage).is_none_or(|v| r.y >= v.y && r.bottom() <= v.bottom())))
            .map(|r| slint::LogicalPosition::new(r.x + r.w / 2.0, r.y + r.h / 2.0)),
        Point::Fit => None,
    }
}

/// The pointer events `script` makes of the board as it is, each at its time (ms after the step), as the window's:
/// as Replays' bar is dragged.
fn pointer(script: impl Fn(&Board, &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> + 'static) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(events) = script(&Board::of(ui), ui) else {
            eprintln!("tour: the NaviCust's board has no piece for this burst's pointer");
            return;
        };
        for (ms, ev) in events {
            let (ui, app) = (ui.as_weak(), app.clone());
            slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
                let Some(ui) = ui.upgrade() else { return };
                use slint::platform::{PointerEventButton as Button, WindowEvent as W};
                let point = match ev {
                    Ev::Key(code) => {
                        let mut app = app.borrow_mut();
                        app.key_of(code, true, None, false);
                        app.key_of(code, false, None, false);
                        return;
                    }
                    Ev::Press(p) | Ev::Release(p) | Ev::Move(p) | Ev::Right(p) | Ev::Wheel(p, _) => p,
                };
                let Some(position) = locate(&ui, &app, point) else {
                    eprintln!("tour: no place in the window for the pointer at {point:?}");
                    return;
                };
                let events = match ev {
                    Ev::Press(_) => vec![W::PointerPressed { position, button: Button::Left }],
                    Ev::Release(_) => vec![W::PointerReleased { position, button: Button::Left }],
                    Ev::Move(_) => vec![W::PointerMoved { position }],
                    Ev::Right(_) => vec![W::PointerPressed { position, button: Button::Right }, W::PointerReleased { position, button: Button::Right }],
                    Ev::Wheel(_, delta_y) => vec![W::PointerScrolled { position, delta_x: 0.0, delta_y }],
                    Ev::Key(_) => Vec::new(),
                };
                for event in events {
                    ui.window().dispatch_event(event);
                }
            });
        }
    })
}

/// A left click on control `id`'s `index`, then key `code` 300 ms on, as the window has them.
fn click_then(id: Control, index: i32, code: KeyCode) -> Step {
    let at = Point::Control(id, index);
    pointer(move |_, _| Some(vec![(0, Ev::Press(at)), (40, Ev::Release(at)), (300, Ev::Key(code))]))
}

/// A right click on the first placed piece of the board.
fn right_piece(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let (x, y) = *b.filled().first()?;
    Some(vec![(0, Ev::Right(Point::Cell(x as f32, y as f32)))])
}

/// A right click on the first placed program's row.
fn right_row(_: &Board, ui: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let rows = programs_of(ui);
    let row = rows.iter().take(12).position(|r| r.state == nettai_ui::ProgramState::Placed)? as i32;
    Some(vec![(0, Ev::Right(Point::Row(row)))])
}

/// A placed piece pressed (it is taken up as the button goes down), moved two cells with the button held (it stays:
/// the held button carries nothing), let go there (it comes under the pointer), and clicked down there.
fn press_move(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let (s, way) = b.movable(&[2])?;
    Some(vec![
        (0, Ev::Press(cell_on(s, way, 0.0))),
        (150, Ev::Move(cell_on(s, way, 0.5))),
        (200, Ev::Move(cell_on(s, way, 1.0))),
        (350, Ev::Move(cell_on(s, way, 1.5))),
        (400, Ev::Move(cell_on(s, way, 2.0))),
        (550, Ev::Release(cell_on(s, way, 2.0))),
        (700, Ev::Press(cell_on(s, way, 2.0))),
        (750, Ev::Release(cell_on(s, way, 2.0))),
    ])
}

/// A placed piece clicked (taken up), the pointer moved two cells with no button held, a key moving it a cell
/// across, the pointer moved back a cell (the piece comes back under it), and a click putting it down there.
fn click_move(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let (s, way) = b.movable(&[1, 2])?;
    let key = if way.0 != 0 { if s.1 > 1 { KeyCode::ArrowUp } else { KeyCode::ArrowDown } } else if s.0 > 1 { KeyCode::ArrowLeft } else { KeyCode::ArrowRight };
    Some(vec![
        (0, Ev::Press(cell_on(s, way, 0.0))),
        (50, Ev::Release(cell_on(s, way, 0.0))),
        (200, Ev::Move(cell_on(s, way, 0.5))),
        (300, Ev::Move(cell_on(s, way, 1.0))),
        (420, Ev::Move(cell_on(s, way, 1.5))),
        (520, Ev::Move(cell_on(s, way, 2.0))),
        (680, Ev::Key(key)),
        (850, Ev::Move(cell_on(s, way, 1.0))),
        (1000, Ev::Press(cell_on(s, way, 1.0))),
        (1050, Ev::Release(cell_on(s, way, 1.0))),
    ])
}

/// A program's row clicked (the first not placed): a new copy in hand, carried onto the board with no button held,
/// and clicked down where it fits.
fn row_click(_: &Board, ui: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    click_out(ui, |r| r.state == nettai_ui::ProgramState::None && !r.plus)
}

/// A placed program's row clicked (the first placed): a new copy of it carried onto the board and clicked down where
/// it fits, the copy on the board staying where it is.
fn placed_row_click(_: &Board, ui: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    click_out(ui, |r| r.state == nettai_ui::ProgramState::Placed)
}

/// The first of the list's first rows that `which` picks clicked, the copy carried onto the board, and clicked down
/// where it fits.
fn click_out(ui: &nettai_ui::AppWindow, which: fn(&nettai_ui::ProgramRow) -> bool) -> Option<Vec<(u64, Ev)>> {
    let rows = programs_of(ui);
    let row = rows.iter().take(12).position(which)? as i32;
    let mid = Board::of(ui).n as f32 / 2.0 - 0.5;
    Some(vec![
        (0, Ev::Press(Point::Row(row))),
        (50, Ev::Release(Point::Row(row))),
        (150, Ev::Move(Point::Cell(mid + 2.0, mid))),
        (300, Ev::Move(Point::Fit)),
        (450, Ev::Press(Point::Fit)),
        (500, Ev::Release(Point::Fit)),
    ])
}

/// A placed piece clicked up, carried onto another and clicked there: it shakes and stays in hand; then a click off
/// the board puts it back where it was.
fn click_refused(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let (s, _) = b.movable(&[])?;
    let piece = b.piece_of(s);
    let other = b.filled().into_iter().find(|c| !piece.contains(c))?;
    let at = cell_on(s, (0, 0), 0.0);
    let mid = Point::Cell((s.0 + other.0) as f32 / 2.0, (s.1 + other.1) as f32 / 2.0);
    let to = Point::Cell(other.0 as f32, other.1 as f32);
    Some(vec![
        (0, Ev::Press(at)),
        (50, Ev::Release(at)),
        (120, Ev::Move(mid)),
        (240, Ev::Move(to)),
        (360, Ev::Press(to)),
        (410, Ev::Release(to)),
        (700, Ev::Move(Point::Off)),
        (800, Ev::Press(Point::Off)),
        (850, Ev::Release(Point::Off)),
    ])
}

/// A placed piece clicked up, carried toward the middle and right-clicked: put away into the list (off the board).
fn click_right(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let s = *b.filled().first()?;
    let at = cell_on(s, (0, 0), 0.0);
    let mid = Point::Cell(b.n as f32 / 2.0 - 0.5, b.n as f32 / 2.0 - 0.5);
    Some(vec![(0, Ev::Press(at)), (50, Ev::Release(at)), (150, Ev::Move(mid)), (300, Ev::Right(mid))])
}

/// A placed piece clicked up, carried off the board (the effects' panel) and clicked there: back where it was.
fn click_off(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let s = *b.filled().first()?;
    let at = cell_on(s, (0, 0), 0.0);
    Some(vec![(0, Ev::Press(at)), (50, Ev::Release(at)), (150, Ev::Move(Point::Cell(b.n as f32, s.1 as f32))), (300, Ev::Move(Point::Off)), (450, Ev::Press(Point::Off)), (500, Ev::Release(Point::Off))])
}

/// A placed piece clicked up, carried over the list (the list's remove look fades in, the piece fades back) and
/// clicked there: put away into the list.
fn click_list(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let s = *b.filled().first()?;
    let at = cell_on(s, (0, 0), 0.0);
    Some(vec![(0, Ev::Press(at)), (50, Ev::Release(at)), (150, Ev::Move(Point::Row(2))), (250, Ev::Move(Point::Row(1))), (450, Ev::Press(Point::Row(1))), (500, Ev::Release(Point::Row(1)))])
}

/// A placed piece clicked (taken up), turned twice by the wheel's notches, and right-clicked: put away.
fn click_wheel_right(b: &Board, _: &nettai_ui::AppWindow) -> Option<Vec<(u64, Ev)>> {
    let s = *b.filled().first()?;
    let at = cell_on(s, (0, 0), 0.0);
    Some(vec![(0, Ev::Press(at)), (50, Ev::Release(at)), (200, Ev::Wheel(at, -60.0)), (400, Ev::Wheel(at, -60.0)), (650, Ev::Right(at))])
}

/// Into the library from the build's cards (on a phone, its sheet), if the cursor isn't there; and back out.
pub(super) fn library() -> Step {
    Box::new(|_, app, tour| {
        if tour.passing.get() {
            return;
        }
        let mut app = app.borrow_mut();
        if !in_library(&app) {
            app.act(Action::Confirm);
        }
    })
}
pub(super) fn out_of_library() -> Step {
    Box::new(|_, app, tour| {
        if tour.passing.get() {
            return;
        }
        let mut app = app.borrow_mut();
        if in_library(&app) {
            app.act(Action::Back);
        }
    })
}
fn in_library(app: &App) -> bool {
    app.shell.nav.is_open(Part::Lib) || app.shell.nav.focused().is_some_and(|k| k.id.part() == Some(Part::Lib))
}

/// The Patch cards tab's steps.
fn patch_cards(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, focus(Control::Card, 0));
    shot(add, "tabs-cards", Pair::None);
    add(90, on_tab(EditorTab::PatchCards, "Patch cards"));
    // The library, its controls a focus move apart; three cards put in, the cursor staying in the library.
    add(SETTLE, library());
    shot(add, "tabs-cards-library", Pair::None);
    add(SETTLE, focus(Control::LibSearch, 0));
    shot(add, "tabs-cards-search", Pair::First);
    add(SETTLE, act(Action::Right));
    shot(add, "tabs-cards-search-focus", Pair::Second);
    // The library scrolled down, then a search typed: what it finds is shown from its top; the search cleared.
    add(SETTLE, focus(Control::LibRows, 40));
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::LibSearch, 0, "e", false)));
    shot(add, "tabs-cards-search-top", Pair::None);
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::LibSearch, 0, "", true)));
    for row in 0..3 {
        add(SETTLE, focus(Control::LibRows, row));
        add(SETTLE, act(Action::Confirm));
    }
    shot(add, "tabs-cards-put", Pair::None);
    // The cursor on a card that is in (its hint: Remove), and Enter taking it out from there; put back in.
    add(SETTLE, focus(Control::LibRows, 2));
    shot(add, "tabs-cards-on-installed", Pair::None);
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-cards-taken-out", Pair::None);
    add(SETTLE, act(Action::Confirm));
    // The library by MB (in a game with slots, by slot), the most first: a card the MB left can't take, refused
    // and why; in a game with slots, a card put in its slot in place of the one there.
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 2)));
    add(SETTLE, press(Control::LibDirection, 0));
    add(SETTLE, focus(Control::LibRows, 0));
    shot(add, "tabs-cards-sorted", Pair::None);
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-cards-refused", Pair::None);
    // A card of the build's under the cursor, moved up, taken out.
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::Card, 1));
    shot(add, "tabs-cards-installed", Pair::None);
    add(90, on_tab(EditorTab::PatchCards, "Patch cards"));
    add(SETTLE, key(KeyCode::BracketLeft, "["));
    shot(add, "tabs-cards-moved", Pair::None);
    add(SETTLE, act(Action::Delete));
    shot(add, "tabs-cards-removed", Pair::None);
    // The sort's list.
    add(SETTLE, library());
    add(SETTLE, press(Control::LibSort, 0));
    shot(add, "tabs-cards-sort", Pair::None);
    add(SETTLE, act(Action::Back));
    add(SETTLE, out_of_library());
}

/// The Auto battle tab's steps (a game whose setup takes no auto battle data has no such tab: they show what
/// `on_tab` reports).
fn auto_battle(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::AutoBattle));
    add(SETTLE, focus(Control::PlacesPlace, 0));
    shot(add, "tabs-auto", Pair::First);
    add(90, on_tab(EditorTab::AutoBattle, "Auto battle"));
    add(SETTLE, act(Action::Down));
    shot(add, "tabs-auto-focus", Pair::Second);
    // Three places filled from the library, the cursor going on to the next each time; a place emptied.
    add(SETTLE, focus(Control::PlacesPlace, 0));
    for row in 0..3 {
        add(SETTLE, library());
        add(SETTLE, focus(Control::LibRows, row * 4));
        add(SETTLE, act(Action::Confirm));
    }
    shot(add, "tabs-auto-filled", Pair::None);
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 1));
    shot(add, "tabs-auto-library", Pair::None);
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::PlacesPlace, 1));
    add(SETTLE, act(Action::Delete));
    shot(add, "tabs-auto-emptied", Pair::None);
    // The places further down: the page scrolled to the last list.
    add(SETTLE, focus(Control::PlacesPlace, 41));
    shot(add, "tabs-auto-last", Pair::None);
    // The library of a place in each list the rules hold to one class of chip: the Mega chips, the Giga chips, the
    // Program Advances (which no folder holds); a Program Advance put in its place.
    add(SETTLE, out_of_library());
    add(SETTLE, to_held(ChipClass::Mega));
    shot(add, "tabs-auto-mega", Pair::None);
    add(SETTLE, out_of_library());
    add(SETTLE, to_held(ChipClass::Giga));
    shot(add, "tabs-auto-giga", Pair::None);
    add(SETTLE, out_of_library());
    add(SETTLE, to_held(ChipClass::ProgramAdvance));
    shot(add, "tabs-auto-advance", Pair::None);
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-auto-advance-put", Pair::None);
}

/// The first place of the auto battle data's list that the rules hold to chips of `class`, from 0 (none: the game
/// has no such list).
fn held(app: &App, class: ChipClass) -> Option<usize> {
    let kit = crate::builds::kit(&app.shell)?;
    kit.auto_layout()?.lists.iter().find(|l| l.holds == Holds::Chips(class)).map(|l| l.start)
}

/// Enter on the first place of the list held to chips of `class`: its library (on a phone, its sheet). A game with
/// no such list: the report says so.
fn to_held(class: ChipClass) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let mut app = app.borrow_mut();
        let Some(place) = held(&app, class) else {
            ui.global::<nettai_ui::Audit>().invoke_clipped(format!("(the game's auto battle data has no list of {class:?} chips: this picture is of something else)").into());
            return;
        };
        app.shell.nav.focus(Control::PlacesPlace, place as i32);
        app.act(Action::Confirm);
    })
}

/// A build whose auto battle data holds, in each list the rules hold to one class of chip, a chip of another (as a
/// build file or a save made by hand may): Play's list counts its problems, and in the editor its tab is
/// flagged, the places are marked, each saying why at its end. (A new build of the game's first version, beside
/// the walk's.)
fn wrong_classes(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    const NAME: &str = "Wrong places";
    add(
        SETTLE,
        Box::new(|_, app, tour| {
            if tour.passing.get() {
                return;
            }
            let mut app = app.borrow_mut();
            let Some(kit) = crate::builds::kit(&app.shell) else { return };
            let content = kit.content().clone();
            let Some(side) = kit.builds.groups.first().and_then(|v| kit.builds.new_build(&content, &v.id).ok()) else { return };
            let mut build = store::Build::new(&content, NAME, side);
            let folder = build.side.folder(&content);
            for list in kit.auto_layout().map(|l| l.lists.clone()).unwrap_or_default() {
                let Holds::Chips(class) = list.holds else { continue };
                let Some(chip) = folder.chips().map(|c| c.id).find(|&c| content.chip(c).class != class) else { continue };
                auto::update(&content, &mut build.side, auto::Edit::Put(list.start, chip));
            }
            let _ = store::write(&store::new_path(&kit.game, NAME), &content, &kit.game, &build);
            leave(&mut app);
            app.go_now(ScreenId::Play);
            super::builds::choose(&mut app, NAME);
        }),
    );
    shot(add, "tabs-auto-wrong-list", Pair::None);
    add(SETTLE, press(Control::Edit, 0));
    add(SETTLE, to_tab(EditorTab::AutoBattle));
    add(
        SETTLE,
        Box::new(|_, app, tour| {
            if tour.passing.get() {
                return;
            }
            let mut app = app.borrow_mut();
            if let Some(place) = held(&app, ChipClass::Mega) {
                app.shell.nav.focus(Control::PlacesPlace, place as i32);
            }
        }),
    );
    shot(add, "tabs-auto-wrong", Pair::None);
}

/// A build whose NaviCust has two programs over each other (the walk's own build's first program placed again where it
/// is, as a build file made by hand may have it: the editor never puts one so): on the NaviCust tab the program's row
/// says what is wrong (docs/design/app-ui.md §2.66), the tab's word marked (`tabs-navicust-overlap`). (A build of its own,
/// beside the walk's.)
fn overlap(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    const NAME: &str = "Overlap";
    add(
        SETTLE,
        Box::new(|_, app, tour| {
            // (Whatever tab the steps before passed by: this build is every game's.)
            tour.passing.set(false);
            let mut app = app.borrow_mut();
            let Some(kit) = crate::builds::kit(&app.shell) else { return };
            let content = kit.content().clone();
            let Some(listed) = store::list(&kit.game).into_iter().find(|l| l.name == "Tab tour") else { return };
            let Ok(walked) = store::read(&content, &kit.game, &listed.text) else { return };
            let mut build = store::Build::new(&content, NAME, walked.side.clone());
            let mut parts = crate::builds::grid::placed(&content, &build.side);
            let Some(first) = parts.first().cloned() else { return };
            parts.push(first);
            crate::builds::grid::set_placed(&content, &mut build.side, &parts);
            let _ = store::write(&store::new_path(&kit.game, NAME), &content, &kit.game, &build);
            leave(&mut app);
            app.go_now(ScreenId::Play);
            super::builds::choose(&mut app, NAME);
        }),
    );
    add(SETTLE, press(Control::Edit, 0));
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, focus(Control::Programs, 0));
    shot(add, "tabs-navicust-overlap", Pair::None);
    add(90, on_tab(EditorTab::Navicust, "NaviCust"));
}

/// A build of the game's first version given the other version's variant of a card that has one per version
/// (Bass-Cross MegaMan's, EXE5's teams'), which a ruleset of one version per build refuses (the Masters class preset's):
/// on the Patch cards tab the card's name in the error red and the strip of the card focused saying the mix
/// (`tabs-cards-mixed`). (A build of its own.)
fn card_mix(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    const NAME: &str = "Card mix";
    add(
        SETTLE,
        Box::new(|_, app, tour| {
            tour.passing.set(false);
            let mut app = app.borrow_mut();
            let Some(kit) = crate::builds::kit(&app.shell) else { return };
            let content = kit.content().clone();
            let Some(side) = kit.builds.groups.first().and_then(|v| kit.builds.new_build(&content, &v.id).ok()) else { return };
            let build = store::Build::new(&content, NAME, side);
            let _ = store::write(&store::new_path(&kit.game, NAME), &content, &kit.game, &build);
            leave(&mut app);
            app.go_now(ScreenId::Play);
            super::builds::choose(&mut app, NAME);
        }),
    );
    add(SETTLE, press(Control::Edit, 0));
    add(SETTLE, to_tab(EditorTab::PatchCards));
    // (A card of a version's variant put in from the library's row, as Enter there does; where it is the build's own
    // version's, the other's in its place. A tab with no cards has none to focus: Enter on the bar's word would go
    // nowhere it means.)
    add(SETTLE, put_variant(0));
    add(SETTLE, put_variant(1));
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::Card, 0));
    shot(add, "tabs-cards-mixed", Pair::None);
    add(90, on_tab(EditorTab::PatchCards, "Patch cards"));
}

/// The library's `nth` card of a version's variant (a row with a version's mark) put in, unless the build mixes the
/// versions already (a card of the build's has its name in the error red).
fn put_variant(nth: usize) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() || (nth > 0 && ui.global::<nettai_ui::PatchCardsView>().get_installed().iter().any(|r| r.bad)) {
            return;
        }
        let rows = ui.global::<nettai_ui::PatchCardsView>().get_rows();
        let Some(at) = rows.iter().enumerate().filter(|(_, r)| !r.version.text.is_empty()).nth(nth).map(|(i, _)| i) else { return };
        let mut app = app.borrow_mut();
        app.shell.nav.focus(Control::LibRows, at as i32);
        app.act(Action::Confirm);
    })
}

/// A left click on control `id`'s `index`, as the window has one (pressed and let go there).
fn click(id: Control, index: i32) -> Step {
    click_at(Point::Control(id, index))
}
fn click_at(point: Point) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(position) = locate(ui, app, point) else {
            tour.key_wrong(format!("a click on {point:?}: it isn't on the screen"));
            return;
        };
        use slint::platform::{PointerEventButton as Button, WindowEvent as W};
        ui.window().dispatch_event(W::PointerPressed { position, button: Button::Left });
        ui.window().dispatch_event(W::PointerReleased { position, button: Button::Left });
    })
}

/// The pointer moved onto control `id`'s `index`, no button held, as the window has it (the control is lit under it;
/// a row that describes what it holds is the strip's). The pointer is the last thing used, as a mouse's move makes it
/// (the pass takes no real pointer: `App::pointer`).
fn hover(id: Control, index: i32) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(position) = locate(ui, app, Point::Control(id, index)) else {
            tour.key_wrong(format!("the pointer moved onto {id:?} {index}: it isn't on the screen"));
            return;
        };
        app.borrow_mut().shell.nav.used_pointer();
        ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    })
}

/// The rail beside each tab's library by name (the party's by slots: its programs' names begin alike): a press of its
/// second group takes the cursor to that group's first card.
fn rails(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    let tabs = [
        (EditorTab::Navicust, Control::ProgramsSort, Control::Programs, "tabs-rail-navicust", 1),
        (EditorTab::PatchCards, Control::LibSort, Control::LibRows, "tabs-rail-cards", 1),
        (EditorTab::AutoBattle, Control::LibSort, Control::LibRows, "tabs-rail-auto", 1),
        (EditorTab::Party, Control::LibSort, Control::LibRows, "tabs-rail-party", 2),
    ];
    for (tab, sort, list, name, by) in tabs {
        let there = move |ui: &nettai_ui::AppWindow| ui.global::<BuildsView>().get_shown() == tab;
        add(SETTLE, to_tab(tab));
        add(SETTLE, screen(move |s, shell| {
            if there(&shell.ui()) {
                s.choose(shell, sort, 0, by);
            }
        }));
        add(SETTLE, screen(move |s, shell| {
            if there(&shell.ui()) {
                s.choose(shell, Control::LibJump, 1, 0);
            }
        }));
        shot(add, name, Pair::None);
        add(SETTLE, expect(move |ui, app| {
            let starts = match tab {
                EditorTab::Navicust => ui.global::<NavicustView>().get_starts(),
                EditorTab::PatchCards => ui.global::<nettai_ui::PatchCardsView>().get_starts(),
                EditorTab::AutoBattle => ui.global::<nettai_ui::AutoBattleView>().get_starts(),
                _ => ui.global::<nettai_ui::PartyView>().get_starts(),
            };
            let start = starts.row_data(1);
            let at = app.shell.nav.focused().filter(|k| k.id == list).map(|k| k.index);
            (there(ui) && (start.is_none() || at != start)).then(|| format!("{name}: the rail's second group starts at {start:?}, and the cursor is at {at:?}"))
        }));
        add(SETTLE, screen(move |s, shell| {
            if there(&shell.ui()) {
                s.choose(shell, sort, 0, 0);
            }
        }));
    }
}

/// The NaviCust's list has a program's part in each of its colors, as the folder's has a chip in each of its codes: by
/// color each color's parts are together, under one heading; and the second color of a program taken in hand is that
/// color's, its card the one Back's cursor comes to.
fn program_colors(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::ProgramsSort, 0, 2)));
    shot(add, "tabs-navicust-by-color", Pair::None);
    add(SETTLE, expect(|ui, _| {
        let mut tones: Vec<slint::Color> = programs_of(ui).iter().map(|r| r.tone).collect();
        tones.dedup();
        let groups = ui.global::<NavicustView>().get_groups().row_count();
        let mut each = tones.clone();
        each.sort_by_key(|c| c.as_argb_encoded());
        each.dedup();
        (each.len() != tones.len() || groups != tones.len()).then(|| format!("by color: {} runs of {} colors, in {groups} groups", tones.len(), each.len()))
    }));
    // (The card of a program's second color, in the library's order.)
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::ProgramsSort, 0, 0)));
    let at: Rc<RefCell<i32>> = Rc::new(RefCell::new(-1));
    let kept = at.clone();
    add(SETTLE, Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let rows = programs_of(ui);
        let Some(second) = rows.windows(2).position(|r| r[0].name == r[1].name && r[0].tone != r[1].tone).map(|i| i as i32 + 1) else {
            return tour.key_wrong("no program has two colors".into());
        };
        *kept.borrow_mut() = second;
        app.borrow_mut().shell.nav.focus(Control::Programs, second);
    }));
    add(SETTLE, act(Action::Confirm));
    shot(add, "tabs-navicust-color-held", Pair::None);
    let held = at.clone();
    add(SETTLE, expect(move |ui, _| {
        let view = ui.global::<NavicustView>();
        let tone = programs_of(ui).get((*held.borrow()).max(0) as usize)?.tone;
        (!view.get_holding() || view.get_held_tone() != tone).then(|| "Enter on a program's second color: its part isn't in hand in that color".into())
    }));
    add(SETTLE, act(Action::Back));
    add(SETTLE, expect(move |_, app| {
        let row = *at.borrow();
        let app = app.shell.nav.focused();
        (app.as_ref().is_none_or(|k| k.id != Control::Programs || k.index != row)).then(|| format!("Back with a program's second color in hand: the cursor isn't on its card, {row}, but {app:?}"))
    }));
}

/// The pointer gone out of the window: nothing is lit under it.
fn pointer_gone() -> Step {
    Box::new(move |ui, _, tour| {
        if !tour.passing.get() {
            ui.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
    })
}

/// The pointer on a row describes what it holds in the strip, the focus staying where it is (docs/design/app-ui.md
/// §2.64): a program of the NaviCust's list, a card of the patch cards' library and
/// one of the build's (the cursor on the empty row after it); then the pointer gone, the strip the focused row's
/// again (a desktop's: a phone has no hover).
fn hovers(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    use nettai_ui::PatchCardsView;
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, focus(Control::Programs, 0));
    add(SETTLE, hover(Control::Programs, 3));
    shot(add, "tabs-hover-program", Pair::None);
    add(SETTLE, expect(|ui, app| {
        let (detail, row) = (ui.global::<NavicustView>().get_detail(), programs_of(ui).get(3).cloned());
        focus_on(app, Control::Programs, 0).or_else(|| (Some(&detail.name) != row.as_ref().map(|r| &r.name)).then(|| format!("the pointer on the fourth program: the strip shows {:?}", detail.name)))
    }));
    add(SETTLE, pointer_gone());
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, hover(Control::LibRows, 3));
    shot(add, "tabs-hover-card", Pair::None);
    add(SETTLE, expect(|_, app| focus_on(app, Control::Card, 0)));
    // (The cursor on the empty row after the build's cards, the pointer on the first.)
    add(SETTLE, focus(Control::Card, 1));
    add(SETTLE, hover(Control::Card, 0));
    shot(add, "tabs-hover-installed", Pair::None);
    add(SETTLE, pointer_gone());
    // (A card's picture, where the collection is what the games are loaded from: large at a click, shut at a key.)
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, Box::new(|ui, _, tour| if !tour.passing.get() { ui.global::<nettai_ui::Nav>().invoke_activate(Control::CardLarge, 1) }));
    shot(add, "tabs-card-large", Pair::None);
    add(SETTLE, press_key(KeyCode::ArrowDown, ""));
    add(SETTLE, expect(|ui, app| {
        let large = ui.global::<PatchCardsView>().get_large().size().width;
        focus_on(app, Control::Card, 0).or_else(|| (large > 0).then(|| "a key left the large card up".into()))
    }));
}

/// A key pressed and let go as the window has it (`App::key_of`, the window's hook).
fn press_key(code: KeyCode, text: &'static str) -> Step {
    Box::new(move |_, app, tour| {
        if tour.passing.get() {
            return;
        }
        let typed = (!text.is_empty()).then(|| text.to_string());
        app.borrow_mut().key_of(code, true, typed, false);
        app.borrow_mut().key_of(code, false, None, false);
    })
}

/// A check of what a click and the keys after it did: `wrong` says what isn't so, if anything (the pass reports it
/// with the keys that didn't do what they do, and fails).
fn expect(wrong: impl Fn(&nettai_ui::AppWindow, &App) -> Option<String> + 'static) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        if let Some(said) = wrong(ui, &app.borrow()) {
            tour.key_wrong(said);
        }
    })
}

/// The focus is on control `id`'s `index`, else what it is on.
fn focus_on(app: &App, id: Control, index: i32) -> Option<String> {
    let at = app.shell.nav.focused();
    (at.as_ref().map(|k| (k.id, k.index)) != Some((id, index))).then(|| format!("the focus is on {at:?}, not {id:?} {index}"))
}

/// A click on one of the build's rows takes the focus there, so the keys after it act on what was clicked: a patch card
/// clicked and Del (it is taken out), and Down from one; an auto battle place clicked and Del (it is emptied). (A
/// desktop's: a phone's click opens the library's sheet. The folder's are [`folder`]'s.)
fn clicks(add: &mut dyn FnMut(u64, Step), shot: Shot) {
    use nettai_ui::PatchCardsView;
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, out_of_library());
    fn cards(ui: &nettai_ui::AppWindow) -> usize {
        ui.global::<PatchCardsView>().get_installed().iter().filter(|c| c.there).count()
    }
    add(SETTLE, click(Control::Card, 1));
    add(SETTLE, expect(|_, app| focus_on(app, Control::Card, 1).map(|s| format!("a click on the build's second card: {s}"))));
    add(SETTLE, hover(Control::LibRows, 1));
    shot(add, "tabs-cards-clicked", Pair::None);
    add(SETTLE, press_key(KeyCode::ArrowUp, ""));
    add(SETTLE, expect(|_, app| focus_on(app, Control::Card, 0).map(|s| format!("Up after a click on the second card: {s}"))));
    let before = Rc::new(std::cell::Cell::new(0usize));
    let kept = before.clone();
    add(SETTLE, Box::new(move |ui, _, _| kept.set(cards(ui))));
    // (A click on the second row that holds a card, the cursor gone up to the first row: it is marked, and Del takes
    // it out. In a list it is the second row; in EXE4's slots, the second slot that holds one, an empty slot's Del
    // having nothing to take out.)
    fn second_card(ui: &nettai_ui::AppWindow) -> i32 {
        ui.global::<PatchCardsView>().get_installed().iter().enumerate().filter(|(_, c)| c.there).nth(1).map_or(1, |(i, _)| i as i32)
    }
    let clicked = Rc::new(std::cell::Cell::new(1));
    let chosen = clicked.clone();
    add(SETTLE, Box::new(move |ui, app, tour| {
        chosen.set(second_card(ui));
        click_at(Point::Control(Control::Card, chosen.get()))(ui, app, tour)
    }));
    add(SETTLE, press_key(KeyCode::Delete, ""));
    add(SETTLE, expect(move |ui, app| {
        let was = before.get();
        let at = clicked.get();
        focus_on(app, Control::Card, at).or_else(|| (cards(ui) + 1 != was).then(|| format!("Del after a click on the second card (row {}): {} cards, not {}", at + 1, cards(ui), was.saturating_sub(1))))
    }));
    add(SETTLE, to_tab(EditorTab::AutoBattle));
    add(SETTLE, focus(Control::PlacesPlace, 2));
    add(SETTLE, click(Control::PlacesPlace, 0));
    add(SETTLE, hover(Control::PlacesPlace, 3));
    shot(add, "tabs-auto-clicked", Pair::None);
    add(SETTLE, press_key(KeyCode::Delete, ""));
    add(SETTLE, expect(|ui, app| {
        let there = ui.global::<nettai_ui::AutoBattleView>().get_boxes().iter().find(|p| p.place == 0).map(|p| p.there);
        focus_on(app, Control::PlacesPlace, 0).or_else(|| (there != Some(false)).then(|| "Del after a click on place 1: it isn't emptied".to_string()))
    }));
}

/// Row `index` of `id` pressed, dragged `by` rows down (up, below 0) a row at a time, and let go there.
fn drag_rows(id: Control, index: i32, by: i32) -> Vec<(u64, Ev)> {
    let way = by.signum();
    let mut events = vec![(0, Ev::Press(Point::Control(id, index))), (60, Ev::Move(Point::Below(id, index, 8.0 * way as f32)))];
    for k in 1..=by.abs() {
        events.push((60 + 80 * k as u64, Ev::Move(Point::Control(id, index + k * way))));
    }
    events.push((60 + 80 * by.unsigned_abs() as u64 + 120, Ev::Release(Point::Control(id, index + by))));
    events
}

/// The pointer as the window has it, now: the left button pressed at `point`, moved there with it held, or let go.
fn hand(point: Point, ev: fn(Point) -> Ev) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(position) = locate(ui, app, point) else {
            tour.key_wrong(format!("the pointer at {point:?}: it isn't on the screen"));
            return;
        };
        use slint::platform::{PointerEventButton as Button, WindowEvent as W};
        let event = match ev(point) {
            Ev::Press(_) => W::PointerPressed { position, button: Button::Left },
            Ev::Release(_) => W::PointerReleased { position, button: Button::Left },
            _ => W::PointerMoved { position },
        };
        ui.window().dispatch_event(event);
    })
}

/// Row `index` of `id` pressed and dragged to row `to` (its middle `dy` down from that row's), a row at a time, held
/// there: `let_go` lets it go.
fn drag_to(add: &mut dyn FnMut(u64, Step), id: Control, index: i32, to: i32, dy: f32) {
    add(SETTLE, hand(Point::Control(id, index), Ev::Press));
    let way = (to - index).signum();
    add(60, hand(Point::Below(id, index, 8.0 * if way == 0 { 1.0 } else { way as f32 }), Ev::Move));
    let mut at = index;
    while at != to {
        at += way;
        add(60, hand(Point::Control(id, at), Ev::Move));
    }
    add(60, hand(Point::Below(id, to, dy), Ev::Move));
}
fn let_go(id: Control, to: i32, dy: f32) -> Step {
    hand(Point::Below(id, to, dy), Ev::Release)
}

/// The row at `from` pressed and dragged onto the library beside its list, held over the middle of its rows (wherever
/// it is scrolled to): `drop_on_library()` lets it go there.
fn onto_library(add: &mut dyn FnMut(u64, Step), from: Point) {
    add(SETTLE, hand(from, Ev::Press));
    add(60, hand(Point::Middle(Control::LibRows, 60.0), Ev::Move));
    add(60, hand(Point::Middle(Control::LibRows, 0.0), Ev::Move));
}
fn drop_on_library() -> Step {
    hand(Point::Middle(Control::LibRows, 0.0), Ev::Release)
}

/// The library's row a drag into the build's list takes, kept for the steps after it: its place, and what it shows
/// (its name, and a patch card's slot).
#[derive(Clone)]
struct Picked {
    list: Control,
    row: i32,
    name: String,
    slot: String,
}

impl Default for Picked {
    fn default() -> Picked {
        Picked { list: Control::LibRows, row: 0, name: String::new(), slot: String::new() }
    }
}

/// The first of the library's rows `which` finds (its place, name and slot), brought into view (the focus on it), and
/// kept in `picked`; none found, the report says so.
fn pick(picked: &Rc<RefCell<Picked>>, which: impl Fn(&nettai_ui::AppWindow) -> Option<Picked> + 'static) -> Step {
    let picked = picked.clone();
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(found) = which(ui) else {
            *picked.borrow_mut() = Picked { row: -1, ..Default::default() };
            tour.key_wrong("no library row to drag in".to_string());
            return;
        };
        app.borrow_mut().shell.nav.focus(found.list, found.row);
        *picked.borrow_mut() = found;
    })
}

/// The pointer as the window has it, now, at the point `point` says (none: the report says so).
fn hand_at(point: impl Fn(&nettai_ui::AppWindow, &App) -> Option<Point> + 'static, ev: fn(Point) -> Ev) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(at) = point(ui, &app.borrow()) else {
            tour.key_wrong("the pointer has no place to go".to_string());
            return;
        };
        hand(at, ev)(ui, app, tour)
    })
}

/// The library's row `picked` pressed and dragged to `to`, held there: `hand_at(to, Ev::Release)` lets it go.
fn drag_in(add: &mut dyn FnMut(u64, Step), picked: &Rc<RefCell<Picked>>, to: fn(&nettai_ui::AppWindow, &App) -> Option<Point>) {
    let row = picked.clone();
    add(SETTLE, hand_at(move |_, _| Some(Point::Control(row.borrow().list, row.borrow().row)), Ev::Press));
    let row = picked.clone();
    add(60, hand_at(move |_, _| Some(Point::Below(row.borrow().list, row.borrow().row, 8.0)), Ev::Move));
    add(60, hand(Point::Middle(Control::LibRows, 0.0), Ev::Move));
    add(60, hand_at(to, Ev::Move));
    add(60, hand_at(to, Ev::Move));
}

/// The first of the build's patch cards (or slots) that holds a card.
fn first_card(ui: &nettai_ui::AppWindow, _: &App) -> Option<Point> {
    ui.global::<nettai_ui::PatchCardsView>().get_installed().iter().position(|c| c.there).map(|i| Point::Control(Control::Card, i as i32))
}

/// A right click on control `id`'s `index`, as the window has it.
fn right(id: Control, index: i32) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(position) = locate(ui, app, Point::Control(id, index)) else {
            tour.key_wrong(format!("a right click on {id:?} {index}: it isn't on the screen"));
            return;
        };
        use slint::platform::{PointerEventButton as Button, WindowEvent as W};
        ui.window().dispatch_event(W::PointerPressed { position, button: Button::Right });
        ui.window().dispatch_event(W::PointerReleased { position, button: Button::Right });
    })
}

/// What the build's lists hold, as their views show them: the folder's lines by name, code and count, the patch cards by name, the
/// auto battle places by name (by place).
fn names(ui: &nettai_ui::AppWindow) -> (Vec<String>, Vec<String>, Vec<(i32, String)>) {
    use nettai_ui::{FolderView, PatchCardsView};
    let folder = ui.global::<FolderView>().get_entries().iter().map(|s| format!("{} {} ×{}", s.name, s.code, s.held)).collect();
    let cards = ui.global::<PatchCardsView>().get_installed().iter().filter(|c| c.there).map(|c| c.name.to_string()).collect();
    let places = ui.global::<nettai_ui::AutoBattleView>().get_boxes().iter().map(|p| (p.place, p.card.name.to_string())).collect();
    (folder, cards, places)
}

/// The Folder tab: its six sorts, a class alone, the pointer's strip; a card pressed (one more of its chip), one the rules
/// refuse; the Regular and tag marks, and SORT, which leaves them on their chips; a chip taken out by Del and by a right
/// click; a line dragged to another place, a card dragged in, and a line dragged out. On a phone, the folder and the
/// library's sheet. (`NETTAI_TOUR_ONLY=folder`: these alone.)
pub(super) fn folder(add: &mut dyn FnMut(u64, Step), shot: Shot, phone: bool) {
    use nettai_ui::{FolderCard, FolderView};
    fn lines(ui: &nettai_ui::AppWindow) -> Vec<FolderCard> {
        ui.global::<FolderView>().get_entries().iter().collect()
    }
    fn cards(ui: &nettai_ui::AppWindow) -> Vec<FolderCard> {
        ui.global::<FolderView>().get_cards().iter().collect()
    }
    fn chips(ui: &nettai_ui::AppWindow) -> i32 {
        lines(ui).iter().map(|l| l.held).sum()
    }
    type Kept = Rc<RefCell<Vec<FolderCard>>>;
    let kept: Kept = Rc::default();
    let keep = |kept: &Kept| -> Step {
        let kept = kept.clone();
        Box::new(move |ui, _, _| *kept.borrow_mut() = lines(ui))
    };
    add(SETTLE, to_tab(EditorTab::Folder));
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::Slot, 0));
    shot(add, "folder", Pair::None);
    if phone {
        add(SETTLE, press(Control::FolderAdd, 0));
        shot(add, "folder-sheet", Pair::None);
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 2)));
        shot(add, "folder-sheet-code", Pair::None);
        add(SETTLE, act(Action::Back));
        return;
    }
    for (sort, name) in ["folder-by-library", "folder-by-name", "folder-by-code", "folder-by-mb", "folder-by-element", "folder-by-attack"].into_iter().enumerate() {
        add(SETTLE, screen(move |s, shell| s.choose(shell, Control::LibSort, 0, sort as i32)));
        add(SETTLE, focus(Control::LibRows, 7));
        shot(add, name, Pair::None);
    }
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::LibSearch, 0, "punch", true)));
    shot(add, "folder-searched", Pair::None);
    add(SETTLE, screen(|s, shell| s.edit(shell, Control::LibSearch, 0, "", true)));
    // The rail: its fourth group, whose heading is at the top.
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 2)));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibJump, 3, 0)));
    shot(add, "folder-jumped", Pair::None);
    add(SETTLE, expect(|ui, app| {
        let start = ui.global::<FolderView>().get_starts().row_data(3).unwrap_or(-1);
        focus_on(app, Control::LibRows, start)
    }));
    // Down goes to the next line of cards, and Right to the next card.
    add(SETTLE, focus(Control::LibRows, 0));
    add(SETTLE, press_key(KeyCode::ArrowRight, ""));
    add(SETTLE, expect(|_, app| focus_on(app, Control::LibRows, 1).map(|s| format!("Right from the first card: {s}"))));
    add(SETTLE, press_key(KeyCode::ArrowDown, ""));
    add(SETTLE, expect(|_, app| {
        let at = app.shell.nav.focused().map_or(0, |k| k.index);
        (at < 3).then(|| format!("Down from the second card: the focus is on card {}", at + 1))
    }));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 0)));
    // The pointer on a card: the strip describes it, the focus staying where it is.
    add(SETTLE, focus(Control::Slot, 0));
    add(SETTLE, hover(Control::LibRows, 4));
    shot(add, "folder-hover", Pair::None);
    add(SETTLE, expect(|ui, app| {
        // (A phone has no hover, held sideways either.)
        if app.shell.scale.sideways {
            return None;
        }
        // (The strip has its whole name.)
        let shown = ui.global::<FolderView>().get_detail().card;
        focus_on(app, Control::Slot, 0).or_else(|| (cards(ui).get(4).map(|c| (c.chip, &c.code)) != Some((shown.chip, &shown.code))).then(|| format!("the pointer on the fifth card: the strip shows {:?}", shown.name)))
    }));
    add(SETTLE, pointer_gone());
    // The marks: R on the first line, T on two others.
    add(SETTLE, click(Control::Slot, 0));
    add(SETTLE, Box::new(|ui, app, tour| {
        if lines(ui).first().is_some_and(|l| !l.regular) {
            press_key(KeyCode::KeyR, "r")(ui, app, tour);
        }
    }));
    shot(add, "folder-regular", Pair::None);
    add(SETTLE, expect(|ui, app| {
        let refused = !ui.global::<FolderView>().get_detail().problem.is_empty();
        focus_on(app, Control::Slot, 0).or_else(|| (!lines(ui)[0].regular && !refused).then(|| "R on the first line: it isn't the Regular chip, and nothing says why".to_string()))
    }));
    // T on two lines makes one of each the tag chips, where the game has them.
    add(SETTLE, click(Control::Slot, 2));
    add(SETTLE, press_key(KeyCode::KeyT, "t"));
    add(SETTLE, click(Control::Slot, 4));
    add(SETTLE, press_key(KeyCode::KeyT, "t"));
    shot(add, "folder-tagged", Pair::None);
    add(SETTLE, expect(|ui, _| {
        let tagged = |i: usize| lines(ui)[i].tag.to_string();
        (ui.global::<FolderView>().get_has_tags() && [tagged(2), tagged(4)] != ["TAG", "TAG"]).then(|| format!("T on the third and fifth lines: they are marked {:?} and {:?}", tagged(2), tagged(4)))
    }));
    // SORT leaves the marks on their chips.
    add(SETTLE, keep(&kept));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::FolderSort, 0, 1)));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let marks = |of: &[FolderCard]| {
            let mut all: Vec<_> = of.iter().map(|l| (l.name.to_string(), l.code.to_string(), l.held, l.regular, l.tag.to_string())).collect();
            all.sort();
            all
        };
        let now = lines(ui);
        let sorted = now.windows(2).all(|w| w[0].name.to_lowercase() <= w[1].name.to_lowercase());
        (marks(&now) != marks(&was.borrow()) || !sorted).then(|| "SORT by name: the lines or their marks changed, or they aren't in order".to_string())
    }));
    // Del takes one out, a right click another; then a card pressed puts one in, after the others.
    add(SETTLE, keep(&kept));
    add(SETTLE, click(Control::Slot, 1));
    add(SETTLE, press_key(KeyCode::Delete, ""));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let before: i32 = was.borrow().iter().map(|l| l.held).sum();
        (chips(ui) != before - 1).then(|| format!("Del on the second line: {} chips, not {}", chips(ui), before - 1))
    }));
    add(SETTLE, right(Control::Slot, 2));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let before: i32 = was.borrow().iter().map(|l| l.held).sum();
        (chips(ui) != before - 2).then(|| format!("a right click on the third line: {} chips, not {}", chips(ui), before - 2))
    }));
    shot(add, "folder-short", Pair::None);
    let picked: Rc<RefCell<Picked>> = Rc::default();
    let free = |ui: &nettai_ui::AppWindow| cards(ui).iter().position(|c| !c.refused && c.held == 0).map(|i| Picked { row: i as i32, name: cards(ui)[i].name.to_string(), ..Default::default() });
    add(SETTLE, pick(&picked, free));
    add(SETTLE, act(Action::Confirm));
    let chip = picked.clone();
    add(SETTLE, expect(move |ui, app| {
        let last = lines(ui).last().map(|l| (l.name.to_string(), l.held));
        focus_on(app, Control::LibRows, chip.borrow().row).or_else(|| (last != Some((chip.borrow().name.clone(), 1))).then(|| format!("{:?} pressed: the folder's last line is {last:?}", chip.borrow().name)))
    }));
    shot(add, "folder-added", Pair::None);
    // A card dragged in: the folder is whole again, and the next one pressed is refused.
    add(SETTLE, pick(&picked, free));
    drag_in(add, &picked, |_, _| Some(Point::Below(Control::Slot, 2, 10.0)));
    shot(add, "folder-drag-in", Pair::None);
    add(SETTLE, hand(Point::Below(Control::Slot, 2, 10.0), Ev::Release));
    let chip = picked.clone();
    add(SETTLE, expect(move |ui, _| (!lines(ui).iter().any(|l| l.name == chip.borrow().name.as_str())).then(|| format!("{:?} dragged in: it isn't there", chip.borrow().name))));
    add(SETTLE, focus(Control::LibRows, 5));
    add(SETTLE, keep(&kept));
    add(SETTLE, act(Action::Confirm));
    shot(add, "folder-refused", Pair::None);
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let said = ui.global::<FolderView>().get_detail().problem;
        (lines(ui) != *was.borrow() || said.is_empty()).then(|| format!("a card pressed, the folder whole: it changed, or the strip says nothing ({said:?})"))
    }));
    // A line dragged two down, then the third onto the library.
    add(SETTLE, keep(&kept));
    drag_to(add, Control::Slot, 1, 3, 0.0);
    shot(add, "folder-drag", Pair::None);
    add(SETTLE, let_go(Control::Slot, 3, 0.0));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let names = |of: &[FolderCard]| of.iter().map(|l| format!("{} {}", l.name, l.code)).collect::<Vec<_>>();
        let (was, now) = (names(&was.borrow()), names(&lines(ui)));
        let want: Vec<&String> = [2, 3, 1].iter().filter_map(|&i| was.get(i)).collect();
        (now.iter().skip(1).take(3).collect::<Vec<_>>() != want).then(|| format!("the second line dragged to the fourth: {now:?} from {was:?}"))
    }));
    add(SETTLE, keep(&kept));
    onto_library(add, Point::Control(Control::Slot, 2));
    shot(add, "folder-drag-out", Pair::None);
    add(SETTLE, drop_on_library());
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| (lines(ui).len() + 1 != was.borrow().len()).then(|| "the third line dragged onto the library: it isn't taken out".to_string())));
}

/// The mouse on the build's lists (docs/app.md §8): a patch card dragged above the one before it; an auto battle place's
/// chip dragged two places back in its list (those between shift on), then into another list's place (the two trade),
/// then into the Mega list, which the rules refuse it (it shakes, and nothing changes). (The folder's are [`folder`]'s.)
fn drags(add: &mut dyn FnMut(u64, Step), shot: Shot, phone: bool) {
    let kept: Rc<RefCell<(Vec<String>, Vec<String>, Vec<(i32, String)>)>> = Rc::default();
    let keep = |kept: &Rc<RefCell<_>>| -> Step {
        let kept = kept.clone();
        Box::new(move |ui, _, _| *kept.borrow_mut() = names(ui))
    };
    if phone {
        return;
    }
    let picked: Rc<RefCell<Picked>> = Rc::default();
    // A patch card dragged above the one before it.
    // (Two more cards put in first, the library's first two that can go in: the walk has left one or none.)
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, library());
    for _ in 0..2 {
        add(
            SETTLE,
            Box::new(|ui, app, tour| {
                if tour.passing.get() {
                    return;
                }
                let rows = ui.global::<nettai_ui::PatchCardsView>().get_rows();
                let Some(row) = rows.iter().position(|r| !r.refused && r.note.is_empty()) else { return };
                let mut app = app.borrow_mut();
                app.shell.nav.focus(Control::LibRows, row as i32);
                app.act(Action::Confirm);
            }),
        );
    }
    add(SETTLE, out_of_library());
    add(SETTLE, keep(&kept));
    drag_to(add, Control::Card, 1, 0, -10.0);
    shot(add, "tabs-cards-drag", Pair::None);
    add(SETTLE, let_go(Control::Card, 0, -10.0));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let now = names(ui).1;
        let was = &was.borrow().1;
        // (EXE4's slot's card, dragged over another slot, goes back to its own: each card's slot is its own.)
        if ui.global::<nettai_ui::PatchCardsView>().get_counts().slotted {
            return (now != *was).then(|| format!("a slot's card dragged above another: the cards are {now:?}, were {was:?}"));
        }
        let want: Vec<&String> = was.get(..2).map(|w| vec![&w[1], &w[0]]).unwrap_or_default();
        (want.is_empty() || now.iter().take(2).collect::<Vec<_>>() != want).then(|| format!("the second card dragged above the first: the cards are {now:?}, were {was:?}"))
    }));
    shot(add, "tabs-cards-dragged", Pair::None);
    // The first card dragged onto the card library: taken out, the others closing up (in EXE4, the first slot that
    // holds a card emptied, the others as they were).
    add(SETTLE, keep(&kept));
    add(SETTLE, hand_at(first_card, Ev::Press));
    add(60, hand(Point::Middle(Control::LibRows, 60.0), Ev::Move));
    add(60, hand(Point::Middle(Control::LibRows, 0.0), Ev::Move));
    shot(add, "tabs-cards-drag-remove", Pair::None);
    add(SETTLE, drop_on_library());
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let now = names(ui).1;
        let was = &was.borrow().1;
        (was.is_empty() || now.as_slice() != &was[1..]).then(|| format!("the first card dragged onto the library: the cards are {now:?}, were {was:?}"))
    }));
    shot(add, "tabs-cards-drag-removed", Pair::None);
    // A library's card that isn't in dragged onto the first of the build's: shot held there (its ghost, a gap where it
    // would go in, the cards from there on shifted down) and let go: it is the first, the others after it as they
    // were. In EXE4, whose cards go in slots, it goes in its own slot wherever over the slots it is let go (its slot
    // outlined while it is held there), in place of what that slot held.
    add(SETTLE, keep(&kept));
    add(SETTLE, pick(&picked, |ui| {
        let rows = ui.global::<nettai_ui::PatchCardsView>().get_rows();
        let i = rows.iter().position(|r| !r.refused && r.note.is_empty())?;
        let row = rows.row_data(i)?;
        Some(Picked { row: i as i32, name: row.name.to_string(), slot: row.slot.to_string(), ..Default::default() })
    }));
    drag_in(add, &picked, |_, _| Some(Point::Below(Control::Card, 0, -14.0)));
    shot(add, "tabs-cards-drag-in", Pair::None);
    add(SETTLE, hand(Point::Below(Control::Card, 0, -14.0), Ev::Release));
    let (was, card) = (kept.clone(), picked.clone());
    add(SETTLE, expect(move |ui, _| {
        let card = card.borrow();
        let view = ui.global::<nettai_ui::PatchCardsView>();
        if view.get_counts().slotted {
            let held = view.get_installed().iter().find(|c| c.slot == card.slot.as_str()).map(|c| c.name.to_string());
            return (held.as_deref() != Some(card.name.as_str())).then(|| format!("{:?} dragged onto the slots: its slot {} holds {held:?}", card.name, card.slot));
        }
        let now = names(ui).1;
        let want: Vec<String> = std::iter::once(card.name.clone()).chain(was.borrow().1.iter().cloned()).collect();
        (now != want).then(|| format!("{:?} dragged onto the first card: the cards are {now:?}, not {want:?}", card.name))
    }));
    shot(add, "tabs-cards-dragged-in", Pair::None);
    // An auto battle place's chip (the first list's third, where the walk left one) dragged two places back in its
    // list: the places between shift on.
    add(SETTLE, to_tab(EditorTab::AutoBattle));
    add(SETTLE, out_of_library());
    add(SETTLE, keep(&kept));
    drag_to(add, Control::PlacesPlace, 2, 0, 0.0);
    shot(add, "tabs-auto-drag", Pair::None);
    add(SETTLE, let_go(Control::PlacesPlace, 0, 0.0));
    let at = |places: &[(i32, String)], p: i32| places.iter().find(|l| l.0 == p).map(|l| l.1.clone()).unwrap_or_default();
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let now = names(ui).2;
        let was = &was.borrow().2;
        let want = [at(was, 2), at(was, 0), at(was, 1)];
        let got = [at(&now, 0), at(&now, 1), at(&now, 2)];
        (want[0].is_empty() || got != want).then(|| format!("place 3's chip dragged to place 1: places 1 to 3 hold {got:?}, not {want:?}"))
    }));
    shot(add, "tabs-auto-dragged", Pair::None);
    // Then into the standard list's second place: another list, the two places trade what they hold.
    add(SETTLE, keep(&kept));
    drag_to(add, Control::PlacesPlace, 0, 4, 0.0);
    shot(add, "tabs-auto-drag-swap", Pair::None);
    add(SETTLE, let_go(Control::PlacesPlace, 4, 0.0));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let now = names(ui).2;
        let was = &was.borrow().2;
        let want = [at(was, 4), at(was, 0)];
        let got = [at(&now, 0), at(&now, 4)];
        (got != want).then(|| format!("place 1's chip dragged to place 5, another list's: places 1 and 5 hold {got:?}, not {want:?}"))
    }));
    shot(add, "tabs-auto-swapped", Pair::None);
    // One dragged down past the page's foot (it scrolls on while the pointer is near its edge) into the Mega list,
    // which holds Mega chips alone: refused, it shakes, nothing changes, and the strip says why.
    add(SETTLE, keep(&kept));
    add(SETTLE, hand(Point::Control(Control::PlacesPlace, 4), Ev::Press));
    add(60, hand(Point::Below(Control::PlacesPlace, 4, 10.0), Ev::Move));
    add(60, hand(Point::Below(Control::PlacesPlace, 4, 300.0), Ev::Move));
    add(1500, Box::new(|_, _, _| {}));
    shot(add, "tabs-auto-drag-scroll", Pair::None);
    let onto = |ev: fn(Point) -> Ev| -> Step {
        Box::new(move |ui, app, tour| {
            let Some(mega) = held(&app.borrow(), ChipClass::Mega) else { return };
            hand(Point::Control(Control::PlacesPlace, mega as i32), ev)(ui, app, tour)
        })
    };
    add(SETTLE, onto(Ev::Move));
    add(60, onto(Ev::Release));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, app| {
        // (Sideways the point dragged to is off the window, and nothing scrolls.)
        if app.shell.scale.sideways {
            return None;
        }
        let now = names(ui).2;
        let said = ui.global::<nettai_ui::AutoBattleView>().get_detail().problem;
        (now != was.borrow().2 || said.is_empty()).then(|| format!("a standard chip dragged into the Mega list: the places changed, or the strip says nothing ({said:?})"))
    }));
    shot(add, "tabs-auto-drag-refused", Pair::None);
    // Back at the first list (the page scrolled to its top), the first place holding a chip dragged onto the library:
    // that place is emptied, the others as they were.
    add(SETTLE, focus(Control::PlacesPlace, 0));
    add(SETTLE, keep(&kept));
    onto_library(add, Point::Filled);
    shot(add, "tabs-auto-drag-remove", Pair::None);
    add(SETTLE, drop_on_library());
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let now = names(ui).2;
        let was = &was.borrow().2;
        let changed: Vec<(&(i32, String), Option<&(i32, String)>)> = was.iter().map(|w| (w, now.iter().find(|n| n.0 == w.0))).filter(|(w, n)| Some(*w) != *n).collect();
        let emptied = matches!(changed.as_slice(), [(w, Some(n))] if !w.1.is_empty() && n.1.is_empty());
        (!emptied).then(|| format!("the first place holding a chip dragged onto the library: the places that changed are {changed:?}, not one emptied"))
    }));
    shot(add, "tabs-auto-drag-removed", Pair::None);
    // A library's chip (one place 2 doesn't hold) dragged onto the first list's second place: shot held there (its
    // ghost, the place outlined) and let go: the place holds it, the others as they were, and it is marked.
    add(SETTLE, keep(&kept));
    let was = kept.clone();
    add(SETTLE, pick(&picked, move |ui| {
        let rows = ui.global::<nettai_ui::AutoBattleView>().get_chips();
        let held = was.borrow().2.iter().find(|l| l.0 == 1).map(|l| l.1.clone()).unwrap_or_default();
        let i = rows.iter().position(|r| r.name != held.as_str())?;
        Some(Picked { row: i as i32, name: rows.row_data(i)?.name.to_string(), ..Default::default() })
    }));
    drag_in(add, &picked, |_, _| Some(Point::Below(Control::PlacesPlace, 1, 10.0)));
    shot(add, "tabs-auto-drag-in", Pair::None);
    add(SETTLE, hand(Point::Below(Control::PlacesPlace, 1, 10.0), Ev::Release));
    let (was, chip) = (kept.clone(), picked.clone());
    add(SETTLE, expect(move |ui, app| {
        let now = names(ui).2;
        let want: Vec<(i32, String)> = was.borrow().2.iter().map(|l| if l.0 == 1 { (1, chip.borrow().name.clone()) } else { l.clone() }).collect();
        focus_on(app, Control::PlacesPlace, 1).or_else(|| (now != want).then(|| format!("{:?} dragged onto place 2: the places are {now:?}, not {want:?}", chip.borrow().name)))
    }));
    shot(add, "tabs-auto-dragged-in", Pair::None);
}

/// The tabs' steps in language `lang` at size `size`. `shot` takes a picture under a name (and compares the two
/// of a pair).
pub(super) fn steps(add: &mut dyn FnMut(u64, Step), shot: Shot, _lang: &'static str, size: &'static str) {
    open_build(add);
    navicust(add, shot);
    if size == "desktop" {
        carries(add, shot);
    }
    patch_cards(add, shot);
    card_bugs(add, shot);
    auto_battle(add, shot);
    if size == "desktop" {
        clicks(add, shot);
        hovers(add, shot);
        program_colors(add, shot);
        rails(add, shot);
    }
    drags(add, shot, size == "phone");
    folder(add, shot, size == "phone");
    wrong_classes(add, shot);
    overlap(add, shot);
    card_mix(add, shot);
    add(SETTLE, end());
}

/// The Navi tab: the game's own navi; its forms' first taken out or put in, each list emptied; another navi chosen, on a
/// phone from the sheet.
pub(super) fn navi(add: &mut dyn FnMut(u64, Step), shot: Shot, phone: bool) {
    add(SETTLE, to_tab(EditorTab::Navi));
    shot(add, "navi", Pair::None);
    add(SETTLE, press(Control::Form, 3));
    add(SETTLE, press(Control::FormsNone, 0));
    shot(add, "navi-forms", Pair::None);
    if phone {
        add(SETTLE, press(Control::NaviPick, 0));
        shot(add, "navi-sheet", Pair::None);
        add(SETTLE, press(Control::SheetNavi, 4));
    } else {
        // (Its partners behind it, in the game that has a party.)
        add(SETTLE, to_tab(EditorTab::Party));
        add(SETTLE, press(Control::LibNavis, 0));
        add(SETTLE, Box::new(|ui, app, tour| {
            if let Some(open) = party_row(ui, PartySpot::Open).filter(|_| !tour.passing.get()) {
                focus(Control::Slots, open)(ui, app, tour);
            }
        }));
        add(SETTLE, press(Control::LibNavis, 4));
        shot(add, "navi-partners-tab", Pair::None);
        add(SETTLE, Box::new(|ui, app, tour| {
            if !tour.passing.get() {
                go_to_tab(ui, app, EditorTab::Navi);
            }
        }));
        shot(add, "navi-partners", Pair::None);
        add(SETTLE, to_tab(EditorTab::Navi));
        add(SETTLE, press(Control::Navi, 4));
    }
    shot(add, "navi-other", Pair::None);
    add(SETTLE, end());
}

/// The partners and their programs as PARTY's slots show them: each partner's name and its programs' names.
fn party_of(ui: &nettai_ui::AppWindow) -> Vec<(String, Vec<String>)> {
    use nettai_ui::PartySlotKind as K;
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for s in ui.global::<nettai_ui::PartyView>().get_slots().iter() {
        match s.kind {
            K::Head => out.push((s.name.to_string(), Vec::new())),
            K::Program => {
                if let Some(p) = out.last_mut() {
                    p.1.push(s.row.name.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

/// What a slot of PARTY's is, for a step to find it by: a partner's head, its program, its Empty row (each by the
/// partner's place), or an Empty head (the first).
#[derive(Clone, Copy, Debug)]
enum PartySpot {
    Head(usize),
    Program(usize, usize),
    End(usize),
    Open,
}

/// The row of PARTY's slots that is `spot`.
fn party_row(ui: &nettai_ui::AppWindow, spot: PartySpot) -> Option<i32> {
    use nettai_ui::PartySlotKind as K;
    let (mut partner, mut k) = (-1i32, 0usize);
    for (row, s) in ui.global::<nettai_ui::PartyView>().get_slots().iter().enumerate() {
        match s.kind {
            K::Head => {
                partner += 1;
                k = 0;
            }
            K::Program => k += 1,
            _ => {}
        }
        let here = match (spot, s.kind) {
            (PartySpot::Head(i), K::Head) => partner == i as i32,
            (PartySpot::Program(i, at), K::Program) => partner == i as i32 && k == at + 1,
            (PartySpot::End(i), K::End) => partner == i as i32,
            (PartySpot::Open, K::Open) => true,
            _ => false,
        };
        if here {
            return Some(row as i32);
        }
    }
    None
}

/// The cursor on slot `spot` (it is marked, the library beside it of what it takes); with `enter`, Enter on it (into
/// the library). None there: the report says so.
fn to_slot(spot: PartySpot, enter: bool) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(row) = party_row(ui, spot) else {
            tour.key_wrong(format!("PARTY has no slot {spot:?}"));
            return;
        };
        let mut app = app.borrow_mut();
        app.shell.nav.focus(Control::Slots, row);
        if enter {
            app.act(Action::Confirm);
        }
    })
}

/// The pointer at slot `spot`'s middle, `dy` down from it.
fn slot_point(spot: PartySpot, dy: f32) -> impl Fn(&nettai_ui::AppWindow, &App) -> Option<Point> + Clone + 'static {
    // (A head by its top, which is in view where its foot isn't.)
    let dy = if matches!(spot, PartySpot::Head(_)) { dy - 28.0 } else { dy };
    move |ui, _| party_row(ui, spot).map(|row| Point::Below(Control::Slots, row, dy))
}

/// Enter on the first of the library's navis `which` takes (none: the report says so).
fn pick_navi(which: fn(&nettai_ui::PartyFace) -> bool) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(at) = ui.global::<nettai_ui::PartyView>().get_navis().iter().position(|r| which(&r)) else {
            tour.key_wrong("the Party tab has no navi to pick".to_string());
            return;
        };
        let mut app = app.borrow_mut();
        app.shell.nav.focus(Control::LibNavis, at as i32);
        app.act(Action::Confirm);
    })
}

/// The first navi after five that can be a partner (Meddy, for the bans its programs have), kept in `picked`.
fn pick_face(picked: &Rc<RefCell<Picked>>) -> Step {
    pick(picked, |ui| {
        let navis = ui.global::<nettai_ui::PartyView>().get_navis();
        let (i, navi) = navis.iter().enumerate().skip(5).find(|(_, n)| n.why.is_empty())?;
        Some(Picked { list: Control::LibNavis, row: i as i32, name: navi.name.to_string(), ..Default::default() })
    })
}

/// The first of the library's rows `which` takes (by its row as the view shows it), kept in `picked`: one off the
/// list's first two and last two where there is one (a press near its edge would scroll it).
fn pick_program(picked: &Rc<RefCell<Picked>>, which: fn(&nettai_ui::PartyRow) -> bool) -> Step {
    pick(picked, move |ui| {
        let rows = ui.global::<nettai_ui::PartyView>().get_rows();
        let n = rows.row_count();
        let found: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| which(r)).map(|(i, _)| i).collect();
        let i = found.iter().copied().find(|&i| i >= 2 && i + 2 < n).or(found.first().copied())?;
        Some(Picked { row: i as i32, name: rows.row_data(i).unwrap().name.to_string(), ..Default::default() })
    })
}

/// The pointer pressed at `from`, moved off it and on to `to` (each found when it is due), and held there: `hand_at(..,
/// Release)` lets it go.
fn party_drag(add: &mut dyn FnMut(u64, Step), from: impl Fn(&nettai_ui::AppWindow, &App) -> Option<Point> + Clone + 'static, to: impl Fn(&nettai_ui::AppWindow, &App) -> Option<Point> + Clone + 'static) {
    let f = from.clone();
    add(SETTLE, hand_at(f, Ev::Press));
    add(60, hand_at(move |ui, app| from(ui, app).map(|p| match p {
        Point::Below(id, i, dy) => Point::Below(id, i, dy + 10.0),
        p => p,
    }), Ev::Move));
    add(60, hand_at(to.clone(), Ev::Move));
    add(60, hand_at(to, Ev::Move));
}

/// The ruleset page's category named `name` (as the page lists it, in English), by the choice its select makes; none,
/// the report says so.
fn rules_category(name: &'static str) -> Step {
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        let Some(at) = ui.global::<nettai_ui::RulesetView>().get_tabs().iter().position(|t| t.text == name) else {
            tour.key_wrong(format!("the ruleset's page has no category {name:?}"));
            return;
        };
        app.borrow_mut().with_screen(ScreenId::Builds, |s, shell| s.choose(shell, Control::RulesCategory, 0, at as i32));
    })
}

/// The EXE5 ruleset page (for the mockups of the party's pages): EDIT by the build's ruleset, DUPLICATE (the player's
/// own, every page editable), its Party page (paired: the navis, and their programs) as R2's example has it (KnightMan
/// not allowed, P.HP+300 held back for every navi, P.Btlpk2 for ProtoMan and Colonel, P.Spport for Meddy): ProtoMan
/// chosen, All navis chosen, KnightMan (not allowed) chosen, GyroMan (every navi's ban alone) chosen; its NaviCust
/// programs and Patch cards pages; then Back, the build made for the game's first preset again. On a phone, the Party
/// page with ProtoMan chosen alone. Returns the name the build's ruleset was shown by while the page's copy was the
/// build's (filled as the steps run), for [`to_ruleset`] to make the build its again.
fn party_rules(add: &mut dyn FnMut(u64, Step), shot: Shot, phone: bool) -> Rc<RefCell<String>> {
    add(SETTLE, to_tab(EditorTab::Navi));
    add(SETTLE, press(Control::RulesetEdit, 0));
    add(SETTLE, press(Control::RulesDuplicate, 0));
    add(SETTLE, rules_category("Party"));
    // (The keys: All navis, Team ProtoMan's six, Team Colonel's six; the programs in the library's order.)
    let (all, protoman, gyroman, meddy, colonel, knightman) = (0, 1, 2, 6, 7, 11);
    let (hp_300, btlpk_2, spport) = (3, 11, 12);
    // (A phone shows the navis or the programs: the half a press is on, first. A desktop shows both.)
    let half = |at: i32| screen(move |s, shell| s.choose(shell, Control::RulesPart, 0, at));
    add(SETTLE, focus(Control::RulesPairKeys, all));
    add(SETTLE, half(1));
    add(SETTLE, press(Control::RulesItems, hp_300));
    add(SETTLE, half(0));
    add(SETTLE, press(Control::RulesPairKeys, knightman));
    for (navi, program) in [(protoman, btlpk_2), (colonel, btlpk_2), (meddy, spport)] {
        add(SETTLE, half(0));
        add(SETTLE, focus(Control::RulesPairKeys, navi));
        add(SETTLE, half(1));
        add(SETTLE, press(Control::RulesItems, program));
    }
    add(SETTLE, half(0));
    // (All navis first: the page back at its top, which a phone's KnightMan scrolled away from.)
    add(SETTLE, focus(Control::RulesPairKeys, all));
    add(SETTLE, focus(Control::RulesPairKeys, protoman));
    if phone {
        shot(add, "party-rules-party", Pair::None);
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::RulesPart, 0, 1)));
        shot(add, "party-rules-programs", Pair::None);
    } else {
        shot(add, "party-rules-party", Pair::None);
        add(SETTLE, focus(Control::RulesPairKeys, all));
        shot(add, "party-rules-party-all", Pair::None);
        add(SETTLE, focus(Control::RulesPairKeys, knightman));
        shot(add, "party-rules-party-not-allowed", Pair::None);
        add(SETTLE, focus(Control::RulesPairKeys, gyroman));
        shot(add, "party-rules-party-inherited", Pair::None);
        add(SETTLE, rules_category("NaviCust"));
        add(SETTLE, focus(Control::RulesItems, 0));
        shot(add, "party-rules-navicust", Pair::None);
        add(SETTLE, rules_category("Patch cards"));
        add(SETTLE, focus(Control::RulesItems, 0));
        shot(add, "party-rules-cards", Pair::None);
    }
    add(SETTLE, act(Action::Back));
    let own: Rc<RefCell<String>> = Rc::default();
    let kept = own.clone();
    add(SETTLE, Box::new(move |ui, _, _| *kept.borrow_mut() = ui.global::<nettai_ui::BuildsView>().get_ruleset().to_string()));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::Ruleset, 0, 0)));
    own
}

/// The build made for the ruleset shown by `name` again, the select stepped through until it is (never: the report says
/// so).
fn to_ruleset(name: &Rc<RefCell<String>>) -> Step {
    let name = name.clone();
    Box::new(move |ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        for _ in 0..64 {
            if ui.global::<nettai_ui::BuildsView>().get_ruleset().as_str() == name.borrow().as_str() {
                return;
            }
            app.borrow_mut().with_screen(ScreenId::Builds, |s, shell| s.step(shell, Control::Ruleset, 0, 1));
        }
        tour.key_wrong(format!("the build's ruleset never became {:?}", name.borrow()));
    })
}

/// The Party tab (EXE5's party battle; a game without one passes these by), its slots' list and the library that
/// follows it: two partners put in from Empty heads by Enter (an Empty head marked first, its library the navis, one in
/// the party refused: shot), a program slot marked (its library the
/// programs: shot); then every drag the tab takes, each let go and what it did checked (`report.txt` says what didn't),
/// the held states shot: a library's program into the first partner's Empty row, onto its head (its top), into the
/// second's; one the second's gauge has no room for (a gap all the same, the dragged row saying why; let go, nothing
/// changes); a program moved in its partner's list, onto the library (taken out), onto the other partner's head (its
/// top); a partner's head onto the other's (they trade places), onto the library (taken out); a library's navi onto the
/// Empty head that leaves (it goes in). Under the ruleset page's copy, a program held back for one partner's navi alone
/// (refused in its library, and on the row dragged over its list). Under Masters class, a Team Colonel navi put in a
/// Team ProtoMan build's party (not refused: the mix's partners' heads red, the strip "Mixed versions"; the navis'
/// library with its slot marked), then the partner put back. Then, for comparing, the Patch cards library with a card refused, and the
/// NaviCust's list. On a phone, the ruleset's Party page, then the slots and the navis' sheet.
pub(super) fn party_steps(add: &mut dyn FnMut(u64, Step), shot: Shot, lang: &'static str, size: &'static str) {
    use nettai_ui::PartyView;
    // (The steps that find a category, a navi or a program by its English name: in English alone.)
    let english = lang == "en";
    if size == "phone" {
        open_build(add);
        // (The Navi tab's navis, in their sheet.)
        add(SETTLE, to_tab(EditorTab::Navi));
        add(SETTLE, press(Control::Navi, 0));
        shot(add, "party-phone-navi-sheet", Pair::None);
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibJump, 2, 0)));
        shot(add, "party-phone-navi-rail", Pair::None);
        add(SETTLE, act(Action::Back));
        // (The ruleset's Party page first, its navis' list.)
        if english {
            party_rules(add, shot, true);
        }
        add(SETTLE, to_tab(EditorTab::Party));
        add(SETTLE, to_slot(PartySpot::Open, false));
        shot(add, "party-phone", Pair::None);
        add(SETTLE, to_slot(PartySpot::Open, true));
        shot(add, "party-phone-navis", Pair::None);
        add(SETTLE, pick_navi(|r| r.why.is_empty()));
        shot(add, "party-phone-programs", Pair::None);
        add(SETTLE, act(Action::Back));
        add(SETTLE, to_slot(PartySpot::End(0), false));
        shot(add, "party-phone-programs-slot", Pair::None);
        add(SETTLE, end());
        return;
    }
    open_build(add);
    let own = if english { party_rules(add, shot, false) } else { Rc::default() };
    add(SETTLE, to_tab(EditorTab::Party));
    add(SETTLE, to_slot(PartySpot::Open, false));
    shot(add, "party-empty", Pair::None);
    add(90, on_tab(EditorTab::Party, "Party"));
    // The first partner by Enter on an Empty head and on a navi; the second Empty head marked (the navis, the one in the
    // party refused: shot, and it under the cursor: the strip says why); the second partner.
    add(SETTLE, to_slot(PartySpot::Open, true));
    add(SETTLE, pick_navi(|r| r.why.is_empty()));
    add(SETTLE, expect(|ui, _| (party_of(ui).len() != 1).then(|| format!("a navi picked for an Empty head: the party is {:?}", party_of(ui)))));
    add(SETTLE, to_slot(PartySpot::Open, false));
    shot(add, "party-navi-empty", Pair::None);
    add(SETTLE, Box::new(|ui, app, tour| {
        if tour.passing.get() {
            return;
        }
        if let Some(at) = ui.global::<nettai_ui::PartyView>().get_navis().iter().position(|r| !r.why.is_empty()) {
            app.borrow_mut().shell.nav.focus(Control::LibNavis, at as i32);
        }
    }));
    shot(add, "party-navi-refused", Pair::None);
    add(SETTLE, to_slot(PartySpot::Open, true));
    add(SETTLE, pick_navi(|r| r.why.is_empty()));
    add(SETTLE, expect(|ui, _| (party_of(ui).len() != 2).then(|| format!("a navi picked for the second Empty head: the party is {:?}", party_of(ui)))));
    add(SETTLE, to_slot(PartySpot::Head(0), false));
    shot(add, "party-navi-filled", Pair::None);
    // (They stand behind the build's navi in the Navi tab.)
    add(SETTLE, to_tab(EditorTab::Navi));
    shot(add, "party-navi-tab", Pair::None);
    add(SETTLE, to_tab(EditorTab::Party));
    add(SETTLE, to_slot(PartySpot::End(0), false));
    shot(add, "party-program-slot", Pair::None);
    let small = |r: &nettai_ui::PartyRow| r.why.is_empty() && r.blocks <= 2;
    let picked: Rc<RefCell<Picked>> = Rc::default();
    // A library's program into the first partner's Empty row, held there, let go.
    add(SETTLE, pick_program(&picked, small));
    drag_in(add, &picked, |ui, app| slot_point(PartySpot::End(0), 0.0)(ui, app));
    shot(add, "party-drag-in-held", Pair::None);
    add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::End(0), 0.0)(ui, app), Ev::Release));
    let got = picked.clone();
    add(SETTLE, expect(move |ui, _| {
        let party = party_of(ui);
        let want = vec![got.borrow().name.clone()];
        (party.first().map(|p| &p.1) != Some(&want)).then(|| format!("a library's program dragged onto the first partner's Empty row: it holds {:?}, not {want:?}", party.first().map(|p| &p.1)))
    }));
    // Another onto its head: it goes first.
    add(SETTLE, to_slot(PartySpot::End(0), false));
    add(SETTLE, pick_program(&picked, |r| r.why.is_empty() && r.blocks == 1));
    drag_in(add, &picked, |ui, app| slot_point(PartySpot::Head(0), 0.0)(ui, app));
    shot(add, "party-drag-in-top", Pair::None);
    add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::Head(0), 0.0)(ui, app), Ev::Release));
    let got = picked.clone();
    add(SETTLE, expect(move |ui, _| {
        let party = party_of(ui);
        let first = party.first().and_then(|p| p.1.first()).cloned();
        (first.as_deref() != Some(got.borrow().name.as_str()) || party.first().map(|p| p.1.len()) != Some(2)).then(|| format!("a library's program dragged onto the first partner's head: its programs are {:?}", party.first().map(|p| &p.1)))
    }));
    // Into the second partner's Empty row.
    add(SETTLE, to_slot(PartySpot::End(1), false));
    add(SETTLE, pick_program(&picked, small));
    drag_in(add, &picked, |ui, app| slot_point(PartySpot::End(1), 0.0)(ui, app));
    add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::End(1), 0.0)(ui, app), Ev::Release));
    add(SETTLE, expect(|ui, _| {
        let party = party_of(ui);
        (party.get(1).map_or(0, |p| p.1.len()) != 1).then(|| format!("a library's program dragged into the second partner's: the party is {party:?}"))
    }));
    // The second's gauge filled from its Empty row with the largest, by Enter, until one is refused; one it has no room
    // for dragged over it: a gap all the same, the dragged row saying why; let go, nothing changes.
    for _ in 0..3 {
        add(SETTLE, to_slot(PartySpot::End(1), false));
        add(SETTLE, Box::new(|ui, app, tour| {
            if tour.passing.get() {
                return;
            }
            let rows = ui.global::<PartyView>().get_rows();
            let Some(at) = rows.iter().enumerate().filter(|(_, r)| r.why.is_empty()).max_by_key(|(_, r)| r.blocks).map(|(i, _)| i) else { return };
            let mut app = app.borrow_mut();
            app.shell.nav.focus(Control::LibRows, at as i32);
            app.act(Action::Confirm);
        }));
    }
    let kept: Rc<RefCell<Vec<(String, Vec<String>)>>> = Rc::default();
    let keep = |kept: &Rc<RefCell<Vec<(String, Vec<String>)>>>| -> Step {
        let kept = kept.clone();
        Box::new(move |ui, _, _| *kept.borrow_mut() = party_of(ui))
    };
    add(SETTLE, to_slot(PartySpot::Head(1), false));
    add(SETTLE, to_slot(PartySpot::Program(1, 0), false));
    add(SETTLE, pick_program(&picked, |r| !r.why.is_empty()));
    add(SETTLE, keep(&kept));
    drag_in(add, &picked, |ui, app| slot_point(PartySpot::Program(1, 0), 0.0)(ui, app));
    add(SETTLE, expect(|ui, _| {
        let (why, to) = (ui.global::<PartyView>().get_drag_why(), ui.global::<nettai_ui::Drag>().get_to());
        (why.is_empty() || to < 0).then(|| format!("a program the second partner has no room for, dragged over it: the dragged row says {why:?}, the gap at {to}"))
    }));
    shot(add, "party-drag-refused", Pair::None);
    add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::Program(1, 0), 0.0)(ui, app), Ev::Release));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| (party_of(ui) != *was.borrow()).then(|| format!("a refused program let go over the second partner: the party changed to {:?}", party_of(ui)))));
    // The first partner's first program moved past its second, in its list.
    add(SETTLE, keep(&kept));
    party_drag(add, slot_point(PartySpot::Program(0, 0), 0.0), slot_point(PartySpot::Program(0, 1), 8.0));
    shot(add, "party-drag-within", Pair::None);
    add(SETTLE, hand_at(slot_point(PartySpot::Program(0, 1), 8.0), Ev::Release));
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let was = was.borrow();
        let mut want = was.first().map(|p| p.1.clone()).unwrap_or_default();
        want.reverse();
        let got = party_of(ui).first().map(|p| p.1.clone()).unwrap_or_default();
        (got != want).then(|| format!("the first partner's first program dragged past its second: its programs are {got:?}, not {want:?}"))
    }));
    // The second partner's first program onto the library: taken out.
    add(SETTLE, keep(&kept));
    party_drag(add, slot_point(PartySpot::Program(1, 0), 0.0), |_, _| Some(Point::Middle(Control::LibRows, 0.0)));
    shot(add, "party-drag-remove", Pair::None);
    add(SETTLE, drop_on_library());
    let was = kept.clone();
    add(SETTLE, expect(move |ui, _| {
        let (was, now) = (was.borrow(), party_of(ui));
        (now.get(1).map(|p| p.1.len() + 1) != was.get(1).map(|p| p.1.len())).then(|| format!("the second partner's first program dragged onto the library: the party is {now:?} (was {was:?})"))
    }));
    // (Sideways the other partner is scrolled out of view: the pointer can't press it.)
    if size != "sideways" {
        // The first partner's first program onto the second's head: at its top.
        add(SETTLE, keep(&kept));
        party_drag(add, slot_point(PartySpot::Program(0, 0), 0.0), slot_point(PartySpot::Head(1), 0.0));
        shot(add, "party-drag-between", Pair::None);
        add(SETTLE, hand_at(slot_point(PartySpot::Head(1), 0.0), Ev::Release));
        let was = kept.clone();
        add(SETTLE, expect(move |ui, _| {
            let (was, now) = (was.borrow(), party_of(ui));
            let moved = was.first().and_then(|p| p.1.first().cloned());
            let ok = now.len() == 2 && was.len() == 2 && now[0].1.len() + 1 == was[0].1.len() && now[1].1.len() == was[1].1.len() + 1 && now[1].1.first() == moved.as_ref();
            (!ok).then(|| format!("the first partner's first program dragged onto the second's head: the party is {now:?} (was {was:?})"))
        }));
        // The second partner's head onto the first's: they trade places, their programs with them.
        add(SETTLE, keep(&kept));
        party_drag(add, slot_point(PartySpot::Head(1), 0.0), slot_point(PartySpot::Head(0), 0.0));
        shot(add, "party-drag-head", Pair::None);
        add(SETTLE, hand_at(slot_point(PartySpot::Head(0), 0.0), Ev::Release));
        let was = kept.clone();
        add(SETTLE, expect(move |ui, _| {
            let (was, now) = (was.borrow(), party_of(ui));
            let want: Vec<(String, Vec<String>)> = was.iter().rev().cloned().collect();
            (now != want).then(|| format!("the second partner's head dragged onto the first's: the party is {now:?}, not {want:?}"))
        }));
    }
    // The second partner's head onto the library: taken out, an Empty head in its place.
    add(SETTLE, keep(&kept));
    party_drag(add, slot_point(PartySpot::Head(1), 0.0), |_, _| Some(Point::Middle(Control::LibRows, 0.0)));
    add(SETTLE, drop_on_library());
    add(SETTLE, expect(|ui, _| (party_of(ui).len() != 1).then(|| format!("the second partner's head dragged onto the library: the party is {:?}", party_of(ui)))));
    // A library's navi onto the Empty head: held there (outlined), let go: it goes in.
    add(SETTLE, to_slot(PartySpot::Open, false));
    add(SETTLE, pick_face(&picked));
    drag_in(add, &picked, |ui, app| slot_point(PartySpot::Open, 0.0)(ui, app));
    shot(add, "party-drag-navi", Pair::None);
    add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::Open, 0.0)(ui, app), Ev::Release));
    let got = picked.clone();
    add(SETTLE, expect(move |ui, _| {
        let party = party_of(ui);
        (party.len() != 2 || party[1].0 != got.borrow().name).then(|| format!("a library's navi dragged onto the Empty head: the party is {party:?}, not with {:?} second", got.borrow().name))
    }));
    add(SETTLE, to_slot(PartySpot::Head(0), false));
    shot(add, "party-dragged", Pair::None);
    if english {
        // Under the ruleset page's copy (Support held back for Meddy's partners alone, as R2 has it), Meddy second: its
        // Empty row marked, the library refuses Support there, "Not allowed", the strip saying so (shot); dragged over
        // Meddy's list, the held row says so (shot); let go, nothing changes. Then the build under the game's first
        // preset again.
        add(SETTLE, to_ruleset(&own));
        add(SETTLE, expect(|ui, _| (party_of(ui).get(1).map(|p| p.0.as_str()) != Some("Meddy")).then(|| format!("Meddy second, for its own ban: the party is {:?}", party_of(ui)))));
        add(SETTLE, to_slot(PartySpot::End(1), false));
        add(SETTLE, pick_program(&picked, |r| r.name == "Support"));
        add(SETTLE, expect(|ui, _| {
            let rows = ui.global::<PartyView>().get_rows();
            let why = |name: &str| rows.iter().find(|r| r.name == name).map(|r| r.why.to_string());
            (why("Support").is_none_or(|w| w.is_empty()) || why("Battle Pack 2").is_none_or(|w| !w.is_empty())).then(|| format!("Meddy's Empty row marked: Support says {:?}, Battle Pack 2 {:?}", why("Support"), why("Battle Pack 2")))
        }));
        shot(add, "party-banned-for-navi", Pair::None);
        add(SETTLE, keep(&kept));
        drag_in(add, &picked, |ui, app| slot_point(PartySpot::End(1), 0.0)(ui, app));
        add(SETTLE, expect(|ui, _| {
            let why = ui.global::<PartyView>().get_drag_why();
            why.is_empty().then(|| "Support dragged over Meddy's list: the dragged row says nothing".to_string())
        }));
        shot(add, "party-drag-banned-for-navi", Pair::None);
        add(SETTLE, hand_at(|ui, app| slot_point(PartySpot::End(1), 0.0)(ui, app), Ev::Release));
        let was = kept.clone();
        add(SETTLE, expect(move |ui, _| (party_of(ui) != *was.borrow()).then(|| format!("Support let go over Meddy's list: the party changed to {:?}", party_of(ui)))));
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::Ruleset, 0, 0)));
        // Under Masters class (one version per build), Colonel in Meddy's place: not refused (the user: "it should be marked
        // red and still addable like it is everywhere else"); every partner of the mix red, Colonel's head under the cursor
        // and its strip saying "Mixed versions" (shot); its head marked, the navis' library beside it, the cursor on another
        // of Team Colonel's, which says nothing past its version's mark (shot). Then Meddy back.
        add(SETTLE, to_slot(PartySpot::Head(1), true));
        add(SETTLE, pick_navi(|r| r.name == "Colonel"));
        add(SETTLE, to_slot(PartySpot::Head(1), false));
        add(SETTLE, expect(|ui, _| {
            let view = ui.global::<PartyView>();
            let heads: Vec<(String, bool)> = view.get_slots().iter().filter(|s| s.kind == nettai_ui::PartySlotKind::Head).map(|s| (s.name.to_string(), s.bad)).collect();
            let fault = view.get_fault().to_string();
            (heads.len() != 2 || heads[1].0 != "Colonel" || heads.iter().any(|h| !h.1) || !fault.contains("Mixed versions")).then(|| format!("Colonel put in a Team ProtoMan build's party: the heads {heads:?}, the strip says {fault:?}"))
        }));
        shot(add, "party-mixed-navi", Pair::None);
        add(SETTLE, to_slot(PartySpot::Head(1), true));
        add(SETTLE, Box::new(|ui, app, tour| {
            if tour.passing.get() {
                return;
            }
            match ui.global::<nettai_ui::PartyView>().get_navis().iter().position(|r| r.name == "ShadowMan") {
                Some(at) => app.borrow_mut().shell.nav.focus(Control::LibNavis, at as i32),
                None => tour.key_wrong("the navis' library has no ShadowMan".to_string()),
            }
        }));
        add(SETTLE, expect(|ui, _| {
            let rows = ui.global::<nettai_ui::PartyView>().get_navis();
            let why = |name: &str| rows.iter().find(|r| r.name == name).map(|r| r.why.to_string());
            (why("ShadowMan") != Some(String::new()) || !rows.iter().any(|r| !r.why.is_empty())).then(|| format!("the navis' library by Colonel's head: ShadowMan says {:?}, in the party {:?}", why("ShadowMan"), party_of(ui)))
        }));
        shot(add, "party-mixed-navi-library", Pair::None);
        // (The same party under Unrestricted, the versions mixed: no head red, each with its version's mark.)
        add(SETTLE, act(Action::Back));
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::Ruleset, 0, 2)));
        add(SETTLE, to_slot(PartySpot::Head(1), false));
        add(SETTLE, expect(|ui, _| {
            let heads: Vec<(String, bool, String)> = ui.global::<PartyView>().get_slots().iter().filter(|s| s.kind == nettai_ui::PartySlotKind::Head).map(|s| (s.name.to_string(), s.bad, s.version.text.to_string())).collect();
            (heads.iter().any(|h| h.1 || h.2.is_empty())).then(|| format!("MagnetMan and Colonel under Unrestricted: the heads {heads:?}"))
        }));
        shot(add, "party-unrestricted-navis", Pair::None);
        add(SETTLE, screen(|s, shell| s.choose(shell, Control::Ruleset, 0, 0)));
        add(SETTLE, to_slot(PartySpot::Head(1), true));
        add(SETTLE, pick_navi(|r| r.name == "Meddy"));
        add(SETTLE, expect(|ui, _| (party_of(ui).get(1).map(|p| p.0.as_str()) != Some("Meddy")).then(|| format!("Meddy put back: the party is {:?}", party_of(ui)))));
    }
    // For comparing: the Patch cards library, three cards in, by MB the most first, one refused; the NaviCust's list.
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, library());
    for row in 0..3 {
        add(SETTLE, focus(Control::LibRows, row));
        add(SETTLE, act(Action::Confirm));
    }
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 2)));
    add(SETTLE, press(Control::LibDirection, 0));
    add(SETTLE, focus(Control::LibRows, 0));
    add(SETTLE, act(Action::Confirm));
    shot(add, "party-cmp-cards", Pair::None);
    add(SETTLE, out_of_library());
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, focus(Control::Programs, 0));
    shot(add, "party-cmp-navicust", Pair::None);
    add(SETTLE, end());
}

/// The tabs' bursts of the motion probe (`burst` takes one: a name, the milliseconds after its trigger at which a
/// shot is taken, and the trigger): a piece taken up (it lifts), turned (a quarter turn), put down (a pulse along
/// its cells), refused (it shakes), and a bug appearing (it pulses purple).
pub(super) fn motion(add: &mut dyn FnMut(u64, Step), burst: &dyn Fn(&mut dyn FnMut(u64, Step), &'static str, &[u64], Step)) {
    open_build(add);
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, to_tab(EditorTab::Folder));
    // An entry dragged three rows down: it lifts under the pointer, those between slide up to leave a gap where it
    // would land, and let go it lands there with a flash.
    burst(add, "folder-drag", &[0, 60, 120, 200, 280, 360, 440, 520, 640, 800], pointer(|_, _| Some(drag_rows(Control::Slot, 5, 3))));
    // An entry dragged onto the library: over it, the entry's line goes red and it fades back, and the library fades
    // under DROP TO REMOVE; let go, its chip is taken out. Then a right click on another entry, not marked: emptied.
    let onto = |_: &Board, _: &nettai_ui::AppWindow| {
        let (from, to) = (Point::Control(Control::Slot, 12), Point::Middle(Control::LibRows, 0.0));
        Some(vec![(0, Ev::Press(from)), (60, Ev::Move(Point::Below(Control::Slot, 12, 10.0))), (140, Ev::Move(Point::Middle(Control::LibRows, 60.0))), (220, Ev::Move(to)), (420, Ev::Release(to))])
    };
    burst(add, "folder-drag-remove", &[0, 60, 140, 180, 220, 260, 320, 420, 480, 600], pointer(onto));
    burst(add, "folder-right-click", &[0, 60, 120, 200, 320], pointer(|_, _| Some(vec![(0, Ev::Right(Point::Control(Control::Slot, 14)))])));
    // A click on an entry and R (it is the Regular chip), a click on another and T (it is tagged): the keys act on
    // what was clicked.
    burst(add, "folder-click-r", &[0, 100, 250, 380, 520], click_then(Control::Slot, 8, KeyCode::KeyR));
    burst(add, "folder-click-t", &[0, 100, 250, 380, 520], click_then(Control::Slot, 10, KeyCode::KeyT));
    add(SETTLE, to_tab(EditorTab::Navicust));
    burst(add, "navicust-lift", &[0, 30, 60, 100, 160, 260], take(0, program));
    burst(add, "navicust-move", &[0, 30, 60, 100, 160], act(Action::Right));
    burst(add, "navicust-turn", &[0, 30, 60, 100, 160, 260], key(KeyCode::KeyS, "s"));
    // Compressed and back, turned as it is and in place.
    burst(add, "navicust-compress", &[0, 30, 60, 100, 160], key(KeyCode::KeyC, "c"));
    burst(add, "navicust-decompress", &[0, 30, 60, 100, 160], key(KeyCode::KeyC, "c"));
    add(SETTLE, key(KeyCode::KeyA, "a"));
    add(SETTLE, act(Action::Down));
    // The command line's arrows, pulsing by themselves.
    burst(add, "navicust-arrows", &[0, 150, 300, 450, 600, 750, 900], Box::new(|_, _, _| {}));
    burst(add, "navicust-drop", &[0, 30, 60, 90, 120, 160, 220, 320], act(Action::Confirm));
    add(SETTLE, take(1, program));
    burst(add, "navicust-bug", &[0, 40, 80, 120, 200, 320], put(Spot::OffTheLine));
    add(SETTLE, take(2, program));
    burst(add, "navicust-refused", &[0, 30, 60, 90, 120, 160, 220, 320], put(Spot::Over));
    add(SETTLE, act(Action::Back));
    // The mouse carries a piece by clicks ("usually it's click to drop"): a placed piece pressed (it lifts as the
    // button goes down), moved two cells with the button held (it stays), let go (it comes under the pointer), and
    // clicked down there (with its pulse).
    burst(add, "navicust-press-move", &[0, 60, 120, 170, 230, 300, 370, 430, 500, 580, 640, 720, 800, 900], pointer(press_move));
    // A piece clicked up follows the pointer with no button held, cell by cell; a key moves it from there and the
    // pointer's next move takes it back under the pointer; a click puts it down.
    burst(add, "navicust-click-move", &[0, 120, 250, 350, 470, 570, 650, 760, 900, 1100, 1300], pointer(click_move));
    // A program's row clicked, carried onto the board and clicked down where it fits, and a placed one's (a new copy
    // of it, the placed one staying); a piece clicked over another (it shakes and stays in hand) and then off the
    // board (back where it was); a right click with a piece in hand (put away); a piece clicked off the board (back
    // where it was) and onto the list (the list's remove look, then put away); the wheel turning a clicked-up piece,
    // and a right click putting it away.
    burst(add, "navicust-row-click", &[0, 100, 200, 350, 500, 600, 800], pointer(row_click));
    burst(add, "navicust-row-click-placed", &[0, 100, 200, 350, 500, 600, 800], pointer(placed_row_click));
    burst(add, "navicust-click-refused", &[0, 100, 200, 300, 420, 500, 600, 700, 800, 900, 1000], pointer(click_refused));
    burst(add, "navicust-click-right-click", &[0, 100, 200, 350, 500, 650], pointer(click_right));
    burst(add, "navicust-click-off", &[0, 100, 200, 350, 500, 650], pointer(click_off));
    burst(add, "navicust-click-list", &[0, 100, 200, 260, 320, 400, 500, 600, 750], pointer(click_list));
    burst(add, "navicust-click-wheel-right", &[0, 120, 260, 340, 460, 560, 700, 850], pointer(click_wheel_right));
    // Right clicks with nothing in hand: on a placed piece (taken off), and on a placed program's row (its copy off).
    add(SETTLE, take(0, program));
    add(SETTLE, act(Action::Confirm));
    add(SETTLE, take(1, program));
    add(SETTLE, put(Spot::OffTheLine));
    burst(add, "navicust-right-click", &[0, 60, 120, 200, 320, 480], pointer(right_piece));
    burst(add, "navicust-row-right-click", &[0, 60, 120, 200, 320, 480], pointer(right_row));
    // A card put in (it flies from its row to the build's, which flashes, and the MB tick), and one the MB left
    // can't take (its row shakes).
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 0));
    burst(add, "cards-put", &[0, 30, 60, 90, 120, 160, 200, 260, 340, 480], act(Action::Confirm));
    // A click on that card's row in the library (taken out, flying back; in a game with slots, its slot emptied), and
    // it put back; then one on the build's card, marked (taken out).
    burst(add, "cards-click-library", &[0, 30, 60, 90, 120, 160, 220, 320, 480], click(Control::LibRows, 0));
    add(SETTLE, act(Action::Confirm));
    add(SETTLE, out_of_library());
    add(SETTLE, focus(Control::Card, 0));
    burst(add, "cards-click-marked", &[0, 30, 60, 90, 120, 160, 220, 320, 480], click(Control::Card, 0));
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 0));
    add(SETTLE, act(Action::Confirm));
    // A click on the build's card, the cursor in the library, and Del: it is taken out.
    burst(add, "cards-click-del", &[0, 100, 250, 330, 420, 560], click_then(Control::Card, 0, KeyCode::Delete));
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 0));
    add(SETTLE, act(Action::Confirm));
    add(SETTLE, screen(|s, shell| s.choose(shell, Control::LibSort, 0, 2)));
    add(SETTLE, press(Control::LibDirection, 0));
    add(SETTLE, focus(Control::LibRows, 0));
    burst(add, "cards-refused", &[0, 30, 60, 90, 120, 160, 220, 320], act(Action::Confirm));
    add(SETTLE, out_of_library());
    // A chip put in a place (it flies to the place, which flashes, and the cursor goes on to the next), where the
    // game has auto battle data.
    add(SETTLE, to_tab(EditorTab::AutoBattle));
    add(SETTLE, focus(Control::PlacesPlace, 0));
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 0));
    burst(add, "auto-put", &[0, 30, 60, 90, 120, 160, 200, 260, 340, 480], act(Action::Confirm));
    // A click on the place just filled, marked: it is emptied.
    add(SETTLE, focus(Control::PlacesPlace, 0));
    burst(add, "auto-click-marked", &[0, 60, 120, 200, 320, 480], click(Control::PlacesPlace, 0));
    add(SETTLE, end());
}

/// The bursts of what the tabs' meters do: the folder's bars, the NaviCust's color bar, the patch cards' MB and a
/// partner's gauge, each filling and emptying.
pub(super) fn meters(add: &mut dyn FnMut(u64, Step), burst: &dyn Fn(&mut dyn FnMut(u64, Step), &'static str, &[u64], Step)) {
    const AT: [u64; 7] = [0, 40, 80, 120, 160, 220, 320];
    open_build(add);
    add(SETTLE, to_tab(EditorTab::Folder));
    add(SETTLE, focus(Control::Slot, 0));
    burst(add, "meters-regular", &[0, 100, 250, 290, 330, 370, 410, 520], click_then(Control::Slot, 8, KeyCode::KeyR));
    add(SETTLE, to_tab(EditorTab::Navicust));
    add(SETTLE, take(0, program));
    burst(add, "meters-colors", &AT, act(Action::Confirm));
    burst(add, "meters-colors-off", &[0, 60, 120, 160, 200, 240, 320, 480], pointer(right_piece));
    add(SETTLE, to_tab(EditorTab::PatchCards));
    add(SETTLE, focus(Control::Card, 0));
    add(SETTLE, library());
    add(SETTLE, focus(Control::LibRows, 0));
    burst(add, "meters-cards", &AT, act(Action::Confirm));
    add(SETTLE, to_tab(EditorTab::Party));
    add(SETTLE, click(Control::LibNavis, 0));
    burst(add, "meters-party", &AT, click(Control::LibRows, 0));
    burst(add, "meters-party-off", &AT, pointer(|_, ui| Some(vec![(0, Ev::Right(Point::Control(Control::Slots, party_row(ui, PartySpot::Program(0, 0))?)))])));
    add(SETTLE, end());
}

/// The walk's end: back to the main menu, no tab passed by.
fn end() -> Step {
    Box::new(|_, app, tour| {
        tour.passing.set(false);
        let mut app = app.borrow_mut();
        leave(&mut app);
        app.go_now(ScreenId::Menu);
    })
}
