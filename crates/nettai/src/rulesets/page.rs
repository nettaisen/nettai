//! A ruleset's page (docs/design/app-ui.md §2.59): what a ruleset bans, one category at a time, changed and
//! saved at once where it is the player's own; a preset's, or the host's ruleset a joiner views, read alone (its
//! DUPLICATE makes the player's own copy). The lobby and the build editor open it over themselves ([`Page::open`])
//! and hand it its controls ([`PREFIX`]) and the answer to its question ([`DELETE`]); what it did
//! that the screen must hear of it says ([`Outcome`]): the ruleset it shows is another, or changed, or gone.
//!
//! A category's things are cards under their versions' headings (chips under their classes'), and what it bans is listed
//! beside them, over its limits (`nettai_match::ruleset::LimitDef::category`), each the game's own until a number is
//! stepped to: 0 to its most, then none.
//!
//! A category another is kept within (`nettai_match::ruleset::Category::within`: EXE5's party, its partners' programs
//! kept per navi) is one page, paired: its items (the navis) are listed where the banned things are, All first, each with
//! its BAN; the cards are the inner category's (the programs) for the one chosen, every navi's ban marked as such. The
//! inner category has no tab of its own.
//!
//! The UI is ui/ruleset.slint (`RulesetPage`, `RulesetView`).

use nettai_ui::Control;
use crate::control::{ControlExt, Part};
use crate::builds::portraits::Whose;
use crate::builds::words::kind;
use crate::builds::{Kit, VersionGroup};
use crate::games::Names;
use crate::nav::Key;
use crate::rulesets::{NAME_LENGTH, Pickable, shown_name, store};
use crate::shell::{Dialog, Shell};
use crate::sound::Cue;
use nettai_battle::content::ChipFlags;
use nettai_content_api::{ChipHandle, EntryHandle, FormHandle, NaviHandle, Registry};
use nettai_render::figures::Shape;
use nettai_match::ruleset::{Category, Item, Limit, Name, Rulesets};
use nettai_ui::{BuildWords, ButtonKind, DialogButton, RulesetChoice, RulesetItem, RulesetKey, RulesetLimit, RulesetPicture, RulesetSection, RulesetView};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use std::sync::Arc;

/// The page's controls: the focus's scope while it is open.
pub const PREFIX: Part = Part::Rules;

/// A ruleset file's extensions, as the system's file dialogs ask for them.
const EXTENSIONS: [&str; 1] = [store::EXTENSION];

/// What ruleset files chosen in the system's dialog are for, as the screen that shows the page hears them
/// (`Screen::chosen`).
pub const RULESET_FILES: &str = "rulesets";

/// The tag of the question DELETE asks (`Screen::answered`: 1 deletes).
pub const DELETE: &str = "rules.delete";

/// How tall (in units) the picture of a row is at most: it has room for a head alone.
const SMALL: f32 = 42.0;

/// What a step `by` makes of a limit that stands as `limit`: the game's own (none), 0 to `most`, then no limit, round and
/// round; off the game's own, `start`.
fn stepped(limit: Option<Limit>, by: i32, start: u32, most: u32) -> Option<Limit> {
    match limit {
        None => Some(Limit::AtMost(start)),
        Some(Limit::AtMost(n)) => match i64::from(n) + i64::from(by) {
            to if to < 0 => None,
            to if to > i64::from(most) => Some(Limit::Lifted),
            to => Some(Limit::AtMost(to as u32)),
        },
        Some(Limit::Lifted) if by < 0 => Some(Limit::AtMost(most)),
        Some(Limit::Lifted) => None,
    }
}

/// What the page did that the screen that opened it hears of.
#[derive(Debug)]
pub enum Outcome {
    Nothing,
    /// The ruleset shown changed and was saved, or is another (a duplicate, now the player's own): it is the one
    /// the player picked, as it now stands.
    Changed(Pickable),
    /// The ruleset shown (the player's own) was renamed `to` from `from`, and saved: the builds made for it are made
    /// for it by its new name already (`rulesets::rename`), on disk; it is the one the player picked.
    Renamed { from: Name, to: Pickable },
    /// The ruleset shown was deleted, and the page closed.
    Deleted,
}

/// A ruleset's page, open.
pub struct Page {
    kit: Rc<Kit>,
    rulesets: Arc<Rulesets>,
    shown: Pickable,
    /// The host's ruleset, viewed by a joiner: read alone, whatever it is.
    viewed: bool,
    /// The category shown, by its place in the list (the categories but those within another), and what its items
    /// are filtered by.
    category: usize,
    search: String,
    /// The cards' things, in order (paired: the inner category's), and each heading's first.
    rows: Vec<Item>,
    starts: Vec<i32>,
    /// The category's banned things, as the list beside them has them.
    bans: Vec<Item>,
    /// The quick choices' rows, changed in place where their count stays (their controls made again would drop the
    /// focus a press on one left there).
    choices: Rc<VecModel<RulesetChoice>>,
    /// Paired: the keys' rows shown (None the row of every key, first), and the key chosen (None: every key's).
    keys: Vec<Option<u16>>,
    key: Option<u16>,
    /// Which half of the category an upright phone shows (`RulesetView.part`).
    part: i32,
    /// The category the pictures are asked for of (`RulesetView.picture`), by its place in the list.
    pictured: Option<usize>,
}

/// A name as it is typed: one line, no room at its start, [`NAME_LENGTH`] letters at most.
fn clean_name(text: &str) -> String {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    line.trim_start().chars().take(NAME_LENGTH).collect()
}

