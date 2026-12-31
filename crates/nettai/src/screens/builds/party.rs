//! The Party tab of a build's editor, in a game whose setup takes a party (EXE5's party battle, EXE5 DS's:
//! docs/design/exe5ds-map.md §4, §11): the navi's partners, each with its PartyCust programs filling its gauge (§4.10).
//!
//! **Its form is the setup's schema's** (`crate::builds::party::Shape`): the field is a list of records (its room the most
//! partners), each with a field naming a navi and a list of a collection's entries (the programs; its room the most a
//! partner holds). What may be a partner and what fits a gauge are the game's rules': the navis a side can play but its
//! own are offered, the build's problems say what the rules refuse, and the gauge is the rules' overview's (a list budget
//! of the partner's entry: `Overview::budget_of`), as is a program's cost and the round's navi changes
//! (`Overview::switches`).
//!
//! **The partners at the left, a card each** (docs/design/app-ui.md §6, "Party"): its art, name and stats, its gauge, its
//! programs, an Empty row at their end while its list has room; an Empty card for each place the party has no partner in.
//! Its slots are one list to the keys (`slots`, [`Slot`]). **At the right the navis, a face each, and the programs, a card
//! each**, for the partner of the slot the cursor was last on (marked). **Enter (or a click) on a slot** goes into the
//! library (a phone's sheet): onto the navis from a partner's head, onto the programs from a program or an Empty row;
//! **Back** comes back. **Enter on a navi** makes it the marked partner (the one there taken out with its programs: another
//! navi's gauge isn't its), **on a program** puts it in the marked program's place, or at the partner's list's end (a program
//! may be in twice: the rules hold them to the gauge alone). What can't go in says why in the error red: a navi "In party"
//! or "Not allowed" (the build's ruleset's `party` category; one of the other version under one version per build goes in,
//! as a Giga chip of it does in the folder: the mix is the build's problem, the names of its partners red, the pane's head
//! saying "Mixed versions"); a program "Needs 3 slots" or "Not allowed" (its `party.programs` category: held back for every
//! partner, or for the marked partner's navi). **Del** takes out what is under the cursor: a program, a partner. **CLEAR**
//! takes every partner out, asked first.
//!
//! **What a program does** is its effects (its definition's `effects`) in the words of the collection's own text table
//! (`<collection>_effects`: `partycust_programs_effects`), as the Patch cards tab words a card's lines.
//!
//! **Dragged** as the Patch cards tab's cards are (`Drag`, `drag-over` and `drag-in-over`): a program among the slots (a
//! line where it would go: into its partner's list, or the other's; the dragged row saying why
//! where it can't go in, and let go refused as Enter is), onto the library (taken out); a library's program among them;
//! a library's navi onto a head (outlined: it goes in that place); a partner's head onto another's (they trade places,
//! their programs with them), onto the library (taken out). Nothing a drag reaches makes a list's rows anew while it is
//! under way (a model set anew would let the pointer go: see `select`).

use nettai_ui::Control;
use crate::control::{ControlExt, Part};
use crate::builds::overview::{stat_line, stat_name};
use crate::builds::party::{FIELD, Partner, Shape, partners, tone, write};
use crate::input::Action;
use crate::screens::builds::editor::{self, Draft, Tab};
use crate::screens::builds::folder::{self, Headings};
use crate::shell::Shell;
use crate::sound::Cue;
use nettai_battle::Content;
use nettai_content_api::{EntryHandle, NaviHandle, Registry};
use nettai_match::build::{Budget, Checked, EntryRefusal, NamedStat, Stat};
use nettai_match::check::Problem;
use nettai_match::ruleset::Item;
use nettai_ui::{BuildWords, EditorTab, FolderGroup, PartnerCard, PartyFace, PartyPlace, PartyRow, PartySlot, PartySlotKind, PartyView, PartyWords, StatLine};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tayne_battlenetwork::folder::Group;

/// PARTY's list of slots, and the library's programs and navis.
const SLOTS: Control = Control::Slots;
const ROWS: Control = Control::LibRows;
const NAVIS: Control = Control::LibNavis;

/// A slot of PARTY's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// Partner `i`'s head.
    Head(usize),
    /// Partner `i`'s program `k`.
    Program(usize, usize),
    /// The Empty row at the end of partner `i`'s programs, while its list has room.
    End(usize),
    /// An Empty head: place `i` of the party, which has no partner in it.
    Open(usize),
}

impl Slot {
    /// The slot a program picked for it goes in: a head's partner's Empty row.
    fn for_program(self) -> Slot {
        match self {
            Slot::Head(i) => Slot::End(i),
            s => s,
        }
    }

    /// The partner it is of (an Empty head's: none).
    fn partner(self) -> Option<usize> {
        match self {
            Slot::Head(i) | Slot::Program(i, _) | Slot::End(i) => Some(i),
            Slot::Open(_) => None,
        }
    }
}

/// PARTY's slots, in the list's order: each partner's head, its programs and (while its list has room) its Empty row;
/// then an Empty head for each place left of the party's `room`.
fn slots_of(counts: &[usize], room: usize, program_room: usize) -> Vec<Slot> {
    let mut out = Vec::new();
    for (i, &n) in counts.iter().enumerate() {
        out.push(Slot::Head(i));
        out.extend((0..n).map(|k| Slot::Program(i, k)));
        if n < program_room {
            out.push(Slot::End(i));
        }
    }
    out.extend((counts.len()..room).map(Slot::Open));
    out
}

/// Where a program let go over slot row `row` (the pointer in its upper half: `upper`) goes in: the partner the row is
/// of and the place among its programs (over its head, the first; over a program, before it or after it; over its
/// Empty row, the end). None: over an Empty head, or past the slots.
fn program_place(slots: &[Slot], row: usize, upper: bool, counts: &[usize]) -> Option<(usize, usize)> {
    match *slots.get(row)? {
        Slot::Head(i) => Some((i, 0)),
        Slot::Program(i, k) => Some((i, if upper { k } else { k + 1 })),
        Slot::End(i) => Some((i, counts.get(i).copied().unwrap_or(0))),
        Slot::Open(_) => None,
    }
}

/// The slot row a program going into partner `i` at place `at` shows its gap at: the row it goes before (its Empty
/// row at the end; with none, the row after its last program).
fn row_of_place(slots: &[Slot], i: usize, at: usize) -> Option<usize> {
    slots
        .iter()
        .position(|&s| s == Slot::Program(i, at))
        .or_else(|| slots.iter().position(|&s| s == Slot::End(i)))
        .or_else(|| slots.iter().rposition(|&s| s.partner() == Some(i)).map(|r| r + 1))
}

/// The head a navi let go over slot row `row` goes in: the row's partner's head, or the Empty head itself.
fn head_at(slots: &[Slot], row: usize) -> Option<usize> {
    match *slots.get(row)? {
        Slot::Open(_) => Some(row),
        s => {
            let i = s.partner()?;
            slots.iter().position(|&t| t == Slot::Head(i))
        }
    }
}

/// What program `h` does: its effects in text table `table`'s words, for a line that lists them (`I18n.join`).
pub(crate) fn effect_of(names: &crate::games::Names, h: EntryHandle, table: &str) -> ModelRc<slint::SharedString> {
    let named: crate::builds::cards::Named = &|_, _| None;
    crate::builds::overview::items(crate::builds::cards::lines_in(names, h, table, named).unwrap_or_default().into_iter().map(|l| l.text))
}

