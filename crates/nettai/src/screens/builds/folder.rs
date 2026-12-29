//! The Folder tab of a build's editor (docs/design/app-ui.md §6, "Folder").
//!
//! Everything it says of the folder is the game's rules' (nettai-match): the limits and what the folder holds
//! against them and why each chip can't go in (`folders::View`, asked once for a folder as it stands and read
//! for every card), what is wrong with an entry (`folders::about_entry`), whether an entry can be the Regular
//! chip or a tag chip (`Checked::mark_problems`), the library's chips and their sorts (`build::library`,
//! `build::sorted`). The build's ruleset keeps out a chip it holds back (docs/design/app-ui.md §2.68): its
//! card is dim, and putting it in is refused as the rules' refusals are. A build that holds one all the same (made
//! under another ruleset) has each entry of it as its problem (`Wrong::NotAllowed`, about every copy).
//!
//! **The folder is shown gathered** ([`Line`]): a line for each chip in each code, with how many of it, in the order
//! they first come. **The library** is a card for each chip in each of its codes, in groups by its sort ([`Folder::group`]).
//! **Enter on a card** (or a click) puts one in, after the others; **Enter on a line** goes to its card. **Del** (or a
//! right click) takes one out, from its line or its card.
//!
//! **R** makes one of the line's the Regular chip (or none), **T** tags one: the first T marks one and the second its
//! pair (two of the same line's, where it is pressed twice there), and the two are the build's tag chips once the rules
//! take them. A mark the rules refuse isn't made, and the strip says why. **CLEAR** (or **X**; docs/design/app-ui.md
//! §2.71) empties the folder, as one change, asked first (`editor::ask_clear`). **SORT** puts it in the order picked,
//! once.
//!
//! **The mouse:** a click on a line marks it. A line dragged to another place goes there, all of it; onto the library, it
//! is taken out, all of it. A card dragged onto the folder goes in.

use nettai_ui::Control;
use crate::builds::Kit;
use crate::builds::edit::{self, FolderEdit};
use crate::builds::words::{Words, kind};
use crate::control::{ControlExt, Part};
use crate::games::one_line;
use crate::input::{Action, KeyPress};
use crate::nav::Key;
use crate::screens::builds::editor::{self, Draft, Tab};
use crate::shell::Shell;
use crate::sound::Cue;
use nettai_battle::Content;
use nettai_battle::content::strings::Strings;
use nettai_battle::content::{ChipClass, ChipFlags, PlayerFact};
use nettai_battle::custom::FolderChip;
use nettai_content_api::{ChipHandle, Registry};
use nettai_match::build::{self, ChipInfo, Sort};
use nettai_match::check::Problem;
use nettai_match::folders::{self, View};
use nettai_match::ruleset::Item;
use nettai_match::{Folder as Chips, Wrong};
use nettai_ui::{EditorTab, FolderCard, FolderCode, FolderCount, FolderCountKind, FolderDetail, FolderGroup, FolderLine, FolderView, FolderWords};
use i_slint_backend_winit::winit::keyboard::KeyCode;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use tayne::Grid;

/// The sorts, in the order the library's select and the folder's SORT list them (the UI's `FolderWords.sorts`).
const SORTS: [Sort; 6] = [Sort::Library, Sort::Name, Sort::Code, Sort::Mb, Sort::Element, Sort::Attack];

/// The most letters a search has.
const SEARCH_LENGTH: usize = 24;

/// The most groups the library is shown in: names that begin with more letters than this (Chinese ones) are in none.
const MOST_GROUPS: usize = 60;

/// How many MB, and how much damage, the groups of those sorts are; and the damage from which all are in one.
const MB_STEP: i32 = 10;
const DAMAGE_STEP: i32 = 50;
const MOST_DAMAGE: i32 = 300;

/// A line of the folder: a chip in a code, and the entries that hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    chip: FolderChip,
    entries: Vec<usize>,
}

/// `folder` gathered: its lines, in the order their first entries are in.
fn gathered(folder: &Chips) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (i, chip) in folder.chips.iter().enumerate().filter_map(|(i, c)| Some((i, (*c)?))) {
        match lines.iter_mut().find(|l| l.chip == chip) {
            Some(line) => line.entries.push(i),
            None => lines.push(Line { chip, entries: vec![i] }),
        }
    }
    lines
}

/// `folder` with its chips in the order of `lines`, its empty entries last; none where it is so already.
fn in_lines(folder: &Chips, lines: &[Line]) -> Option<Chips> {
    let mut order: Vec<usize> = lines.iter().flat_map(|l| l.entries.iter().copied()).collect();
    order.extend((0..folder.chips.len()).filter(|&i| folder.chips[i].is_none()));
    edit::folder_in_order(folder, &order)
}

/// Whether entry `i` is one of the tag chips.
fn tagged(folder: &Chips, i: usize) -> bool {
    folder.tags.is_some_and(|(a, b)| a as usize == i || b as usize == i)
}

/// A chip's class, as the library can show it alone: its place in [`CLASSES`].
fn class_of(chip: &ChipInfo) -> usize {
    match chip.class {
        _ if chip.dark => 3,
        ChipClass::Mega => 1,
        ChipClass::Giga => 2,
        _ => 0,
    }
}