impl Page {
    /// Open `shown`'s page over the screen shown, its Back saying where it goes (`back`: the view's LOBBY or
    /// EDITOR), read alone where it is `viewed` (the host's ruleset, in a joiner's lobby). None where the game
    /// says nothing of its rulesets.
    pub fn open(shell: &mut Shell, kit: Rc<Kit>, shown: Pickable, viewed: bool, back: &str) -> Option<Page> {
        let rulesets = kit.rulesets()?;
        let choices = Rc::new(VecModel::default());
        let mut page = Page {
            kit,
            rulesets,
            shown,
            viewed,
            category: 0,
            search: String::new(),
            rows: Vec::new(),
            starts: Vec::new(),
            bans: Vec::new(),
            choices: choices.clone(),
            keys: Vec::new(),
            key: None,
            part: 0,
            pictured: None,
        };
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        view.set_choices(ModelRc::from(choices));
        view.set_back(back.into());
        view.set_search(Default::default());
        page.show(shell);
        shell.swap_page(true);
        shell.nav.open(PREFIX, Key::new(if shell.scale.phone { Control::RulesCategory } else { Control::RulesTab }, 0));
        Some(page)
    }

    /// Close the page: the focus goes back where it was under it.
    pub fn close(self, shell: &mut Shell) {
        shell.swap_page(false);
        shell.nav.close(PREFIX);
    }

    /// Whether the controls `id` names are the page's.
    pub fn owns(id: Control) -> bool {
        id.part() == Some(PREFIX)
    }

    /// The lobby's ruleset as it stands now, where this page views it (a joiner's view of the host's): shown as
    /// the host changes it, as they change it (the user: "show live edits of host's ruleset"). The category, the
    /// search and the cursor stay where the player has them.
    pub fn follow(&mut self, shell: &Shell, ruleset: &nettai_match::ruleset::Ruleset) {
        if self.viewed && self.shown.ruleset != *ruleset {
            self.shown.ruleset = ruleset.clone();
            self.show(shell);
        }
    }

    /// The ruleset can be changed here: the player's own, not one viewed.
    fn editable(&self) -> bool {
        !self.viewed && self.shown.path.is_some()
    }

    /// The categories the list shows (those within another are shown on its page), by their places among the
    /// game's.
    fn listed(&self) -> Vec<usize> {
        (0..self.rulesets.categories.len()).filter(|&i| self.rulesets.categories[i].within.is_none()).collect()
    }

    fn category(&self) -> &Category {
        let listed = self.listed();
        &self.rulesets.categories[listed[self.category.min(listed.len().saturating_sub(1))]]
    }

    /// The category kept within category `outer` (its page's inner one), if there is one.
    fn inner_of(&self, outer: &Category) -> Option<&Category> {
        self.rulesets.categories.iter().find(|c| c.within.as_deref() == Some(outer.fact.as_str()) && c.by.is_some())
    }

    /// Everything the page shows, from the ruleset as it stands.
    fn show(&mut self, shell: &Shell) {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let graphics = self.kit.ready.graphics(shell.i18n.code);
        let kit = self.kit.clone();
        let names = Names::of(kit.content(), &graphics);
        let ruleset = &self.shown.ruleset;
        view.set_name(shown_name(&names, &ruleset.name).into());
        view.set_preset(matches!(ruleset.name, Name::Preset(_)));
        view.set_editable(self.editable());
        view.set_versions(if ruleset.one_per_build { 0 } else { 1 });
        let tabs: Vec<nettai_ui::Tab> = self
            .listed()
            .into_iter()
            .map(|i| {
                let c = &self.rulesets.categories[i];
                let name = names.text(nettai_match::ruleset::TEXT_TABLE, &c.text_key()).unwrap_or_else(|| c.fact.clone());
                let banned = c.items.len() - ruleset.allowed_count(c) + self.inner_of(c).map_or(0, |inner| ruleset.ban_count(&inner.fact));
                nettai_ui::Tab { text: name.into(), enabled: true, count: banned as i32, ..Default::default() }
            })
            .collect();
        view.set_tabs(ModelRc::new(VecModel::from(tabs)));
        view.set_category(self.category as i32);
        let message = match (&ruleset.name, self.editable()) {
            (_, true) => Default::default(),
            _ if self.viewed => view.get_fixed_viewed(),
            _ => view.get_fixed_preset(),
        };
        view.set_message(message);
        view.set_message_quiet(true);
        self.show_items(shell, &names);
    }

