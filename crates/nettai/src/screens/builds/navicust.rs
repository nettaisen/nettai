//! The NaviCust tab of a build's editor (docs/design/app-ui.md §6, "NaviCust"; §2 item 10).
//!
//! What the board is, what a program's shape is, where a piece fits and how it turns and compresses is the game's
//! data, read by `crate::builds::grid` (the boards and the command line from its rules/navicust/board module, each
//! program's shape, colors and plus mark from its definition). What the NaviCust comes to is the game's rules'
//! (nettai-match's `Checked::overview`): what it does and the bugs it brings are the build's overview without its
//! patch cards (`own_overview`; a card's bugs are the Patch cards tab's and the build overview's: the user,
//! "navicust shouldn't display patch card bugs").
//!
//! **The list has each program once** (the user: "deduppe navicust program parts in the list and then have you select
//! by color"): a program's colors are its definition's (`GridData::colors`), and its row offers them where there is more
//! than one. Left and Right on the row (the pad's too) choose the color whose part Enter takes (past the first or the
//! last, the focus moves on as ever); a click or a tap on one of them chooses it and takes its part, as Enter would (the
//! user: "selecting the color in the ncp editor should also pick up the ncp"). It starts at the color of the copy the
//! build has placed first, else the first. What the row says (placed, how many copies, out of bounds) is that color's part's;
//! the strip shows that part.
//!
//! **The cursor goes over the board cell by cell.** Enter on a placed piece picks it up by that cell; Enter on a
//! program of the list takes a new copy of it in hand, its middle on the board's, however many copies are placed
//! already (no game's rules limit them: the user, "you should allow a navicust part to be placed multiple times").
//! While a piece is in hand it is where the cursor is on the board: the arrows move it (the cursor goes to the next
//! cell), the keys bound to L and R (A and S) and the pad's shoulders turn it about the cell held, C (the pad's
//! north button) compresses it in place (its other shape turned as it is, about the same middle, held by the same
//! cell where it still has it), Confirm (Enter, A) puts it down where it fits (else it shakes and the strip says why
//! at its top right, typed as the rules say it, as every tab's strip says a refusal; a phone's line under the key),
//! and Back (Esc, B) puts it away into the list, as the game's B does: so a placed program is taken off by picking it
//! up and putting it away. Del takes the piece under the cursor off at
//! once, or a program's last copy from the list, or puts the piece in hand away. The strip across the top describes
//! the program under the cursor: its shape and, where it compresses into another, its compressed shape, its name in
//! its color, the game's words for it and the colors it comes in; while the pointer is on a row of the list (and no
//! piece is in hand), that row's (docs/design/app-ui.md §2.64). The piece in hand is outlined white where it could be
//! put down, red where it can't. The board's pane's header has the color bar after its title, as the game's NaviCust
//! screen has it over its board (docs/design/app-ui.md §2.76): its slots (the game's rules/navicust/board's
//! `COLOR_BAR`, the colors placed without a bug) each a color placed, in the order placed, or empty, then each color
//! past them spilling out of its frame (the color bug, which the bugs list names). **CLEAR** at the header's right
//! end (where the game draws no board, the programs' title's line's; or **X**, with no piece in hand;
//! docs/design/app-ui.md §2.71, §2.72) takes every placed program off the board, as one change, asked first
//! (`editor::ask_clear`).
//!
//! **The mouse carries a piece by clicks** (the view's pointer areas, told here as `Tab::choose`'s "drag"; the user:
//! "dragging navicust piece is confusing because usually it's click to drop"). A click on a placed piece picks it up,
//! one on a program's row takes a new copy of it; the piece in hand follows the pointer over the board with no button
//! held, cell by cell (off the board it stays at the last cell it was over), and the wheel turns it. The next click on
//! the board puts it down (or it shakes and stays in hand); a click on the list puts it away into it ("drag it back to
//! where it came from"), the list showing so while the pointer is over it (`over-list`); a click anywhere else off
//! the board puts it back where it was (a new copy, which had no place, goes away). Each click acts as the button goes
//! down: a press that moves before it is let go is the same click, and nothing follows the held button (let go, the
//! piece comes under the pointer). A right click puts the piece in hand away, however it was taken, or takes off the
//! piece under the pointer. A key moves the piece in hand from where it is, and the pointer's next move takes it back
//! under the pointer.
//!
//! **On a phone the list is a sheet** (the user: "the navicust part selection gets cut off on smaller screens"): the
//! board, its key, the line of why a piece wasn't put down (else what the rules have against the NaviCust) and the
//! effects' and bugs' lines keep the tab, its cells smaller on a phone too short for them all, and under them PROGRAMS
//! (`open-programs`) opens the list, its search and its title as a sheet from the bottom (`NavicustOverlay`), the keys
//! held to them while it is open (its controls' names begin with `programs`). A program taken from it shuts it, the
//! piece in hand over the board, which taps put down as before; a tap on the shade or Back shuts it with nothing
//! taken. With a piece in hand PROGRAMS is PUT AWAY, which puts it away into the list, as a click on the list does.
//!
//! **A phone's buttons turn and compress the piece in hand** (a touch screen has no wheel, keys or shoulders): while
//! one is in hand, two turns (`turn-back`, `turn`) and COMPRESS where it has two shapes (`compress`), upright before
//! PUT AWAY, sideways in the column beside the board where the effects and the bugs were. They do what L, R and C do.

use nettai_ui::Control;
use crate::control::{ControlExt, Part};
use crate::builds::grid::{self, Edit, GridData, Held, tone};
use crate::input::Acts;
use crate::builds::overview;
use crate::input::{Action, KeyPress};
use crate::screens::builds::editor::{self, Draft, Tab};
use crate::shell::Shell;
use crate::sound::Cue;
use nettai_battle::Content;
use nettai_content_api::{EntryHandle, Registry};
use nettai_match::Side;
use nettai_match::build::{Checked, Overview, Stat};
use nettai_match::ruleset::Item;
use nettai_ui::{BuildWords, CellKind, Crossing, ColorSlot, EditorTab, EffectKind, EffectLine, BoardCell, NavicustView, NavicustWords, PieceCell, ProgramCard, ProgramColor, ProgramDetail, ProgramRow, ProgramState, ProgramsView, SheetBoard};
use i_slint_backend_winit::winit::keyboard::KeyCode;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tayne_battlenetwork::navicust::{self as page, Pointer, Wheel};
use std::collections::HashMap;
use std::sync::Arc;

/// The sorts of the list, in the order its select lists them (the UI's `NavicustWords.sorts`): Size is how many cells.
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Library,
    Name,
    Color,
    Size,
}

const SORTS: [Sort; 4] = [Sort::Library, Sort::Name, Sort::Color, Sort::Size];

/// The colors programs come in, in the order that sort has them.
const COLORS: [&str; 6] = ["white", "pink", "yellow", "red", "blue", "green"];

/// The most letters the programs' search has.
const SEARCH_LENGTH: usize = 24;

/// A phone's sheet of the programs: what its controls' names begin with (the list's `programs`, its search's
/// `programs.search`), and the tab's button that opens it.
const SHEET: Part = Part::Programs;
const OPEN: Control = Control::OpenPrograms;

/// A phone's buttons for the piece in hand: a quarter turn back and one clockwise, and compressing it.
const TURN_BACK: Control = Control::TurnBack;
const TURN: Control = Control::Turn;
const COMPRESS: Control = Control::Compress;