#[derive(Default)]
pub struct Folder {
    /// The folder's line the cursor was last on.
    line: usize,
    lines: Vec<Line>,
    /// The cursor is in the library, and the card it was last on there.
    in_library: bool,
    row: usize,
    search: String,
    sort: usize,
    descending: bool,
    /// The class shown alone: its place among those there are, from 1 (0: all).
    class: usize,
    classes: Vec<usize>,
    /// The library's chips, and its cards as sorted and searched.
    chips: Vec<ChipInfo>,
    rows: Vec<FolderChip>,
    /// Each group's first card.
    starts: Vec<i32>,
    /// The folder's rules' view of the folder as it stands.
    held: Option<View>,
    /// The chip tagged first, waiting for its pair.
    tagging: Option<FolderChip>,
    /// Why the last thing asked wasn't done, until the cursor moves.
    notice: Option<String>,
    /// The chip the strip describes: a line's or a card's; and the one the pointer is on, which it describes in its place
    /// (`editor::hover`).
    described: Option<Described>,
    hovered: Option<Described>,
    landed: i32,
    refused: i32,
    /// The library's card being dragged into the folder, as its ghost shows it.
    ghost: Option<FolderChip>,
    /// What the pictures were last asked for: the game, and how many display pixels a unit is (none: the game's own).
    art: Option<(Rc<Kit>, Option<f32>)>,
    arts: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Described {
    Line(usize),
    Row(usize),
}

/// A chip's description in the language shown, on one line; none where the strings have none.
fn description(words: &Words, chip: ChipHandle) -> String {
    let names = words.names;
    let key = &names.content.defs.chip(chip).key;
    let get = |s: &Strings| s.chip(key).and_then(|c| c.description.clone());
    names.strings.and_then(get).or_else(|| get(&names.content.strings)).map(|d| one_line(&d)).unwrap_or_default()
}

/// The build's problems that entry `i` of `folder` is part of (`folders::about_entry`: its own, its copies', its class's
/// limit; an empty one's, the folder's size), the ruleset's among them (a chip it doesn't allow, a version's Giga chip
/// in a build that mixes versions under one version per build): what the strip says of it, its name in the error
/// red (docs/design/app-ui.md §2.66). `fields` are the tab's.
fn entry_problems<'d>(draft: &'d Draft, fields: &[String], folder: &Chips, i: usize) -> Vec<&'d Problem> {
    let content = draft.content();
    let chip = folder.chips.get(i).copied().flatten();
    draft
        .pane_problems(fields, false)
        .into_iter()
        .filter(|p| match &p.what {
            Wrong::Mixed { items, .. } => chip.is_some_and(|c| items.contains(&(Registry::Chip, Item::of(c.id.0)))),
            _ => folders::about_entry(content, folder, i, p),
        })
        .collect()
}

/// The folder's problems no entry is part of and no count of its header says (a fact of it a build made by hand
/// states wrong): every entry's strip says them after its own (docs/design/app-ui.md §2.66).
fn unplaced<'d>(draft: &'d Draft, fields: &[String], folder: &Chips) -> Vec<&'d Problem> {
    let counted = |w: &Wrong| matches!(w, Wrong::FolderSize(_) | Wrong::Class { .. } | Wrong::RegularMemory { .. } | Wrong::TagMemory(_));
    let placed: Vec<&Problem> = (0..folder.chips.len()).flat_map(|i| entry_problems(draft, fields, folder, i)).collect();
    draft.pane_problems(fields, false).into_iter().filter(|p| !counted(&p.what) && !placed.iter().any(|q| std::ptr::eq(*q, *p))).collect()
}

impl Folder {
    /// Ask the rules of the folder again.
    fn ask(&mut self, draft: &mut Draft) {
        let content = draft.content().clone();
        let folder = draft.side().folder(&content);
        self.held = draft.checked.folder_view(&content, &folder);
        self.lines = gathered(&folder);
        self.line = self.line.min(self.lines.len().saturating_sub(1));
        if self.tagging.is_some_and(|t| !self.lines.iter().any(|l| l.chip == t)) {
            self.tagging = None;
        }
    }

    /// What the UI asks of the tab as it draws: a chip's picture, and how the library's cards are laid out. The pictures
    /// are asked for anew where the game or their sharpness changed.
    fn connect(&mut self, shell: &Shell, draft: &Draft) {
        let factor = shell.redrawn_chips();
        if self.art.as_ref().is_some_and(|(kit, f)| Rc::ptr_eq(kit, &draft.kit) && *f == factor) {
            return;
        }
        let kit = draft.kit.clone();
        self.art = Some((kit.clone(), factor));
        self.arts += 1;
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        // (The folder's first, then the library's in its order: what is seen first.)
        let mut all: Vec<ChipHandle> = Vec::new();
        for chip in self.lines.iter().map(|l| l.chip.id).chain(self.chips.iter().map(|c| c.chip)) {
            if !all.contains(&chip) {
                all.push(chip);
            }
        }
        view.on_picture(move |chip, width, _, alone| {
            let chip = ChipHandle(chip.max(0) as u16);
            let redrawn = factor.and_then(|f| {
                let width = (width * f).round().max(1.0) as u32;
                if !alone {
                    kit.pictures.want_redrawn(&all, width);
                }
                kit.pictures.redrawn(chip, width)
            });
            redrawn.unwrap_or_else(|| kit.pictures.art(chip))
        });
        view.on_lines(|columns, starts, count| {
            let lines = Grid::new(columns, starts.iter().collect()).lines(count);
            ModelRc::new(VecModel::from_iter(lines.iter().enumerate().map(|(above, l)| FolderLine { first: l.first, count: l.count, group: l.group, begins: l.begins, above: above as i32 })))
        });
        view.on_group_at(|columns, starts, count, down, pitch, heading| {
            let lines = Grid::new(columns, starts.iter().collect()).lines(count);
            let top = |(above, l): &(usize, tayne::GridLine)| *above as f32 * pitch + l.group as f32 * heading;
            lines.into_iter().enumerate().take_while(|l| top(l) <= down + heading / 2.0).last().map_or(0, |(_, l)| l.group)
        });
        view.set_art(self.arts);
    }

    /// The library's cards, as sorted and searched, of the class shown.
    fn list(&mut self, shell: &Shell, draft: &Draft) {
        let content = draft.content();
        let kit = &draft.kit;
        if self.chips.is_empty()
            && let Some(view) = &self.held
        {
            self.chips = build::library(content, &kit.game, view, &|key| kit.order.chip_rank(key));
            self.classes = (0..4).filter(|&class| self.chips.iter().any(|c| class_of(c) == class)).collect();
        }
        let class = self.class.checked_sub(1).and_then(|i| self.classes.get(i)).copied();
        draft.with_words(shell, |words| {
            let wanted = self.search.to_lowercase();
            let shown = |c: &&ChipInfo| class.is_none_or(|class| class_of(c) == class) && (wanted.is_empty() || words.names.chip(c.chip).to_lowercase().contains(&wanted));
            let found: Vec<ChipInfo> = self.chips.iter().filter(shown).cloned().collect();
            self.rows = build::sorted(content, &found, SORTS[self.sort.min(SORTS.len() - 1)], self.descending, &|chip| words.names.chip(chip));
        });
        self.row = self.row.min(self.rows.len().saturating_sub(1));
    }

