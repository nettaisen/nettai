//! The Navi tab of a build's editor (docs/design/app-ui.md §6, "Navi"): the game's navis as cards, the build's
//! navi beside them (the face its round starts with, its HP then, its element), under it the build's other choices
//! (the game's builds data's: Light or Dark, of the game's own navi alone), each a segmented control of its presets
//! (docs/design/app-ui.md §2.63), then the selector of the forms the build has (docs/design/versions.md §2.1; the
//! user: "you probably need to have some kind of soul and cross and cybeast selector in the editor now right?":
//! `Builds::form_choices`).
//!
//! The selector: each fact of forms the build chooses, by its name in the game's rulesets' words (EXE6's "Beast
//! form", the user: "instead of "Cybeasts" in bn6 it should really be just "Beast form""), its forms in the battle's
//! order, both versions' (EXE6's Cybeast at its head, Gregar's or Falzar's, one always chosen; then its Crosses, as
//! many as the Cross window offers; EXE4's and EXE5's souls, as many as the soul button's list), each a row of the
//! editor's lists (the user: "the rows in the editor are too tall, they should match the height of the regular
//! editor"): checked where it is the build's, its face, its name, and the mark of the version it is one's own (the
//! user: "you should indicate in the editor version exclusives"). Enter, a click or a tap on one chooses it, or takes
//! it out of a list (`Builds::choose_form`). A list has ALL and NONE (docs/design/app-ui.md §2.69; the user: "the
//! souls/crosses should be able to select all/none") on each version's head, or on its heading where it shows no
//! versions: that group's forms put in while the list has room, the rest refused, or taken out (`Builds::choose_forms`,
//! one change). What is wrong with the build is marked where it is (docs/design/app-ui.md
//! §2.66; the user: "if there's a problem with e.g. crosses or souls there's nowhere in the ui that shows it"): a
//! fact's heading in the error red where it has a problem, and a form of the build's a problem is about, its name; a
//! form the ruleset doesn't allow says so at its row's end, as a library's row does, and isn't put in (nor a navi it
//! doesn't allow chosen; ALL leaves it out: docs/design/app-ui.md §2.68). The tab has no strip (the user:
//! "i don't like having an info thing on the navi view, it's redundant"): what the build's problems have against the
//! form under the cursor or the pointer, the ruleset's among them (its own: one the ruleset holds back, a version's
//! in a build that mixes versions; then its fact's about no form of it), else against the navi (and the build where
//! no tab shows what it is about), is said on a line under the navi's facts, kept for it, so nothing moves when
//! one appears (the user: "error messages for beast form/crosses ends up shifting layout"). The lists are the game's
//! own navi's alone; the Cybeast is every navi's (MstrCros plays its version's Crosses).
//!
//! Choosing a navi is `Draft::choose_navi_as` (nettai-match's `Builds::set_navi`, with what is the game's own
//! navi's alone kept aside in the build's file); a choice's preset is `Builds::take_preset`. A choice the game
//! offers as navis (`Choice::cards`: EXE6's MegaMan, GBeast, FBeast and Link MegaMan; the user: "add fbeast and
//! gbeast as navi selection options") is no segmented control: its presets are cards of the grid in its navi's
//! place, each named as the preset, its face the form it sets (else the navi's), and choosing one chooses the navi
//! and takes the preset (`Draft::choose_navi_as`).
//!
//! On a phone the grid is a sheet from the bottom (`NaviOverlay`), which the navi's card on the tab opens
//! (`navi-pick`): a navi chosen in it, a tap on the shade or Back shuts it, the focus back on the card. The selector's
//! rows are one to a row there too, their names whole, scrolling in the room the panel has.

use nettai_ui::Control;
use crate::control::{ControlExt, Part};
use crate::screens::builds::editor::{self, Draft, Tab};
use crate::shell::Shell;
use nettai_battle::Content;
use nettai_battle::content::{Element, PlayerFact};
use nettai_content_api::{FormHandle, NaviHandle, Registry};
use nettai_match::Wrong;
use nettai_match::check::Problem;
use nettai_match::ruleset::Item;
use crate::builds::overview::{stat_line, stat_name};
use crate::screens::builds::folder::{Headings, show_headings};
use crate::builds::pictures::DARK_MEGAMAN;
use crate::builds::cast::Cast;
use crate::builds::party;
use crate::builds::portraits::Whose;
use nettai_render::figures::Shape;
use nettai_ui::{EditorTab, NaviCard, NaviChoice, NaviFoot, NaviForm, NaviFormGroup, NaviGroup, NaviView, StatLine};
use slint::{ComponentHandle, ModelRc, VecModel};