#[derive(Default)]
pub struct Navicust {
    /// The game's grid, read once (`Some(None)`: its data draw no board).
    data: Option<Option<GridData>>,
    /// The drawn grid: its first row and column on the engine's grid, and how many cells a side.
    first: i32,
    columns: i32,
    /// The game's programs, each once, in its library's order; the list, those of them whose names hold the search;
    /// and the color chosen for each, by its place among the program's (one not chosen yet: `color`).
    programs: Vec<u16>,
    search: String,
    /// The sort of the list (`Sort`), and whether it is the other way round.
    sort: usize,
    descending: bool,
    rows: Vec<u16>,
    chosen: HashMap<u16, u8>,
    /// The piece in hand, and the cell of the grid the cursor holds it by.
    held: Option<Held>,
    at: (i32, i32),
    /// The cursor is in the list.
    in_list: bool,
    /// The list's row the pointer is on, which the strip describes in place of what the cursor is on
    /// (`editor::hover`).
    hovered: Option<usize>,
    /// The motion's counts: pieces taken up, quarter turns and the last one's way, pieces that couldn't be put
    /// down.
    lifted: i32,
    turned: i32,
    turn_way: i32,
    refused: i32,
    /// The piece in hand was moved last (it glides to the cell), not taken up (it is there at once).
    glide: bool,
    /// Why the last piece couldn't be put down, until it moves.
    notice: Option<String>,
    /// The bugs shown last (one that wasn't there pulses).
    bugs: Option<Vec<String>>,
    /// The wheel's way toward the next quarter turn.
    wheel: Wheel,
    /// The pointer is over the list with a piece in hand: a click there puts it away.
    over_list: bool,
}

/// The square of `n` cells a side from `first`, both ways, of `board` with `parts` on it, as the UI's `Board` draws it.
fn board_drawn(d: &GridData, board: &[Vec<u8>], parts: &[grid::Placed], first: i32, n: i32) -> SheetBoard {
    let taken = d.occupied(parts);
    let mut cells = Vec::with_capacity((n * n).max(0) as usize);
    for y in first..first + n {
        for x in first..first + n {
            let kind = match kind_at(board, x, y) {
                b'o' => CellKind::Board,
                b'f' => CellKind::Out,
                _ => CellKind::None,
            };
            let here = taken.get(&(x, y));
            let on = here.and_then(|&i| parts.get(i));
            // (A corner's crossing is within the piece where its four cells are all of it, else on its edge.)
            let edge = page::edges((x, y), |c| taken.get(&c) == here);
            let crossing = |within: bool| match (here, within) {
                (None, _) => Crossing::None,
                (Some(_), true) => Crossing::Within,
                (Some(_), false) => Crossing::Edge,
            };
            cells.push(BoardCell {
                kind,
                filled: on.is_some(),
                tone: on.map_or_else(Default::default, |p| tone(p.color.as_deref())),
                plus: on.is_some_and(|p| d.plus.contains(&p.piece)),
                top: edge.top,
                right: edge.right,
                bottom: edge.bottom,
                left: edge.left,
                top_left: crossing(edge.within_top_left),
                top_right: crossing(edge.within_top_right),
                bottom_left: crossing(edge.within_bottom_left),
                bottom_right: crossing(edge.within_bottom_right),
            });
        }
    }
    // The board's own cells, which a white line goes around where a ring of out-of-bounds cells is round them.
    let size = board.len() as i32;
    let own: Vec<(i32, i32)> = (0..size).flat_map(|y| (0..size).map(move |x| (x, y))).filter(|&(x, y)| kind_at(board, x, y) == b'o').collect();
    let low = |f: fn(&(i32, i32)) -> i32| own.iter().map(f).min().unwrap_or(0);
    let high = |f: fn(&(i32, i32)) -> i32| own.iter().map(f).max().unwrap_or(0);
    SheetBoard {
        columns: n,
        cells: ModelRc::new(VecModel::from(cells)),
        command: d.command_line.map_or(-1, |r| r as i32 - first),
        ring: board.iter().any(|r| r.contains(&b'f')),
        x: low(|c| c.0) - first,
        y: low(|c| c.1) - first,
        own_columns: high(|c| c.0) - low(|c| c.0) + 1,
        own_rows: high(|c| c.1) - low(|c| c.1) + 1,
    }
}

/// `side`'s board for its build's overview: no larger than its own cells and what is on it take.
pub fn overview_board(d: &GridData, content: &Content, side: &Side) -> SheetBoard {
    let Some(board) = d.board_of(content, side).and_then(|b| d.boards.get(b)) else { return SheetBoard::default() };
    let parts = grid::placed(content, side);
    let on = d.occupied(&parts);
    let size = board.len() as i32;
    let own = (0..size).flat_map(|y| (0..size).map(move |x| (x, y))).filter(|&(x, y)| kind_at(board, x, y) == b'o');
    let ends: Vec<i32> = own.chain(on.keys().copied()).flat_map(|(x, y)| [x, y]).collect();
    let (Some(&first), Some(&last)) = (ends.iter().min(), ends.iter().max()) else { return SheetBoard::default() };
    board_drawn(d, board, &parts, first, last - first + 1)
}

/// What `board` has at a place of the engine's grid: `o` a cell, `f` its frame, `.` none.
fn kind_at(board: &[Vec<u8>], x: i32, y: i32) -> u8 {
    if x < 0 || y < 0 {
        return b'.';
    }
    board.get(y as usize).and_then(|r| r.get(x as usize)).copied().unwrap_or(b'.')
}

/// The part of the engine's grid drawn: its first row and column, and how many a side, the square any of the game's
/// boards has a cell in (EXE6's 7x7; EXE5's and EXE4's 5x5, in its middle).
fn drawn(d: &GridData) -> (i32, i32) {
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for board in &d.boards {
        for (y, row) in board.iter().enumerate() {
            for (x, &c) in row.iter().enumerate() {
                if c != b'.' {
                    lo = lo.min(x.min(y) as i32);
                    hi = hi.max(x.max(y) as i32);
                }
            }
        }
    }
    if lo <= hi { (lo, hi - lo + 1) } else { (0, 0) }
}

/// The overview's numbers, in the order of the stats' words (`NavicustWords.stat`).
fn stats(o: &Overview) -> [Stat; 8] {
    [o.hp, o.attack, o.rapid, o.charge, o.custom, o.mega, o.giga, o.regular_memory]
}

/// What the NaviCust comes to: the overview of `side` (a build of `game`) without its patch cards, so the numbers
/// the NaviCust changes, the abilities its programs give and the bugs it brings, not a card's (the user: "navicust
/// shouldn't display patch card bugs"). `checked` is the whole build's, which is its own where the build has no
/// cards (or its game none). None: the round doesn't start.
fn own_overview(content: &Arc<Content>, game: &str, side: &Side, checked: &mut Checked) -> Option<Overview> {
    let bare = side.without_patch_cards(content);
    if bare == *side { checked.overview(content, side) } else { Checked::of(content, game, &bare).overview(content, &bare) }
}

/// The effects' and the bugs' lines (NaviCust's, and Patch cards' of the cards: `effect_panels`).
pub(super) struct Panels {
    pub effects: Vec<EffectLine>,
    pub bugs: Vec<EffectLine>,
}

/// What overview `alone` comes to, as the EFFECTS and BUGS panels say it: each number it changes, the rules' own
/// stats among them ("Soul time +1"), what gives an ability, each bug by its full name and its level or amount. A bug
/// not among `was` (the bugs said last, which this sets) pulses.
pub(super) fn effect_panels(shell: &Shell, draft: &Draft, alone: Option<&Overview>, was: &mut Option<Vec<String>>) -> Panels {
    let ui = shell.ui();
    let own = ui.global::<NavicustWords>();
    let say = ui.global::<BuildWords>();
    let (effects, bugs) = draft.with_words(shell, |words| {
        let mut effects: Vec<String> = alone
            .iter()
            .flat_map(|o| stats(o).into_iter().enumerate())
            .filter(|(_, s)| s.added() != 0)
            .map(|(i, s)| {
                // (The Regular memory's is in MB.)
                let n = s.added();
                let by = if i == 7 { format!("{}{}", if n > 0 { "+" } else { "" }, say.invoke_megabytes(n)) } else { format!("{n:+}") };
                own.invoke_stat(i as i32, by.into()).to_string()
            })
            .collect();
        effects.extend(alone.iter().flat_map(|o| o.stats.iter()).filter(|s| s.stat.added() != 0).map(|s| format!("{} {:+}", overview::stat_name(words, s), s.stat.added())));
        effects.extend(alone.iter().flat_map(|o| o.abilities.iter()).map(|&s| overview::source(words, s)));
        let bugs: Vec<(String, String)> = alone.iter().flat_map(|o| o.bugs.iter()).map(|b| overview::bug(words, b)).collect();
        (effects, bugs)
    });
    let said = |(n, e): &(String, String)| if e.is_empty() { n.clone() } else { format!("{n} {e}") };
    let before = was.replace(bugs.iter().map(said).collect());
    let effect_lines: Vec<EffectLine> = effects.iter().map(|e| EffectLine { kind: EffectKind::Effect, text: e.into(), ..Default::default() }).collect();
    let bug_lines: Vec<EffectLine> = bugs
        .iter()
        .map(|b| EffectLine { kind: EffectKind::Bug, text: b.0.as_str().into(), extent: b.1.as_str().into(), fresh: before.as_ref().is_some_and(|was| !was.contains(&said(b))) })
        .collect();
    Panels {
        effects: effect_lines,
        bugs: bug_lines,
    }
}