/// A program's row: its name, its slots as budget `b` costs them, its color.
pub(crate) fn program_row(words: &crate::builds::words::Words, content: &Content, h: EntryHandle, b: Option<&Budget>) -> PartyRow {
    PartyRow { name: words.names.entry(h).into(), blocks: b.map_or(0, |b| b.cost_of(content, h)) as i32, tone: tone(content, h), ..Default::default() }
}

/// What a partner's card says of its navi as a build would field it: its HP, its buster's attack (as the games show it, 1 to 5),
/// the stats its game's rules give it (an EXE5 team navi's own chip's damage): what its programs
/// raise. (No charge: none raises it; the user, "remove charge from the party member info as well since nothing
/// changes it".)
#[derive(Clone, Debug, Default)]
struct NaviFacts {
    hp: i32,
    attack: i32,
    named: Vec<NamedStat>,
}

impl NaviFacts {
    /// Partner `i` of a checked build (its party's member `i + 1`).
    fn of(checked: &mut Checked, content: &std::sync::Arc<Content>, side: &nettai_match::Side, i: usize) -> Option<NaviFacts> {
        let s = *checked.members().get(i + 1)?;
        let o = checked.overview(content, side);
        Some(NaviFacts {
            hp: s.max_hp.into(),
            attack: i32::from(s.attack) + 1,
            named: o.as_ref().and_then(|o| o.members.iter().find(|(m, _)| *m == i + 1)).map(|(_, s)| s.clone()).unwrap_or_default(),
        })
    }

    /// Its stats as its card says them, by what the navi `alone` (no programs) has: what its programs added in cyan, as the
    /// overview says it. (Their labels: HP and Attack the view's; a stat of the rules' own its name.)
    fn lines(&self, alone: &NaviFacts, words: &crate::builds::words::Words) -> Vec<StatLine> {
        let line = |with: i32, base: i32| stat_line(String::new(), Stat { base, value: with });
        [line(self.hp, alone.hp), line(self.attack, alone.attack)]
            .into_iter()
            .chain(self.named.iter().map(|s| stat_line(stat_name(words, s), s.stat)))
            .collect()
    }
}

/// `rows` shown in `model`'s rows' places, where they are as many; else the model they are shown by.
fn in_place<T: Clone + 'static>(model: &ModelRc<T>, rows: Vec<T>) -> Result<(), ModelRc<T>> {
    if model.row_count() != rows.len() {
        return Err(ModelRc::new(VecModel::from(rows)));
    }
    for (k, r) in rows.into_iter().enumerate() {
        model.set_row_data(k, r);
    }
    Ok(())
}

/// The most letters a search has.
const SEARCH_LENGTH: usize = 24;

/// The library's sorts, in the order its select lists them (`PartyView.sorts`): the game's order,
/// the name, the slots.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    Library,
    Name,
    Blocks,
}
pub(crate) const SORTS: [Sort; 3] = [Sort::Library, Sort::Name, Sort::Blocks];

/// `programs`, in the game's order, sorted (that order kept among equals), and their groups by that sort: their slots as
/// budget `costing` costs them.
pub(crate) fn listed(words: &crate::builds::words::Words, own: &PartyWords, costing: Option<&Budget>, programs: Vec<EntryHandle>, sort: Sort, descending: bool) -> (Vec<EntryHandle>, Headings) {
    let cost = |h| costing.map_or(0, |b| b.cost_of(words.names.content, h));
    let mut found: Vec<(String, u32, EntryHandle)> = programs.into_iter().map(|h| (words.names.entry(h).to_lowercase(), cost(h), h)).collect();
    match sort {
        Sort::Library => {}
        Sort::Name => found.sort_by(|a, b| a.0.cmp(&b.0)),
        Sort::Blocks => found.sort_by_key(|f| f.1),
    }
    if descending {
        found.reverse();
    }
    let group = |(name, slots, _): &(String, u32, EntryHandle)| match sort {
        Sort::Library => (0, FolderGroup::default()),
        Sort::Name => folder::named(Group::of_name(name)),
        Sort::Blocks => (*slots as i32, FolderGroup { title: own.invoke_slots(*slots as i32), short: slots.to_string().into(), ..Default::default() }),
    };
    let headings = Headings::of(found.iter().map(group), false);
    (found.into_iter().map(|f| f.2).collect(), headings)
}

/// A budget to cost the programs by, for a build of `side`: a check's of it with `navi` its one partner.
pub(crate) fn costing_of(content: &std::sync::Arc<Content>, game: &str, mut side: nettai_match::Side, shape: &Shape, navi: NaviHandle) -> Option<Budget> {
    write(content, &mut side, shape, &[Partner { navi: Some(navi), programs: Vec::new() }]).then_some(())?;
    Checked::of(content, game, &side).overview(content, &side)?.budget_of(FIELD, 0).cloned()
}

/// The text table of the effects of `shape`'s programs, their collection's own (`<collection>_effects`).
pub(crate) fn effects_table(shape: &Shape) -> String {
    format!("{}_effects", shape.collection)
}

/// How the programs are listed: what their search holds, its sort (by its place in the sorts) and direction.
#[derive(Clone, Default)]
struct Listing {
    search: String,
    sort: usize,
    descending: bool,
}

/// What the pointer or the cursor is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Described {
    /// A slot of PARTY's, by its row.
    Slot(usize),
    /// A program of the library.
    Row(usize),
    /// A navi of the library.
    Navi(usize),
}

/// What control `id` (at `index`) is, of what is said something of.
fn described(id: Control, index: i32) -> Option<Described> {
    let at = index.max(0) as usize;
    match id {
        SLOTS => Some(Described::Slot(at)),
        ROWS => Some(Described::Row(at)),
        NAVIS => Some(Described::Navi(at)),
        _ => None,
    }
}

#[derive(Default)]
pub struct Party {
    shape: Option<Shape>,
    /// PARTY's slots as the list shows them, and the one the library is of: the slot the cursor was last on.
    slots: Vec<Slot>,
    slot: usize,
    /// The navis offered, in their versions' order (the builds data's groups'; those of none last), and the library's
    /// programs, in the game's order; and those the library's cards show, as searched and sorted.
    navis: Vec<NaviHandle>,
    library: Vec<EntryHandle>,
    shown_programs: Vec<EntryHandle>,
    listing: Listing,
    /// The library's groups by its sort.
    headings: Headings,
    refused: i32,
    /// The focused thing, and the one under the pointer, of which something is said in its place.
    described: Option<Described>,
    hovered: Option<Described>,
    /// A navi's facts alone (no programs), as the build would field it: asked once a navi (a check of the build with it
    /// the one partner), for what a partner's programs add to it.
    alone: std::collections::HashMap<NaviHandle, Option<NaviFacts>>,
    /// The partners' budgets, asked once until the build changes (`changed` forgets them): a drag asks them at every
    /// move.
    kept_budgets: Option<Vec<Option<Budget>>>,
    /// A budget the programs are costed by (`learn_costing`).
    costing: Option<Budget>,
}

