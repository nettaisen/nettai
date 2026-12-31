//! The things of a ruleset's category as the build editor's tabs show them, for a ruleset's page ([`super::page`]): the
//! same cards (a chip's, a navi's, a NaviCust program's, a patch card's, a party program's), sorted as the tab of each
//! sorts them, under the same headings, and what is banned as that tab lists what a build has.

use crate::builds::words::Words;
use crate::builds::{Kit, in_place, grid, party as parties};
use crate::screens::builds::folder::{self, Headings};
use crate::screens::builds::{auto_battle, editor, navi, navicust, party, patch_cards};
use crate::shell::Shell;
use nettai_content_api::{ChipHandle, EntryHandle, NaviHandle, Registry};
use nettai_match::build::{self, Budget, Checked};
use nettai_match::ruleset::{Category, Item};
use nettai_ui::{AutoBattleWords, BuildWords, FolderCard, NaviView, NavicustWords, PartyRow, PartyWords, PatchCardRow, PatchCardsView, PatchCardsWords, RulesetKind, RulesetView, VersionTag};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

/// The kind of card `category`'s things have.
pub fn kind_of(category: &Category) -> RulesetKind {
    match category.registry {
        Registry::Chip => RulesetKind::Chip,
        Registry::Entry if category.fact == grid::PIECES_FIELD => RulesetKind::Program,
        Registry::Entry if category.fact == patch_cards::FIELD => RulesetKind::Card,
        Registry::Entry => RulesetKind::Party,
        _ => RulesetKind::Navi,
    }
}

/// What cards of `kind` can be sorted by, in words (none: they are in one order).
pub fn sorts(ui: &nettai_ui::AppWindow, kind: RulesetKind) -> ModelRc<SharedString> {
    match kind {
        RulesetKind::Chip => ui.global::<AutoBattleWords>().get_sorts(),
        RulesetKind::Program => ui.global::<NavicustWords>().get_sorts(),
        RulesetKind::Card => ui.global::<PatchCardsWords>().get_sorts(),
        RulesetKind::Party => ui.global::<PartyWords>().get_sorts(),
        RulesetKind::Navi => Default::default(),
    }
}

/// Whether sort `sort` of cards of `kind` starts with the most: the strongest chips, the largest programs.
pub fn most_first(kind: RulesetKind, sort: usize) -> bool {
    match kind {
        RulesetKind::Chip => auto_battle::SORTS.get(sort) == Some(&build::Sort::Attack),
        RulesetKind::Program => navicust::SORTS.get(sort) == Some(&navicust::Sort::Size),
        _ => false,
    }
}

/// What `category`'s things cost a build of the game, where they are kept in a list with room for so much.
pub fn budget(kit: &Kit, category: &Category) -> Option<Budget> {
    let content = kit.content();
    let side = || kit.builds.new_build(content, &kit.builds.groups.first()?.id).ok();
    match kind_of(category) {
        RulesetKind::Card => {
            let side = side()?;
            patch_cards::budget_of(&mut Checked::of(content, &kit.game, &side), content, &side)
        }
        RulesetKind::Party => {
            let side = side()?;
            let own = side.navi(content);
            let partner = nettai_match::navis(content, &kit.game).into_iter().find(|&n: &NaviHandle| n != own)?;
            party::costing_of(content, &kit.game, side, &parties::Shape::of(content)?, partner)
        }
        _ => None,
    }
}

/// Have the pictures on `category`'s cards made as they are asked for.
pub fn connect(shell: &Shell, kit: &Rc<Kit>, category: &Category) {
    let ui = shell.ui();
    match kind_of(category) {
        RulesetKind::Chip => editor::connect_chips(shell, kit.clone(), category.items.iter().map(|i| ChipHandle(i.def)).collect()),
        RulesetKind::Card => {
            patch_cards::connect(shell, kit.clone(), category.items.iter().map(|i| EntryHandle(i.def)));
            let view = ui.global::<PatchCardsView>();
            let slotted = kit.builds.slots.as_ref().is_some_and(|s| s.field == patch_cards::FIELD);
            view.set_counts(nettai_ui::PatchCardCounts { slotted, ..view.get_counts() });
        }
        RulesetKind::Navi => {
            let view = ui.global::<NaviView>();
            view.set_pixels(shell.redrawn_chips().unwrap_or(1.0));
            let kit = kit.clone();
            view.on_portrait(move |art, width, height, slant, corner, faint, pixels| navi::draw(&kit, &art, [width, height, slant, corner], faint, pixels));
        }
        _ => {}
    }
}