/// A piece's cells, each from (dx, dy), with the sides of it that are the piece's edge and whether the crossing at
/// its lower right corner is within it.
fn piece(cells: &[(i32, i32)], (dx, dy): (i32, i32)) -> Vec<PieceCell> {
    cells
        .iter()
        .map(|&(x, y)| {
            let at = page::edges((x, y), |c| cells.contains(&c));
            PieceCell { x: x - dx, y: y - dy, top: at.top, right: at.right, bottom: at.bottom, left: at.left, corner: at.within_bottom_right }
        })
        .collect()
}

/// The color bar's boxes: `slots` of them, each one of `colors` (the colors placed, in the order placed) or empty, then
/// one for each color past them, which spills out of the bar (the color bug's).
fn color_bar(colors: &[String], slots: usize) -> Vec<ColorSlot> {
    (0..slots.max(colors.len())).map(|i| ColorSlot { tone: colors.get(i).map_or_else(Default::default, |c| tone(Some(c))), filled: i < colors.len() }).collect()
}

impl Navicust {
    /// The game's grid, read the first time it is asked for, and the part of the engine's grid drawn: what any of
    /// the game's boards has a cell on (EXE6's 7x7, EXE5's and EXE4's 5x5 in its middle).
    fn grid(&mut self, draft: &Draft) -> Option<&GridData> {
        if self.data.is_none() {
            let content = draft.content();
            let module = crate::builds::module_data(content, &draft.kit.game, grid::MODULE);
            let data = grid::read(content, module.as_ref());
            if let Some(d) = &data {
                (self.first, self.columns) = drawn(d);
            }
            self.data = Some(data);
        }
        self.data.as_ref().and_then(Option::as_ref)
    }

    /// A drawn cell's place on the engine's grid, by its index in the drawn grid.
    fn cell_at(&self, index: i32) -> (i32, i32) {
        let n = self.columns.max(1);
        (self.first + index.max(0) % n, self.first + index.max(0) / n)
    }

    /// The drawn cell's index of a place on the engine's grid.
    fn index_of(&self, (x, y): (i32, i32)) -> i32 {
        (y - self.first) * self.columns + (x - self.first)
    }

    /// The game's programs in its library's order, each once.
    fn list(&mut self, draft: &Draft) {
        let Some(d) = self.grid(draft).cloned() else { return self.programs.clear() };
        let content = draft.content();
        let mut programs: Vec<((), EntryHandle)> = content.defs.entries_of(&d.collection).into_iter().map(|h| ((), h)).collect();
        draft.kit.order.entries(content, &d.collection, &mut programs);
        self.programs = programs.iter().map(|&(_, h)| h.0).collect();
    }

    /// The list's rows: the programs whose names, as the window says them, hold the search (any case), all of them
    /// with none.
    fn search_list(&mut self, shell: &Shell, draft: &Draft) {
        let wanted = self.search.to_lowercase();
        self.rows = draft.with_words(shell, |words| {
            let mut rows: Vec<u16> = self.programs.iter().copied().filter(|&piece| wanted.is_empty() || words.names.entry(EntryHandle(piece)).to_lowercase().contains(&wanted)).collect();
            match self.sorted() {
                Sort::Library => {}
                Sort::Name => rows.sort_by_cached_key(|&piece| words.names.entry(EntryHandle(piece)).to_lowercase()),
                Sort::Color => rows.sort_by_cached_key(|&piece| self.color_name(draft, piece).and_then(|name| COLORS.iter().position(|c| *c == name)).unwrap_or(COLORS.len())),
                Sort::Size => rows.sort_by_cached_key(|&piece| self.data.iter().flatten().map(|d| page::boxed(&d.shape(piece, false, 0)).0.iter().filter(|&&c| c).count()).sum::<usize>()),
            }
            if self.descending {
                rows.reverse();
            }
            rows
        });
    }

    /// The color chosen for `piece` (its place among its colors): the one chosen on its row, else that of the copy
    /// the build has placed first, else its first.
    fn color(&self, draft: &Draft, piece: u16) -> u8 {
        if let Some(&c) = self.chosen.get(&piece) {
            return c;
        }
        let Some(Some(d)) = &self.data else { return 0 };
        let placed = grid::placed(draft.content(), draft.side()).into_iter().find(|p| p.piece == piece).and_then(|p| p.color);
        placed.and_then(|name| d.colors.get(&piece)?.iter().position(|c| *c == name)).unwrap_or(0) as u8
    }

    /// The name of the color chosen for `piece`.
    fn color_name(&self, draft: &Draft, piece: u16) -> Option<String> {
        self.data.as_ref()?.as_ref()?.colors.get(&piece)?.get(self.color(draft, piece) as usize).cloned()
    }

    fn sorted(&self) -> Sort {
        SORTS[self.sort.min(SORTS.len() - 1)]
    }

    /// The list is sorted or searched anew: it is shown from its top.
    fn relist(&mut self, shell: &mut Shell, draft: &Draft) {
        self.search_list(shell, draft);
        self.hovered = None;
        self.show_list(shell, draft);
        self.show_strip(shell, draft);
        shell.nav.list_to_top(&shell.ui(), Control::Programs);
    }

    fn sort_by(&mut self, shell: &mut Shell, draft: &Draft, sort: usize) {
        let sort = sort.min(SORTS.len() - 1);
        // (The largest first.)
        if self.sort != sort {
            self.descending = SORTS[sort] == Sort::Size;
        }
        self.sort = sort;
        self.relist(shell, draft);
    }

    /// Row `row`'s program in its color chosen.
    fn row(&self, draft: &Draft, row: usize) -> Option<(u16, u8)> {
        self.rows.get(row).map(|&piece| (piece, self.color(draft, piece)))
    }

    /// How many colors `piece` comes in.
    fn colors(&self, piece: u16) -> usize {
        match &self.data {
            Some(Some(d)) => d.colors.get(&piece).map_or(1, Vec::len).max(1),
            _ => 1,
        }
    }

    /// Choose color `color` for row `row`'s program: its row and the strip show it, and the next copy taken is of it.
    fn choose_color(&mut self, shell: &mut Shell, draft: &Draft, row: usize, color: usize) {
        let Some(&piece) = self.rows.get(row) else { return };
        if color >= self.colors(piece) {
            return;
        }
        self.chosen.insert(piece, color as u8);
        self.show_list(shell, draft);
        self.show_strip(shell, draft);
    }

    /// C on a program's card: its next color, or its first after its last. Whether the cursor is on a card with colors to
    /// choose from.
    fn next_color(&mut self, shell: &mut Shell, draft: &Draft) -> bool {
        let Some((row, piece)) = self.focused_row(shell).and_then(|row| Some((row, *self.rows.get(row)?))) else { return false };
        let colors = self.colors(piece);
        if colors < 2 {
            return false;
        }
        self.choose_color(shell, draft, row, (self.color(draft, piece) as usize + 1) % colors);
        shell.sound.play(Cue::Cursor);
        true
    }