impl Party {
    /// The party's shape and the library's programs, read the first time.
    fn read(&mut self, draft: &Draft) -> Option<Shape> {
        if self.shape.is_none() {
            let content = draft.content();
            let shape = Shape::of(content)?;
            let mut programs: Vec<((), EntryHandle)> = crate::builds::edit::of_game(content, &draft.kit.game, Registry::Entry, Some(&shape.collection)).into_iter().map(|h| ((), EntryHandle(h))).collect();
            draft.kit.order.entries(content, &shape.collection, &mut programs);
            self.library = programs.into_iter().map(|(_, h)| h).collect();
            self.shape = Some(shape);
        }
        self.shape.clone()
    }

    fn partners(&self, draft: &Draft) -> Vec<Partner> {
        self.shape.as_ref().map(|s| partners(draft.content(), draft.side(), s)).unwrap_or_default()
    }

    /// The marked slot: what the library is of.
    fn marked(&self) -> Slot {
        self.slots.get(self.slot).copied().unwrap_or(Slot::Open(0))
    }

    /// Each partner's gauge, by its entry: the rules' overview's budget of it.
    fn budgets(draft: &mut Draft) -> Vec<Option<Budget>> {
        let content = draft.content().clone();
        let side = draft.side().clone();
        let overview = draft.checked.overview(&content, &side);
        crate::builds::party::budgets(&content, &side, overview.as_ref())
    }

    /// The partners' budgets, asked once until the build changes.
    fn kept_budgets(&mut self, draft: &mut Draft) -> Vec<Option<Budget>> {
        if self.kept_budgets.is_none() {
            self.kept_budgets = Some(Party::budgets(draft));
        }
        self.kept_budgets.clone().unwrap_or_default()
    }

    /// The ruleset category of the partners' programs: the party's field and its records' programs' field, by their
    /// path (`party.programs`: nettai-match's categories over a field of a list's records).
    fn programs_category(&self) -> String {
        format!("{FIELD}.{}", self.shape.as_ref().map_or("", |s| s.programs.as_str()))
    }