/// How a category's cards are listed: by what they are sorted, which way, and what they are searched for (in lowercase).
#[derive(Default)]
pub struct Listing {
    pub search: String,
    pub sort: usize,
    pub descending: bool,
}

/// The cards of a category as they are listed: their things in order, their headings, and each heading's version where the
/// headings are versions'.
#[derive(Default)]
pub struct Listed {
    pub items: Vec<Item>,
    pub headings: Headings,
    pub versions: Vec<VersionTag>,
}

impl Listed {
    /// `items`, `category`'s in the game's order, by `by`.
    pub fn of(words: &Words, category: &Category, items: Vec<Item>, budget: Option<&Budget>, by: &Listing) -> Listed {
        let (names, content) = (words.names, words.names.content);
        let ui = words.ui;
        let say = ui.global::<BuildWords>();
        let found = |i: &Item| match category.registry {
            Registry::Chip => names.chip_found(ChipHandle(i.def), &by.search),
            Registry::Entry => names.entry_found(EntryHandle(i.def), &by.search),
            registry => crate::games::has_words(&names.def(registry, i.def), &by.search),
        };
        let items: Vec<Item> = items.into_iter().filter(found).collect();
        let plain = |(items, headings)| Listed { items, headings, versions: Vec::new() };
        match kind_of(category) {
            RulesetKind::Chip => {
                let rank = |key: &str| words.kit.order.chip_rank(key);
                let chips: Vec<_> = items.iter().map(|i| folder::one_row(build::chip_info(content, ChipHandle(i.def), &rank))).collect();
                let (rows, headings) = folder::listed(words, &say, &chips, auto_battle::SORTS[by.sort.min(auto_battle::SORTS.len() - 1)], by.descending);
                plain((rows.into_iter().map(|h| Item::of(h.0)).collect(), headings))
            }
            RulesetKind::Program => {
                let rows = items.iter().map(|i| (i.def, 0)).collect();
                let (rows, headings) = navicust::listed(words, &ui.global::<NavicustWords>(), words.kit.grid(), rows, navicust::SORTS[by.sort.min(navicust::SORTS.len() - 1)], by.descending);
                plain((rows.into_iter().map(|(piece, _)| Item::of(piece)).collect(), headings))
            }
            RulesetKind::Card => {
                let cards = items.into_iter().map(|i| (EntryHandle(i.def), i.variant)).collect();
                let (rows, headings) = patch_cards::listed(words, budget, cards, patch_cards::SORTS[by.sort.min(patch_cards::SORTS.len() - 1)], by.descending);
                plain((rows.iter().map(patch_cards::item).collect(), headings))
            }
            RulesetKind::Party => {
                let programs = items.iter().map(|i| EntryHandle(i.def)).collect();
                let (rows, headings) = party::listed(words, &ui.global::<PartyWords>(), budget, programs, party::SORTS[by.sort.min(party::SORTS.len() - 1)], by.descending);
                plain((rows.into_iter().map(|h| Item::of(h.0)).collect(), headings))
            }
            // (By their versions, as they are.)
            RulesetKind::Navi => {
                let groups = words.kit.version_groups(names, &say.get_both_versions(), items.iter().map(|i| (category.registry, i.clone())));
                let headings = Headings::of_versions(&groups);
                let versions = if headings.groups.is_empty() { Vec::new() } else { groups.into_iter().map(|g| g.head).collect() };
                Listed { items, headings, versions }
            }
        }
    }
}