    /// The board of the build, as the game's data have it.
    fn board<'d>(d: &'d GridData, draft: &Draft) -> Option<&'d Vec<Vec<u8>>> {
        d.board_of(draft.content(), draft.side()).and_then(|b| d.boards.get(b))
    }

    /// The board, the pieces on it and the piece in hand.
    fn show_board(&self, shell: &Shell, draft: &Draft) {
        let ui = shell.ui();
        let view = ui.global::<NavicustView>();
        let Some(Some(d)) = &self.data else { return view.set_board(false) };
        let Some(board) = Navicust::board(d, draft) else { return view.set_board(false) };
        let parts = grid::placed(draft.content(), draft.side());
        let SheetBoard { columns, cells, command, ring, x, y, own_columns, own_rows } = board_drawn(d, board, &parts, self.first, self.columns);
        view.set_board(true);
        view.set_columns(columns);
        view.set_cells(cells);
        view.set_command(command);
        view.set_ring(ring);
        view.set_board_x(x);
        view.set_board_y(y);
        view.set_board_columns(own_columns);
        view.set_board_rows(own_rows);
        view.set_placed(parts.len() as i32);
        view.set_clearable(!self.empty(draft));
        // The color bar, as the game's NaviCust screen has it (docs/design/app-ui.md §2.76): its slots each a color
        // placed, in the order placed, or empty; then each color past them, spilling out of it (the color bug).
        let (bar, slots) = match d.color_bar {
            Some(slots) => (color_bar(&grid::colors_placed(&parts), slots), slots),
            None => (Vec::new(), 0),
        };
        view.set_color_bar(ModelRc::new(VecModel::from(bar)));
        view.set_bar_slots(slots as i32);
        view.set_bar_room(slots.max(d.colors_in_all()) as i32);
        // The piece in hand, by its cells from the cell it is held by.
        match &self.held {
            Some(h) => {
                let shape = d.shape(h.piece, h.compressed, h.rotation);
                let (cx, cy) = (self.at.0 - h.grab.0, self.at.1 - h.grab.1);
                let held = piece(&grid::cells(&shape, (cx, cy)), self.at);
                let color = d.colors.get(&h.piece).and_then(|c| c.get(h.color as usize)).cloned();
                view.set_held_fits(d.misfit(board, &parts, &shape, cx, cy).is_none());
                view.set_held(ModelRc::new(VecModel::from(held)));
                view.set_held_tone(tone(color.as_deref()));
                view.set_held_plus(d.plus.contains(&h.piece));
                // (C's hint: Uncompress where it can be: the user, "compress key on the navicust view should say
                // uncompress if uncompress is possible".)
                view.set_held_compresses(d.compresses(h.piece));
                view.set_held_compressed(h.compressed && d.compresses(h.piece));
                view.set_glide(self.glide);
                view.set_grab_x(self.at.0 - self.first);
                view.set_grab_y(self.at.1 - self.first);
                view.set_holding(true);
            }
            None => view.set_holding(false),
        }
        view.set_over_list(self.held.is_some() && self.over_list);
        view.set_lifted(self.lifted);
        view.set_turned(self.turned);
        view.set_turn_way(self.turn_way);
        view.set_refused_seq(self.refused);
        view.set_notice(self.notice.clone().unwrap_or_default().into());
    }

    /// The build's problems about a placed copy of program `piece` (its place in the list, from 0), the ruleset's among
    /// them (a program it holds back, or a version's in a build that mixes versions under one version per build).
    fn problems<'d>(draft: &'d Draft, piece: u16) -> Vec<&'d nettai_match::check::Problem> {
        let parts = grid::placed(draft.content(), draft.side());
        let at: Vec<usize> = parts.iter().enumerate().filter(|(_, p)| p.piece == piece).map(|(i, _)| i).collect();
        let mixed = draft.mixing(Registry::Entry, &Item::of(piece)).filter(|_| !at.is_empty());
        let own = draft.checked.problems.iter().filter(|p| p.field.as_deref() == Some(grid::PIECES_FIELD) && at.iter().any(|&e| p.at(e)));
        own.chain(mixed).collect()
    }

    /// The NaviCust's problems about no placed program (its board's size, a NaviCust on a navi that compiles none, a
    /// fact of it a build made by hand states wrong): every program's strip says them after its own
    /// (docs/design/app-ui.md §2.66).
    fn unplaced<'d>(&self, draft: &'d Draft) -> Vec<&'d nettai_match::check::Problem> {
        let placed = grid::placed(draft.content(), draft.side()).len();
        let on_a_piece = |p: &nettai_match::check::Problem| {
            matches!(p.what, nettai_match::Wrong::Mixed { .. }) || (p.field.as_deref() == Some(grid::PIECES_FIELD) && p.entry.is_some_and(|e| e < placed))
        };
        draft.pane_problems(&self.fields(draft.content()), false).into_iter().filter(|p| !on_a_piece(p)).collect()
    }

    /// The list: each program in its color chosen, its colors, where that color's part is and how many copies of it
    /// are placed, its name red where the build's problems are about a placed copy; over it, on a phone, what the game's
    /// rules have against the NaviCust, a placed program or the whole (docs/design/app-ui.md §2.66).
    fn show_list(&self, shell: &Shell, draft: &Draft) {
        let ui = shell.ui();
        let view = ui.global::<NavicustView>();
        let cards = ui.global::<ProgramsView>();
        view.set_in_list(self.in_list);
        cards.set_sort(self.sort as i32);
        cards.set_descending(self.descending);
        let Some(Some(d)) = &self.data else { return cards.set_cards(ModelRc::default()) };
        let parts = grid::placed(draft.content(), draft.side());
        let board = Navicust::board(d, draft);
        let rows: Vec<ProgramCard> = draft.with_words(shell, |words| {
            self.rows
                .iter()
                .map(|&piece| {
                    let color = self.color(draft, piece);
                    let name = d.colors.get(&piece).and_then(|c| c.get(color as usize)).cloned();
                    // (The ruleset holds a program back whole: each of its colors' parts with it.)
                    let allowed = draft.allows(grid::PIECES_FIELD, piece);
                    let colors: Vec<ProgramColor> = d.colors.get(&piece).into_iter().flatten().map(|c| ProgramColor { tone: tone(Some(c)) }).collect();
                    let copies: Vec<&grid::Placed> = parts.iter().filter(|p| p.piece == piece).collect();
                    // (The build's problems are about a placed copy of it: the game's rules', or the ruleset holds it back.)
                    let flagged = !Navicust::problems(draft, piece).is_empty();
                    // (A copy over the ring is out of bounds: no error, the rules bug it.)
                    let out = copies.iter().any(|p| board.is_some_and(|b| grid::cells(&d.shape(p.piece, p.compressed, p.rotation), (p.x, p.y)).iter().any(|&(x, y)| kind_at(b, x, y) == b'f')));
                    let state = match &self.held {
                        Some(h) if h.piece == piece => ProgramState::Held,
                        _ if out => ProgramState::Out,
                        _ if !copies.is_empty() => ProgramState::Placed,
                        // (One the build's ruleset doesn't allow says so in the error red where it isn't
                        // placed, the row dimmed: it can't be taken. A build that has it placed all the same says
                        // where, its name in the error red.)
                        _ if !allowed => ProgramState::NotAllowed,
                        _ => ProgramState::None,
                    };
                    let row = ProgramRow {
                        name: words.names.entry(EntryHandle(piece)).into(),
                        tone: tone(name.as_deref()),
                        plus: d.plus.contains(&piece),
                        state,
                        copies: copies.len() as i32,
                        colors: ModelRc::new(VecModel::from(colors)),
                        color: color as i32,
                        flagged,
                    };
                    let shapes = self.detail(words, piece, color);
                    ProgramCard { row, description: shapes.description, shape: shapes.shape, columns: shapes.columns, compressed: shapes.compressed, compressed_columns: shapes.compressed_columns }
                })
                .collect()
        });
        cards.set_cards(ModelRc::new(VecModel::from(rows)));
        view.set_problems(draft.pane_line(shell, &self.fields(draft.content()), false).into());
    }

    /// What the NaviCust does and the bugs it brings (`own_overview`: each number it changes, the rules' own stats
    /// among them ("Soul time +1"), the programs at work that give an ability, each bug by its full name and its
    /// level or amount); a patch card's bugs aren't its. A bug that wasn't there before pulses.
    fn show_effects(&mut self, shell: &Shell, draft: &mut Draft) {
        let content = draft.content().clone();
        let side = draft.side().clone();
        let game = draft.kit.game.clone();
        let alone = own_overview(&content, &game, &side, &mut draft.checked);
        let panels = effect_panels(shell, draft, alone.as_ref(), &mut self.bugs);
        let ui = shell.ui();
        let view = ui.global::<NavicustView>();
        view.set_effects(ModelRc::new(VecModel::from(panels.effects)));
        view.set_bugs(ModelRc::new(VecModel::from(panels.bugs)));
    }

    /// Everything shown anew: the build changed.
    fn changed(&mut self, shell: &Shell, draft: &mut Draft) {
        self.show_board(shell, draft);
        self.show_list(shell, draft);
        self.show_effects(shell, draft);
        self.show_strip(shell, draft);
    }

    /// Apply a grid edit to the build (and the piece in hand): whether the build changed.
    fn edit(&mut self, draft: &mut Draft, edit: Edit) -> bool {
        let Some(Some(d)) = &self.data else { return false };
        let held = &mut self.held;
        draft.edit(|content, side| grid::edit(d, content, side, held, edit))
    }

    /// Take a new copy of row `row`'s program in hand, its middle on the board's, whether or not copies of it are
    /// placed: compressed where it compresses, unless a copy already placed in its color says otherwise (a save
    /// compresses every copy of a program in one color alike).
    fn take(&mut self, shell: &mut Shell, draft: &mut Draft, row: usize) {
        let Some((piece, color)) = self.row(draft, row) else { return };
        // (One the build's ruleset holds back isn't taken: the strip says so, docs/design/app-ui.md §2.68.)
        if !draft.allows(grid::PIECES_FIELD, piece) {
            self.notice = Some(shell.ui().global::<BuildWords>().invoke_not_allowed_here().to_string());
            shell.sound.play(Cue::Refused);
            self.show_board(shell, draft);
            return;
        }
        let Some(Some(d)) = &self.data else { return };
        let name = d.colors.get(&piece).and_then(|c| c.get(color as usize)).cloned();
        // (Compressed, where it compresses (the user: "navicust pieces should default to compressed in the
        // editor"), unless a copy in its color is placed uncompressed: a save compresses every copy alike.)
        let copies: Vec<bool> = grid::placed(draft.content(), draft.side()).iter().filter(|p| p.piece == piece && p.color == name).map(|p| p.compressed).collect();
        let compressed = copies.first().copied().unwrap_or_else(|| d.compresses(piece));
        // (A piece already in hand from the board goes back where it was.)
        let changed = self.edit(draft, Edit::Hold(piece, color, compressed));
        let Some(board) = self.data.as_ref().and_then(Option::as_ref).and_then(|d| Navicust::board(d, draft)) else { return };
        let middle = board.len() as i32 / 2;
        self.at = (middle, middle);
        // (Where the pointer is, the mouse's next move says.)
        self.over_list = false;
        self.lifted += 1;
        self.glide = false;
        self.notice = None;
        shell.sound.play(Cue::Pick);
        if changed {
            self.changed(shell, draft);
        } else {
            self.show_board(shell, draft);
            self.show_list(shell, draft);
        }
        // (A phone's sheet shuts: the piece in hand is over the board.)
        self.close_sheet(shell);
        shell.nav.focus(Control::Cell, self.index_of(self.at));
    }

    /// Enter on cell (x, y): the piece in hand put down there (by the cell it is held by), or the piece there
    /// picked up by it. Whether the piece in hand couldn't be put down (it shakes, and the line says why).
    fn press(&mut self, shell: &mut Shell, draft: &mut Draft, at: (i32, i32)) -> bool {
        let Some(Some(d)) = &self.data else { return false };
        let parts = grid::placed(draft.content(), draft.side());
        match &self.held {
            Some(h) => {
                let (cx, cy) = (at.0 - h.grab.0, at.1 - h.grab.1);
                let shape = d.shape(h.piece, h.compressed, h.rotation);
                let misfit = Navicust::board(d, draft).and_then(|b| d.misfit(b, &parts, &shape, cx, cy));
                if let Some(wrong) = misfit {
                    self.refused += 1;
                    self.notice = Some(draft.with_words(shell, |words| words.wrong(&wrong)));
                    shell.sound.play(Cue::Refused);
                    self.show_board(shell, draft);
                    return true;
                }
                let dropped = piece(&grid::cells(&shape, (cx, cy)), (self.first, self.first));
                if self.edit(draft, Edit::Place(cx, cy)) {
                    self.notice = None;
                    shell.sound.play(Cue::Pick);
                    let ui = shell.ui();
                    let view = ui.global::<NavicustView>();
                    view.set_dropped(ModelRc::new(VecModel::from(dropped)));
                    view.set_dropped_seq(view.get_dropped_seq() + 1);
                    self.changed(shell, draft);
                }
            }
            None => {
                let Some(&i) = d.occupied(&parts).get(&at) else { return false };
                if self.edit(draft, Edit::PickUp(i, at.0, at.1)) {
                    self.at = at;
                    self.over_list = false;
                    self.lifted += 1;
                    self.glide = false;
                    shell.sound.play(Cue::Pick);
                    self.changed(shell, draft);
                }
            }
        }
        false
    }

    /// The placed piece at `i` taken off (Del or a right click on it, or on its program's row: its last copy).
    fn take_off(&mut self, shell: &mut Shell, draft: &mut Draft, i: Option<usize>) {
        match i {
            Some(i) if self.edit(draft, Edit::Remove(i)) => {
                shell.sound.play(Cue::Back);
                self.changed(shell, draft);
            }
            _ => shell.sound.play(Cue::Refused),
        }
    }

    /// Nothing is placed, nor picked up off the board: CLEAR has nothing to take off.
    fn empty(&self, draft: &Draft) -> bool {
        grid::placed(draft.content(), draft.side()).is_empty() && self.held.as_ref().is_none_or(|h| h.origin.is_none())
    }

    /// CLEAR, answered: every placed program taken off the board (the board kept), and the piece in hand dropped, as
    /// one change. The cursor goes to the list.
    fn clear(&mut self, shell: &mut Shell, draft: &mut Draft) {
        let changed = self.edit(draft, Edit::Clear);
        self.notice = None;
        self.over_list = false;
        if changed {
            shell.sound.play(Cue::Back);
        }
        self.changed(shell, draft);
        if shell.scale.phone {
            shell.nav.focus(OPEN, 0);
        } else {
            shell.nav.focus(Control::Programs, 0);
        }
    }

    /// The last copy on the board of row `row`'s program: in the color chosen, or in any where none is.
    fn last_copy(&self, draft: &Draft, row: usize) -> Option<usize> {
        let Some(Some(d)) = &self.data else { return None };
        let (piece, color) = self.row(draft, row)?;
        let name = d.colors.get(&piece).and_then(|c| c.get(color as usize)).cloned();
        let parts = grid::placed(draft.content(), draft.side());
        parts.iter().rposition(|p| p.piece == piece && p.color == name).or_else(|| parts.iter().rposition(|p| p.piece == piece))
    }

    /// The piece in hand back where it came from, nothing shown: one picked up off the board goes back on it, one
    /// taken from the list back into it. Whether the build changed.
    fn let_go(&mut self, draft: &mut Draft) -> bool {
        let Some(from_board) = self.held.as_ref().map(|h| h.origin.is_some()) else { return false };
        let changed = self.edit(draft, if from_board { Edit::PutBack } else { Edit::Drop });
        self.held = None;
        changed
    }

    /// The piece in hand back where it came from (a click off the board and the list).
    fn put_back(&mut self, shell: &mut Shell, draft: &mut Draft) {
        if self.held.is_none() {
            return;
        }
        self.let_go(draft);
        shell.sound.play(Cue::Back);
        self.changed(shell, draft);
    }

    /// The piece in hand over cell `at`, as the mouse takes it (the cursor goes there where it is a cell).
    fn follow(&mut self, shell: &mut Shell, draft: &Draft, at: (i32, i32)) {
        self.at = at;
        self.glide = true;
        self.notice = None;
        self.focus_cell(shell, at);
        self.show_board(shell, draft);
    }

    /// The cursor to cell `at`, where it is one (EXE6's corners aren't).
    fn focus_cell(&self, shell: &mut Shell, at: (i32, i32)) {
        let index = self.index_of(at);
        let real = shell.nav.registry().borrow().rect(&crate::nav::Key::new(Control::Cell, index)).is_some();
        if real {
            shell.nav.focus(Control::Cell, index);
        }
    }

    /// The drawn grid's cell under window point `at`, from where the view lays its cells out; none off the grid.
    fn cell_under(&self, shell: &Shell, at: (f32, f32)) -> Option<(i32, i32)> {
        let registry = shell.nav.registry();
        let registry = registry.borrow();
        let (x, y) = page::cell_under(at, self.columns, |i| registry.rect(&crate::nav::Key::new(Control::Cell, i)))?;
        Some((self.first + x, self.first + y))
    }

    /// Whether window point `at` is over the list (its rows and the room under them): a click
    /// there with a piece in hand puts it away into it.
    fn on_list(shell: &Shell, at: (f32, f32)) -> bool {
        editor::over(shell, &[Control::Programs], at)
    }

    /// The pointer at `at` with no button held (or just let go), a piece in hand: over the board, the piece follows
    /// it from cell to cell (off the board it stays at the last cell it was over); over the list, the list shows that
    /// a click there puts it away.
    fn hover(&mut self, shell: &mut Shell, draft: &Draft, at: (f32, f32)) {
        let cell = self.cell_under(shell, at);
        let over_list = cell.is_none() && Navicust::on_list(shell, at);
        let moved = cell.filter(|&c| c != self.at);
        let shown = over_list != self.over_list;
        self.over_list = over_list;
        match moved {
            Some(c) => self.follow(shell, draft, c),
            None if shown => self.show_board(shell, draft),
            None => {}
        }
    }

    /// What the mouse did. A click acts as the button goes down, so a press that moves before it is let go is the same
    /// click, and the held button carries nothing.
    fn pointed(&mut self, shell: &mut Shell, draft: &mut Draft, did: Pointer) {
        match did {
            // (A click on a program's row takes a new copy of it; with a piece in hand, it puts that away into the
            // list: "drag it back to where it came from".)
            Pointer::PressRow(row) => {
                shell.nav.used_pointer();
                self.wheel = Wheel::default();
                if self.held.is_some() {
                    self.put_away(shell, draft);
                } else {
                    self.activate(shell, draft, Control::Programs, row);
                }
            }
            // (A click on the board puts the piece in hand down on the cell clicked, or it shakes and stays in hand;
            // with none, it picks up the placed piece there. One beside the cells puts the piece in hand back.)
            Pointer::PressBoard(place) => {
                shell.nav.used_pointer();
                self.wheel = Wheel::default();
                match (self.held.is_some(), self.cell_under(shell, place)) {
                    (true, Some(at)) => {
                        self.follow(shell, draft, at);
                        self.press(shell, draft, at);
                    }
                    (true, None) => self.put_back(shell, draft),
                    (false, Some(at)) => {
                        self.press(shell, draft, at);
                        self.focus_cell(shell, at);
                    }
                    (false, None) => {}
                }
            }
            // (Let go, the piece in hand comes under the pointer, and follows it.)
            Pointer::Over(place) if self.held.is_some() => self.hover(shell, draft, place),
            // (A notch turns it a quarter; a trackpad's small steps add up to one.)
            Pointer::Wheel(by) if self.held.is_some() => {
                if let Some(clockwise) = self.wheel.turned(by) {
                    self.turn(shell, draft, clockwise);
                }
            }
            // (A right click puts the piece in hand away into the list, whoever took it and from where: off the
            // board, never back where it was.)
            Pointer::PressRight(_) if self.held.is_some() => self.put_away(shell, draft),
            // (A click off the board and the list's rows with a piece in hand: on the list (the room under its rows),
            // it is put away into it; anywhere else, it goes back where it was, and a new copy, which had no place,
            // goes away.)
            Pointer::PressOff(place) if self.held.is_some() => {
                if Navicust::on_list(shell, place) {
                    self.put_away(shell, draft);
                } else {
                    self.put_back(shell, draft);
                }
            }
            // (With nothing in hand, a right click on a placed piece takes it off, as Del does; the cursor comes to
            // it first, as a click's does.)
            Pointer::PressRight(place) => {
                let Some(at) = self.cell_under(shell, place) else { return };
                shell.nav.used_pointer();
                self.focus_cell(shell, at);
                let Some(Some(d)) = &self.data else { return };
                let parts = grid::placed(draft.content(), draft.side());
                if let Some(&i) = d.occupied(&parts).get(&at) {
                    self.take_off(shell, draft, Some(i));
                }
            }
            _ => {}
        }
    }

    /// The piece in hand turned a quarter (`clockwise`, or back), about the cell it is held by.
    fn turn(&mut self, shell: &mut Shell, draft: &mut Draft, clockwise: bool) {
        self.edit(draft, Edit::Turn(clockwise));
        self.turned += 1;
        self.turn_way = if clockwise { 1 } else { -1 };
        self.notice = None;
        shell.sound.play(Cue::Cursor);
        self.show_board(shell, draft);
    }

    /// The piece in hand compressed, or not: refused where it has one shape alone.
    fn compress(&mut self, shell: &mut Shell, draft: &mut Draft) {
        let compresses = matches!((&self.data, &self.held), (Some(Some(d)), Some(h)) if d.compresses(h.piece));
        if !compresses {
            return shell.sound.play(Cue::Refused);
        }
        // (Its other shape is turned as it is and about the same middle, so it doesn't move: the cursor goes to the
        // cell it is held by, which is the one it was held by where the shape still has it.)
        let before = self.held.as_ref().map(|h| h.grab).unwrap_or_default();
        self.edit(draft, Edit::Compress);
        let after = self.held.as_ref().map(|h| h.grab).unwrap_or_default();
        self.at = (self.at.0 - before.0 + after.0, self.at.1 - before.1 + after.1);
        self.glide = false;
        self.notice = None;
        shell.sound.play(Cue::Cursor);
        self.show_board(shell, draft);
        if after != before {
            shell.nav.focus(Control::Cell, self.index_of(self.at));
        }
    }

    /// The piece in hand put away into the list (as the game's NaviCust does with B): one picked up off the board
    /// is taken off it.
    fn put_away(&mut self, shell: &mut Shell, draft: &mut Draft) {
        self.edit(draft, Edit::Drop);
        self.held = None;
        self.notice = None;
        shell.sound.play(Cue::Back);
        self.show_board(shell, draft);
        self.show_list(shell, draft);
        self.show_strip(shell, draft);
    }

    /// A phone's sheet of the programs opens, the focus on the list's first row (on its search, where the list is
    /// empty).
    fn open_sheet(&mut self, shell: &mut Shell) {
        let to = if self.rows.is_empty() { crate::nav::Key::new(Control::ProgramsSearch, 0) } else { crate::nav::Key::new(Control::Programs, 0) };
        editor::show_sheet(shell, EditorTab::Navicust);
        shell.nav.open(SHEET, to);
    }

    /// The sheet shuts, if it is open (the focus back where it was under it): whether it was.
    fn close_sheet(&mut self, shell: &mut Shell) -> bool {
        if !editor::sheet_open(shell, EditorTab::Navicust) {
            return false;
        }
        editor::show_sheet(shell, EditorTab::None);
        shell.nav.close(SHEET);
        true
    }

    /// The list's row the cursor is on, if it is on one.
    fn focused_row(&self, shell: &Shell) -> Option<usize> {
        shell.nav.focused().filter(|k| k.id == Control::Programs).map(|k| k.index.max(0) as usize)
    }

    /// The cell the cursor is on, if it is on one.
    fn focused_cell(&self, shell: &Shell) -> Option<(i32, i32)> {
        shell.nav.focused().filter(|k| k.id == Control::Cell).map(|k| self.cell_at(k.index))
    }

    /// The program under the cursor, in its color (its place among the program's): the piece in hand, the piece
    /// placed on the cell the cursor is on, or the list's row; and whether it is a placed piece the cursor is on, or
    /// a placed program's row (Del takes it off, or its last copy).
    fn under_cursor(&self, shell: &Shell, draft: &Draft) -> (Option<(u16, u8)>, bool) {
        let Some(Some(d)) = &self.data else { return (None, false) };
        if let Some(h) = &self.held {
            return (Some((h.piece, h.color)), false);
        }
        let color_of = |piece: u16, name: &Option<String>| name.as_ref().and_then(|n| d.colors.get(&piece)?.iter().position(|c| c == n)).unwrap_or(0) as u8;
        let parts = grid::placed(draft.content(), draft.side());
        match shell.nav.focused() {
            Some(k) if k.id == Control::Cell => match d.occupied(&parts).get(&self.cell_at(k.index)).and_then(|&i| parts.get(i)) {
                Some(p) => (Some((p.piece, color_of(p.piece, &p.color))), true),
                None => (None, false),
            },
            Some(k) if k.id == Control::Programs => {
                let row = self.row(draft, k.index.max(0) as usize);
                let placed = row.is_some_and(|(piece, _)| parts.iter().any(|p| p.piece == piece));
                (row, placed)
            }
            _ => (None, false),
        }
    }

    /// The strip across the top: the program under the cursor (while the pointer is on a row of the list and no piece
    /// is in hand, that row's), by its shape and compressed shape, its name in its color, the game's description of it
    /// and the colors it comes in, and at its top right where nothing was refused what the build's problems have against
    /// a placed copy of it, the ruleset's among them, then what is against the NaviCust and about no placed program
    /// (docs/design/app-ui.md §2.66); and the footer's hints
    /// for a placed piece (or a placed program's row) under the cursor.
    fn show_strip(&self, shell: &Shell, draft: &Draft) {
        let (program, on_piece) = self.under_cursor(shell, draft);
        let hovered = self.hovered.filter(|_| self.held.is_none()).and_then(|r| self.row(draft, r));
        let program = hovered.or(program);
        let ui = shell.ui();
        let view = ui.global::<NavicustView>();
        view.set_on_piece(on_piece);
        view.set_on_colors(self.held.is_none() && self.focused_row(shell).and_then(|r| self.rows.get(r)).is_some_and(|&p| self.colors(p) > 1));
        let fault = program.map(|(piece, _)| draft.line(shell, Navicust::problems(draft, piece).into_iter().chain(self.unplaced(draft)))).unwrap_or_default();
        view.set_fault(fault.into());
        view.set_detail(program.map(|(piece, color)| draft.with_words(shell, |words| self.detail(words, piece, color))).unwrap_or_default());
    }

    /// What there is to say of program `piece` in its color `color`: its name, what it does, its shapes and its colors.
    fn detail(&self, words: &crate::builds::words::Words, piece: u16, color: u8) -> ProgramDetail {
        let Some(Some(d)) = &self.data else { return ProgramDetail::default() };
        let colors = d.colors.get(&piece).cloned().unwrap_or_default();
        let (shape, columns) = page::boxed(&d.shape(piece, false, 0));
        // (A program of one shape alone has no compressed shape: "there's only one form of it".)
        let (compressed, compressed_columns) = if d.compresses(piece) { page::boxed(&d.shape(piece, true, 0)) } else { (Vec::new(), 0) };
        ProgramDetail {
            there: true,
            name: words.names.entry(EntryHandle(piece)).into(),
            tone: tone(colors.get(color as usize).map(String::as_str)),
            plus: d.plus.contains(&piece),
            description: words.names.description(EntryHandle(piece)).map(|t| crate::games::one_line(&t)).unwrap_or_default().into(),
            shape: ModelRc::new(VecModel::from(shape)),
            columns,
            compressed: ModelRc::new(VecModel::from(compressed)),
            compressed_columns,
            colors: ModelRc::new(VecModel::from(colors.iter().map(|c| tone(Some(c))).collect::<Vec<_>>())),
            color: color as i32,
        }
    }
}