    /// The build's problems with partner `i`, `partner` (its own, the party's about no partner, and a mix of versions
    /// its navi or a program of it is in: a navi of the other version, put in as anything of it is anywhere, is marked,
    /// with every other thing of the mix, and says so).
    fn problems<'d>(draft: &'d Draft, i: usize, partner: Option<&Partner>) -> Vec<&'d Problem> {
        draft
            .checked
            .problems
            .iter()
            .filter(|p| match &p.what {
                nettai_match::Wrong::Mixed { items, .. } => partner.is_some_and(|partner| {
                    let navi = partner.navi.map(|n| (Registry::Navi, Item::of(n.0)));
                    navi.into_iter().chain(partner.programs.iter().map(|h| (Registry::Entry, Item::of(h.0)))).any(|x| items.contains(&x))
                }),
                _ => draft.facts_of(p).iter().any(|f| f == FIELD) && (p.at(i) || p.entry.is_none()),
            })
            .collect()
    }

    /// Why program `h` can't go into slot `slot` now, if it can't: the build's ruleset holds it back (for every partner,
    /// or for the slot's partner's navi), or the gauge has no room for it (in a program's place, with that program's
    /// slots free; at a list's end, as it is; a list full, or no partner: no words).
    fn program_refusal(&self, shell: &Shell, draft: &Draft, budgets: &[Option<Budget>], slot: Slot, h: EntryHandle) -> Option<String> {
        let ui = shell.ui();
        let partners = self.partners(draft);
        let partner = slot.partner().and_then(|i| partners.get(i));
        if !draft.allows_for(&self.programs_category(), partner.and_then(|p| p.navi).map(|n| n.0), h.0) {
            return Some(ui.global::<BuildWords>().invoke_not_allowed_here().into());
        }
        let needs = |needs: u32| Some(ui.global::<PartyWords>().invoke_needs_blocks(needs as i32).into());
        let content = draft.content();
        match slot {
            Slot::End(i) => {
                let room = self.shape.as_ref().map_or(0, |s| s.program_room);
                if partners.get(i).is_none_or(|p| p.programs.len() >= room) {
                    return Some(String::new());
                }
                match budgets.get(i).and_then(Option::as_ref).and_then(|b| b.refusal(content, draft.side(), h)) {
                    Some(EntryRefusal::Needs { needs: n, .. }) => needs(n),
                    _ => None,
                }
            }
            Slot::Program(i, k) => {
                let b = budgets.get(i).cloned().flatten()?;
                let old = partners.get(i).and_then(|p| p.programs.get(k).copied())?;
                // (A gauge no limit holds takes any program.)
                let (cost, free) = (b.cost_of(content, h), b.count.free()? + b.cost_of(content, old));
                if cost > free { needs(cost) } else { None }
            }
            _ => Some(String::new()),
        }
    }

    /// Why navi `n` can't go into a head now, if it can't: it is in the party already, or the build's ruleset holds it
    /// back. One of the other version (a ruleset of one version per build) goes in, as anything of it does anywhere (the
    /// user: "it should be marked red and still addable like it is everywhere else"): the mix is the build's problem,
    /// its partners' heads red.
    fn navi_refusal(&self, shell: &Shell, draft: &Draft, n: NaviHandle) -> Option<String> {
        let ui = shell.ui();
        if self.partners(draft).iter().any(|p| p.navi == Some(n)) {
            return Some(ui.global::<PartyWords>().get_in_party().into());
        }
        if !draft.allows(FIELD, n.0) {
            return Some(ui.global::<BuildWords>().invoke_not_allowed_here().into());
        }
        None
    }

    /// The library's programs (each its name and slots), and why each can't go into the marked slot.
    fn library_rows(&self, shell: &Shell, draft: &Draft, words: &crate::builds::words::Words, budgets: &[Option<Budget>]) -> Vec<PartyRow> {
        let content = draft.content();
        let slot = self.marked().for_program();
        let budget = slot.partner().and_then(|i| budgets.get(i).cloned().flatten());
        let table = self.shape.as_ref().map(effects_table).unwrap_or_default();
        self.shown_programs
            .iter()
            .map(|&h| PartyRow {
                why: self.program_refusal(shell, draft, budgets, slot, h).unwrap_or_default().into(),
                effects: effect_of(words.names, h, &table),
                ..program_row(words, content, h, budget.as_ref().or(self.costing.as_ref()))
            })
            .collect()
    }

    /// The library's navis, the marked partner's lit, and why each can't be it.
    fn faces(&self, shell: &Shell, draft: &Draft, words: &crate::builds::words::Words) -> Vec<PartyFace> {
        let kit = &draft.kit;
        let marked = self.marked().partner().and_then(|i| self.partners(draft).get(i).and_then(|p| p.navi));
        self.navis
            .iter()
            .map(|&n| PartyFace {
                name: words.names.navi(n).into(),
                art: super::navi::art_of(shell, kit, n).into(),
                face: kit.pictures.navi(n, shell.face_width(64.0)),
                version: kit.version_tag_of(words.names, Registry::Navi, &Item::of(n.0)),
                chosen: marked == Some(n),
                why: self.navi_refusal(shell, draft, n).filter(|_| marked != Some(n)).unwrap_or_default().into(),
            })
            .collect()
    }

    /// A budget to cost the programs by, learned once (its cost field is the rules' overview's, every partner's the
    /// same): a partner's, else a check's of the build with the first navi offered its one partner. The library's rows
    /// have their slots with no partner too, and the slots' column is as wide as the most a program fills.
    fn learn_costing(&mut self, draft: &Draft, budgets: &[Option<Budget>]) {
        if self.costing.is_some() {
            return;
        }
        self.costing = budgets.iter().flatten().next().cloned().or_else(|| {
            costing_of(draft.content(), &draft.kit.game, draft.side().clone(), self.shape.as_ref()?, *self.navis.first()?)
        });
    }

    /// The navis offered, in their versions' order (the builds data's groups, in their order; those of none first),
    /// each version's in the game's.
    fn offered(&self, draft: &Draft) -> Vec<NaviHandle> {
        let content = draft.content();
        let kit = &draft.kit;
        let own = draft.side().navi(content);
        let mut offered: Vec<NaviHandle> = nettai_match::navis(content, &kit.game).into_iter().filter(|&n| n != own).collect();
        offered.sort_by_key(|&n| (kit.version_rank(Registry::Navi, &Item::of(n.0)), kit.navi_number(n)));
        offered
    }

    /// The library's programs, as searched (a name that holds what was typed) and sorted (the game's order kept among
    /// equals).
    fn list(&mut self, shell: &Shell, draft: &Draft) {
        let Listing { search, sort, descending } = self.listing.clone();
        let search = search.to_lowercase();
        let ui = shell.ui();
        let own = ui.global::<PartyWords>();
        (self.shown_programs, self.headings) = draft.with_words(shell, |words| {
            let found = self.library.iter().copied().filter(|&h| words.names.entry_found(h, &search)).collect();
            listed(words, &own, self.costing.as_ref(), found, SORTS[sort.min(SORTS.len() - 1)], descending)
        });
    }

    /// Slot row `row` is the marked one, the library for its partner. The library's rows change in place where they are as
    /// many (a drag over PARTY marks the slot it is over): a model set anew makes every row anew, and one the pointer
    /// pressed or holds would be let go.
    fn select(&mut self, shell: &Shell, draft: &mut Draft, row: usize) {
        self.slot = row.min(self.slots.len().saturating_sub(1));
        let budgets = self.kept_budgets(draft);
        let whose = self.marked().partner().and_then(|i| self.partners(draft).get(i).and_then(|p| p.navi));
        let (rows, faces, whose) =
            draft.with_words(shell, |words| (self.library_rows(shell, draft, words, &budgets), self.faces(shell, draft, words), whose.map(|n| words.names.navi(n)).unwrap_or_default()));
        let ui = shell.ui();
        let view = ui.global::<PartyView>();
        match in_place(&view.get_rows(), rows) {
            Ok(()) => {}
            Err(rows) => view.set_rows(rows),
        }
        folder::show_headings!(view, self.headings);
        let items = self.navis.iter().map(|n| (Registry::Navi, Item::of(n.0)));
        let groups = draft.with_words(shell, |words| draft.kit.version_groups(words.names, &ui.global::<BuildWords>().get_both_versions(), items));
        let groups: Vec<nettai_ui::NaviGroup> = groups.into_iter().map(Into::into).collect();
        match in_place(&view.get_navi_groups(), groups) {
            Ok(()) => {}
            Err(groups) => view.set_navi_groups(groups),
        }
        match in_place(&view.get_navis(), faces) {
            Ok(()) => {}
            Err(faces) => view.set_navis(faces),
        }
        let free = self.marked().partner().and_then(|i| budgets.get(i).cloned().flatten()).and_then(|b| b.count.free()).unwrap_or(0);
        view.set_slot(self.slot as i32);
        view.set_search(self.listing.search.as_str().into());
        view.set_sort(self.listing.sort as i32);
        view.set_descending(self.listing.descending);
        view.set_free(free as i32);
        view.set_whose(whose.into());
        self.show_detail(shell, draft);
    }

    /// Everything shown anew: PARTY's slots (`slot`: the row to mark, else the one marked, as near as there is), the
    /// navis, the programs.
    fn changed(&mut self, shell: &Shell, draft: &mut Draft) {
        self.kept_budgets = None;
        let Some(shape) = self.read(draft) else { return };
        let content = draft.content().clone();
        let partners = partners(&content, draft.side(), &shape);
        let budgets = Party::budgets(draft);
        let ui = shell.ui();
        let view = ui.global::<PartyView>();
        let say = ui.global::<BuildWords>();
        let kit = draft.kit.clone();
        let budget = |i: usize| budgets.get(i).cloned().flatten();
        let category = self.programs_category();
        self.navis = self.offered(draft);
        self.learn_costing(draft, &budgets);
        self.list(shell, draft);
        let counts: Vec<usize> = partners.iter().map(|p| p.programs.len()).collect();
        self.slots = slots_of(&counts, shape.room, shape.program_room);
        self.slot = self.slot.min(self.slots.len().saturating_sub(1));
        let slot_rows: Vec<PartySlot> = draft.with_words(shell, |words| {
            self.slots
                .iter()
                .map(|&s| match s {
                    Slot::Head(i) => {
                        let p = &partners[i];
                        let b = budget(i);
                        // (Each slot's program, in order; the empty slots one run after them.)
                        let mut runs: Vec<i32> = p.programs.iter().enumerate().flat_map(|(k, &h)| std::iter::repeat_n(k as i32, b.as_ref().map_or(0, |b| b.cost_of(&content, h)) as usize)).collect();
                        let gauge = b.as_ref().and_then(|b| b.count.limit).map_or(0, |n| n as usize);
                        let last = p.programs.len() as i32;
                        while runs.len() < gauge {
                            runs.push(last);
                        }
                        PartySlot {
                            kind: PartySlotKind::Head,
                            face: p.navi.map(|n| kit.pictures.navi(n, shell.face_width(96.0))).unwrap_or_default(),
                            name: p.navi.map(|n| words.names.navi(n)).unwrap_or_default().into(),
                            version: p.navi.map(|n| kit.version_tag_of(words.names, Registry::Navi, &Item::of(n.0))).unwrap_or_default(),
                            bad: !Party::problems(draft, i, Some(p)).is_empty(),
                            gauge: gauge as i32,
                            used: b.as_ref().map_or(0, |b| b.count.used as i32),
                            tones: ModelRc::new(VecModel::from(crate::builds::party::tones(&content, p, b.as_ref()))),
                            runs: ModelRc::new(VecModel::from(runs)),
                            ..Default::default()
                        }
                    }
                    Slot::Program(i, k) => {
                        let h = partners[i].programs[k];
                        let mut row = program_row(words, &content, h, budget(i).as_ref());
                        // (One the build's ruleset holds back all the same, for every partner or for this one's navi,
                        // says so, red: it can be taken out.)
                        if !draft.allows_for(&category, partners[i].navi.map(|n| n.0), h.0) {
                            row.note = say.invoke_not_allowed_here();
                            row.bad = true;
                        }
                        PartySlot { kind: PartySlotKind::Program, row, ..Default::default() }
                    }
                    Slot::End(_) => PartySlot { kind: PartySlotKind::End, ..Default::default() },
                    Slot::Open(_) => PartySlot { kind: PartySlotKind::Open, ..Default::default() },
                })
                .collect()
        });
        view.set_partners(partners.len() as i32);
        view.set_room(shape.room as i32);
        view.set_problems(draft.pane_line(shell, &[FIELD.to_string()], false).into());
        let facts: Vec<Option<(NaviFacts, NaviFacts)>> = partners.iter().map(|p| p.navi.and_then(|n| self.navi_facts(draft, n))).collect();
        let cards = draft.with_words(shell, |words| {
            // (A partner's card has room for three lines of programs at least; an Empty one's has none.)
            const LEAST: usize = 3;
            let mut over = 0;
            let heads = self.slots.iter().enumerate().filter(|(_, s)| matches!(s, Slot::Head(_) | Slot::Open(_)));
            heads
                .map(|(row, &s)| {
                    let navi = s.partner().and_then(|i| partners[i].navi);
                    let lines = s.partner().map_or(0, |i| self.slots.iter().filter(|s| s.partner() == Some(i)).count().saturating_sub(1).max(LEAST));
                    let stats = s.partner().and_then(|i| facts[i].as_ref()).map(|(with, alone)| with.lines(alone, words)).unwrap_or_default();
                    let card = PartnerCard {
                        slot: row as i32,
                        there: navi.is_some(),
                        art: navi.map(|n| super::navi::art_of(shell, &kit, n)).unwrap_or_default().into(),
                        stats: ModelRc::new(VecModel::from(stats)),
                        element: navi.map(|n| kit.pictures.element(super::navi::family(&content, content.navi(n).element), shell.face_width(14.0))).unwrap_or_default(),
                        over,
                        lines: lines as i32,
                    };
                    over += lines as i32;
                    card
                })
                .collect::<Vec<PartnerCard>>()
        });
        let (mut card, mut line) = (-1, -1);
        let places: Vec<PartyPlace> = self
            .slots
            .iter()
            .map(|s| {
                (card, line) = if matches!(s, Slot::Head(_) | Slot::Open(_)) { (card + 1, -1) } else { (card, line + 1) };
                PartyPlace { card, line }
            })
            .collect();
        view.set_cards(ModelRc::new(VecModel::from(cards)));
        view.set_places(ModelRc::new(VecModel::from(places)));
        view.set_slots(ModelRc::new(VecModel::from(slot_rows)));
        view.set_pixels(shell.redrawn_chips().unwrap_or(1.0));
        view.on_portrait({
            let kit = kit.clone();
            move |art, width, height, slant, corner, faint, pixels| super::navi::draw(&kit, &art, [width, height, slant, corner], faint, pixels)
        });
        self.select(shell, draft, self.slot);
    }

    /// The row of slot `slot`, if PARTY shows it.
    fn row_of(&self, slot: Slot) -> Option<usize> {
        self.slots.iter().position(|&s| s == slot)
    }

    /// A navi's facts as the build would field it, and alone (no programs; kept, a navi once): a partner's its own,
    /// its programs' in; a navi not in the party's as a check of the build with it the one partner says.
    fn navi_facts(&mut self, draft: &mut Draft, n: NaviHandle) -> Option<(NaviFacts, NaviFacts)> {
        if !self.alone.contains_key(&n) {
            let shape = self.shape.clone()?;
            let content = draft.content().clone();
            let mut side = draft.side().clone();
            let facts = write(&content, &mut side, &shape, &[Partner { navi: Some(n), programs: Vec::new() }])
                .then(|| NaviFacts::of(&mut Checked::of(&content, &draft.kit.game, &side), &content, &side, 0))
                .flatten();
            self.alone.insert(n, facts);
        }
        let alone = self.alone.get(&n).cloned().flatten()?;
        let partners = self.partners(draft);
        let with = match partners.iter().position(|p| p.navi == Some(n)) {
            Some(i) => {
                let (content, side) = (draft.content().clone(), draft.side().clone());
                NaviFacts::of(&mut draft.checked, &content, &side, i)?
            }
            None => alone.clone(),
        };
        Some((with, alone))
    }

    /// What is said of what the cursor is on, or in its place the pointer: what the build's problems have against the partner
    /// a slot is of; which of the library's navis it is, for its name and why it can't be the marked partner.
    fn show_detail(&mut self, shell: &Shell, draft: &mut Draft) {
        let ui = shell.ui();
        let on = self.hovered.or(self.described);
        let fault = match on.and_then(|d| if let Described::Slot(r) = d { self.slots.get(r)?.partner() } else { None }) {
            Some(i) => draft.line(shell, Party::problems(draft, i, self.partners(draft).get(i))),
            None => Default::default(),
        };
        ui.global::<PartyView>().set_fault(fault.into());
        let marked = self.marked().partner().and_then(|i| self.partners(draft).get(i).and_then(|p| p.navi));
        let navi = match on {
            Some(Described::Navi(n)) => Some(n),
            _ => self.navis.iter().position(|&n| Some(n) == marked),
        };
        ui.global::<PartyView>().set_on(navi.map_or(-1, |n| n as i32));
    }

    /// Change the build's partners: whether they changed.
    fn change(&self, draft: &mut Draft, change: impl FnOnce(&mut Vec<Partner>) -> bool) -> bool {
        let Some(shape) = self.shape.clone() else { return false };
        draft.edit(|content, side| {
            let mut ps = partners(content, side, &shape);
            change(&mut ps) && write(content, side, &shape, &ps)
        })
    }

    /// The build changed: everything shown anew, slot `to` the marked one (where PARTY shows it).
    fn changed_to(&mut self, shell: &mut Shell, draft: &mut Draft, to: Slot) {
        self.changed(shell, draft);
        if let Some(row) = self.row_of(to) {
            self.select(shell, draft, row);
            if !shell.nav.focused().is_some_and(|k| k.id.part() == Some(Part::Lib)) {
                shell.nav.focus(SLOTS, row as i32);
            }
        }
    }

    /// Refuse the library's program `row`: its card shakes, with the refusal's sound.
    fn refuse(&mut self, shell: &mut Shell, row: usize) {
        shell.sound.play(Cue::Refused);
        self.refused += 1;
        let ui = shell.ui();
        let view = ui.global::<PartyView>();
        view.set_refused(row as i32);
        view.set_refused_seq(self.refused);
    }

    /// The library's navi `at` put in slot `slot`'s partner's place, that partner taken out (its programs with it: another
    /// navi's gauge isn't its); an Empty card's, a partner of its own. Refused as its face says. The programs go to it next.
    fn put_navi(&mut self, shell: &mut Shell, draft: &mut Draft, at: usize, slot: Slot) {
        let Some(&n) = self.navis.get(at) else { return };
        if self.navi_refusal(shell, draft, n).is_some() {
            return shell.sound.play(Cue::Refused);
        }
        let mut place = 0;
        if self.change(draft, |ps| {
            let partner = Partner { navi: Some(n), programs: Vec::new() };
            match slot.partner() {
                Some(i) if i < ps.len() => {
                    ps[i] = partner;
                    place = i;
                }
                _ => {
                    ps.push(partner);
                    place = ps.len() - 1;
                }
            }
            true
        }) {
            shell.sound.play(Cue::Pick);
            self.changed_to(shell, draft, Slot::End(place));
        }
    }

    /// Program `h` (the library's row `row`) put in program slot `slot`: in a program's place, in place of it; from a
    /// partner's Empty row, at its list's end. Refused as its row says.
    fn put_program(&mut self, shell: &mut Shell, draft: &mut Draft, row: usize, slot: Slot) {
        let Some(&h) = self.shown_programs.get(row) else { return };
        let budgets = self.kept_budgets(draft);
        if self.program_refusal(shell, draft, &budgets, slot, h).is_some() {
            return self.refuse(shell, row);
        }
        let changed = self.change(draft, |ps| match slot {
            Slot::Program(i, k) if k < ps.get(i).map_or(0, |p| p.programs.len()) => {
                ps[i].programs[k] = h;
                true
            }
            Slot::End(i) if i < ps.len() => {
                ps[i].programs.push(h);
                true
            }
            _ => false,
        });
        if changed {
            shell.sound.play(Cue::Pick);
            // (From an Empty row, the next goes after it: its Empty row, or, the list full, its last program.)
            let to = match slot {
                Slot::End(i) => {
                    let n = self.partners(draft).get(i).map_or(0, |p| p.programs.len());
                    let room = self.shape.as_ref().map_or(0, |s| s.program_room);
                    if n < room { Slot::End(i) } else { Slot::Program(i, n.saturating_sub(1)) }
                }
                s => s,
            };
            self.changed_to(shell, draft, to);
        }
    }

    /// Program `h` (the library's row `row`) put in among partner `i`'s at place `at` (a drag lets it go there),
    /// refused as an Empty row's would be.
    fn install(&mut self, shell: &mut Shell, draft: &mut Draft, row: usize, i: usize, at: usize) {
        let Some(&h) = self.shown_programs.get(row) else { return };
        let budgets = self.kept_budgets(draft);
        if self.program_refusal(shell, draft, &budgets, Slot::End(i), h).is_some() {
            return self.refuse(shell, row);
        }
        if self.change(draft, |ps| {
            let Some(p) = ps.get_mut(i) else { return false };
            let at = at.min(p.programs.len());
            p.programs.insert(at, h);
            true
        }) {
            shell.sound.play(Cue::Pick);
            self.changed_to(shell, draft, Slot::Program(i, at));
        }
    }

    /// Partner `i` taken out, its programs with it.
    fn remove_partner(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize) {
        if self.change(draft, |ps| {
            if i >= ps.len() {
                return false;
            }
            ps.remove(i);
            true
        }) {
            shell.sound.play(Cue::Back);
            let left = self.partners(draft).len();
            self.changed_to(shell, draft, if i < left { Slot::Head(i) } else { Slot::Open(left) });
        } else {
            shell.sound.play(Cue::Refused);
        }
    }

    /// Program `k` of partner `i`'s taken out.
    fn uninstall(&mut self, shell: &mut Shell, draft: &mut Draft, i: usize, k: usize) {
        if self.change(draft, |ps| match ps.get_mut(i) {
            Some(p) if k < p.programs.len() => {
                p.programs.remove(k);
                true
            }
            _ => false,
        }) {
            shell.sound.play(Cue::Back);
            // (The cursor stays where it was: on the program now there, or the list's Empty row.)
            let n = self.partners(draft).get(i).map_or(0, |p| p.programs.len());
            self.changed_to(shell, draft, if k < n { Slot::Program(i, k) } else { Slot::End(i) });
        } else {
            shell.sound.play(Cue::Refused);
        }
    }

    /// Program `k` of partner `from`'s moved to place `to` of partner `into`'s (the same or the other); into the other,
    /// refused as an install is.
    fn shift(&mut self, shell: &mut Shell, draft: &mut Draft, from: usize, k: usize, into: usize, to: usize) {
        let partners = self.partners(draft);
        let Some(&h) = partners.get(from).and_then(|p| p.programs.get(k)) else { return };
        if into != from {
            let budgets = self.kept_budgets(draft);
            if self.program_refusal(shell, draft, &budgets, Slot::End(into), h).is_some() {
                return shell.sound.play(Cue::Refused);
            }
        }
        if self.change(draft, |ps| {
            let h = ps[from].programs.remove(k);
            let at = to.min(ps[into].programs.len());
            ps[into].programs.insert(at, h);
            from != into || at != k
        }) {
            shell.sound.play(Cue::Pick);
            let at = to.min(self.partners(draft).get(into).map_or(0, |p| p.programs.len().saturating_sub(1)));
            self.changed_to(shell, draft, Slot::Program(into, at));
        }
    }

    /// Partners `from` and `to` trade places, their programs with them.
    fn trade_partners(&mut self, shell: &mut Shell, draft: &mut Draft, from: usize, to: usize) {
        if self.change(draft, |ps| {
            if from == to || from >= ps.len() || to >= ps.len() {
                return false;
            }
            ps.swap(from, to);
            true
        }) {
            shell.sound.play(Cue::Pick);
            self.changed_to(shell, draft, Slot::Head(to));
        }
    }

    /// Into the library, its navis (`navis`: on the marked partner's, or the first that can be one) or its programs (its
    /// search, where it lists none): a phone's sheet open.
    fn open_library(&mut self, shell: &mut Shell, navis: bool) {
        let ui = shell.ui();
        let to = if navis {
            let faces = ui.global::<PartyView>().get_navis();
            let at = faces.iter().position(|f| f.chosen).or_else(|| faces.iter().position(|f| f.why.is_empty())).unwrap_or(0);
            crate::nav::Key::new(NAVIS, at as i32)
        } else if self.shown_programs.is_empty() {
            crate::nav::Key::new(Control::LibSearch, 0)
        } else {
            crate::nav::Key::new(ROWS, 0)
        };
        if shell.scale.phone {
            editor::show_sheet(shell, EditorTab::Party);
            shell.nav.open(Part::Lib, to);
        } else {
            shell.nav.focus(to.id, to.index);
        }
    }

    fn close_sheet(&mut self, shell: &mut Shell) {
        if editor::sheet_open(shell, EditorTab::Party) {
            editor::show_sheet(shell, EditorTab::None);
            shell.nav.close(Part::Lib);
        }
    }

    /// The slot row nearest window point `(x, y)` (a drag's pointer), and whether the pointer is in its upper half; none
    /// where it is off PARTY's slots.
    fn slot_at(&self, shell: &Shell, (x, y): (f32, f32)) -> Option<(usize, bool)> {
        let row = editor::nearest(shell, SLOTS, 0..self.slots.len(), (x, y), Some(SLOTS))?;
        let rect = shell.nav.registry().borrow().rect(&crate::nav::Key::new(SLOTS, row as i32))?;
        Some((row, y < rect.y + rect.h / 2.0))
    }

    /// Tell the UI where what is dragged would land in PARTY's slots (`to`: a gap among the programs there; `swap`: the
    /// head there outlined), and why it can't go in, if it can't (said in the dragged row; let go, it is refused).
    fn show_slot_landing(&self, shell: &Shell, to: usize, swap: bool, why: Option<String>) {
        shell.ui().global::<PartyView>().set_drag_why(why.unwrap_or_default().into());
        editor::show_landing(shell, SLOTS, Some(to), swap);
    }

    /// Nothing shown of where a drag would land: into no list (the list it came from no longer scrolls near its
    /// edges for it).
    fn show_no_landing(&self, shell: &Shell) {
        shell.ui().global::<PartyView>().set_drag_why(Default::default());
        editor::show_landing(shell, Control::None, None, false);
    }

    /// Where a program dragged to window point `at` would go among PARTY's: the partner and the place, and the slot row
    /// its gap shows at.
    fn program_landing(&self, shell: &Shell, draft: &Draft, at: i32) -> Option<(usize, usize, usize)> {
        let (row, upper) = self.slot_at(shell, editor::pointer_at(at))?;
        let counts: Vec<usize> = self.partners(draft).iter().map(|p| p.programs.len()).collect();
        let (i, place) = program_place(&self.slots, row, upper, &counts)?;
        Some((i, place, row_of_place(&self.slots, i, place)?))
    }
}