    /// The group a card is in by the library's sort: what tells it from the next, its heading, and what the rail has for it.
    fn group(&self, words: &Words, say: &nettai_ui::BuildWords, chip: FolderChip) -> (i32, FolderGroup) {
        let record = words.names.content.chip(chip.id);
        let named = |key: i32, title: String, short: String| (key, FolderGroup { title: title.into(), short: short.into(), ..Default::default() });
        match SORTS[self.sort.min(SORTS.len() - 1)] {
            Sort::Library => {
                let dark = record.flags.contains(ChipFlags::DARK);
                let class = say.invoke_class(kind(record.class), dark);
                named(if dark { -1 } else { record.class as i32 }, class.to_string(), String::new())
            }
            Sort::Name => {
                let first = words.names.chip(chip.id).chars().next().filter(|c| c.is_alphabetic()).and_then(|c| c.to_uppercase().next()).unwrap_or('#');
                named(first as i32, first.to_string(), first.to_string())
            }
            Sort::Code => named(chip.code.0 as i32, chip.code.letter().to_string(), chip.code.letter().to_string()),
            Sort::Mb => {
                let from = record.mb as i32 / MB_STEP * MB_STEP;
                named(from, format!("{from}–{} MB", from + MB_STEP - 1), from.to_string())
            }
            Sort::Element => (record.family.0 as i32, FolderGroup { icon: words.kit.pictures.chip_element(chip.id, words.element), ..Default::default() }),
            Sort::Attack => match record.damage as i32 {
                0 => named(-1, "–".into(), "–".into()),
                n if n >= MOST_DAMAGE => named(MOST_DAMAGE, format!("{MOST_DAMAGE}+"), format!("{MOST_DAMAGE}+")),
                n => {
                    let from = n / DAMAGE_STEP * DAMAGE_STEP;
                    named(from, format!("{}–{}", from.max(1), from + DAMAGE_STEP - 1), from.max(1).to_string())
                }
            },
        }
    }

    /// A chip in a code, as a card or a line shows it.
    fn card(&self, words: &Words, say: &nettai_ui::BuildWords, chip: FolderChip, by_mb: bool) -> FolderCard {
        let record = words.names.content.chip(chip.id);
        FolderCard {
            chip: chip.id.0 as i32,
            icon: words.kit.pictures.icon(chip.id),
            name: words.names.chip(chip.id).into(),
            kind: kind(record.class),
            dark: record.flags.contains(ChipFlags::DARK),
            code: chip.code.letter().to_string().into(),
            element: words.kit.pictures.chip_element(chip.id, words.element),
            fact: match (by_mb, record.damage) {
                (true, _) => say.invoke_megabytes(record.mb as i32),
                (_, 0) => Default::default(),
                (_, n) => n.to_string().into(),
            },
            held: self.holds(chip),
            version: words.kit.version_tag_of(words.names, Registry::Chip, &Item::of(chip.id.0)),
            ..Default::default()
        }
    }

    /// How many of a chip in a code the folder holds.
    fn holds(&self, chip: FolderChip) -> i32 {
        self.lines.iter().find(|l| l.chip == chip).map_or(0, |l| l.entries.len() as i32)
    }

    /// The folder's pane: its lines, each marked where the build's problems are about it, and its counts (one past its
    /// limit in the error red).
    fn show_folder(&self, shell: &Shell, draft: &Draft) {
        let content = draft.content();
        let folder = draft.side().folder(content);
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        let say = ui.global::<nettai_ui::BuildWords>();
        let megabytes = |entry: u8| folder.chips.get(entry as usize).copied().flatten().map_or(0, |c| content.chip(c.id).mb as i32);
        let fields = self.fields(content);
        let entries: Vec<FolderCard> = draft.with_words(shell, |words| {
            let line = |l: &Line| FolderCard {
                regular: folder.regular.is_some_and(|r| l.entries.contains(&(r as usize))),
                tags: l.entries.iter().filter(|&&i| tagged(&folder, i)).count() as i32 + (self.tagging == Some(l.chip)) as i32,
                flagged: l.entries.iter().any(|&i| !entry_problems(draft, &fields, &folder, i).is_empty()),
                ..self.card(words, &say, l.chip, false)
            };
            self.lines.iter().map(line).collect()
        });
        view.set_entries(ModelRc::new(VecModel::from(entries)));
        view.set_problems(draft.pane_line(shell, &fields, false).into());
        view.set_entry(self.line as i32);
        let Some(held) = &self.held else { return };
        // (A limit the build's ruleset lifts is none: -1.)
        let limit = |l: Option<u32>| l.map_or(-1, |n| n as i32);
        let has_tags = content.defs.fact_name(PlayerFact::TagChips).is_some();
        let count = |kind, value: i32, limit: i32| FolderCount { kind, value, limit, over: limit >= 0 && value > limit };
        let (chips, size) = (held.chips as i32, held.size as i32);
        let mut counts = vec![
            FolderCount { kind: FolderCountKind::Chips, value: chips, limit: size, over: chips != size },
            count(FolderCountKind::Mega, held.mega.used as i32, limit(held.mega.limit)),
            count(FolderCountKind::Giga, held.giga.used as i32, limit(held.giga.limit)),
            count(FolderCountKind::Regular, folder.regular.map_or(0, megabytes), limit(held.regular_memory)),
        ];
        if has_tags {
            counts.push(count(FolderCountKind::Tag, folder.tags.map_or(0, |(a, b)| megabytes(a) + megabytes(b)), limit(held.tag_memory)));
        }
        view.set_counts(ModelRc::new(VecModel::from(counts)));
        view.set_has_tags(has_tags);
        view.set_chips(chips);
        view.set_size(size);
    }