    /// The category shown: its quick choices, its cards (those the search leaves), what it bans and its limits.
    fn show_items(&mut self, shell: &Shell, names: &Names) {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let say = ui.global::<BuildWords>();
        let kit = self.kit.clone();
        let category = self.category().clone();
        self.show_choices(shell, names, &category);
        self.show_limits(shell, names, &category);
        self.connect_pictures(shell, &category);
        view.set_part(self.part);
        let inner = self.inner_of(&category).cloned();
        view.set_paired(inner.is_some());
        let allowed = self.shown.ruleset.allowed_count(&category);
        view.set_can_ban(allowed > 0);
        view.set_can_allow(allowed < category.items.len());
        view.set_all_banned(allowed == 0);
        if let Some(inner) = inner {
            self.show_paired(shell, names, &category, &inner);
            return;
        }
        view.set_keys(Default::default());
        self.keys.clear();
        view.set_pictured(match category.registry {
            Registry::Chip => RulesetPicture::Chip,
            Registry::Navi | Registry::Form => RulesetPicture::Face,
            _ => RulesetPicture::None,
        });
        let content = kit.content();
        let items = self.ordered(&category);
        // (A card's variant by its card's name and its version's: "Bass-Cross MegaMan (Gregar)".)
        let name_of = |i: &Item| {
            // (A chip's as the game has it, as wherever chips are listed.)
            let name = match category.registry {
                Registry::Chip => names.chip_short(ChipHandle(i.def)),
                registry => names.def(registry, i.def),
            };
            match &i.variant {
                Some(v) => say.invoke_card_variant(name.into(), kit.version_name(names, v).into()).to_string(),
                None => name,
            }
        };
        // The headings: navis' and forms' versions', where they have any; chips' classes'.
        let by_version = matches!(category.registry, Registry::Navi | Registry::Form);
        let line = |i: &Item| RulesetItem {
            def: i.def as i32,
            name: name_of(i).into(),
            // (None under its version's heading.)
            version: if by_version { Default::default() } else { kit.version_tag_of(names, category.registry, i) },
            banned: !self.shown.ruleset.allows_item(&category.fact, i),
            note: Default::default(),
        };
        let bans: Vec<Item> = items.iter().filter(|i| !self.shown.ruleset.allows_item(&category.fact, i)).cloned().collect();
        view.set_bans(ModelRc::new(VecModel::from_iter(bans.iter().map(line))));
        let search = self.search.to_lowercase();
        let found = |i: &Item| match category.registry {
            Registry::Chip => names.chip_found(ChipHandle(i.def), &search),
            _ => search.is_empty() || crate::games::has_words(&name_of(i), &search),
        };
        let rows: Vec<Item> = items.into_iter().filter(|i| found(i)).collect();
        let groups: Vec<VersionGroup> = match category.registry {
            _ if by_version => kit.version_groups(names, &say.get_both_versions(), rows.iter().map(|i| (category.registry, i.clone()))),
            Registry::Chip => {
                let mut groups: Vec<VersionGroup> = Vec::new();
                let mut last = None;
                for (at, i) in rows.iter().enumerate() {
                    let chip = content.chip(ChipHandle(i.def));
                    let dark = chip.flags.contains(ChipFlags::DARK);
                    if last != Some((chip.class, dark)) {
                        last = Some((chip.class, dark));
                        groups.push(VersionGroup { head: view.invoke_heading(say.invoke_class(kind(chip.class), dark)), first: at, count: 0 });
                    }
                    groups.last_mut().expect("just pushed").count += 1;
                }
                groups
            }
            _ => Vec::new(),
        };
        view.set_items(ModelRc::new(VecModel::from_iter(rows.iter().map(line))));
        self.show_sections(shell, &category.fact, &rows, groups);
        self.rows = rows;
        self.bans = bans;
    }

    /// `category`'s things in their lists' order: the chips the library's, by class; the entries their collection's (a
    /// card's variants together, in their order); the navis and forms by version, those of none first, the game's own navi
    /// before the others.
    fn ordered(&self, category: &Category) -> Vec<Item> {
        let kit = &self.kit;
        let content = kit.content();
        let mut items: Vec<Item> = category.items.clone();
        let place = |sorted: Vec<u16>| move |i: &Item| sorted.iter().position(|&h| h == i.def).unwrap_or(usize::MAX);
        match category.registry {
            Registry::Chip => {
                let mut sorted: Vec<((), ChipHandle)> = items.iter().map(|i| ((), ChipHandle(i.def))).collect();
                kit.order.chips(content, &mut sorted);
                items.sort_by_key(place(sorted.into_iter().map(|(_, h)| h.0).collect()));
                items.sort_by_key(|i| crate::screens::builds::folder::class_rank(content, ChipHandle(i.def)));
            }
            Registry::Entry => {
                if let Some(of) = &category.of {
                    let mut sorted: Vec<((), EntryHandle)> = items.iter().map(|i| ((), EntryHandle(i.def))).collect();
                    sorted.dedup();
                    kit.order.entries(content, of, &mut sorted);
                    items.sort_by_key(place(sorted.into_iter().map(|(_, h)| h.0).collect()));
                }
            }
            Registry::Navi => items.sort_by_key(|i| (kit.version_rank(Registry::Navi, i), !content.navi(NaviHandle(i.def)).changes_form())),
            Registry::Form => items.sort_by_key(|i| kit.version_rank(Registry::Form, i)),
            _ => {}
        }
        items
    }

    /// The cards' headings: `groups` of `rows`, the things of `fact` (none: the cards alone).
    fn show_sections(&mut self, shell: &Shell, fact: &str, rows: &[Item], groups: Vec<VersionGroup>) {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        self.starts = groups.iter().map(|g| g.first as i32).collect();
        let sections = groups.into_iter().map(|g| {
            let allowed = rows[g.first..g.first + g.count].iter().filter(|i| self.shown.ruleset.allows_item(fact, i)).count();
            let note = if allowed == g.count { g.count.to_string().into() } else { view.invoke_allowed(allowed as i32, g.count as i32) };
            RulesetSection { head: g.head, note, ban: allowed > 0, allow: allowed < g.count }
        });
        let sections: Vec<RulesetSection> = sections.collect();
        view.set_sections(ModelRc::new(VecModel::from(sections)));
        let starts = if self.starts.is_empty() { vec![0] } else { self.starts.clone() };
        // (Only where they changed: they lay out every card.)
        if view.get_starts().iter().ne(starts.iter().copied()) {
            view.set_starts(ModelRc::new(VecModel::from(starts)));
        }
    }