/// A card of the grid: a navi, or a preset of a choice offered as navis (the choice's place among the game's, and the
/// preset's among the choice's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Card {
    navi: NaviHandle,
    preset: Option<(usize, usize)>,
}

#[derive(Default)]
pub struct Navi {
    /// The grid's cards: the game's navis, a choice offered as navis by its presets, in the grid's order.
    cards: Vec<Card>,
    /// The grid's headings, a version each.
    headings: Headings,
    /// The selector's forms, each with the fact it is of, in the focus order.
    forms: Vec<(String, FormHandle)>,
    /// What each ALL and NONE of the selector is of (their focus keys' index): a fact of forms, and its version's
    /// group's forms (or the whole list's, where it shows no versions).
    sets: Vec<(String, Vec<FormHandle>)>,
    /// The form the pointer is on (its place in the focus order), whose problems the fault's line says in place of the
    /// focused one's (`editor::hover`).
    hovered: Option<usize>,
}

/// The chip family whose icon the game shows for `element`: the family of the element's name, a navi of no
/// element's the family of the chips of none.
pub(super) fn family(content: &Content, element: Element) -> nettai_battle::content::ChipFamily {
    let families = &content.rules().chip_families;
    let named = match element {
        Element::Null => None,
        Element::Fire => families.by_name("fire"),
        Element::Aqua => families.by_name("aqua"),
        Element::Elec => families.by_name("elec"),
        Element::Wood => families.by_name("wood"),
    };
    named.unwrap_or(families.non_elemental)
}

/// Whether problem `problem` of the build's fact `fact` of forms (`chosen`, in order) is about form `form`: a form the
/// ruleset doesn't allow, one of a version's in a build that mixes versions, or the entry it names.
fn about(problem: &Problem, fact: &str, chosen: &[FormHandle], form: FormHandle) -> bool {
    match &problem.what {
        Wrong::NotAllowed { registry: Registry::Form, item, .. } => item.def == form.0,
        Wrong::Mixed { items, .. } => items.contains(&(Registry::Form, Item::of(form.0))),
        _ => problem.field.as_deref() == Some(fact) && problem.entry.and_then(|e| chosen.get(e)) == Some(&form),
    }
}

/// What the page calls the art of a navi or a form by, and whose that is.
fn art_name(whose: Whose) -> String {
    match whose {
        Whose::Navi(key) => format!("navi/{key}"),
        Whose::Form(key) => format!("form/{key}"),
        Whose::Face(_) | Whose::NaviFace(_) | Whose::Alternate(_) | Whose::AlternateFace(_) | Whose::Button(..) | Whose::MemberForm(_) => unreachable!("the page has none of the small faces, nor of a party's"),
    }
}

fn whose(art: &str) -> Option<Whose<'_>> {
    match art.split_once('/')? {
        ("navi", key) => Some(Whose::Navi(key)),
        ("form", key) => Some(Whose::Form(key)),
        _ => None,
    }
}

/// The card of navi or form `item` of `registry`, as the page has a navi's: its name, and its art, or the game's face of it.
pub(crate) fn plain_card(shell: &Shell, words: &crate::builds::words::Words, registry: Registry, item: &Item) -> NaviCard {
    let (kit, content) = (words.kit, words.names.content);
    let local = nettai_content_api::keys::local;
    let (whose, face) = match registry {
        Registry::Form => (Whose::Form(local(&content.defs.form(FormHandle(item.def)).key)), kit.pictures.face(FormHandle(item.def), None)),
        _ => (Whose::Navi(local(&content.defs.navi(NaviHandle(item.def)).key)), kit.pictures.navi(NaviHandle(item.def), None)),
    };
    let art = shell.redrawn_chips().filter(|_| kit.pictures.has_portrait(whose)).map(|_| art_name(whose)).unwrap_or_default();
    NaviCard { name: words.names.def(registry, item.def).into(), face, art: art.into(), ..Default::default() }
}

/// What the page calls the collection's art of navi `navi` by; empty: it has none, or the game's faces are shown.
pub(super) fn art_of(shell: &Shell, kit: &crate::builds::Kit, navi: NaviHandle) -> String {
    let whose = Whose::Navi(nettai_content_api::keys::local(&kit.content().defs.navi(navi).key));
    shell.redrawn_chips().filter(|_| kit.pictures.has_portrait(whose)).map(|_| art_name(whose)).unwrap_or_default()
}