    /// Why a chip can't go in now, if it can't: the build's ruleset holds it back, or the game's rules'.
    fn refusal(&self, shell: &Shell, draft: &Draft, chip: ChipHandle) -> Option<String> {
        let fact = draft.content().defs.fact_name(PlayerFact::Folder).unwrap_or_default();
        if !draft.allows(fact, chip.0) {
            return Some(shell.ui().global::<nettai_ui::BuildWords>().invoke_not_allowed_here().to_string());
        }
        let wrong = self.held.as_ref()?.refusal(chip)?;
        Some(draft.with_words(shell, |words| words.refusal(chip, wrong)))
    }

    /// The library: its cards in their groups, a card dim whose chip can't go in (not for the folder being whole, when
    /// none can).
    fn show_library(&mut self, shell: &Shell, draft: &Draft) {
        let content = draft.content();
        let fact = content.defs.fact_name(PlayerFact::Folder).unwrap_or_default();
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        let say = ui.global::<nettai_ui::BuildWords>();
        let by_mb = SORTS.get(self.sort) == Some(&Sort::Mb);
        let (cards, groups, starts) = draft.with_words(shell, |words| {
            let mut groups: Vec<(i32, FolderGroup)> = Vec::new();
            let mut starts: Vec<i32> = Vec::new();
            // (What a card shows of its chip is the same in each of its codes: made once a chip.)
            let mut made: HashMap<ChipHandle, FolderCard> = HashMap::new();
            let cards: Vec<FolderCard> = self
                .rows
                .iter()
                .enumerate()
                .map(|(i, &row)| {
                    let (key, group) = self.group(words, &say, row);
                    if groups.last().is_none_or(|(last, _)| *last != key) {
                        groups.push((key, group));
                        starts.push(i as i32);
                    }
                    groups.last_mut().expect("just pushed").1.count += 1;
                    let same = made.entry(row.id).or_insert_with(|| {
                        let refused = self.held.as_ref().and_then(|v| v.refusal(row.id)).is_some_and(|w| !matches!(w, Wrong::FolderSize(_)));
                        FolderCard { refused: refused || !draft.allows(fact, row.id.0), ..self.card(words, &say, row, by_mb) }
                    });
                    FolderCard { code: row.code.letter().to_string().into(), held: self.holds(row), ..same.clone() }
                })
                .collect();
            (cards, groups, starts)
        });
        let headed = groups.len() <= MOST_GROUPS && !cards.is_empty();
        self.starts = if headed { starts } else { vec![0] };
        let groups: Vec<FolderGroup> = if headed { groups.into_iter().map(|(_, g)| g).collect() } else { vec![FolderGroup::default()] };
        let same = |a: ModelRc<i32>, b: &[i32]| a.iter().eq(b.iter().copied());
        if !same(view.get_starts(), &self.starts) {
            view.set_starts(ModelRc::new(VecModel::from(self.starts.clone())));
        }
        view.set_headed(headed);
        view.set_jumps(headed && groups.len() > 2 && SORTS.get(self.sort) != Some(&Sort::Library));
        view.set_groups(ModelRc::new(VecModel::from(groups)));
        // (Changed where they are, the cards in view stay as they are made.)
        let shown = view.get_cards();
        if shown.row_count() == cards.len() && !cards.is_empty() {
            for (i, card) in cards.into_iter().enumerate() {
                if shown.row_data(i).as_ref() != Some(&card) {
                    shown.set_row_data(i, card);
                }
            }
        } else {
            view.set_cards(ModelRc::new(VecModel::from(cards)));
        }
        let class = |&class: &usize| match class {
            0 => say.invoke_class(nettai_ui::ChipKind::Standard, false),
            1 => say.invoke_class(nettai_ui::ChipKind::Mega, false),
            2 => say.invoke_class(nettai_ui::ChipKind::Giga, false),
            _ => say.invoke_class(nettai_ui::ChipKind::Standard, true),
        };
        view.set_classes(ModelRc::new(VecModel::from_iter(std::iter::once(SharedString::default()).chain(self.classes.iter().map(class)))));
        view.set_class(self.class as i32);
        view.set_search(self.search.as_str().into());
        view.set_sort(self.sort as i32);
        view.set_descending(self.descending);
        view.set_in_library(self.in_library);
    }

    /// The strip: the chip under the cursor, a line's or a card's; while the pointer is on one, that one.
    fn show_detail(&self, shell: &Shell, draft: &Draft) {
        let content = draft.content();
        let folder = draft.side().folder(content);
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        let say = ui.global::<nettai_ui::BuildWords>();
        let hovered = self.hovered.filter(|h| match *h {
            Described::Line(i) => i < self.lines.len(),
            Described::Row(r) => r < self.rows.len(),
        });
        // (Why the last thing asked wasn't done is the focused one's.)
        let notice = if hovered.is_some_and(|h| Some(h) != self.described) { None } else { self.notice.clone() };
        let shown = hovered.or(self.described);
        let chip = match shown {
            Some(Described::Line(i)) => self.lines.get(i).map(|l| l.chip),
            Some(Described::Row(r)) => self.rows.get(r).copied(),
            None => None,
        };
        // (What the build's problems have against the line described, the ruleset's among them, and after them what is
        // against the folder and said by none of its entries or counts, docs/design/app-ui.md §2.66; or why the card
        // described can't go in.)
        let problem = notice.unwrap_or_else(|| match shown {
            Some(Described::Line(i)) => {
                let fields = self.fields(content);
                let entry = self.lines.get(i).map(|l| l.entries[0]);
                let own = entry.map(|e| entry_problems(draft, &fields, &folder, e)).unwrap_or_default();
                draft.line(shell, own.into_iter().chain(unplaced(draft, &fields, &folder)))
            }
            Some(Described::Row(_)) => {
                let whole = self.held.as_ref().zip(chip).is_some_and(|(v, c)| matches!(v.refusal(c.id), Some(Wrong::FolderSize(_))));
                chip.filter(|_| !whole).and_then(|c| self.refusal(shell, draft, c.id)).unwrap_or_default()
            }
            None => String::new(),
        });
        let Some(chip) = chip else { return view.set_detail(FolderDetail { problem: problem.into(), ..Default::default() }) };
        let record = content.chip(chip.id);
        let codes = record.codes.iter().map(|&code| {
            let of = FolderChip::new(chip.id, code);
            FolderCode { code: code.letter().to_string().into(), held: self.holds(of), card: self.rows.iter().position(|r| *r == of).map_or(-1, |i| i as i32) }
        });
        let codes = ModelRc::new(VecModel::from_iter(codes));
        view.set_detail(draft.with_words(shell, |words| FolderDetail {
            there: true,
            card: self.card(words, &say, chip, false),
            description: description(words, chip.id).into(),
            megabytes: record.mb.to_string().into(),
            class: say.invoke_class(kind(record.class), record.flags.contains(ChipFlags::DARK)),
            codes,
            problem: problem.into(),
        }));
    }