impl Tab for Navicust {
    fn id(&self) -> EditorTab {
        EditorTab::Navicust
    }

    /// The pieces placed, and the board they are on.
    fn fields(&self, _content: &Content) -> Vec<String> {
        vec![grid::PIECES_FIELD.into(), grid::SIZE_FIELD.into()]
    }

    fn own_navi_only(&self) -> bool {
        true
    }

    fn main(&self) -> Control {
        Control::Programs
    }

    fn show(&mut self, shell: &mut Shell, draft: &mut Draft) {
        // (A phone turned sideways has the programs beside the board: their sheet shuts.)
        if !shell.scale.phone {
            self.close_sheet(shell);
        }
        self.grid(draft);
        if self.programs.is_empty() {
            self.list(draft);
        }
        self.search_list(shell, draft);
        shell.ui().global::<NavicustView>().set_search(self.search.as_str().into());
        self.changed(shell, draft);
    }

    /// A piece in hand isn't lost: one picked up off the board goes back where it was. A phone's sheet shuts.
    fn hide(&mut self, shell: &mut Shell, draft: &mut Draft) {
        self.let_go(draft);
        self.notice = None;
        self.hovered = None;
        self.close_sheet(shell);
    }

    /// Enter on a program's row takes a new copy of it in hand, however many are placed (Del takes the last one
    /// off); on a cell, see `press`.
    fn activate(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        match id {
            Control::Programs => self.take(shell, draft, index.max(0) as usize),
            Control::Cell => {
                let at = self.cell_at(index);
                self.press(shell, draft, at);
            }
            Control::Clear => {
                let question = shell.ui().global::<NavicustWords>().get_clear_question();
                editor::ask_clear(shell, question, self.empty(draft));
            }
            // (A phone's PROGRAMS: the list's sheet; with a piece in hand, PUT AWAY. A tap on the sheet's shade shuts
            // it.)
            OPEN if self.held.is_some() => self.put_away(shell, draft),
            OPEN => self.open_sheet(shell),
            // (A phone's buttons for the piece in hand, there only while one is: L, R and C's.)
            TURN_BACK if self.held.is_some() => self.turn(shell, draft, false),
            TURN if self.held.is_some() => self.turn(shell, draft, true),
            COMPRESS if self.held.is_some() => self.compress(shell, draft),
            Control::ProgramsSort => {
                let options = shell.ui().global::<NavicustWords>().get_sorts().iter().map(|s| s.to_string()).collect();
                shell.pick(id, 0, options, self.sort);
            }
            Control::ProgramsDirection => {
                self.descending = !self.descending;
                self.relist(shell, draft);
            }
            Control::ProgramsClose => {
                self.close_sheet(shell);
            }
            _ => {}
        }
    }