    /// `category`'s quick choices: each version's own things alone, then every version's, lit where they are exactly what
    /// is allowed of them.
    fn show_choices(&self, shell: &Shell, names: &Names, category: &Category) {
        let ui = shell.ui();
        let groups = self.rulesets.groups_in(category);
        let chosen = self.shown.ruleset.groups_chosen(&self.rulesets, category);
        let mut choices: Vec<RulesetChoice> = groups
            .iter()
            .map(|g| {
                let tag = self.kit.builds.group(&g.id).map(|b| self.kit.tag_of(names, b)).unwrap_or_default();
                RulesetChoice { text: tag.text, version: true, tone: tag.tone, chosen: chosen.as_deref() == Some(&[g.id.as_str()][..]) }
            })
            .collect();
        if !groups.is_empty() {
            let all = chosen.as_ref().is_some_and(|c| c.len() == groups.len());
            choices.push(RulesetChoice { text: ui.global::<RulesetView>().get_both_word(), version: false, tone: Default::default(), chosen: all });
        }
        if self.choices.row_count() == choices.len() {
            for (i, choice) in choices.into_iter().enumerate() {
                self.choices.set_row_data(i, choice);
            }
        } else {
            self.choices.set_vec(choices);
        }
    }

    /// Have the pictures of `category`'s things made as they are asked for: a chip's, or a navi's or a form's art, as sharp
    /// as it is seen where there is any, else the game's own.
    fn connect_pictures(&mut self, shell: &Shell, category: &Category) {
        if self.pictured.replace(self.category) == Some(self.category) {
            return;
        }
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let kit = self.kit.clone();
        let factor = shell.redrawn_chips();
        let registry = category.registry;
        let chips: Vec<ChipHandle> = if registry == Registry::Chip { category.items.iter().map(|i| ChipHandle(i.def)).collect() } else { Vec::new() };
        view.on_picture(move |def, width, height, _| {
            let def = def.max(0) as u16;
            let shape = |f: f32| Shape { width: (width * f).round().max(1.0) as u32, height: (height * f).round().max(1.0) as u32, corner: if height > SMALL { (8.0 * f).round() as u32 } else { 0 }, ..Default::default() };
            let content = kit.content();
            let local = nettai_content_api::keys::local;
            match registry {
                Registry::Chip => {
                    let chip = ChipHandle(def);
                    let redrawn = factor.and_then(|f| {
                        kit.pictures.want_redrawn(&chips, shape(f).width);
                        kit.pictures.redrawn(chip, shape(f).width)
                    });
                    redrawn.unwrap_or_else(|| kit.pictures.art(chip))
                }
                Registry::Navi => {
                    let key = local(&content.defs.navi(NaviHandle(def)).key);
                    let whose = if height > SMALL { Whose::Navi(key) } else { Whose::NaviFace(key) };
                    factor.and_then(|f| kit.pictures.portrait(whose, shape(f))).unwrap_or_else(|| kit.pictures.navi(NaviHandle(def), None))
                }
                Registry::Form => {
                    let key = local(&content.defs.form(FormHandle(def)).key);
                    let whose = if height > SMALL { Whose::Form(key) } else { Whose::Face(key) };
                    factor.and_then(|f| kit.pictures.portrait(whose, shape(f))).unwrap_or_else(|| kit.pictures.face(FormHandle(def), None))
                }
                _ => Default::default(),
            }
        });
        view.set_art(view.get_art() + 1);
    }

    /// `category`'s limits, by their places among the game's.
    fn limits_of(&self, category: &Category) -> Vec<usize> {
        (0..self.rulesets.limits.len()).filter(|&i| self.rulesets.limits[i].category == category.fact).collect()
    }

    fn show_limits(&self, shell: &Shell, names: &Names, category: &Category) {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let of = self.limits_of(category);
        let rows = of.iter().map(|&i| {
            let l = &self.rulesets.limits[i];
            let text = |key: &str| names.text(nettai_match::ruleset::TEXT_TABLE, key);
            let limit = self.shown.ruleset.limit(&l.name);
            RulesetLimit {
                name: text(&l.text_key()).unwrap_or_else(|| l.name.clone()).into(),
                rule: view.invoke_rule(text(&l.rule_key()).unwrap_or_default().into()),
                value: match limit {
                    None => view.get_own_limit(),
                    Some(Limit::AtMost(n)) => n.to_string().into(),
                    Some(Limit::Lifted) => view.get_no_limit(),
                },
                changed: limit.is_some(),
            }
        });
        let rows: Vec<RulesetLimit> = rows.collect();
        view.set_limits_reset(rows.iter().any(|r| r.changed));
        view.set_limits(ModelRc::new(VecModel::from(rows)));
    }