    /// The build's folder changed: the rules are asked again, and everything is shown anew.
    fn changed(&mut self, shell: &mut Shell, draft: &mut Draft) {
        self.ask(draft);
        self.show_folder(shell, draft);
        self.show_library(shell, draft);
        self.show_detail(shell, draft);
    }

    /// The cursor is on line `i`.
    fn on_line(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        self.line = i;
        self.in_library = false;
        self.described = Some(Described::Line(i));
        self.notice = None;
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        view.set_entry(i as i32);
        view.set_in_library(false);
        self.show_detail(shell, draft);
    }

    /// Put card `row`'s chip in the folder, after the others. A chip the rules keep out, or the build's ruleset, isn't
    /// put: its card shakes, and the strip says why.
    fn put(&mut self, shell: &mut Shell, draft: &mut Draft, row: usize) {
        let Some(&chip) = self.rows.get(row) else { return };
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        let content = draft.content().clone();
        let before = draft.side().folder(&content);
        let empty = before.chips.iter().position(|c| c.is_none());
        let refusal = self.refusal(shell, draft, chip.id).or_else(|| empty.is_none().then(|| ui.global::<nettai_ui::BuildWords>().invoke_folder_full().to_string()));
        let after = empty.and_then(|i| edit::folder_after(&content, &before, FolderEdit::Put(i, chip.id, chip.code)));
        if let (None, Some(after)) = (&refusal, after) {
            // (It goes after the others, wherever the empty entry was.)
            let mut lines = gathered(&before);
            let new = empty.expect("it was put there");
            match lines.iter_mut().find(|l| l.chip == chip) {
                Some(line) => line.entries.push(new),
                None => lines.push(Line { chip, entries: vec![new] }),
            }
            let after = in_lines(&after, &lines).unwrap_or(after);
            if !draft.edit(|content, side| side.set_folder(content, &after).is_ok()) {
                return;
            }
            self.notice = None;
            self.described = Some(Described::Row(row));
            self.changed(shell, draft);
            let line = self.lines.iter().position(|l| l.chip == chip).unwrap_or(0);
            // The chip flies from its card to its line, which flashes.
            let (icon, name) = draft.with_words(shell, |words| (words.kit.pictures.icon(chip.id), words.names.chip(chip.id)));
            shell.fly((Control::LibRows, row as i32), (Control::Slot, line as i32), icon, &name);
            shell.sound.play(Cue::Pick);
            self.landed += 1;
            view.set_landed(line as i32);
            view.set_landed_seq(self.landed);
            return;
        }
        shell.sound.play(Cue::Refused);
        self.refused += 1;
        view.set_refused(row as i32);
        view.set_refused_seq(self.refused);
        self.described = Some(Described::Row(row));
        self.notice = refusal;
        self.show_detail(shell, draft);
    }

    /// Take one of line `i`'s chips out: one that is neither the Regular chip nor a tag chip, where there is one.
    fn take_out(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        let folder = draft.side().folder(draft.content());
        let Some(line) = self.lines.get(i) else { return shell.sound.play(Cue::Refused) };
        let marked = |e: usize| folder.regular == Some(e as u8) || tagged(&folder, e);
        let entry = line.entries.iter().rev().copied().min_by_key(|&e| marked(e)).unwrap_or(line.entries[0]);
        if draft.edit(|content, side| edit::folder(content, side, FolderEdit::Clear(entry))) {
            shell.sound.play(Cue::Back);
            self.notice = None;
            self.changed(shell, draft);
            self.stay(shell);
        }
    }

    /// Take the whole of line `i` out.
    fn take_line(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        let Some(line) = self.lines.get(i).cloned() else { return };
        let changed = draft.edit(|content, side| line.entries.iter().fold(false, |changed, &e| edit::folder(content, side, FolderEdit::Clear(e)) || changed));
        if changed {
            shell.sound.play(Cue::Back);
            self.changed(shell, draft);
            self.stay(shell);
        }
    }

    /// The focus stays in the folder where its line went: on the one there now, or in the library, the folder empty.
    fn stay(&mut self, shell: &mut Shell) {
        if Folder::focused_line(shell).is_none() {
            return;
        }
        match self.lines.is_empty() {
            false => shell.nav.focus(Control::Slot, self.line as i32),
            true if shell.scale.phone => shell.nav.focus(Control::FolderAdd, 0),
            true => shell.nav.focus(Control::LibRows, self.row as i32),
        }
    }

    /// The ghost of card `row`, dragged into the folder.
    fn show_ghost(&mut self, shell: &Shell, draft: &Draft, row: usize) {
        let Some(&chip) = self.rows.get(row) else { return };
        if self.ghost == Some(chip) {
            return;
        }
        self.ghost = Some(chip);
        let ui = shell.ui();
        let say = ui.global::<nettai_ui::BuildWords>();
        let card = draft.with_words(shell, |words| self.card(words, &say, chip, false));
        ui.global::<FolderView>().set_ghost(FolderCard { held: 0, ..card });
    }