    /// The mouse's clicks and moves (the view's pointer areas).
    fn choose(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, choice: i32) {
        match id {
            Control::Drag => {
                if let Some(did) = Pointer::of(index, choice) {
                    self.pointed(shell, draft, did);
                }
            }
            // (A click or a tap on one of a row's colors chooses it alone, as Left and Right do; a click on the row
            // takes the part. The user first asked that it take the part too, "selecting the color in the ncp editor
            // should also pick up the ncp", then: "selecting a color on the palette shouldn't pick up the navicust
            // part actually".)
            Control::ProgramsSort => self.sort_by(shell, draft, choice.max(0) as usize),
            Control::Color => self.choose_color(shell, draft, index.max(0) as usize, choice.max(0) as usize),
            _ => {}
        }
    }

    fn step(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, by: i32) {
        if id == Control::ProgramsSort {
            self.sort_by(shell, draft, (self.sort as i32 + by).rem_euclid(SORTS.len() as i32) as usize);
        }
    }

    /// The pointer on a row of the list: the strip describes its program.
    fn hovered(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, on: bool) {
        if id == Control::Programs && editor::hover(&mut self.hovered, index.max(0) as usize, on) {
            self.show_strip(shell, draft);
        }
    }

    /// The cursor on a cell: the piece in hand is there. In the list, its title is lit. The strip describes the
    /// program under the cursor (the focus is the last thing moved, until the pointer goes onto another row).
    fn focused(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        self.hovered = None;
        // (Why a program wasn't taken is said until the cursor moves.)
        if self.held.is_none() && self.notice.take().is_some() {
            self.show_board(shell, draft);
        }
        let in_list = id == Control::Programs || id.part() == Some(Part::Programs);
        if in_list != self.in_list {
            self.in_list = in_list;
            shell.ui().global::<NavicustView>().set_in_list(in_list);
        }
        // (A cursor that comes where the piece is already, as after the mouse picks one up, doesn't move it.)
        if id == Control::Cell && self.held.is_some() && self.cell_at(index) != self.at {
            self.at = self.cell_at(index);
            self.glide = true;
            self.notice = None;
            self.show_board(shell, draft);
        }
        self.show_strip(shell, draft);
    }