/// A program's color, as the square its line has.
fn square(color: slint::Color) -> slint::Image {
    let mut square = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(10, 10);
    square.make_mut_slice().fill(slint::Rgb8Pixel::new(color.red(), color.green(), color.blue()));
    slint::Image::from_rgb8(square)
}

fn model<T: Clone + 'static>(of: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from_iter(of))
}

/// Show rows in the places of those the page has (`in_place`): a change to the ruleset draws no card anew.
macro_rules! show_rows {
    ($view:expr, $get:ident, $set:ident, $rows:expr) => {
        if let Err(rows) = in_place(&$view.$get(), $rows) {
            $view.$set(rows);
        }
    };
}

/// Give the page the cards of `items`, `category`'s, as the tab of each kind has its library's.
pub fn show(shell: &Shell, view: &RulesetView, words: &Words, category: &Category, items: &[Item], budget: Option<&Budget>) {
    let say = words.ui.global::<BuildWords>();
    let kind = kind_of(category);
    view.set_kind(kind);
    match kind {
        RulesetKind::Chip => show_rows!(view, get_chips, set_chips, (items.iter().map(|i| {
            let chip = ChipHandle(i.def);
            let megabytes = say.invoke_megabytes(words.names.content.chip(chip).mb as i32);
            FolderCard { megabytes, ..folder::chip_card(words, &say, chip, false) }
        })).collect()),
        RulesetKind::Navi => show_rows!(view, get_navis, set_navis, (items.iter().map(|i| navi::plain_card(shell, words, category.registry, i))).collect()),
        RulesetKind::Program => {
            let Some(grid) = words.kit.grid() else { return };
            show_rows!(view, get_programs, set_programs, (items.iter().map(|i| {
                let colors: Vec<_> = grid.colors.get(&i.def).into_iter().flatten().map(|c| nettai_ui::ProgramColor { tone: grid::tone(Some(c)) }).collect();
                // (No one of its colors is chosen: a ruleset bans the program whole.)
                nettai_ui::ProgramRow { colors: model(colors), color: -1, ..navicust::program_row(words, grid, i.def, 0) }
            })).collect());
        }
        RulesetKind::Card => show_rows!(view, get_cards, set_cards, cards(words, items, budget).iter().collect()),
        RulesetKind::Party => {
            let table = parties::Shape::of(words.names.content).as_ref().map(party::effects_table).unwrap_or_default();
            show_rows!(view, get_party, set_party, (items.iter().map(|i| {
                let h = EntryHandle(i.def);
                PartyRow { effects: party::effect_of(words.names, h, &table), ..party::program_row(words, words.names.content, h, budget) }
            })).collect());
        }
    }
}

fn cards(words: &Words, items: &[Item], budget: Option<&Budget>) -> ModelRc<PatchCardRow> {
    let cards = items.iter().map(|i| {
        let card = (EntryHandle(i.def), i.variant.clone());
        let row = patch_cards::row_of(words, Some(&card), None, budget);
        (Some(card), row)
    });
    patch_cards::printed(words, cards)
}

/// Give the page the lines of `items`, those of `category` it bans: a patch card's as the build's cards', any other's as
/// the folder's.
pub fn show_bans(view: &RulesetView, words: &Words, category: &Category, items: &[Item], budget: Option<&Budget>) {
    let say = words.ui.global::<BuildWords>();
    view.set_ban_count(items.len() as i32);
    let kind = kind_of(category);
    if kind == RulesetKind::Card {
        show_rows!(view, get_ban_cards, set_ban_cards, cards(words, items, budget).iter().collect());
        return;
    }
    show_rows!(view, get_bans, set_bans, (items.iter().map(|i| match kind {
        RulesetKind::Chip => folder::chip_card(words, &say, ChipHandle(i.def), false),
        _ => {
            let color = |d: &grid::GridData| square(grid::tone(d.colors.get(&i.def).and_then(|c| c.first()).map(String::as_str)));
            let icon = words.kit.grid().filter(|_| kind == RulesetKind::Program).map(color).unwrap_or_default();
            FolderCard { chip: i.def as i32, name: words.names.def(category.registry, i.def).into(), icon, ..Default::default() }
        }
    })).collect());
}