    /// Back from the library to the folder (a phone's sheet shuts).
    fn leave_library(&mut self, shell: &mut Shell) {
        if editor::sheet_open(shell, EditorTab::Folder) {
            editor::show_sheet(shell, EditorTab::None);
            shell.nav.close(Part::Lib);
        }
        self.in_library = false;
        self.described = Some(Described::Line(self.line));
        shell.ui().global::<FolderView>().set_in_library(false);
        if !self.lines.is_empty() {
            shell.nav.focus(Control::Slot, self.line as i32);
        }
    }

    /// Go to card `row` of the library, its group's heading over it.
    fn to_card(&mut self, shell: &mut Shell, row: usize) {
        self.in_library = true;
        self.row = row;
        shell.ui().global::<FolderView>().set_in_library(true);
        shell.nav.focus(Control::LibRows, row as i32);
    }

    /// Make one of line `i`'s the Regular chip, or none. The rules may refuse it (its MB against the Regular
    /// memory): the strip says why.
    fn regular(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        let content = draft.content().clone();
        let folder = draft.side().folder(&content);
        let Some(line) = self.lines.get(i) else { return shell.sound.play(Cue::Refused) };
        let now = line.entries.iter().copied().find(|&e| folder.regular == Some(e as u8));
        let entry = now.or_else(|| line.entries.iter().copied().find(|&e| !tagged(&folder, e))).unwrap_or(line.entries[0]);
        let Some(after) = edit::folder_after(&content, &folder, FolderEdit::Regular(entry)) else { return shell.sound.play(Cue::Refused) };
        self.mark(shell, draft, after, |w| matches!(w, Wrong::RegularMemory { .. } | Wrong::RegularEntry | Wrong::TagRegular));
    }

    /// Tag one of line `i`'s: the first of a pair, or the second (the two are then the folder's tag chips; both of one
    /// line's, tagged twice); a tagged one is untagged.
    fn tag(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        let content = draft.content().clone();
        let folder = draft.side().folder(&content);
        let Some(line) = self.lines.get(i).cloned() else { return shell.sound.play(Cue::Refused) };
        if content.defs.fact_field(PlayerFact::TagChips).is_none() {
            return shell.sound.play(Cue::Refused);
        }
        let mut after = folder;
        // (One that isn't the Regular chip, where there is one: a chip can't be both.)
        let free = |line: &Line, not: Option<usize>| {
            let others = || line.entries.iter().copied().filter(move |&e| Some(e) != not);
            others().find(|&e| folder.regular != Some(e as u8)).or_else(|| others().next())
        };
        if let Some(first) = self.tagging.take() {
            let first = self.lines.iter().find(|l| l.chip == first).and_then(|l| free(l, None));
            // (The same line again, with no other of its chips: it is untagged.)
            let Some((first, second)) = first.zip(free(&line, first)) else { return self.changed(shell, draft) };
            after.tags = Some((first.min(second) as u8, first.max(second) as u8));
        } else if line.entries.iter().any(|&e| tagged(&folder, e)) {
            after.tags = None;
        } else {
            self.tagging = Some(line.chip);
            shell.sound.play(Cue::Pick);
            return self.changed(shell, draft);
        }
        self.mark(shell, draft, after, |w| matches!(w, Wrong::TagMemory(_) | Wrong::TagEntries | Wrong::TagRegular | Wrong::NoTags));
    }

    /// Make the folder `after` (a mark made or taken off), unless the rules have something of `kinds` against
    /// its marks: then nothing changes, and the strip says why.
    fn mark(&mut self, shell: &mut Shell, draft: &mut Draft, after: Chips, kinds: impl Fn(&Wrong) -> bool) {
        let against = draft.checked.mark_problems(&after).into_iter().find(|p| kinds(&p.what));
        match against {
            Some(problem) => {
                self.notice = Some(draft.with_words(shell, |words| words.problem(&problem)));
                shell.sound.play(Cue::Refused);
                self.show_folder(shell, draft);
                self.show_detail(shell, draft);
            }
            None => {
                self.notice = None;
                if draft.edit(|content, side| side.set_folder(content, &after).is_ok()) {
                    shell.sound.play(Cue::Pick);
                }
                self.changed(shell, draft);
            }
        }
    }

    /// CLEAR, answered: every entry emptied and its marks with it, as one change (`Folder::EMPTY`).
    fn clear(&mut self, shell: &mut Shell, draft: &mut Draft) {
        self.tagging = None;
        self.notice = None;
        if draft.edit(|content, side| side.folder(content) != Chips::EMPTY && side.set_folder(content, &Chips::EMPTY).is_ok()) {
            shell.sound.play(Cue::Back);
        }
        self.changed(shell, draft);
        match shell.scale.phone {
            true => shell.nav.focus(Control::FolderAdd, 0),
            false => self.to_card(shell, self.row),
        }
    }

    /// SORT, answered: the folder put in the order of the sort at `sort`, as one change.
    fn sort_folder(&mut self, shell: &mut Shell, draft: &mut Draft, sort: usize) {
        let Some(&sort) = SORTS.get(sort) else { return };
        let content = draft.content().clone();
        let before = draft.side().folder(&content);
        let kit = &draft.kit;
        let order = draft.with_words(shell, |words| build::folder_order(&content, &before, sort, &|key| kit.order.chip_rank(key), &|chip| words.names.chip(chip)));
        self.notice = None;
        if let Some(after) = edit::folder_in_order(&before, &order) {
            if !draft.edit(|content, side| side.set_folder(content, &after).is_ok()) {
                return shell.sound.play(Cue::Refused);
            }
            shell.sound.play(Cue::Pick);
        }
        self.changed(shell, draft);
    }

    /// Where a line dragged to `at` (the window's point) would land: the line under the pointer; none off the folder.
    fn drop_at(&self, shell: &Shell, at: i32) -> Option<usize> {
        editor::list_row(shell, Control::Slot, editor::pointer_at(at), self.lines.len())
    }

    /// Whether `at` is over the folder, where a library's card let go goes in.
    fn over_folder(shell: &Shell, at: i32) -> bool {
        editor::over(shell, &[Control::Slot], editor::pointer_at(at))
    }