impl Tab for Party {
    fn id(&self) -> EditorTab {
        EditorTab::Party
    }

    fn fields(&self, _content: &Content) -> Vec<String> {
        vec![FIELD.into()]
    }

    /// A party is the game's own navi's (EXE5's MegaMan's, as the DS's member 0).
    fn own_navi_only(&self) -> bool {
        true
    }

    fn main(&self) -> Control {
        SLOTS
    }

    fn show(&mut self, shell: &mut Shell, draft: &mut Draft) {
        // (A phone turned sideways has the library beside PARTY: its sheet shuts.)
        if !shell.scale.phone {
            self.close_sheet(shell);
        }
        self.changed(shell, draft);
    }

    fn hide(&mut self, shell: &mut Shell, _draft: &mut Draft) {
        self.hovered = None;
        self.close_sheet(shell);
    }

    fn activate(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        let index = index.max(0) as usize;
        match id {
            // (Enter on a slot: the library of what it takes; a phone's sheet.)
            SLOTS => {
                if index != self.slot {
                    self.select(shell, draft, index);
                }
                self.open_library(shell, matches!(self.marked(), Slot::Head(_) | Slot::Open(_)));
            }
            NAVIS => self.put_navi(shell, draft, index, self.marked()),
            ROWS => self.put_program(shell, draft, index, self.marked().for_program()),
            Control::LibClose => {
                self.close_sheet(shell);
                shell.nav.focus(SLOTS, self.slot as i32);
            }
            Control::LibSort => {
                let options = shell.ui().global::<PartyWords>().get_sorts().iter().map(|s| s.to_string()).collect();
                shell.pick(id, 0, options, self.listing.sort);
            }
            Control::LibDirection => {
                self.listing.descending = !self.listing.descending;
                self.changed(shell, draft);
            }
            Control::Clear => {
                let question = shell.ui().global::<PartyWords>().get_clear_question();
                editor::ask_clear(shell, question, self.partners(draft).is_empty());
            }
            _ => {}
        }
    }