/// The build's partners' art after its navi's: they stand behind it.
fn with_partners(shell: &Shell, draft: &Draft, front: String) -> String {
    if front.is_empty() {
        return front;
    }
    let partners = party::navis(draft.content(), draft.side());
    let art = partners.into_iter().map(|navi| art_of(shell, &draft.kit, navi)).filter(|art| !art.is_empty());
    std::iter::once(front).chain(art).collect::<Vec<_>>().join("+")
}

/// The art the page calls `art`, `[width, height, slant, corner]` in units of `pixels` display pixels each.
pub(crate) fn draw(kit: &crate::builds::Kit, art: &str, place: [f32; 4], faint: bool, pixels: f32) -> slint::Image {
    let [width, height, slant, corner] = place.map(|units| (units * pixels).round().max(0.0) as u32);
    let shape = Shape { width, height, slant, corner, faint };
    let (art, behind) = art.split_once('+').map_or((art, None), |(front, behind)| (front, Some(behind)));
    if let (Some(front), Some(behind)) = (whose(art), behind) {
        let behind: Vec<Whose> = behind.split('+').filter_map(whose).collect();
        if let Some(together) = kit.pictures.together(front, &behind, shape) {
            return together;
        }
    }
    // (A tile, which leans, has room for the head alone.)
    let whose = whose(art).map(|w| if let Whose::Form(key) = w && slant > 0 { Whose::Face(key) } else { w });
    whose.and_then(|w| kit.pictures.portrait(w, shape)).unwrap_or_default()
}

/// The phone's sheet of the navis: its controls' prefix, and its cards' name.
const SHEET: Part = Part::Sheet;
const SHEET_NAVI: Control = Control::SheetNavi;

impl Navi {
    /// The navi's fact, by its setup field's name.
    fn navi_fact(content: &Content) -> Vec<String> {
        content.defs.fact_name(PlayerFact::Navi).map(str::to_string).into_iter().collect()
    }

    /// The grid's cards (by version, those of none first, each version's in the game's order: `Kit::navi_number`), a choice offered as navis by its presets.
    fn cards(draft: &Draft) -> Vec<Card> {
        let (content, builds) = (draft.content(), &draft.kit.builds);
        let mut navis = nettai_match::navis(content, &draft.kit.game);
        navis.sort_by_key(|&n| draft.kit.navi_number(n));
        let mut cards: Vec<Card> = navis
            .into_iter()
            .flat_map(|navi| match builds.choices.iter().position(|c| c.cards && c.navi() == Some(navi)) {
                Some(at) => (0..builds.choices[at].presets.len()).map(|p| Card { navi, preset: Some((at, p)) }).collect(),
                None => vec![Card { navi, preset: None }],
            })
            .collect();
        cards.sort_by_cached_key(|&card| {
            let (registry, item) = Navi::versioned(draft, card);
            draft.kit.version_rank(registry, &item)
        });
        cards
    }

    /// What of card `card` a version has: its navi, or the form its preset starts it in where that is a version's (a
    /// Beast's).
    fn versioned(draft: &Draft, card: Card) -> (Registry, Item) {
        let form = Navi::card_forms(draft, card).first().map(|(_, f)| (Registry::Form, Item::of(f.0)));
        form.filter(|(registry, item)| draft.kit.version_rank(*registry, item) > 0).unwrap_or((Registry::Navi, Item::of(card.navi.0)))
    }

    /// The build's card: its navi, on the preset it is on of a choice offered as navis.
    fn current(draft: &Draft) -> Card {
        let (content, builds) = (draft.content(), &draft.kit.builds);
        let navi = draft.side().navi(content);
        let preset = builds.choices.iter().enumerate().filter(|(_, c)| c.cards && c.navi() == Some(navi)).find_map(|(at, c)| {
            let now = builds.preset_of(content, draft.side(), &c.id)?;
            Some((at, c.presets.iter().position(|p| p.id == now.id)?))
        });
        Card { navi, preset }
    }

    /// The forms card `card`'s preset sets, each with its fact (none: a navi's card).
    fn card_forms(draft: &Draft, card: Card) -> Vec<(String, FormHandle)> {
        let Some((c, p)) = card.preset else { return Vec::new() };
        let choice = &draft.kit.builds.choices[c];
        choice.preset_forms(draft.content(), &draft.kit.game, &choice.presets[p])
    }