    /// Move line `from` to `to`, those between shifting toward where it was; its marks go with it. It lands with a flash,
    /// and is the one marked.
    fn reorder(&mut self, shell: &mut Shell, draft: &mut Draft, from: usize, to: usize) {
        if from.max(to) >= self.lines.len() {
            return;
        }
        let before = draft.side().folder(draft.content());
        let mut lines = self.lines.clone();
        let line = lines.remove(from);
        lines.insert(to, line);
        let Some(after) = in_lines(&before, &lines) else { return };
        if !draft.edit(|content, side| side.set_folder(content, &after).is_ok()) {
            return shell.sound.play(Cue::Refused);
        }
        shell.sound.play(Cue::Pick);
        self.landed += 1;
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        view.set_landed(to as i32);
        view.set_landed_seq(self.landed);
        self.line = to;
        self.described = Some(Described::Line(to));
        self.notice = None;
        self.changed(shell, draft);
        shell.nav.focus(Control::Slot, to as i32);
    }

    /// The line the cursor is on, if it is on one.
    fn focused_line(shell: &Shell) -> Option<usize> {
        shell.nav.focused().filter(|k| k.id == Control::Slot).map(|k| k.index.max(0) as usize)
    }

    /// The line the keys act on: the one the cursor is on, or the one that holds the card it is on (none: it holds none).
    fn acted_on(&self, shell: &Shell) -> Option<Option<usize>> {
        let key = shell.nav.focused()?;
        match key.id {
            Control::Slot => Some(Some(key.index.max(0) as usize)),
            Control::LibRows => {
                let chip = self.rows.get(key.index.max(0) as usize)?;
                Some(self.lines.iter().position(|l| l.chip == *chip))
            }
            _ => None,
        }
    }

    /// The library is sorted, searched or narrowed anew: its cards are shown from its top.
    fn relist(&mut self, shell: &mut Shell, draft: &mut Draft) {
        self.row = 0;
        self.list(shell, draft);
        self.show_library(shell, draft);
        let ui = shell.ui();
        shell.nav.list_to_top(&ui, Control::LibRows);
        // (The card described is another chip's now, in its place.)
        self.hovered = None;
        if matches!(self.described, Some(Described::Row(_))) {
            self.described = Some(Described::Row(0));
        }
        self.show_detail(shell, draft);
    }

    fn sort_by(&mut self, shell: &mut Shell, draft: &mut Draft, sort: usize) {
        let sort = sort.min(SORTS.len() - 1);
        // (The strongest first.)
        if self.sort != sort {
            self.descending = SORTS[sort] == Sort::Attack;
        }
        self.sort = sort;
        self.relist(shell, draft);
    }
}

impl Tab for Folder {
    fn id(&self) -> EditorTab {
        EditorTab::Folder
    }

    /// The folder, its Regular chip and its tag chips.
    fn fields(&self, content: &Content) -> Vec<String> {
        [PlayerFact::Folder, PlayerFact::RegularChip, PlayerFact::TagChips].into_iter().filter_map(|role| content.defs.fact_name(role).map(str::to_string)).collect()
    }

    fn main(&self) -> Control {
        Control::Slot
    }

    fn show(&mut self, shell: &mut Shell, draft: &mut Draft) {
        // (A phone turned sideways has the library beside the folder: its sheet shuts.)
        if !shell.scale.phone && editor::sheet_open(shell, EditorTab::Folder) {
            self.leave_library(shell);
        }
        if self.described.is_none() {
            self.described = Some(Described::Line(self.line));
        }
        self.ask(draft);
        self.list(shell, draft);
        self.connect(shell, draft);
        self.show_folder(shell, draft);
        self.show_library(shell, draft);
        self.show_detail(shell, draft);
    }

    fn hide(&mut self, shell: &mut Shell, _draft: &mut Draft) {
        // (A tag waiting for its pair is dropped; a phone's sheet shuts.)
        self.tagging = None;
        self.notice = None;
        self.hovered = None;
        if editor::sheet_open(shell, EditorTab::Folder) {
            editor::show_sheet(shell, EditorTab::None);
            shell.nav.close(Part::Lib);
        }
    }

    fn activate(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        let ui = shell.ui();
        match id {
            // A line: a click marks it, and Enter goes on to its card (the first, where the library shows none of it).
            Control::Slot => {
                self.on_line(shell, draft, index.max(0) as usize);
                if shell.nav.by_keys() && !shell.scale.phone && !self.rows.is_empty() {
                    let chip = self.lines.get(self.line).map(|l| l.chip);
                    let row = self.rows.iter().position(|r| Some(*r) == chip).unwrap_or(0);
                    self.to_card(shell, row);
                }
            }
            Control::FolderAdd => {
                editor::show_sheet(shell, EditorTab::Folder);
                self.in_library = true;
                ui.global::<FolderView>().set_in_library(true);
                let to = if self.rows.is_empty() { Key::new(Control::LibSearch, 0) } else { Key::new(Control::LibRows, self.row as i32) };
                shell.nav.open(Part::Lib, to);
            }
            Control::LibRows => self.put(shell, draft, index.max(0) as usize),
            Control::LibClass => {
                self.class = index.max(0) as usize;
                self.relist(shell, draft);
            }
            Control::LibSort => {
                let options = ui.global::<FolderWords>().get_sorts().iter().map(|s| s.to_string()).collect();
                shell.pick(id, 0, options, self.sort);
            }
            Control::LibDirection => {
                self.descending = !self.descending;
                self.relist(shell, draft);
            }
            // What is on the marked line: what R, T and Del do.
            Control::LibRegular => self.regular(shell, draft, self.line),
            Control::LibTag => self.tag(shell, draft, self.line),
            Control::LibRemove => self.take_out(shell, draft, self.line),
            Control::LibClose => self.leave_library(shell),
            Control::FolderSort => {
                let options = ui.global::<FolderWords>().get_sorts().iter().map(|s| s.to_string()).collect();
                shell.pick_menu(id, 0, &Key::new(id, 0), options, None);
            }
            Control::Clear => {
                editor::ask_clear(shell, ui.global::<FolderWords>().get_clear_question(), self.lines.is_empty());
            }
            _ => {}
        }
    }