    /// A paired category's page: its items (the navis) listed, the row of every key first, each a version's under its
    /// head; the chosen key's inner items (its programs), filtered by the search, on the cards.
    fn show_paired(&mut self, shell: &Shell, names: &Names, outer: &Category, inner: &Category) {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let kit = self.kit.clone();
        let ruleset = &self.shown.ruleset;
        let key_name = |h: u16| match outer.registry {
            Registry::Navi => names.navi(NaviHandle(h)),
            r => names.def(r, h),
        };
        // (By the versions' order; navis each in the game's order, by their actor records' numbers.)
        let content = kit.content();
        let number = |i: &Item| match outer.registry {
            Registry::Navi => content.identity(content.navi(NaviHandle(i.def)).identity).record.ai_index,
            _ => 0,
        };
        let mut items: Vec<Item> = outer.items.clone();
        items.sort_by_key(|i| (kit.version_rank(outer.registry, i), number(i)));
        let count = |n: usize| view.invoke_banned_count(n as i32);
        let mut rows = vec![RulesetKey { all: true, name: view.get_all_keys_word(), note: count(ruleset.banned(&inner.fact).count()), ..Default::default() }];
        self.keys = vec![None];
        for (heads, group) in kit.version_groups(names, &ui.global::<BuildWords>().get_both_versions(), items.iter().map(|i| (outer.registry, i.clone()))).into_iter().enumerate() {
            for (at, item) in items[group.first..group.first + group.count].iter().enumerate() {
                rows.push(RulesetKey {
                    all: false,
                    def: item.def as i32,
                    name: key_name(item.def).into(),
                    banned: !ruleset.allows_item(&outer.fact, item),
                    note: count(ruleset.banned_for(&inner.fact, item.def).count()),
                    head: if at == 0 { group.head.clone() } else { Default::default() },
                    heads: heads as i32 + 1,
                });
                self.keys.push(Some(item.def));
            }
        }
        let chosen = self.keys.iter().position(|k| *k == self.key).unwrap_or(0);
        let search = self.search.to_lowercase();
        let programs: Vec<Item> = self.ordered(inner).into_iter().filter(|i| search.is_empty() || crate::games::has_words(&names.def(inner.registry, i.def), &search)).collect();
        let lines = programs.iter().map(|item| {
            let all = ruleset.allows_item(&inner.fact, item);
            RulesetItem {
                def: item.def as i32,
                name: names.def(inner.registry, item.def).into(),
                version: Default::default(),
                banned: !all || self.key.is_some_and(|k| !ruleset.allows_for(&inner.fact, k, item)),
                note: if all || self.key.is_none() { Default::default() } else { view.get_inherited_note() },
            }
        });
        let lines: Vec<RulesetItem> = lines.collect();
        let allowed = lines.iter().filter(|l| !l.banned).count();
        let title = match self.key {
            None => view.get_all_keys_title(),
            Some(k) => view.invoke_key_title(key_name(k).into()),
        };
        // (One heading, which says whose they are.)
        let open = lines.iter().filter(|l| !l.banned && l.note.is_empty()).count();
        let banned = lines.iter().filter(|l| l.banned && l.note.is_empty()).count();
        let section = RulesetSection { head: view.invoke_heading(title), note: view.invoke_allowed(allowed as i32, lines.len() as i32), ban: open > 0, allow: banned > 0 };
        self.starts = vec![0];
        if view.get_starts().iter().ne([0]) {
            view.set_starts(ModelRc::new(VecModel::from(vec![0])));
        }
        view.set_sections(ModelRc::new(VecModel::from(vec![section])));
        view.set_keys(ModelRc::new(VecModel::from(rows)));
        view.set_key(chosen as i32);
        view.set_pictured(RulesetPicture::None);
        view.set_items(ModelRc::new(VecModel::from(lines)));
        view.set_bans(Default::default());
        self.rows = programs;
        self.bans.clear();
    }

    /// Paired: show key row `index`'s items (the row of every key's, or a navi's).
    fn choose_key(&mut self, shell: &Shell, index: i32) {
        let Some(&key) = self.keys.get(index.max(0) as usize) else { return };
        if key == self.key {
            return;
        }
        self.key = key;
        self.show_again(shell);
    }

    /// The category shown again, as it stands.
    fn show_again(&mut self, shell: &Shell) {
        let graphics = self.kit.ready.graphics(shell.i18n.code);
        let kit = self.kit.clone();
        let names = Names::of(kit.content(), &graphics);
        self.show_items(shell, &names);
    }

    /// Ban thing `item` of the cards, or allow it again: paired, the inner category's, for the key chosen or for every
    /// key.
    fn turn(&mut self, shell: &mut Shell, item: &Item) -> Outcome {
        let category = self.category().clone();
        let Some(inner) = self.inner_of(&category).cloned() else {
            return self.change(shell, |r, _| r.set_allowed(&category.fact, item, !r.allows_item(&category.fact, item)));
        };
        match self.key {
            None => self.change(shell, |r, _| r.set_allowed(&inner.fact, item, !r.allows_item(&inner.fact, item))),
            // (One every key's ban holds back can't be changed for one.)
            Some(_) if !self.shown.ruleset.allows_item(&inner.fact, item) && self.editable() => {
                shell.sound.play(Cue::Refused);
                Outcome::Nothing
            }
            Some(key) => self.change(shell, |r, _| r.set_allowed_for(&inner, key, item, !r.allows_for(&inner.fact, key, item))),
        }
    }

    /// The things under heading `index` of the cards.
    fn under(&self, index: i32) -> Vec<Item> {
        let at = index.max(0) as usize;
        let first = self.starts.get(at).copied().unwrap_or(0) as usize;
        let end = self.starts.get(at + 1).map_or(self.rows.len(), |&e| e as usize);
        self.rows.get(first..end).unwrap_or_default().to_vec()
    }

    /// The ruleset's menu: IMPORT, EXPORT, DUPLICATE, and DELETE where it is the player's own.
    fn menu(&self, shell: &mut Shell) -> Outcome {
        let ui = shell.ui();
        let play = ui.global::<nettai_ui::PlayView>();
        let mut words = vec![ui.global::<RulesetView>().get_import_word(), play.get_export_word(), play.get_duplicate_word()];
        let apart = self.editable().then_some(words.len());
        if self.editable() {
            words.push(play.get_delete_word());
        }
        shell.pick_menu(Control::RulesMenu, 0, &Key::new(Control::RulesMenu, 0), words.iter().map(|w| w.to_string()).collect(), apart);
        Outcome::Nothing
    }