    /// Whether the build's ruleset holds card `card` back: its navi, or a form its preset sets.
    fn banned(draft: &Draft, card: Card) -> bool {
        let navi_fact = Navi::navi_fact(draft.content());
        navi_fact.first().is_some_and(|f| !draft.allows(f, card.navi.0)) || Navi::card_forms(draft, card).iter().any(|(fact, f)| !draft.allows(fact, f.0))
    }

    /// What the line under the navi's facts says (docs/design/app-ui.md §2.66, §2.70): what the build's problems have
    /// against the form under the pointer or the cursor, the ruleset's among them, where they have anything; else
    /// against the navi, and the build where no tab shows what it is about. Empty: the note.
    fn show_fault(&self, shell: &Shell, draft: &Draft) {
        let content = draft.content();
        let focused = shell.nav.focused().filter(|k| k.id == Control::Form).map(|k| k.index.max(0) as usize);
        let of_form: Vec<&Problem> = match self.hovered.or(focused).and_then(|i| self.forms.get(i)) {
            Some((fact, form)) => {
                let picked = draft.kit.builds.chosen_forms(content, draft.side(), fact);
                // (Its own problems, then its fact's that are about no form of it: a fact a build made by hand states
                // wrong, which every form of it says.)
                let of_fact: Vec<&Problem> = draft.checked.problems.iter().filter(|p| draft.facts_of(p).contains(fact)).collect();
                let own = of_fact.iter().copied().filter(|p| about(p, fact, &picked, *form));
                let unplaced = of_fact.iter().copied().filter(|p| !picked.iter().any(|&f| about(p, fact, &picked, f)));
                own.chain(unplaced).collect()
            }
            None => Vec::new(),
        };
        let problems = if of_form.is_empty() { draft.pane_problems(&Navi::navi_fact(content), true) } else { of_form };
        shell.ui().global::<NaviView>().set_fault(draft.line(shell, problems).into());
    }

    /// The phone's sheet of the navis opens, the focus on the build's navi's card.
    fn open_sheet(&mut self, shell: &mut Shell, draft: &Draft) {
        let current = Navi::current(draft);
        let at = self.cards.iter().position(|&c| c == current).unwrap_or(0);
        editor::show_sheet(shell, EditorTab::Navi);
        shell.nav.open(SHEET, crate::nav::Key::new(SHEET_NAVI, at as i32));
    }

    /// The sheet shuts (if it is open), the focus back where it was under it: on the navi's card.
    fn close_sheet(&mut self, shell: &mut Shell) {
        if editor::sheet_open(shell, EditorTab::Navi) {
            editor::show_sheet(shell, EditorTab::None);
            shell.nav.close(SHEET);
        }
    }
}

impl Tab for Navi {
    fn id(&self) -> EditorTab {
        EditorTab::Navi
    }

    /// The navi, and the forms the build chooses.
    fn fields(&self, content: &Content) -> Vec<String> {
        let navi = content.defs.fact_name(PlayerFact::Navi).map(str::to_string);
        navi.into_iter().chain(nettai_match::facts::form_facts(content).iter().map(|f| f.name.to_string())).collect()
    }

    fn main(&self) -> Control {
        Control::Navi
    }