    fn step(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, by: i32) {
        if id == Control::LibSort {
            self.sort_by(shell, draft, (self.sort as i32 + by).rem_euclid(SORTS.len() as i32) as usize);
        }
    }

    fn choose(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, choice: i32) {
        match id {
            Control::LibSort => self.sort_by(shell, draft, choice.max(0) as usize),
            Control::FolderSort if choice >= 0 => self.sort_folder(shell, draft, choice as usize),
            // The rail: the group's first card, its heading at the top; a code of the strip's: that card.
            Control::LibJump => {
                let row = if choice == 0 { self.starts.get(index.max(0) as usize).copied().unwrap_or(0) } else { index };
                self.in_library = true;
                self.row = row.max(0) as usize;
                shell.ui().global::<FolderView>().set_in_library(true);
                let heading = if choice == 0 { 30.0 } else { 60.0 };
                shell.nav.focus_at_top(Control::LibRows, row, heading);
            }
            // A line dragged: where it would land; let go there, it moves (over the library, it is taken out; elsewhere
            // off the folder, it goes back).
            Control::DragOver if editor::over_library(shell, choice) => editor::show_remove(shell),
            Control::DragOver => editor::show_drop(shell, self.drop_at(shell, choice), false),
            Control::DragDrop => {
                editor::show_drop(shell, None, false);
                if index >= 0 && editor::over_library(shell, choice) {
                    self.take_line(shell, draft, index as usize);
                } else if let Some(to) = self.drop_at(shell, choice).filter(|&to| to as i32 != index && index >= 0) {
                    self.reorder(shell, draft, index as usize, to);
                }
            }
            // A library's card dragged: over the folder, let go there, it goes in; anywhere else, nothing.
            Control::DragInOver if index >= 0 => {
                self.show_ghost(shell, draft, index as usize);
                editor::show_landing(shell, Control::Slot, Folder::over_folder(shell, choice).then_some(0), true);
            }
            Control::DragInDrop => {
                editor::show_drop(shell, None, false);
                self.ghost = None;
                if index >= 0 && Folder::over_folder(shell, choice) {
                    self.put(shell, draft, index as usize);
                }
            }
            _ => {}
        }
    }

    fn edit(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, text: &str, _done: bool) {
        if id != Control::LibSearch {
            return;
        }
        self.search = text.chars().filter(|c| !c.is_control()).take(SEARCH_LENGTH).collect();
        self.relist(shell, draft);
    }

    /// The pointer on a line or a card: the strip describes its chip.
    fn hovered(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, on: bool) {
        let what = match id {
            Control::Slot => Described::Line(index.max(0) as usize),
            Control::LibRows => Described::Row(index.max(0) as usize),
            _ => return,
        };
        if editor::hover(&mut self.hovered, what, on) {
            self.show_detail(shell, draft);
        }
    }

    /// (The strip follows the focus, the last thing moved, until the pointer goes onto another row.)
    fn focused(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        if self.hovered.take().is_some() && !matches!(id, Control::Slot | Control::LibRows) {
            self.show_detail(shell, draft);
        }
        let ui = shell.ui();
        let view = ui.global::<FolderView>();
        match id {
            Control::Slot => self.on_line(shell, draft, index.max(0) as usize),
            Control::LibRows => {
                self.in_library = true;
                self.row = index.max(0) as usize;
                self.described = Some(Described::Row(self.row));
                self.notice = None;
                view.set_in_library(true);
                self.show_detail(shell, draft);
            }
            id if id.part() == Some(Part::Lib) => {
                self.in_library = true;
                view.set_in_library(true);
            }
            _ => {}
        }
    }

    /// R and T on a line, or on a card of one; X, CLEAR.
    fn key(&mut self, shell: &mut Shell, draft: &mut Draft, key: &KeyPress) -> bool {
        if editor::clear_key(shell, key) {
            self.activate(shell, draft, Control::Clear, 0);
            return true;
        }
        let Some(line) = self.acted_on(shell) else { return false };
        match (key.code, line) {
            (KeyCode::KeyR | KeyCode::KeyT, _) if key.repeat => {}
            (KeyCode::KeyR, Some(line)) => self.regular(shell, draft, line),
            (KeyCode::KeyT, Some(line)) => self.tag(shell, draft, line),
            (KeyCode::KeyR | KeyCode::KeyT, None) => shell.sound.play(Cue::Refused),
            _ => return false,
        }
        true
    }

    /// The pad's Select tags.
    fn button(&mut self, shell: &mut Shell, draft: &mut Draft, button: anypad::Button) -> bool {
        match (button, self.acted_on(shell)) {
            (anypad::Button::Back, Some(Some(line))) => self.tag(shell, draft, line),
            _ => return false,
        }
        true
    }

    /// Delete takes one of the chip out; the pad's north button makes it the Regular chip.
    fn action(&mut self, shell: &mut Shell, draft: &mut Draft, action: Action) -> bool {
        let Some(line) = self.acted_on(shell) else { return false };
        match (action, line) {
            (Action::Delete, Some(line)) => self.take_out(shell, draft, line),
            (Action::Alternate, Some(line)) => self.regular(shell, draft, line),
            (Action::Delete | Action::Alternate, None) => shell.sound.play(Cue::Refused),
            _ => return false,
        }
        true
    }

    /// Esc in the library goes back to the folder.
    fn back(&mut self, shell: &mut Shell, _draft: &mut Draft) -> bool {
        let sheet = editor::sheet_open(shell, EditorTab::Folder);
        if sheet || (!self.lines.is_empty() && shell.nav.focused().is_some_and(|k| k.id.part() == Some(Part::Lib))) {
            self.leave_library(shell);
            return true;
        }
        false
    }

    fn answered(&mut self, shell: &mut Shell, draft: &mut Draft, tag: &str, choice: usize) {
        if editor::cleared(tag, choice) {
            self.clear(shell, draft);
        }
    }
}