    /// The piece in hand: A and S (the keys bound to L and R) turn it, C compresses it. With none, X is CLEAR.
    /// The programs' search typed in: the list is those it finds, from its top.
    fn edit(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, text: &str, _done: bool) {
        if id != Control::ProgramsSearch {
            return;
        }
        self.search = text.chars().filter(|c| !c.is_control()).take(SEARCH_LENGTH).collect();
        shell.ui().global::<NavicustView>().set_search(self.search.as_str().into());
        self.relist(shell, draft);
    }

    fn key(&mut self, shell: &mut Shell, draft: &mut Draft, key: &KeyPress) -> bool {
        if self.held.is_none() {
            if editor::clear_key(shell, key) {
                self.activate(shell, draft, Control::Clear, 0);
                return true;
            }
            return key.code == KeyCode::KeyC && self.next_color(shell, draft);
        }
        let bound = shell.bindings.of_key(key.code);
        match key.code {
            _ if bound.contains(Acts::PREVIOUS) => self.turn(shell, draft, false),
            _ if bound.contains(Acts::DETAILS) => self.turn(shell, draft, true),
            KeyCode::KeyC if !key.repeat => self.compress(shell, draft),
            KeyCode::KeyC => {}
            _ => return false,
        }
        true
    }

    /// The piece in hand: the pad's shoulders turn it, its north button compresses it.
    fn button(&mut self, shell: &mut Shell, draft: &mut Draft, button: anypad::Button) -> bool {
        if self.held.is_none() {
            return button == anypad::Button::North && self.next_color(shell, draft);
        }
        match button {
            anypad::Button::LeftShoulder => self.turn(shell, draft, false),
            anypad::Button::RightShoulder => self.turn(shell, draft, true),
            anypad::Button::North => self.compress(shell, draft),
            _ => return false,
        }
        true
    }