    /// DELETE: ask first.
    fn ask_delete(&self, shell: &mut Shell) -> Outcome {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        let play = ui.global::<nettai_ui::PlayView>();
        let button = |text: slint::SharedString, danger: bool| DialogButton { text, kind: ButtonKind::Ghost, danger };
        shell.ask(Dialog {
            tag: DELETE,
            title: view.invoke_delete_title(view.get_name()).into(),
            message: String::new(),
            buttons: vec![button(play.get_cancel_word(), false), button(play.get_delete_word(), true)],
            focus: 0,
            cancel: 0,
        });
        Outcome::Nothing
    }

    /// Refused: the ruleset can't be changed here, which the reserved line says, in the error red.
    fn refuse(&self, shell: &mut Shell) -> Outcome {
        shell.sound.play(Cue::Refused);
        shell.ui().global::<RulesetView>().set_message_quiet(false);
        Outcome::Nothing
    }

    /// Change the ruleset by `f`, where it can be changed: saved at once, and shown.
    fn change(&mut self, shell: &mut Shell, f: impl FnOnce(&mut nettai_match::ruleset::Ruleset, &Rulesets)) -> Outcome {
        if !self.editable() {
            return self.refuse(shell);
        }
        let before = self.shown.ruleset.clone();
        f(&mut self.shown.ruleset, &self.rulesets);
        if self.shown.ruleset == before {
            return Outcome::Nothing;
        }
        self.save(shell);
        self.show(shell);
        Outcome::Changed(self.shown.clone())
    }

    /// Write the ruleset shown to its file.
    fn save(&self, shell: &mut Shell) {
        let Some(path) = &self.shown.path else { return };
        if let Err(why) = store::write(path, self.kit.content(), &self.kit.game, &self.shown.ruleset) {
            crate::errors::log("saving a ruleset", &why);
            shell.fail(crate::errors::UserError::Other);
        }
    }

    /// The player's own rulesets' names, but the one shown.
    fn taken(&self) -> Vec<String> {
        store::list(&self.kit.game).into_iter().filter(|l| Some(&l.path) != self.shown.path.as_ref()).map(|l| l.name).collect()
    }

    /// DUPLICATE: the player's own copy of the ruleset shown, named after it (numbered past the presets' names and
    /// the player's own), saved and shown in its place.
    fn duplicate(&mut self, shell: &mut Shell) -> Outcome {
        let graphics = self.kit.ready.graphics(shell.i18n.code);
        let kit = self.kit.clone();
        let names = Names::of(kit.content(), &graphics);
        let mut taken = self.taken();
        taken.extend(self.rulesets.presets.iter().map(|p| shown_name(&names, &p.name)));
        if let Name::Own(own) = &self.shown.ruleset.name {
            taken.push(own.clone());
        }
        let name = crate::builds::store::new_name(&shown_name(&names, &self.shown.ruleset.name), &taken);
        let mut copy = self.shown.ruleset.clone();
        copy.name = Name::Own(name.clone());
        self.shown = Pickable { ruleset: copy, path: Some(store::new_path(&self.kit.game, &name)) };
        self.viewed = false;
        self.save(shell);
        self.show(shell);
        shell.sound.play(Cue::Pick);
        Outcome::Changed(self.shown.clone())
    }

    /// The ruleset files' kind and extensions, as the system's file dialogs ask for them.
    fn files_kind(shell: &Shell) -> String {
        shell.ui().global::<RulesetView>().get_ruleset_files().to_string()
    }

    /// EXPORT: the ruleset shown written to a file where the player says (a ruleset's file, as the player's own are
    /// kept: `store`), named as it is shown (a preset's in the language shown), to be imported elsewhere.
    fn export(&self, shell: &mut Shell) -> Outcome {
        let graphics = self.kit.ready.graphics(shell.i18n.code);
        let names = Names::of(self.kit.content(), &graphics);
        let name = shown_name(&names, &self.shown.ruleset.name);
        let file = format!("{}.{}", store::stem(&name), store::EXTENSION);
        let mut ruleset = self.shown.ruleset.clone();
        ruleset.name = Name::Own(name);
        let text = store::text(self.kit.content(), &self.kit.game, &ruleset);
        shell.save_file(&Self::files_kind(shell), &EXTENSIONS, &file, text.into_bytes());
        Outcome::Nothing
    }

    /// IMPORT: ruleset files chosen in the system's dialog, one or more, each the player's own (named as its file
    /// says, or for the file where it names none; numbered past the presets' names and the player's own), saved; the last shown in this one's place, as a
    /// duplicate is. A file that isn't a ruleset of the game (another game's, or naming what it hasn't) doesn't stop
    /// the others: the first such is said once they are in.
    fn import(&mut self, shell: &mut Shell) -> Outcome {
        // (The files are heard as `Screen::chosen`, by the screen that shows this page: `import_paths`.)
        shell.choose_files(&Self::files_kind(shell), &EXTENSIONS, RULESET_FILES);
        Outcome::Nothing
    }