    fn choose(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, choice: i32) {
        let list = shell.ui().global::<nettai_ui::Drag>().get_list();
        let from = usize::try_from(index).ok();
        match id {
            Control::LibJump => self.headings.jump(shell, Control::LibRows, index),
            Control::LibSort => {
                self.listing.sort = (choice.max(0) as usize).min(SORTS.len() - 1);
                self.changed(shell, draft);
            }
            // A slot dragged: a program among the programs (a gap where it would go; into the other partner's, why it
            // can't, where it can't), a head onto another (outlined: they would trade places); onto the library, what
            // it holds is taken out let go there; elsewhere, nowhere (it goes back).
            Control::DragOver if list == SLOTS => match from.and_then(|r| self.slots.get(r).copied()) {
                Some(Slot::Head(_) | Slot::Program(..)) if editor::over_library(shell, choice) => {
                    shell.ui().global::<PartyView>().set_drag_why(Default::default());
                    editor::show_remove(shell);
                }
                Some(Slot::Program(i, k)) => match self.program_landing(shell, draft, choice) {
                    Some((j, _, gap)) => {
                        let row = from.unwrap_or(0);
                        let to = if gap > row { gap - 1 } else { gap };
                        let why = if j == i {
                            None
                        } else {
                            let budgets = self.kept_budgets(draft);
                            self.partners(draft).get(i).and_then(|p| p.programs.get(k).copied()).and_then(|h| self.program_refusal(shell, draft, &budgets, Slot::End(j), h))
                        };
                        self.show_slot_landing(shell, to, false, why);
                    }
                    None => self.show_no_landing(shell),
                },
                Some(Slot::Head(i)) => match self.slot_at(shell, editor::pointer_at(choice)).and_then(|(r, _)| head_at(&self.slots, r)) {
                    Some(h) if matches!(self.slots[h], Slot::Head(j) if j != i) => self.show_slot_landing(shell, h, true, None),
                    _ => self.show_no_landing(shell),
                },
                _ => self.show_no_landing(shell),
            },
            Control::DragDrop if list == SLOTS => {
                self.show_no_landing(shell);
                match from.and_then(|r| self.slots.get(r).copied()) {
                    Some(Slot::Program(i, k)) if editor::over_library(shell, choice) => self.uninstall(shell, draft, i, k),
                    Some(Slot::Head(i)) if editor::over_library(shell, choice) => self.remove_partner(shell, draft, i),
                    Some(Slot::Program(i, k)) => {
                        if let Some((j, place, _)) = self.program_landing(shell, draft, choice) {
                            let to = if j == i && place > k { place - 1 } else { place };
                            self.shift(shell, draft, i, k, j, to);
                        }
                    }
                    Some(Slot::Head(i)) => {
                        if let Some(Slot::Head(j)) = self.slot_at(shell, editor::pointer_at(choice)).and_then(|(r, _)| head_at(&self.slots, r)).map(|h| self.slots[h]) {
                            self.trade_partners(shell, draft, i, j);
                        }
                    }
                    _ => {}
                }
            }
            // A library's row dragged: a program among a partner's (a gap where it would go), a navi onto a head
            // (outlined), each saying why it can't go in where it can't; let go there, it goes in, refused as Enter's
            // is; anywhere else, nothing.
            Control::DragInOver if index >= 0 => {
                let r = index as usize;
                if list == NAVIS {
                    let target = self.slot_at(shell, editor::pointer_at(choice)).and_then(|(row, _)| head_at(&self.slots, row));
                    match (target, self.navis.get(r).copied()) {
                        (Some(h), Some(n)) => {
                            let why = self.navi_refusal(shell, draft, n);
                            self.show_slot_landing(shell, h, true, why);
                        }
                        _ => self.show_no_landing(shell),
                    }
                } else {
                    match (self.program_landing(shell, draft, choice), self.shown_programs.get(r).copied()) {
                        (Some((j, _, gap)), Some(h)) => {
                            let budgets = self.kept_budgets(draft);
                            let why = self.program_refusal(shell, draft, &budgets, Slot::End(j), h);
                            self.show_slot_landing(shell, gap, false, why);
                        }
                        _ => self.show_no_landing(shell),
                    }
                }
            }
            Control::DragInDrop => {
                self.show_no_landing(shell);
                let Some(r) = from else { return };
                if list == NAVIS {
                    if let Some(h) = self.slot_at(shell, editor::pointer_at(choice)).and_then(|(row, _)| head_at(&self.slots, row)) {
                        let slot = self.slots[h];
                        self.put_navi(shell, draft, r, slot);
                    }
                } else if let Some((j, place, _)) = self.program_landing(shell, draft, choice) {
                    self.install(shell, draft, r, j, place);
                }
            }
            _ => {}
        }
    }