    fn show(&mut self, shell: &mut Shell, draft: &mut Draft) {
        // (A phone turned sideways has the grid beside the panel: its sheet shuts.)
        if !shell.scale.phone {
            self.close_sheet(shell);
        }
        let content = draft.content().clone();
        let kit = draft.kit.clone();
        self.cards = Navi::cards(draft);
        let current = Navi::current(draft);
        // (The collection's art, where it shows.)
        let pixels = shell.redrawn_chips();
        let small = |art: &str| {
            let shape = Shape { width: shell.face_width(64.0)?, height: shell.face_width(32.0)?, ..Default::default() };
            kit.pictures.portrait(whose(art)?, shape)
        };
        let art = |whose: Whose| pixels.filter(|_| kit.pictures.has_portrait(whose)).map(|_| art_name(whose)).unwrap_or_default();
        let local = nettai_content_api::keys::local;
        let form_art = |f: FormHandle| art(Whose::Form(local(&content.defs.form(f).key)));
        // (A card's: its preset's form's, else what the preset itself is known by, else its navi's.)
        let card_art = |draft: &Draft, card: Card| {
            let form = Navi::card_forms(draft, card).first().map(|&(_, f)| form_art(f)).filter(|a| !a.is_empty());
            let preset = card.preset.map(|(c, p)| art(Whose::Navi(&kit.builds.choices[c].presets[p].id))).filter(|a| !a.is_empty());
            form.or(preset).unwrap_or_else(|| art(Whose::Navi(local(&content.defs.navi(card.navi).key))))
        };
        let chosen = current.navi;
        let ui = shell.ui();
        let view = ui.global::<NaviView>();
        // (The art is its card's; a dark MegaMan's, on his card as well, is his own.)
        let starts = draft.checked.face();
        let dark = kit.pictures.starts_as(chosen, starts.as_ref()) == DARK_MEGAMAN;
        let portrait = if dark { art(DARK_MEGAMAN) } else { card_art(draft, current) };
        // (Without any, the game's faces: its partners' too.)
        let own = || kit.pictures.faces(&Cast::of_side(&content, draft.side(), starts.clone())).unwrap_or_else(|| kit.pictures.shown(chosen, starts.as_ref(), None));
        let face = small(&portrait).unwrap_or_else(own);
        // (Its stats as the overview says them: HP, then those of its game's rules' own it has.)
        let side = draft.side().clone();
        let overview = draft.checked.overview(&content, &side);
        let offered = kit.builds.choices_of(&content, draft.side());
        draft.with_words(shell, |words| {
            let names = words.names;
            // (A navi the build's ruleset doesn't allow is marked: the navi fact's category, or a form a preset's card
            // sets.)
            let card_name = |card: Card| match card.preset {
                Some((c, p)) => crate::builds::preset_name(names, &kit.builds.choices[c], &kit.builds.choices[c].presets[p]),
                None => names.navi(card.navi),
            };
            let cards: Vec<NaviCard> = self
                .cards
                .iter()
                .map(|&card| {
                    let form = Navi::card_forms(draft, card).first().map(|&(_, f)| f);
                    let art = if card == current { portrait.clone() } else { card_art(draft, card) };
                    let face = form.map_or_else(|| kit.pictures.navi(card.navi, None), |f| kit.pictures.face(f, None));
                    NaviCard { name: card_name(card).into(), face, chosen: card == current, banned: Navi::banned(draft, card), art: art.into() }
                })
                .collect();
            view.set_navis(ModelRc::new(VecModel::from(cards)));
            let items: Vec<(Registry, Item)> = self.cards.iter().map(|&card| Navi::versioned(draft, card)).collect();
            let groups = kit.version_groups(names, &words.ui.global::<nettai_ui::BuildWords>().get_both_versions(), items);
            self.headings = Headings::of_versions(&groups);
            show_headings!(view, self.headings);
            view.set_navi_groups(ModelRc::new(VecModel::from_iter(groups.into_iter().map(NaviGroup::from))));
            view.set_name(card_name(current).into());
            let stats: Vec<StatLine> = match &overview {
                Some(o) => std::iter::once(stat_line(String::new(), o.hp))
                    .chain(o.members.iter().filter(|(m, _)| *m == 0).flat_map(|(_, s)| s).map(|s| stat_line(stat_name(words, s), s.stat)))
                    .collect(),
                None => vec![StatLine::default()],
            };
            view.set_stats(ModelRc::new(VecModel::from(stats)));
            // Each of the game's choices the build's navi has (a navi with none of one has nothing in its place): its
            // presets by their names in the game's strings, in capitals, a segment each, and the one the build is on.
            let choices: Vec<NaviChoice> = kit
                .builds
                .choices
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.cards && offered.iter().any(|o| o.id == c.id))
                .filter_map(|(i, c)| {
                    let now = kit.builds.preset_of(&content, draft.side(), &c.id)?;
                    let presets: Vec<slint::SharedString> = c.presets.iter().map(|p| crate::builds::preset_name(names, c, p).into()).collect();
                    let chosen = c.presets.iter().position(|p| p.id == now.id).unwrap_or(0) as i32;
                    Some(NaviChoice { presets: ModelRc::new(VecModel::from(presets)), chosen, index: i as i32 })
                })
                .collect();
            view.set_choices(ModelRc::new(VecModel::from(choices)));
            let own = nettai_match::first_navi(&content, &kit.game);
            view.set_own(own.map(|n| names.navi(n)).unwrap_or_default().into());
            view.set_other_navi(own.is_some_and(|n| n != chosen));
        });
        // The selector: each fact of forms the build chooses, named as the game's rulesets name it ("CROSSES"), with how
        // many it has of its room (none said of the one always chosen), in the error red where it has a problem; its
        // forms checked where they are the build's, under their versions' heads, a form's name in the error red where a
        // problem is about it, and "Not allowed" at the end of one the ruleset holds back.
        let choices = kit.builds.form_choices(&content, draft.side());
        self.forms = choices.iter().flat_map(|c| c.forms.iter().map(|&f| (c.fact.clone(), f))).collect();
        let phone = shell.scale.phone;
        let mut sets: Vec<(String, Vec<FormHandle>)> = Vec::new();
        let groups: Vec<NaviFormGroup> = draft.with_words(shell, |words| {
            let mut at = 0;
            choices
                .iter()
                .map(|c| {
                    let chosen = kit.builds.chosen_forms(&content, draft.side(), &c.fact);
                    let problems: Vec<&Problem> = draft.checked.problems.iter().filter(|p| draft.facts_of(p).contains(&c.fact)).collect();
                    // (Grouped by version, in the groups' order, the battle's within each, as `form_choices` sorts
                    // them, those of none last: two versions side by side, a column each under its name; else each
                    // group from a row of its own under its version's name, two forms to a row.)
                    let versions: Vec<Option<String>> = c.forms.iter().map(|f| content.defs.forms.get(f.index()).and_then(|d| d.record.version.clone())).collect();
                    let mut distinct = versions.clone();
                    distinct.dedup();
                    let side_by_side = distinct.len() == 2 && distinct.iter().all(Option::is_some);
                    // (A list's ALL and NONE: on each version's head where its forms are grouped by version, a group of
                    // none's too, else on the fact's heading; whether each would do anything, ALL where the list has
                    // room for one of them it lacks that the ruleset allows, NONE where it has one. A fact of one form has
                    // none.)
                    let mut set_of = |forms: Vec<FormHandle>| -> (i32, bool, bool) {
                        if c.one {
                            return (-1, false, false);
                        }
                        let all = chosen.len() < c.room && forms.iter().any(|f| !chosen.contains(f) && draft.allows(&c.fact, f.0));
                        let none = forms.iter().any(|f| chosen.contains(f));
                        sets.push((c.fact.clone(), forms));
                        (sets.len() as i32 - 1, all, none)
                    };
                    let by_version = versions.iter().any(Option::is_some);
                    let whole = if by_version { (-1, false, false) } else { set_of(c.forms.clone()) };
                    let mut forms: Vec<NaviForm> = Vec::new();
                    let (mut rows, mut heads, mut first_row, mut place, mut side) = (0, 0, 0, 0, -1);
                    let mut last: Option<Option<String>> = None;
                    for (n, (&f, version)) in c.forms.iter().zip(versions.clone()).enumerate() {
                        let tag = kit.version_tag_of(words.names, Registry::Form, &Item::of(f.0));
                        let starts = last.as_ref() != Some(&version);
                        let (set, all, none) = if starts && by_version {
                            set_of(c.forms.iter().zip(&versions).skip(n).take_while(|(_, v)| **v == version).map(|(&f, _)| f).collect())
                        } else {
                            (-1, false, false)
                        };
                        if starts && !side_by_side {
                            // (A group of none after the versions' has a head's room, and no name.)
                            if version.is_some() || last.is_some() {
                                heads += 1;
                            }
                            first_row = rows;
                            place = 0;
                        }
                        if starts && side_by_side {
                            (side, place) = (side + 1, 0);
                        }
                        last = Some(version);
                        let (column, row) = if side_by_side { (side, place) } else { (place % 2, first_row + place / 2) };
                        if side_by_side {
                            heads = 1;
                        }
                        rows = rows.max(row + 1);
                        forms.push(NaviForm {
                            face: kit.pictures.face(f, shell.face_width(64.0)),
                            name: kit.pictures.listed_name(Whose::Form(local(&content.defs.form(f).key)), shell.i18n.code).map_or_else(|| words.names.form(f), str::to_string).into(),
                            head: if starts { tag } else { Default::default() },
                            column,
                            row,
                            heads,
                            chosen: chosen.contains(&f),
                            flagged: problems.iter().any(|p| about(p, &c.fact, &chosen, f)),
                            banned: !draft.allows(&c.fact, f.0),
                            set,
                            span: 1,
                            all,
                            none,
                            art: form_art(f).into(),
                        });
                        place += 1;
                    }
                    let name = words.names.text(nettai_match::ruleset::TEXT_TABLE, &format!("category.{}", c.fact)).unwrap_or_else(|| c.fact.clone());
                    let count = if c.one { String::new() } else { format!("{}/{}", chosen.len(), c.room) };
                    let group = NaviFormGroup {
                        name: name.into(),
                        count: count.into(),
                        flagged: !problems.is_empty(),
                        columns: 2,
                        rows,
                        heads,
                        forms: ModelRc::new(VecModel::from(forms)),
                        at,
                        set: whole.0,
                        all: whole.1,
                        none: whole.2,
                    };
                    at += c.forms.len() as i32;
                    group
                })
                .collect()
        });
        self.sets = sets;
        view.set_tile_rows(groups.iter().map(|g| g.rows as f32).sum());
        view.set_tile_heads(groups.iter().map(|g| g.heads).sum());
        view.set_form_groups(ModelRc::new(VecModel::from(groups)));
        let (ruleset, missing) = draft.ruleset_shown(shell);
        ui.global::<NaviFoot>().set_ruleset(ruleset.into());
        ui.global::<NaviFoot>().set_missing(missing);
        view.set_portrait_art(with_partners(shell, draft, portrait).into());
        view.set_pixels(pixels.unwrap_or(1.0));
        view.on_portrait({
            let kit = kit.clone();
            move |art, width, height, slant, corner, faint, pixels| draw(&kit, &art, [width, height, slant, corner], faint, pixels)
        });
        view.set_face(face);
        view.set_element(kit.pictures.element(family(&content, content.navi(chosen).element), shell.face_width(16.0)));
        // (The focus starts on the build's navi's card: in the grid, or on a phone the one that opens its sheet.)
        let known = [Control::Navi, Control::NaviPick, Control::Form, Control::FormsAll, Control::FormsNone, Control::Choice, Control::Tab, Control::Ruleset, Control::RulesetEdit, Control::Practice];
        if shell.nav.focused().is_none_or(|k| (!known.contains(&k.id) && k.id.part() != Some(SHEET)) || (!phone && k.id == Control::NaviPick)) {
            if phone {
                shell.nav.focus(Control::NaviPick, 0);
            } else if let Some(at) = self.cards.iter().position(|&c| c == current) {
                shell.nav.focus(Control::Navi, at as i32);
            }
        }
        self.show_fault(shell, draft);
    }

    fn hide(&mut self, shell: &mut Shell, _draft: &mut Draft) {
        self.hovered = None;
        self.close_sheet(shell);
    }

    /// The pointer came onto a form's row, or left it: the fault's line says the form's problems while the pointer is
    /// on it.
    fn hovered(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, on: bool) {
        if id != Control::Form {
            return;
        }
        if editor::hover(&mut self.hovered, index.max(0) as usize, on) {
            self.show_fault(shell, draft);
        }
    }

    /// (The fault's line follows the focus, the last thing moved, until the pointer goes onto another form.)
    fn focused(&mut self, shell: &mut Shell, draft: &mut Draft, _id: Control, _index: i32) {
        self.hovered = None;
        self.show_fault(shell, draft);
    }

    fn activate(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        match id {
            // (A navi the build's ruleset doesn't allow is refused: docs/design/app-ui.md §2.68. A phone's sheet stays
            // open for another; one chosen shuts it.)
            Control::Navi | SHEET_NAVI => {
                let Some(&card) = self.cards.get(index.max(0) as usize) else { return };
                if card != Navi::current(draft) && Navi::banned(draft, card) {
                    return shell.sound.play(crate::sound::Cue::Refused);
                }
                self.close_sheet(shell);
                let kit = draft.kit.clone();
                let preset = card.preset.map(|(c, p)| (kit.builds.choices[c].id.as_str(), kit.builds.choices[c].presets[p].id.as_str()));
                if draft.choose_navi_as(card.navi, preset) {
                    self.show(shell, draft);
                }
            }
            // (A phone: the navi's card opens the grid's sheet; a tap on the shade shuts it.)
            Control::NaviPick => self.open_sheet(shell, draft),
            Control::SheetClose => self.close_sheet(shell),
            // (A form of the selector: chosen, or in a list taken out. One the ruleset doesn't allow is refused where it
            // would go in; one the build has can be taken out.)
            Control::Form => {
                let Some((fact, form)) = self.forms.get(index.max(0) as usize).cloned() else { return };
                let has = draft.kit.builds.chosen_forms(draft.content(), draft.side(), &fact).contains(&form);
                if !has && !draft.allows(&fact, form.0) {
                    return shell.sound.play(crate::sound::Cue::Refused);
                }
                if draft.choose_form(&fact, form) {
                    shell.sound.play(crate::sound::Cue::Pick);
                    self.show(shell, draft);
                } else {
                    shell.sound.play(crate::sound::Cue::Refused);
                }
            }
            // (ALL or NONE of a version's group of forms, or of a whole list: as many put in as the list has room for,
            // in order, and the rest refused, those the ruleset doesn't allow among them; or all taken out. One
            // change.)
            Control::FormsAll | Control::FormsNone => {
                let Some((fact, mut forms)) = self.sets.get(index.max(0) as usize).cloned() else { return };
                let all = id == Control::FormsAll;
                let mut banned = 0;
                if all {
                    let has = draft.kit.builds.chosen_forms(draft.content(), draft.side(), &fact);
                    banned = forms.iter().filter(|f| !has.contains(f) && !draft.allows(&fact, f.0)).count();
                    forms.retain(|f| draft.allows(&fact, f.0));
                }
                let (changed, left) = draft.choose_forms(&fact, &forms, all);
                let left = left + banned;
                let cue = if changed && left == 0 { crate::sound::Cue::Pick } else { crate::sound::Cue::Refused };
                shell.sound.play(cue);
                if changed {
                    self.show(shell, draft);
                }
            }
            // (Enter on a choice takes its next preset, after the last its first: of two, the other.)
            Control::Choice => {
                if let Some(at) = preset_at(draft, index) {
                    take(self, shell, draft, index, at + 1);
                }
            }
            _ => {}
        }
    }

    /// Left or Right on a choice: its preset that way, none past its ends (a segmented control's).
    fn step(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, by: i32) {
        if id != Control::Choice {
            return;
        }
        let Some(at) = preset_at(draft, index) else { return };
        let count = draft.kit.builds.choices.get(index.max(0) as usize).map_or(0, |c| c.presets.len() as i32);
        let to = (at + by).clamp(0, count - 1);
        if to != at {
            take(self, shell, draft, index, to);
        }
    }

    /// A click or a tap on a choice's segment: its preset.
    fn choose(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, choice: i32) {
        match id {
            Control::Choice => take(self, shell, draft, index, choice),
            Control::LibJump => {
                let list = if editor::sheet_open(shell, EditorTab::Navi) { SHEET_NAVI } else { Control::Navi };
                self.headings.jump(shell, list, index);
            }
            _ => {}
        }
    }

    /// Back on a phone's sheet of the navis shuts it.
    fn back(&mut self, shell: &mut Shell, _draft: &mut Draft) -> bool {
        if !editor::sheet_open(shell, EditorTab::Navi) {
            return false;
        }
        self.close_sheet(shell);
        true
    }
}

/// Which of choice `index`'s presets the build is on (None: the build's navi has none of the choice).
fn preset_at(draft: &Draft, index: i32) -> Option<i32> {
    let kit = &draft.kit;
    let choice = kit.builds.choices.get(index.max(0) as usize)?;
    let now = kit.builds.preset_of(draft.content(), draft.side(), &choice.id)?;
    Some(choice.presets.iter().position(|p| p.id == now.id).unwrap_or(0) as i32)
}

/// The build takes preset `preset` of choice `index` (past the last, the first), and the tab shows it.
fn take(tab: &mut Navi, shell: &mut Shell, draft: &mut Draft, index: i32, preset: i32) {
    let kit = draft.kit.clone();
    let Some(choice) = kit.builds.choices.get(index.max(0) as usize) else { return };
    let Some(next) = choice.presets.get(preset.rem_euclid(choice.presets.len().max(1) as i32) as usize) else { return };
    let changed = draft.edit(|content, side| {
        let before = side.clone();
        match kit.builds.take_preset(content, side, &choice.id, &next.id) {
            Ok(()) => *side != before,
            Err(why) => {
                crate::errors::log("taking a build's preset", &why);
                false
            }
        }
    });
    if changed {
        tab.show(shell, draft);
    }
}