    /// IMPORT's files, as [`Page::import`] says.
    pub fn import_paths(&mut self, shell: &mut Shell, paths: &[std::path::PathBuf]) -> Outcome {
        let graphics = self.kit.ready.graphics(shell.i18n.code);
        let kit = self.kit.clone();
        let names = Names::of(kit.content(), &graphics);
        let mut taken: Vec<String> = store::list(&kit.game).into_iter().map(|l| l.name).collect();
        taken.extend(self.rulesets.presets.iter().map(|p| shown_name(&names, &p.name)));
        let (mut made, mut refused) = (None, None);
        for path in paths {
            let read = nettai_files::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| store::read(&self.rulesets, kit.content(), &text));
            let mut ruleset = match read {
                Ok(ruleset) => ruleset,
                Err(why) => {
                    crate::errors::log(&format!("importing the ruleset {}", path.display()), &why);
                    refused.get_or_insert(crate::errors::UserError::NotARuleset { game: Shell::game_name(&kit.game) });
                    continue;
                }
            };
            let own = match &ruleset.name {
                Name::Own(own) => clean_name(own),
                _ => String::new(),
            };
            // (A file that names none is named for itself.)
            let stem = path.file_stem().map(|s| clean_name(&s.to_string_lossy())).unwrap_or_default();
            let name = crate::builds::store::new_name(Some(own.trim_end()).filter(|n| !n.is_empty()).unwrap_or(stem.trim_end()), &taken);
            ruleset.name = Name::Own(name.clone());
            let path = store::new_path(&kit.game, &name);
            if let Err(why) = store::write(&path, kit.content(), &kit.game, &ruleset) {
                crate::errors::log("importing a ruleset", &why);
                refused.get_or_insert(crate::errors::UserError::Other);
                continue;
            }
            taken.push(name);
            made = Some(Pickable { ruleset, path: Some(path) });
        }
        let outcome = match made {
            Some(made) => {
                self.shown = made;
                self.viewed = false;
                self.show(shell);
                shell.sound.play(Cue::Pick);
                Outcome::Changed(self.shown.clone())
            }
            None => Outcome::Nothing,
        };
        if let Some(error) = refused {
            shell.fail(error);
        }
        outcome
    }

    /// Enter, a click or a tap on one of the page's controls.
    pub fn activate(&mut self, shell: &mut Shell, id: Control, index: i32) -> Outcome {
        match id {
            Control::RulesCategory => {
                let ui = shell.ui();
                let names: Vec<String> = ui.global::<RulesetView>().get_tabs().iter().map(|t| t.text.to_string()).collect();
                shell.pick(Control::RulesCategory, 0, names, self.category);
                Outcome::Nothing
            }
            Control::RulesTab => {
                self.choose_category(shell, index);
                Outcome::Nothing
            }
            // Paired: a key's own BAN (the row of every key has none).
            Control::RulesPairKeys => {
                self.choose_key(shell, index);
                let Some(Some(key)) = self.keys.get(index.max(0) as usize).copied() else { return Outcome::Nothing };
                let fact = self.category().fact.clone();
                let item = Item::of(key);
                self.change(shell, |r, _| r.set_allowed(&fact, &item, !r.allows_item(&fact, &item)))
            }
            Control::RulesItems => match self.rows.get(index.max(0) as usize).cloned() {
                Some(item) => self.turn(shell, &item),
                None => Outcome::Nothing,
            },
            // A banned thing, allowed again.
            Control::RulesBans => match self.bans.get(index.max(0) as usize).cloned() {
                Some(item) => self.turn(shell, &item),
                None => Outcome::Nothing,
            },
            // A heading's ALLOW ALL or BAN ALL: the cards shown under it.
            Control::RulesItemsAll | Control::RulesItemsNone => {
                let category = self.category().clone();
                let inner = self.inner_of(&category).cloned();
                let (allow, of, key) = (id == Control::RulesItemsAll, self.under(index), self.key);
                self.change(shell, |r, _| {
                    for item in &of {
                        match (&inner, key) {
                            (Some(inner), Some(key)) if r.allows_item(&inner.fact, item) => r.set_allowed_for(inner, key, item, allow),
                            (Some(_), Some(_)) => {}
                            (Some(inner), None) => r.set_allowed(&inner.fact, item, allow),
                            (None, _) => r.set_allowed(&category.fact, item, allow),
                        }
                    }
                })
            }
            Control::RulesAll | Control::RulesNone => {
                let category = self.category().clone();
                let all = id == Control::RulesAll;
                self.change(shell, |r, _| r.allow_only(&category, if all { &category.items } else { &[] }))
            }
            Control::RulesSet => {
                let category = self.category().clone();
                let groups: Vec<String> = self.rulesets.groups_in(&category).iter().map(|g| g.id.clone()).collect();
                let chosen: Vec<String> = match groups.get(index.max(0) as usize) {
                    Some(one) => vec![one.clone()],
                    None => groups.clone(),
                };
                self.change(shell, |r, rulesets| r.allow_groups(rulesets, &category, &chosen.iter().map(String::as_str).collect::<Vec<_>>()))
            }
            Control::RulesVersions => {
                let one = !self.shown.ruleset.one_per_build;
                self.change(shell, |r, _| r.one_per_build = one)
            }
            Control::RulesPart => {
                self.part = 1 - self.part;
                shell.ui().global::<RulesetView>().set_part(self.part);
                Outcome::Nothing
            }
            // The category's limits, the game's own again.
            Control::RulesLimitsReset => {
                let names: Vec<String> = self.limits_of(self.category()).into_iter().map(|i| self.rulesets.limits[i].name.clone()).collect();
                self.change(shell, |r, _| {
                    for name in &names {
                        r.set_limit(name, None);
                    }
                })
            }
            Control::RulesMenu => self.menu(shell),
            Control::RulesDuplicate => self.duplicate(shell),
            _ => Outcome::Nothing,
        }
    }

    /// Left or Right on one of the page's steppers.
    pub fn step(&mut self, shell: &mut Shell, id: Control, index: i32, by: i32) -> Outcome {
        match id {
            Control::RulesVersions => self.change(shell, |r, _| r.one_per_build = by < 0),
            // The game's own, then 0 to the limit's most, then none, round and round; off the game's own, to the number
            // the limit starts from.
            Control::RulesLimitsNumber => {
                let of = self.limits_of(self.category());
                let Some(def) = of.get(index.max(0) as usize).map(|&i| self.rulesets.limits[i].clone()) else { return Outcome::Nothing };
                let to = stepped(self.shown.ruleset.limit(&def.name), by, def.start, def.most);
                self.change(shell, |r, _| r.set_limit(&def.name, to))
            }
            Control::RulesPart => self.activate(shell, id, index),
            Control::RulesCategory => {
                let count = self.listed().len() as i32;
                if count > 0 {
                    self.choose_category(shell, (self.category as i32 + by).rem_euclid(count));
                }
                Outcome::Nothing
            }
            _ => Outcome::Nothing,
        }
    }

    /// A choice made outright: a side of Versions, a category from its select's list, a phone's half of it, a row of the
    /// keys (which on a phone goes on to its cards), what the menu does.
    pub fn choose(&mut self, shell: &mut Shell, id: Control, index: i32, choice: i32) -> Outcome {
        match id {
            Control::RulesVersions => self.change(shell, |r, _| r.one_per_build = choice == 0),
            Control::RulesPart => {
                self.part = choice.clamp(0, 1);
                shell.ui().global::<RulesetView>().set_part(self.part);
                Outcome::Nothing
            }
            Control::RulesPairKeys => {
                self.choose_key(shell, index);
                if shell.scale.phone {
                    self.part = 1;
                    shell.ui().global::<RulesetView>().set_part(1);
                }
                Outcome::Nothing
            }
            Control::RulesMenu => match choice {
                0 => self.import(shell),
                1 => self.export(shell),
                2 => self.duplicate(shell),
                _ if self.editable() => self.ask_delete(shell),
                _ => Outcome::Nothing,
            },
            Control::RulesCategory => {
                self.choose_category(shell, choice);
                Outcome::Nothing
            }
            _ => Outcome::Nothing,
        }
    }

    /// A field's text: the name, the header's title (saved when it is confirmed, a name another of the player's own
    /// has taken numbered), the search (each change).
    pub fn edit(&mut self, shell: &mut Shell, id: Control, text: &str, done: bool) -> Outcome {
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        match id {
            Control::RulesSearch => {
                self.search = text.to_string();
                view.set_search(text.into());
                self.show_again(shell);
                Outcome::Nothing
            }
            Control::RulesName if self.editable() => {
                let name = clean_name(text);
                view.set_name(name.as_str().into());
                if !done {
                    return Outcome::Nothing;
                }
                let name = name.trim_end();
                if name.is_empty() {
                    self.show(shell);
                    return Outcome::Nothing;
                }
                let name = crate::builds::store::new_name(name, &self.taken());
                let from = self.shown.ruleset.name.clone();
                match self.change(shell, |r, _| r.name = Name::Own(name)) {
                    Outcome::Changed(to) => {
                        crate::rulesets::rename(shell, &self.kit, &from, &to.ruleset.name);
                        Outcome::Renamed { from, to }
                    }
                    // (The same name, or Esc: the header's field shows it as it is kept.)
                    outcome => {
                        self.show(shell);
                        outcome
                    }
                }
            }
            _ => Outcome::Nothing,
        }
    }

    /// The focus moved: along the keys, the key under it is chosen.
    pub fn focused(&mut self, shell: &mut Shell, id: Control, index: i32) {
        if id == Control::RulesPairKeys {
            self.choose_key(shell, index);
        }
    }

    /// Show category `index`: from the top, with nothing searched for.
    fn choose_category(&mut self, shell: &mut Shell, index: i32) {
        let index = (index.max(0) as usize).min(self.listed().len().saturating_sub(1));
        if index == self.category {
            return;
        }
        self.category = index;
        self.key = None;
        self.part = 0;
        self.search.clear();
        let ui = shell.ui();
        let view = ui.global::<RulesetView>();
        view.set_category(index as i32);
        view.set_search(Default::default());
        self.show_again(shell);
    }

    /// The page's question was answered: DELETE's (1 deletes the ruleset's file, and the page closes).
    pub fn answered(self, shell: &mut Shell, choice: usize) -> Result<Outcome, Page> {
        if choice != 1 {
            return Err(self);
        }
        let Some(path) = &self.shown.path else { return Err(self) };
        if let Err(why) = nettai_files::remove_file(path) {
            crate::errors::log(&format!("deleting the ruleset {}", path.display()), &why);
            shell.fail(crate::errors::UserError::Other);
            return Err(self);
        }
        self.close(shell);
        Ok(Outcome::Deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_steps_from_the_games_own_through_its_numbers_to_none() {
        let step = |limit, by| stepped(limit, by, 5, 30);
        assert_eq!(step(None, -1), Some(Limit::AtMost(5)));
        assert_eq!(step(Some(Limit::AtMost(5)), -1), Some(Limit::AtMost(4)));
        assert_eq!(step(Some(Limit::AtMost(0)), -1), None);
        assert_eq!(step(Some(Limit::AtMost(30)), 1), Some(Limit::Lifted));
        assert_eq!(step(Some(Limit::Lifted), -1), Some(Limit::AtMost(30)));
        assert_eq!(step(Some(Limit::Lifted), 1), None);
    }
}