    /// Delete: the piece in hand put away, the piece under the cursor taken off, or a program's last copy.
    fn action(&mut self, shell: &mut Shell, draft: &mut Draft, action: Action) -> bool {
        if action != Action::Delete {
            return false;
        }
        if self.held.is_some() {
            self.put_away(shell, draft);
            return true;
        }
        let Some(Some(d)) = &self.data else { return false };
        let parts = grid::placed(draft.content(), draft.side());
        let at = match (self.focused_cell(shell), shell.nav.focused()) {
            (Some(cell), _) => d.occupied(&parts).get(&cell).copied(),
            (None, Some(k)) if k.id == Control::Programs => self.last_copy(draft, k.index.max(0) as usize),
            _ => None,
        };
        self.take_off(shell, draft, at);
        true
    }

    /// Back (Esc, the pad's east button) shuts a phone's sheet; with a piece in hand it puts it away into the list.
    fn back(&mut self, shell: &mut Shell, draft: &mut Draft) -> bool {
        if self.close_sheet(shell) {
            return true;
        }
        if self.held.is_none() {
            return false;
        }
        self.put_away(shell, draft);
        true
    }

    fn answered(&mut self, shell: &mut Shell, draft: &mut Draft, tag: &str, choice: usize) {
        if editor::cleared(tag, choice) {
            self.clear(shell, draft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each game's grid is drawn as the design has it: EXE6's 7x7 (its ring round the board), EXE5's and EXE4's
    /// 5x5 in the engine's grid's middle, with the command line on its row.
    #[test]
    fn each_games_grid_is_drawn_whole() {
        for (content, game, first, columns) in [
            (nettai_match::testing::exe6_content(), "exe6", 0, 7),
            (nettai_match::testing::exe5_content(), "exe5", 1, 5),
            (nettai_match::testing::exe4_content(), "exe4", 1, 5),
        ] {
            let module = crate::builds::module_data(&content, game, grid::MODULE);
            let data = grid::read(&content, module.as_ref()).unwrap();
            assert_eq!(drawn(&data), (first, columns), "{game}");
            let last = data.boards.last().unwrap();
            assert_eq!(last.iter().any(|r| r.contains(&b'f')), game == "exe6", "{game}: a ring");
        }
    }

    /// The color bar: its four slots filled in the order the colors were first placed, the rest empty; a fifth and
    /// a sixth color spill past them.
    #[test]
    fn the_color_bar_fills_its_slots_and_spills_past_them() {
        let content = nettai_match::testing::exe6_content();
        let data = grid::read(&content, crate::builds::module_data(&content, "exe6", grid::MODULE).as_ref()).unwrap();
        let part = |color: &str| grid::Placed { piece: 0, x: 0, y: 0, rotation: 0, color: Some(color.into()), compressed: false, record: nettai_match::facts::Stated::Record(Vec::new()) };
        let parts: Vec<grid::Placed> = ["pink", "white", "pink", "blue"].into_iter().map(part).collect();
        let slots = data.color_bar.unwrap();
        let placed = grid::colors_placed(&parts);
        assert_eq!(placed, ["pink", "white", "blue"]);
        let filled = |bar: &[ColorSlot]| bar.iter().map(|s| s.filled).collect::<Vec<_>>();
        assert_eq!(filled(&color_bar(&placed, slots)), [true, true, true, false]);
        let more: Vec<String> = ["pink", "white", "blue", "red", "green", "yellow"].map(String::from).into();
        assert_eq!(filled(&color_bar(&more, slots)), [true; 6], "two past the four slots");
    }

    /// The bugs the tab lists are the NaviCust's own: UnderSht off the command line brings the Movement Bug, and
    /// Kettle's card the Custom Damage, which the whole build's overview has and the NaviCust's doesn't.
    #[test]
    fn the_bugs_are_the_navicusts_own() {
        use nettai_match::build::Bug;
        use nettai_match::testing::{PlacedProgram, patch_cards, program_colors, set_navicust};
        let content = nettai_match::testing::exe6_content();
        let builds = nettai_match::build::Builds::of(&content, "exe6").unwrap();
        let mut side = builds.new_build(&content, "falzar").unwrap();
        let undersht = nettai_match::ids::entry(&content, "exe6", "navicust_programs", "undershirt").unwrap();
        let white = program_colors(&content, undersht).iter().position(|c| *c == "white").unwrap() as u8;
        set_navicust(&content, &mut side, &[PlacedProgram { program: undersht, color: white, x: 1, y: 2, rotation: 0, compressed: false }], 2);
        let bugs = |o: Option<Overview>| o.unwrap().bugs.into_iter().filter_map(|b| if let Bug::Named { key, .. } = b { Some(key) } else { None }).collect::<Vec<_>>();
        let own = |side: &Side| bugs(own_overview(&content, "exe6", side, &mut Checked::of(&content, "exe6", side)));
        assert_eq!(own(&side), ["step_bug"], "no cards: the build's bugs are the NaviCust's");
        side.set_fact(&content, "patch_cards", &patch_cards(&content, "exe6", "kettle")).unwrap();
        assert_eq!(bugs(Checked::of(&content, "exe6", &side).overview(&content, &side)), ["step_bug", "custom_damage"], "the whole build's");
        assert_eq!(own(&side), ["step_bug"], "Kettle's isn't the NaviCust's");
    }
}