    fn step(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, by: i32) {
        if id == Control::LibSort {
            self.listing.sort = (self.listing.sort as i32 + by).rem_euclid(SORTS.len() as i32) as usize;
            self.changed(shell, draft);
        }
    }

    fn edit(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, _index: i32, text: &str, _done: bool) {
        if id != Control::LibSearch {
            return;
        }
        self.listing.search = text.chars().filter(|c| !c.is_control()).take(SEARCH_LENGTH).collect();
        self.changed(shell, draft);
        // (What the search finds is shown from its top.)
        let ui = shell.ui();
        shell.nav.list_to_top(&ui, ROWS);
    }

    /// The pointer on a slot or a thing of the library: what is said is of it.
    fn hovered(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32, on: bool) {
        let Some(what) = described(id, index) else { return };
        if editor::hover(&mut self.hovered, what, on) {
            self.show_detail(shell, draft);
        }
    }

    /// The cursor on a slot marks it, the library beside it for its partner; in the library, PARTY's title is dim.
    fn focused(&mut self, shell: &mut Shell, draft: &mut Draft, id: Control, index: i32) {
        self.hovered = None;
        let ui = shell.ui();
        ui.global::<PartyView>().set_in_library(id.part() == Some(Part::Lib));
        if let Some(what) = described(id, index) {
            self.described = Some(what);
        }
        match id {
            SLOTS if index.max(0) as usize != self.slot => self.select(shell, draft, index.max(0) as usize),
            _ => self.show_detail(shell, draft),
        }
    }

    fn answered(&mut self, shell: &mut Shell, draft: &mut Draft, tag: &str, choice: usize) {
        if editor::cleared(tag, choice) && self.change(draft, |ps| !std::mem::take(ps).is_empty()) {
            self.slot = 0;
            self.changed(shell, draft);
        }
    }

    /// X, CLEAR.
    fn key(&mut self, shell: &mut Shell, draft: &mut Draft, key: &crate::input::KeyPress) -> bool {
        if editor::clear_key(shell, key) {
            self.activate(shell, draft, Control::Clear, 0);
            return true;
        }
        false
    }

    /// Delete takes out what is under the cursor: a program, a partner.
    fn action(&mut self, shell: &mut Shell, draft: &mut Draft, action: Action) -> bool {
        if action != Action::Delete {
            return false;
        }
        let Some(key) = shell.nav.focused() else { return false };
        match (key.id, self.slots.get(key.index.max(0) as usize).copied()) {
            (SLOTS, Some(Slot::Program(i, k))) => self.uninstall(shell, draft, i, k),
            (SLOTS, Some(Slot::Head(i))) => self.remove_partner(shell, draft, i),
            _ => shell.sound.play(Cue::Refused),
        }
        true
    }

    /// Back from the library to the slot (a phone's sheet shuts).
    fn back(&mut self, shell: &mut Shell, _draft: &mut Draft) -> bool {
        if editor::sheet_open(shell, EditorTab::Party) {
            self.close_sheet(shell);
            shell.nav.focus(SLOTS, self.slot as i32);
            return true;
        }
        if shell.nav.focused().is_some_and(|k| k.id.part() == Some(Part::Lib)) {
            shell.nav.focus(SLOTS, self.slot as i32);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_match::testing::exe5_content;

    /// PARTY's slots: each partner's head, its programs, its Empty row while its list has room; an Empty head for each
    /// place left.
    #[test]
    fn the_slots_are_heads_programs_and_empties() {
        use Slot::*;
        assert_eq!(slots_of(&[], 2, 10), vec![Open(0), Open(1)]);
        assert_eq!(slots_of(&[2], 2, 10), vec![Head(0), Program(0, 0), Program(0, 1), End(0), Open(1)]);
        assert_eq!(slots_of(&[0, 1], 2, 1), vec![Head(0), End(0), Head(1), Program(1, 0)]);
    }

    /// A program let go over the slots goes into the partner the row is of, where the pointer is: over its head, its
    /// top; over a program, before or after it; over its Empty row, its end; over an Empty head, nowhere. Its gap shows
    /// at the row it goes before.
    #[test]
    fn a_program_lands_where_the_pointer_is() {
        let slots = slots_of(&[2, 1], 2, 10);
        let counts = [2, 1];
        // Head(0) Program(0,0) Program(0,1) End(0) Head(1) Program(1,0) End(1)
        assert_eq!(program_place(&slots, 0, false, &counts), Some((0, 0)));
        assert_eq!(program_place(&slots, 1, true, &counts), Some((0, 0)));
        assert_eq!(program_place(&slots, 1, false, &counts), Some((0, 1)));
        assert_eq!(program_place(&slots, 3, true, &counts), Some((0, 2)));
        assert_eq!(program_place(&slots, 4, true, &counts), Some((1, 0)));
        assert_eq!(program_place(&slots, 6, false, &counts), Some((1, 1)));
        assert_eq!(program_place(&slots, 7, false, &counts), None);
        assert_eq!(row_of_place(&slots, 0, 1), Some(2));
        assert_eq!(row_of_place(&slots, 0, 2), Some(3));
        assert_eq!(row_of_place(&slots, 1, 0), Some(5));
        // (A list full, no Empty row: the gap after its last program.)
        let full = slots_of(&[1], 2, 1);
        assert_eq!(row_of_place(&full, 0, 1), Some(2));
        // A navi let go over a partner's rows goes in at its head; over an Empty head, there.
        let open = slots_of(&[1], 2, 10);
        assert_eq!((head_at(&open, 2), head_at(&open, 3)), (Some(0), Some(3)));
    }

    /// EXE5's party read from its schema (two partners, each a navi and ten programs of PartyCust's), and a party
    /// written and read back; a partner's list by its name.
    #[test]
    fn the_party_is_the_schemas() {
        let content = exe5_content();
        let shape = Shape::of(&content).unwrap();
        assert_eq!((shape.room, shape.navi.as_str(), shape.programs.as_str(), shape.collection.as_str(), shape.program_room), (2, "navi", "programs", "partycust_programs", 10));
        let builds = nettai_match::build::Builds::of(&content, "exe5").unwrap();
        let mut side = builds.new_build(&content, "protoman").unwrap();
        assert_eq!(partners(&content, &side, &shape), Vec::new());
        let navi = |n: &str| Some(nettai_match::ids::navi(&content, "exe5", n).unwrap());
        let program = |n: &str| nettai_match::ids::entry(&content, "exe5", "partycust_programs", n).unwrap();
        let party = vec![Partner { navi: navi("toadman"), programs: vec![program("party_support"), program("party_support")] }, Partner { navi: navi("protoman"), programs: Vec::new() }];
        assert!(write(&content, &mut side, &shape, &party));
        assert_eq!(partners(&content, &side, &shape), party);
        assert_eq!(tone(&content, program("party_support")), slint::Color::from_rgb_u8(0xEA, 0xF3, 0xFF));
    }
}
