//! Folders against their rules, which are each game's (its rules'
//! `folder_check`: EXE6's are content/exe6/rules/folder/init.luau): one
//! check that a match file, a netplay offer, the build screens and live play's
//! random folder all go through (`Battle::check_folder`). The rules read
//! the side's stats as its round set them up (the NaviCust's and the patch
//! cards' folder limits), so a check runs on that side's battle.
//!
//! What a folder can be made of is what the rules accept a chip of alone
//! (`pool`), and live play's random folder (`random_folder`) is picked one
//! chip at a time, each kept if the rules still accept the chips so far.
//!
//! A folder editor asks the rules once for a folder as it stands
//! ([`View::of`]: the limits, what the folder holds against them, and why
//! each chip of the game can't go into it now), and then reads the answer
//! for every row it draws ([`View::refusal`], a lookup).
//!
//! A match keeps a folder as it is being made ([`Folder`]): entries may be
//! empty (a new match's all are). The rules see the chips there, and say
//! that a folder of fewer than 30 is no folder (EXE6's `size`); a round is
//! played only with a whole one ([`Folder::saved`]).

use crate::pick::Picks;
use nettai_battle::Battle;
use nettai_battle::content::{ChipClass, ChipCode, ChipFlags, Content, Recipe, Trap};
use nettai_battle::custom::folder::FOLDER_SIZE;
use nettai_battle::custom::{FolderChip, SavedFolder};
use nettai_content_api::{ChipHandle, Data};
use std::collections::HashMap;

use crate::check::Problem;
use crate::{Tally, Wrong};

/// A side's folder as a match keeps it: its 30 entries, each a chip in one
/// of its codes or empty (a folder being made), and its Regular and tag
/// chips (entries).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Folder {
    pub chips: [Option<FolderChip>; FOLDER_SIZE],
    pub regular: Option<u8>,
    pub tags: Option<(u8, u8)>,
}

impl Folder {
    /// No chips: a new match's folder.
    pub const EMPTY: Folder = Folder { chips: [None; FOLDER_SIZE], regular: None, tags: None };

    /// The folder a save holds, when every entry has a chip.
    pub fn saved(&self) -> Option<SavedFolder> {
        let chips: Vec<FolderChip> = self.chips.iter().copied().collect::<Option<_>>()?;
        Some(SavedFolder { chips: chips.try_into().ok()?, regular: self.regular, tags: self.tags })
    }

    /// The chips there, in order.
    pub fn chips(&self) -> impl Iterator<Item = FolderChip> + '_ {
        self.chips.iter().flatten().copied()
    }

    /// Whether entry `i` has a chip.
    pub fn has(&self, i: u8) -> bool {
        self.chips.get(i as usize).is_some_and(|c| c.is_some())
    }
}

impl From<SavedFolder> for Folder {
    fn from(f: SavedFolder) -> Folder {
        Folder { chips: f.chips.map(Some), regular: f.regular, tags: f.tags }
    }
}

/// A folder as its rules are asked of it: the chips there, in order, the
/// Regular and tag chips by their place among them (one on an empty entry is
/// left out: the match's own checks say so), and each chip's entry in the
/// folder by its place.
struct Asked {
    chips: Vec<FolderChip>,
    regular: Option<u8>,
    tags: Option<(u8, u8)>,
    entries: Vec<usize>,
}

impl Asked {
    fn of(folder: &Folder) -> Asked {
        let chips: Vec<FolderChip> = folder.chips().collect();
        let entries: Vec<usize> = (0..FOLDER_SIZE).filter(|&i| folder.chips[i].is_some()).collect();
        let place = |i: u8| folder.has(i).then(|| folder.chips[..i as usize].iter().flatten().count() as u8);
        let regular = folder.regular.and_then(place);
        let tags = folder.tags.and_then(|(a, b)| Some((place(a)?, place(b)?)));
        Asked { chips, regular, tags, entries }
    }

    /// The rules' problems of the folder, typed, each one's entry the
    /// folder's (a problem of the folder as a whole has none).
    fn typed(&self, content: &Content, side: u8, problems: Vec<nettai_battle::rules::Problem>) -> Vec<Problem> {
        problems
            .into_iter()
            .map(|p| {
                let mut p = Problem::of_rules(content, Some(side as usize), p);
                p.entry = p.entry.and_then(|place| self.entries.get(place).copied());
                p
            })
            .collect()
    }
}

/// What side `side`'s rules say of `folder`, each rule it breaks a problem
/// (typed, with the folder's entry it is of where it is of one; none: it
/// keeps them). `whole`: the folder is held to a folder's size too (a
/// folder being made isn't).
pub fn problems_of(b: &mut Battle, side: u8, folder: &Folder, whole: bool) -> Vec<Problem> {
    let asked = Asked::of(folder);
    let said = b.check_folder(side, &asked.chips, asked.regular, asked.tags, whole);
    let content = b.content.clone();
    asked.typed(&content, side, said)
}

/// What side `side`'s rules say of `folder`, a whole one ([`problems_of`]).
pub fn problems(b: &mut Battle, side: u8, folder: &Folder) -> Vec<Problem> {
    problems_of(b, side, folder, true)
}

/// Whether a problem says its chip is none the side's folders hold at all
/// (no folder's).
fn never(what: &Wrong) -> bool {
    matches!(what, Wrong::ChipNotAllowed { .. })
}

/// What a side's folder rules allow of a folder as it stands (the rules'
/// `folder_view`, asked once: [`View::of`]): a folder's size and the chips
/// this one holds, its Mega, Giga and dark chips against their limits (dark:
/// none in a game whose folders hold no dark chip), the Regular memory and
/// the tag memory (none in a game without tag chips), the rules it breaks
/// as it stands, and why each chip of the game can't go into it now. A
/// limit the build's ruleset lifts is none (`build::Checked::under`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub size: u32,
    pub chips: u32,
    pub mega: Tally,
    pub giga: Tally,
    pub dark: Option<Tally>,
    pub regular_memory: Option<u32>,
    pub tag_memory: Option<u32>,
    /// The rules the folder breaks as it stands (of a folder being made:
    /// its size isn't held against it), each with its entry where it is of
    /// one.
    pub problems: Vec<Problem>,
    refused: HashMap<ChipHandle, Wrong>,
}

impl View {
    /// Side `side`'s rules' view of `folder`, for the chips of `game`: one
    /// question of the rules (and one of what the folder breaks). None: the
    /// game's rules have no `folder_view`.
    pub fn of(content: &Content, game: &str, b: &mut Battle, side: u8, folder: &Folder) -> Option<View> {
        let offered: Vec<ChipHandle> =
            (0..content.defs.chips.len() as u16).map(ChipHandle).filter(|&id| crate::ids::in_game(content, game, &content.defs.chip(id).key)).collect();
        let asked = Asked::of(folder);
        let data = b.folder_view(side, &asked.chips, asked.regular, asked.tags, &offered)?;
        let number = |d: &Data| d.int().and_then(|n| u32::try_from(n).ok());
        // (A count's limit none: the build's ruleset lifts it.)
        let count = |d: &Data| Some(Tally { used: number(d.field("used"))?, limit: number(d.field("limit")) });
        let mut refused = HashMap::new();
        if let Data::List(items) = data.field("refused") {
            for p in items {
                let (Some(kind), Data::Ref(_, key)) =
                    (nettai_content_api::Choice::name_in(p.field("kind"), nettai_content_api::ChoiceKind::SetupProblemKind), p.field("chip"))
                else {
                    continue;
                };
                if let Some(chip) = content.defs.chip_by_key(key) {
                    refused.insert(chip, Wrong::of_rules(content, kind, p));
                }
            }
        }
        let problems = problems_of(b, side, folder, false);
        Some(View {
            size: number(data.field("size"))?,
            chips: number(data.field("chips"))?,
            mega: count(data.field("mega"))?,
            giga: count(data.field("giga"))?,
            dark: count(data.field("dark")),
            regular_memory: number(data.field("regular_memory")),
            tag_memory: number(data.field("tag_memory")),
            problems,
            refused,
        })
    }

    /// Why `chip` can't go into the folder now, in any of its codes: no
    /// folder holds it ([`Wrong::ChipNotAllowed`]), the folder is whole
    /// ([`Wrong::FolderSize`]), the folder has its copies of it
    /// ([`Wrong::Copies`], `used` what it holds), or its class's limit is
    /// reached ([`Wrong::Class`], [`Wrong::Dark`]). None: it can. A lookup:
    /// cheap enough for every row of a list.
    pub fn refusal(&self, chip: ChipHandle) -> Option<&Wrong> {
        self.refused.get(&chip)
    }

    /// Whether a library lists `chip` for this side at all: every chip but
    /// those no folder holds.
    pub fn lists(&self, chip: ChipHandle) -> bool {
        !matches!(self.refused.get(&chip), Some(Wrong::ChipNotAllowed { .. }))
    }

    /// The problems of the folder that are entry `entry`'s ([`about_entry`]).
    pub fn entry_problems<'a>(&'a self, content: &Content, folder: &Folder, entry: usize) -> Vec<&'a Problem> {
        self.problems.iter().filter(|p| about_entry(content, folder, entry, p)).collect()
    }
}

/// Whether `problem`, one of `folder`'s, is entry `entry`'s: one the rules tie to it (or a ruleset: each entry of a
/// chip it doesn't allow, `check::Problem::at`); one of the folder as a whole
/// that its chip is part of (its copies, its class's limit, the dark chips', the tag memory of a tag chip, tags in a
/// game without); and of an empty entry, the folder's size, and the Regular or tag chip it is marked as. A screen says
/// it where it says the entry (a folder editor's strip, its name in the error red).
pub fn about_entry(content: &Content, folder: &Folder, entry: usize, problem: &Problem) -> bool {
    use nettai_battle::content::ChipFlags;
    let tagged = folder.tags.is_some_and(|(a, b)| a as usize == entry || b as usize == entry);
    let Some(held) = folder.chips.get(entry).copied().flatten() else {
        return match (&problem.what, problem.entry) {
            (_, Some(_)) => problem.at(entry),
            (Wrong::FolderSize(_), None) => entry < folder.chips.len(),
            (Wrong::RegularEntry, None) => folder.regular == Some(entry as u8),
            (Wrong::TagEntries, None) => tagged,
            _ => false,
        };
    };
    let record = content.chip(held.id);
    let dark = record.flags.contains(ChipFlags::DARK);
    match (&problem.what, problem.entry) {
        (_, Some(_)) => problem.at(entry),
        (Wrong::Copies { chip, .. }, None) => *chip == held.id,
        (Wrong::Class { class, .. }, None) => !dark && *class == record.class,
        (Wrong::Dark(_), None) => dark,
        (Wrong::TagMemory(_) | Wrong::TagEntries | Wrong::TagRegular | Wrong::NoTags, None) => tagged,
        _ => false,
    }
}

/// What side `side`'s rules say of `folder`'s Regular and tag chips alone
/// (a folder being made): the problems of those marks, none when they
/// stand. A folder editor asks it of the folder with a mark as it would be,
/// to say whether an entry can be the Regular chip or a tag chip.
pub fn mark_problems(b: &mut Battle, side: u8, folder: &Folder) -> Vec<Problem> {
    let marks = |w: &Wrong| {
        matches!(w, Wrong::RegularMemory { .. } | Wrong::RegularEntry | Wrong::TagMemory(_) | Wrong::TagEntries | Wrong::TagRegular | Wrong::NoTags)
    };
    let mut out: Vec<Problem> = problems_of(b, side, folder, false).into_iter().filter(|p| marks(&p.what)).collect();
    // (A mark on an empty entry: the rules are asked of the chips there.)
    if folder.regular.is_some_and(|r| !folder.has(r)) {
        out.push(Problem { side: Some(side as usize), field: None, entry: None, what: Wrong::RegularEntry, text: "the Regular chip is an empty entry".into() });
    }
    if folder.tags.is_some_and(|(a, b)| !folder.has(a) || !folder.has(b)) {
        out.push(Problem { side: Some(side as usize), field: None, entry: None, what: Wrong::TagEntries, text: "a tag chip is an empty entry".into() });
    }
    out
}

/// The chips of `game` side `side`'s rules let a folder hold, in handle
/// order: those they accept alone (in their first code).
pub fn pool(content: &Content, game: &str, b: &mut Battle, side: u8) -> Vec<ChipHandle> {
    (0..content.defs.chips.len() as u16)
        .map(ChipHandle)
        .filter(|&id| crate::ids::in_game(content, game, &content.defs.chip(id).key))
        .filter(|&id| {
            let code = content.chip(id).codes.first().copied().unwrap_or(ChipCode(0));
            let said = b.check_folder(side, &[FolderChip::new(id, code)], None, None, false);
            !said.iter().any(|p| never(&Wrong::of_rules(content, &p.kind, &p.data)))
        })
        .collect()
}

/// A random folder of `game`'s chips that side `side`'s rules accept: chips
/// picked one at a time from the pool, each kept if the rules still accept
/// the chips so far
/// (the copies of a chip, the Mega and Giga limits), in one of its codes.
/// The codes lean to two the folder favors (and `*`), as a player's would,
/// so that a hand often has chips to pick together. Its Regular chip is one
/// the rules accept as Regular, if any is.
pub fn random_folder(content: &Content, game: &str, b: &mut Battle, side: u8, picks: &mut Picks) -> SavedFolder {
    let pool = pool(content, game, b, side);
    random_folder_of(content, &pool, b, side, picks)
}

/// [`random_folder`] of the chips of `pool` (some of [`pool`]'s: a
/// training's builds leave chips out of theirs).
pub fn random_folder_of(content: &Content, pool: &[ChipHandle], b: &mut Battle, side: u8, picks: &mut Picks) -> SavedFolder {
    random_folder_from(content, pool, &[], b, side, picks)
}

/// [`random_folder_of`], the folder starting with `start` (chips the rules
/// accept together: a training's builds seed a folder with a pair of chips
/// that work together), the rest drawn.
pub fn random_folder_from(content: &Content, pool: &[ChipHandle], start: &[FolderChip], b: &mut Battle, side: u8, picks: &mut Picks) -> SavedFolder {
    assert!(!pool.is_empty(), "the rules let a folder hold no chip");
    let favored = [ChipCode(picks.below(26) as u8), ChipCode(picks.below(26) as u8)];
    let mut chips: Vec<FolderChip> = Vec::with_capacity(FOLDER_SIZE);
    chips.extend_from_slice(&start[..start.len().min(FOLDER_SIZE)]);
    let mut tries = 0;
    while chips.len() < FOLDER_SIZE {
        tries += 1;
        assert!(tries < 100_000, "no folder the rules accept in the content's chips");
        let id = pool[picks.below(pool.len())];
        let d = content.chip(id);
        chips.push(FolderChip::new(id, d.codes[0]));
        let kept = b.check_folder(side, &chips, None, None, false).is_empty();
        chips.pop();
        if !kept {
            continue;
        }
        let liked: Vec<ChipCode> =
            d.codes.iter().copied().filter(|c| *c == ChipCode::ASTERISK || favored.contains(c)).collect();
        let codes = if liked.is_empty() { &d.codes } else { &liked };
        let code = codes[picks.below(codes.len())];
        chips.push(FolderChip::new(id, code));
    }
    let fits: Vec<u8> =
        (0..FOLDER_SIZE as u8).filter(|&i| b.check_folder(side, &chips, Some(i), None, true).is_empty()).collect();
    let regular = (!fits.is_empty()).then(|| fits[picks.below(fits.len())]);
    SavedFolder { chips: chips.try_into().expect("30 chips"), regular, tags: None }
}

/// Synergy hints for [`competitive_folder`], derived purely from compiled
/// build stats and forms (zero hardcoded chip names or game-specific logic).
#[derive(Clone, Copy, Debug)]
pub struct CompetitiveFolderOpts {
    /// Bitmask of `ChipFamily` indices synergizing with the build's forms.
    pub form_family_mask: u32,
    /// Target share of `*`-code utility/staple chips (`0.25..0.55`).
    pub asterisk_share: f32,
    /// Mono-code (`1 letter + *`) vs dual-code (`2 letters + *`).
    pub mono_code: bool,
    /// Active NaviCust/Patch Card bugs present (increases `*` high-MB utility weight).
    pub has_bugs: bool,
    /// Whether to try seeding a compatible Program Advance recipe.
    pub seed_pa: bool,
    /// Prefer SlowGauge (`-1`), neutral (`0`), or FastGauge/FullCust (`+1`) for tempo/Regular chip.
    pub prefer_gauge: i8,
}

impl Default for CompetitiveFolderOpts {
    fn default() -> Self {
        Self {
            form_family_mask: 0,
            asterisk_share: 0.35,
            mono_code: true,
            has_bugs: false,
            seed_pa: true,
            prefer_gauge: 1,
        }
    }
}

fn pick_weighted(weights: &[f32], picks: &mut Picks) -> Option<usize> {
    let total: f32 = weights.iter().copied().filter(|w| w.is_finite() && *w > 0.0).sum();
    if total <= 0.0 {
        return None;
    }
    let u = ((picks.next() >> 11) as f64 / (1u64 << 53) as f64) as f32 * total;
    let mut acc = 0.0f32;
    let mut last = 0usize;
    for (i, &w) in weights.iter().enumerate() {
        if w > 0.0 && w.is_finite() {
            acc += w;
            last = i;
            if acc >= u {
                return Some(i);
            }
        }
    }
    Some(last)
}

fn chip_power_weight(content: &Content, id: ChipHandle, opts: &CompetitiveFolderOpts, prof: Option<&[f32; 25]>) -> f32 {
    let d = content.chip(id);
    if d.flags.contains(ChipFlags::DARK) {
        return 0.08;
    }
    let real_dmg = prof.map_or(d.damage as f32, |p| (p[0].max(p[1]).max(p[2]) * 400.0).max(d.damage as f32));
    let steals_area = prof.is_some_and(|p| p[7] > 0.15);
    let grants_invis = prof.is_some_and(|p| p[10] > 0.5);
    let grants_barrier = prof.is_some_and(|p| p[11] > 0.1);
    let heals = prof.is_some_and(|p| p[12] > 0.3);
    let pierces_guard = prof.is_some_and(|p| p[19] > 0.5);
    let strips_ability = prof.is_some_and(|p| p[23] > 0.5);
    let dispels_aura = prof.is_some_and(|p| p[24] > 0.5);
    let gauge_delta = prof.map_or(0.0, |p| p[16]);
    let is_anti_dmg = matches!(d.trap, Some(Trap::AntiDamage | Trap::BodyGuard));
    let is_niche_passive = real_dmg < 10.0
        && d.formula.is_none()
        && !grants_invis
        && !grants_barrier
        && !steals_area
        && !dispels_aura
        && !is_anti_dmg
        && !heals
        && !strips_ability
        && gauge_delta.abs() <= 0.15
        && d.modifier.is_none();

    let mut w = 0.25 + 0.55 * (d.rarity as f32) + (d.mb as f32 / 14.0).min(4.0);
    if real_dmg > 0.0 {
        w *= 0.60 + (real_dmg / 90.0).min(3.2);
        if d.rarity == 0 && d.mb <= 10 && real_dmg <= 60.0 {
            w *= 0.15;
        }
    } else if d.formula.is_some() {
        w *= 2.5;
    } else if is_niche_passive {
        w *= 0.25;
    } else {
        w *= 2.2;
    }
    if grants_invis {
        w *= 3.8;
    }
    if is_anti_dmg {
        w *= 3.5;
    }
    if grants_barrier {
        let b_str = prof.map_or(0.5, |p| p[11]);
        w *= 2.2 + 2.0 * b_str.min(1.5);
    }
    if steals_area {
        let s_str = prof.map_or(0.5, |p| p[7]);
        w *= 2.5 + 1.8 * s_str.min(1.5);
    }
    if dispels_aura {
        w *= 2.4;
    }
    if pierces_guard {
        w *= 1.35;
    }
    if strips_ability {
        w *= 2.2;
    }
    if d.modifier.is_some() {
        w *= 1.35;
    }
    if d.flags.contains(ChipFlags::DIMMING) {
        w *= 1.25;
    }
    if (opts.prefer_gauge > 0 && gauge_delta > 0.15) || (opts.prefer_gauge < 0 && gauge_delta < -0.15) {
        w *= 2.8;
    } else if (opts.prefer_gauge > 0 && gauge_delta < -0.15) || (opts.prefer_gauge < 0 && gauge_delta > 0.15) {
        w *= 0.20;
    }
    if d.codes.contains(&ChipCode::ASTERISK) {
        w *= 1.15;
    }
    if opts.form_family_mask != 0 && (d.family.0 as u32) < 32 && ((opts.form_family_mask >> d.family.0) & 1) != 0 {
        w *= 1.50;
    }
    if opts.has_bugs && !d.flags.contains(ChipFlags::HAS_DAMAGE) && d.mb >= 25 && d.codes.contains(&ChipCode::ASTERISK) && is_niche_passive {
        w *= 10.0;
    }
    w.max(0.02)
}

/// A high-synergy competitive-caliber folder built purely from engine metadata,
/// optional 25-dim physics probe fingerprints (`nettai_ai::probe::chip_profiles`),
/// and `Battle::check_folder` legality:
/// - Strict 1-code (`mono_code`) or 2-code + `*` code discipline,
/// - Dedicated defense (`Invis`, `AntiDmg`, `Barrier/Aura`), area (`AreaGrab`),
///   aura-removal (`Wind`), and gauge tempo backbone discovered purely by physics,
/// - `2-4x` copy stacking on Standard staples,
/// - Mega & Giga cap filling (preferring matching-code Megas),
/// - Optional Program Advance recipe seeding from `content.program_advances()`,
/// - Smart utility/tempo Regular chip selection.
pub fn competitive_folder(
    content: &Content,
    pool: &[ChipHandle],
    b: &mut Battle,
    side: u8,
    picks: &mut Picks,
    opts: CompetitiveFolderOpts,
    profiles: Option<&[[f32; 25]]>,
) -> SavedFolder {
    assert!(!pool.is_empty(), "the rules let a folder hold no chip");
    let prof_of = |id: ChipHandle| profiles.and_then(|ps| ps.get(id.0 as usize));
    let weights: Vec<f32> = pool.iter().map(|&id| chip_power_weight(content, id, &opts, prof_of(id))).collect();

    // 1. Score all 26 letter codes by Standard + Mega power depth, then sample 1 or 2 primary codes.
    let mut code_scores = [0.0f32; 26];
    for (&id, &w) in pool.iter().zip(&weights) {
        let d = content.chip(id);
        if matches!(d.class, ChipClass::Standard | ChipClass::Mega) {
            for &c in &d.codes {
                if c.0 < 26 {
                    code_scores[c.0 as usize] += w;
                }
            }
        }
    }
    let c1_weights: Vec<f32> = code_scores.iter().map(|&s| s.max(0.0).powf(1.8)).collect();
    let code1 = ChipCode(pick_weighted(&c1_weights, picks).unwrap_or_else(|| picks.below(26)) as u8);
    let mut primary_codes: Vec<ChipCode> = vec![code1];
    if !opts.mono_code {
        let mut c2_weights: Vec<f32> = code_scores.iter().map(|&s| s.max(0.0).powf(1.6)).collect();
        c2_weights[code1.0 as usize] = 0.0;
        if let Some(c2) = pick_weighted(&c2_weights, picks) {
            primary_codes.push(ChipCode(c2 as u8));
        }
    }

    let mut chips: Vec<FolderChip> = Vec::with_capacity(FOLDER_SIZE);
    let try_push = |chips: &mut Vec<FolderChip>, b: &mut Battle, id: ChipHandle, code: ChipCode| -> bool {
        if chips.len() >= FOLDER_SIZE {
            return false;
        }
        chips.push(FolderChip::new(id, code));
        if b.check_folder(side, chips, None, None, false).is_empty() {
            true
        } else {
            chips.pop();
            false
        }
    };

    // 2. Fill Giga cap (preferring primary-code or `*` Gigas when available).
    let giga_cap = (1 + b.stats[side as usize].giga_level as usize).min(3);
    let gigas: Vec<(ChipHandle, f32)> = pool
        .iter()
        .zip(&weights)
        .filter(|&(id, _)| content.chip(*id).class == ChipClass::Giga)
        .map(|(&id, &w)| {
            let d = content.chip(id);
            let mult = if d.codes.iter().any(|c| *c == ChipCode::ASTERISK || primary_codes.contains(c)) { 2.5 } else { 1.0 };
            (id, w * mult)
        })
        .collect();
    if !gigas.is_empty() {
        let gw: Vec<f32> = gigas.iter().map(|x| x.1).collect();
        let mut added = 0usize;
        for _ in 0..(giga_cap * 4) {
            if added >= giga_cap || chips.len() >= FOLDER_SIZE {
                break;
            }
            let Some(i) = pick_weighted(&gw, picks) else { break };
            let id = gigas[i].0;
            if chips.iter().any(|c| c.id == id) {
                continue;
            }
            let d = content.chip(id);
            let code = d
                .codes
                .iter()
                .copied()
                .find(|c| *c == ChipCode::ASTERISK || primary_codes.contains(c))
                .unwrap_or_else(|| d.codes[picks.below(d.codes.len())]);
            if try_push(&mut chips, b, id, code) {
                added += 1;
            }
        }
    }

    // 3. Optional compatible Program Advance seeding (pure engine `content.program_advances()`).
    if opts.seed_pa && chips.len() + 3 <= FOLDER_SIZE {
        let mut pa_cands: Vec<(Vec<FolderChip>, f32)> = Vec::new();
        for pa in content.program_advances() {
            if pa.operation_battle_only {
                continue;
            }
            let pa_dmg = content.chip(pa.result).damage.max(200) as f32;
            match &pa.recipe {
                Recipe::Sequence(ids) if ids.len() >= 2 && ids.len() <= 4 => {
                    let mut seq = Vec::with_capacity(ids.len());
                    let mut ok = true;
                    for &cid in ids {
                        if !pool.contains(&cid) {
                            ok = false;
                            break;
                        }
                        let d = content.chip(cid);
                        let Some(code) = d.codes.iter().copied().find(|c| primary_codes.contains(c) || *c == ChipCode::ASTERISK) else {
                            ok = false;
                            break;
                        };
                        seq.push(FolderChip::new(cid, code));
                    }
                    if ok {
                        pa_cands.push((seq, pa_dmg));
                    }
                }
                Recipe::CodeRun { chip, count } if *count >= 3 && *count <= 4 && pool.contains(chip) => {
                    let d = content.chip(*chip);
                    let has_ast = d.codes.contains(&ChipCode::ASTERISK);
                    let mut letters: Vec<u8> = d.codes.iter().filter(|c| c.0 < 26).map(|c| c.0).collect();
                    letters.sort_unstable();
                    letters.dedup();
                    for start in 0..=26u8.saturating_sub(*count) {
                        let run: Vec<u8> = (start..start + *count).collect();
                        if !run.iter().any(|&c| primary_codes.contains(&ChipCode(c))) {
                            continue;
                        }
                        let mut seq = Vec::with_capacity(*count as usize);
                        let mut ok = true;
                        for &c in &run {
                            if letters.contains(&c) {
                                seq.push(FolderChip::new(*chip, ChipCode(c)));
                            } else if has_ast {
                                seq.push(FolderChip::new(*chip, ChipCode::ASTERISK));
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok {
                            pa_cands.push((seq, pa_dmg * 0.7));
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        if !pa_cands.is_empty() {
            let pw: Vec<f32> = pa_cands.iter().map(|x| x.1).collect();
            if let Some(i) = pick_weighted(&pw, picks) {
                let sets = 1 + picks.below(2);
                for _ in 0..sets {
                    let saved_len = chips.len();
                    let mut all_ok = true;
                    for &fc in &pa_cands[i].0 {
                        if !try_push(&mut chips, b, fc.id, fc.code) {
                            all_ok = false;
                            break;
                        }
                    }
                    if !all_ok {
                        chips.truncate(saved_len);
                        break;
                    }
                }
            }
        }
    }

    // 4. Fill Mega cap (strictly preferring Mega chips in `primary_codes` or `*`; off-code only if starved).
    let mega_cap = (5 + b.stats[side as usize].mega_level as usize).min(9);
    let mega_target = mega_cap.saturating_sub(picks.below(2)).max(2);
    let on_code_megas: Vec<(ChipHandle, ChipCode, f32)> = pool
        .iter()
        .zip(&weights)
        .filter(|&(id, _)| content.chip(*id).class == ChipClass::Mega)
        .filter_map(|(&id, &w)| {
            let d = content.chip(id);
            d.codes
                .iter()
                .copied()
                .find(|c| *c == ChipCode::ASTERISK || primary_codes.contains(c))
                .map(|c| (id, c, w))
        })
        .collect();
    let mut mega_added = 0usize;
    if !on_code_megas.is_empty() {
        let mw: Vec<f32> = on_code_megas.iter().map(|x| x.2).collect();
        for _ in 0..(mega_target * 6) {
            if mega_added >= mega_target || chips.len() >= FOLDER_SIZE {
                break;
            }
            let Some(i) = pick_weighted(&mw, picks) else { break };
            let (id, code, _) = on_code_megas[i];
            if chips.iter().any(|c| c.id == id) {
                continue;
            }
            if try_push(&mut chips, b, id, code) {
                mega_added += 1;
            }
        }
    }
    if mega_added < 2 {
        let any_megas: Vec<(ChipHandle, ChipCode, f32)> = pool
            .iter()
            .zip(&weights)
            .filter(|&(id, _)| content.chip(*id).class == ChipClass::Mega)
            .filter_map(|(&id, &w)| content.chip(id).codes.first().copied().map(|c| (id, c, w)))
            .collect();
        if !any_megas.is_empty() {
            let mw: Vec<f32> = any_megas.iter().map(|x| x.2).collect();
            for _ in 0..8 {
                if mega_added >= 2 || chips.len() >= FOLDER_SIZE {
                    break;
                }
                let Some(i) = pick_weighted(&mw, picks) else { break };
                let (id, code, _) = any_megas[i];
                if try_push(&mut chips, b, id, code) {
                    mega_added += 1;
                }
            }
        }
    }

    // 5. Dedicated physics-discovered competitive defense/control/tempo backbone (all in `primary_codes` or `*`):
    //    Invis (2-3x), AntiDmg / Barrier / LifeAura (2-4x), AreaGrab / PanelGrab (2-4x), Wind / Aura-strip (1-2x), Gauge tempo (1-2x).
    let mut ast_added = 0usize;
    let ast_target = (FOLDER_SIZE as f32 * opts.asterisk_share.clamp(0.20, 0.50)).round() as usize;
    let pick_code_for = |id: ChipHandle, picks: &mut Picks| -> Option<ChipCode> {
        let d = content.chip(id);
        if d.codes.contains(&ChipCode::ASTERISK) {
            Some(ChipCode::ASTERISK)
        } else {
            let matching: Vec<ChipCode> = d.codes.iter().copied().filter(|c| primary_codes.contains(c)).collect();
            if matching.is_empty() { None } else { Some(matching[picks.below(matching.len())]) }
        }
    };
    let add_role = |chips: &mut Vec<FolderChip>,
                    ast_added: &mut usize,
                    b: &mut Battle,
                    picks: &mut Picks,
                    target_n: usize,
                    allow_off_code: bool,
                    pred: &dyn Fn(ChipHandle, Option<&[f32; 25]>) -> f32| {
        let mut cands: Vec<(ChipHandle, ChipCode, f32)> = Vec::new();
        for &id in pool {
            let d = content.chip(id);
            if d.class != ChipClass::Standard || d.flags.contains(ChipFlags::DARK) {
                continue;
            }
            let s = pred(id, prof_of(id));
            if s <= 0.0 {
                continue;
            }
            if let Some(code) = pick_code_for(id, picks) {
                let mult = if code == ChipCode::ASTERISK { 2.5 } else { 1.4 };
                cands.push((id, code, s * mult));
            } else if allow_off_code && let Some(&code) = d.codes.first() {
                cands.push((id, code, s * 0.25));
            }
        }
        if cands.is_empty() {
            return;
        }
        let cw: Vec<f32> = cands.iter().map(|x| x.2).collect();
        let mut added = 0usize;
        for _ in 0..24 {
            if added >= target_n || chips.len() >= FOLDER_SIZE {
                break;
            }
            let Some(i) = pick_weighted(&cw, picks) else { break };
            let (id, code, _) = cands[i];
            let want = (2 + picks.below(2)).min(target_n - added);
            for _ in 0..want {
                if try_push(chips, b, id, code) {
                    added += 1;
                    if code == ChipCode::ASTERISK {
                        *ast_added += 1;
                    }
                } else {
                    break;
                }
            }
        }
    };
    if profiles.is_some() {
        // 5a. Invis / invulnerability defense (2-3 copies, e.g. Invis *).
        let n_invis = 2 + picks.below(2);
        add_role(&mut chips, &mut ast_added, b, picks, n_invis, false, &|_id, p| {
            p.map_or(0.0, |p| if p[10] > 0.5 { 1.0 } else { 0.0 })
        });
        // 5b. Counter-trap (`AntiDmg`) + Barrier/LifeAura defense (2-4 copies total).
        let n_def = 2 + picks.below(3);
        add_role(&mut chips, &mut ast_added, b, picks, n_def, true, &|id, p| {
            let d = content.chip(id);
            let trap_s = if matches!(d.trap, Some(Trap::AntiDamage | Trap::BodyGuard)) { 2.5 } else { 0.0 };
            let bar_s = p.map_or(0.0, |p| if p[11] > 0.1 { 0.8 + 2.5 * p[11] } else { 0.0 });
            trap_s + bar_s
        });
        // 5c. Area theft (`AreaGrab` / `PanelGrab`, 2-4 copies).
        let n_area = 2 + picks.below(3);
        add_role(&mut chips, &mut ast_added, b, picks, n_area, false, &|_id, p| {
            p.map_or(0.0, |p| if p[7] > 0.15 { 0.5 + 3.0 * p[7] } else { 0.0 })
        });
        // 5d. Aura-dispel / Wind utility (1-2 copies, e.g. WindRack *, NorthWind *, AirSpin).
        let n_wind = 1 + picks.below(2);
        add_role(&mut chips, &mut ast_added, b, picks, n_wind, false, &|_id, p| {
            p.map_or(0.0, |p| if p[24] > 0.5 { 1.0 } else { 0.0 })
        });
        // 5e. Gauge tempo (`FastGauge`/`FullCust` for fast archetypes, `SlowGauge` for BusterTank; 1-2 copies).
        let n_gauge = 1 + picks.below(2);
        add_role(&mut chips, &mut ast_added, b, picks, n_gauge, false, &|_id, p| {
            p.map_or(0.0, |p| {
                if opts.prefer_gauge >= 0 && p[16] > 0.15 {
                    p[16]
                } else if opts.prefer_gauge < 0 && p[16] < -0.15 {
                    -p[16]
                } else {
                    0.0
                }
            })
        });
    }

    // 5f. Top up remaining `*`-code utility/staple target if below `ast_target`.
    let ast_pool: Vec<(ChipHandle, f32)> = pool
        .iter()
        .zip(&weights)
        .filter(|&(id, _)| {
            let d = content.chip(*id);
            d.class == ChipClass::Standard && d.codes.contains(&ChipCode::ASTERISK)
        })
        .map(|(&id, &w)| (id, w))
        .collect();
    if !ast_pool.is_empty() {
        let aw: Vec<f32> = ast_pool.iter().map(|x| x.1).collect();
        for _ in 0..60 {
            if ast_added >= ast_target || chips.len() >= FOLDER_SIZE {
                break;
            }
            let Some(i) = pick_weighted(&aw, picks) else { break };
            let id = ast_pool[i].0;
            let d = content.chip(id);
            let cur_copies = chips.iter().filter(|c| c.id == id).count();
            let soft_cap = if d.trap.is_some() || d.modifier.is_some() { 2 } else { 4 };
            if cur_copies >= soft_cap {
                continue;
            }
            let copies = (2 + picks.below(2)).min(soft_cap - cur_copies).min(ast_target.saturating_sub(ast_added).max(1));
            for _ in 0..copies {
                if try_push(&mut chips, b, id, ChipCode::ASTERISK) {
                    ast_added += 1;
                } else {
                    break;
                }
            }
        }
    }

    // 6. Stacked primary-code Standard core (strictly `primary_codes`, NOT extra `*` bloat!).
    let core_pool: Vec<(ChipHandle, Vec<ChipCode>, f32)> = pool
        .iter()
        .zip(&weights)
        .filter_map(|(&id, &w)| {
            let d = content.chip(id);
            if d.class != ChipClass::Standard {
                return None;
            }
            let matching: Vec<ChipCode> = d.codes.iter().copied().filter(|c| primary_codes.contains(c)).collect();
            if matching.is_empty() { None } else { Some((id, matching, w)) }
        })
        .collect();
    if !core_pool.is_empty() {
        let cw: Vec<f32> = core_pool.iter().map(|x| x.2).collect();
        for _ in 0..240 {
            if chips.len() >= FOLDER_SIZE {
                break;
            }
            let Some(i) = pick_weighted(&cw, picks) else { break };
            let (id, ref matching, _) = core_pool[i];
            let d = content.chip(id);
            let cur_copies = chips.iter().filter(|c| c.id == id).count();
            let soft_cap = if d.trap.is_some() || d.modifier.is_some() { 2 } else { 4 };
            if cur_copies >= soft_cap {
                continue;
            }
            let code = matching[picks.below(matching.len())];
            let copies = (2 + picks.below(3)).min(soft_cap - cur_copies);
            for _ in 0..copies {
                if !try_push(&mut chips, b, id, code) {
                    break;
                }
            }
        }
    }

    // 7. Safety fallback for unusual holdout/rule pools so folder always reaches 30 legal chips.
    let mut tries = 0usize;
    while chips.len() < FOLDER_SIZE {
        tries += 1;
        assert!(tries < 100_000, "no competitive folder the rules accept in the content's chips");
        let id = pool[picks.below(pool.len())];
        let d = content.chip(id);
        let code = d
            .codes
            .iter()
            .copied()
            .find(|c| *c == ChipCode::ASTERISK || primary_codes.contains(c))
            .unwrap_or_else(|| d.codes[picks.below(d.codes.len())]);
        try_push(&mut chips, b, id, code);
    }

    // 8. Smart Regular chip: strongly prefer tempo gauge (`FastGauge`/`SlowGauge`), `AreaGrab`, `Invis`, or `*` staples!
    let reg_cands: Vec<(u8, f32)> = (0..FOLDER_SIZE as u8)
        .filter(|&i| b.check_folder(side, &chips, Some(i), None, true).is_empty())
        .map(|i| {
            let fc = chips[i as usize];
            let d = content.chip(fc.id);
            let p = prof_of(fc.id);
            let mut s = chip_power_weight(content, fc.id, &opts, p) * (1.0 + d.mb as f32 / 30.0);
            if fc.code == ChipCode::ASTERISK {
                s *= 2.2;
            } else if primary_codes.contains(&fc.code) {
                s *= 1.4;
            }
            if let Some(p) = p {
                if (opts.prefer_gauge >= 0 && p[16] > 0.15) || (opts.prefer_gauge < 0 && p[16] < -0.15) {
                    s *= 3.5;
                } else if p[7] > 0.5 || p[10] > 0.5 {
                    s *= 2.0;
                }
            }
            (i, s)
        })
        .collect();
    let regular = if reg_cands.is_empty() {
        None
    } else {
        let mut sorted = reg_cands;
        sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
        let top_k = sorted.len().min(3);
        let rw: Vec<f32> = sorted[..top_k].iter().map(|x| x.1).collect();
        Some(sorted[pick_weighted(&rw, picks).unwrap_or(0)].0)
    };

    SavedFolder { chips: chips.try_into().expect("30 chips"), regular, tags: None }
}

/// A folder in a line: each chip's name and code, the Regular chip marked,
/// an empty entry a dash.
pub fn describe(content: &Content, folder: &Folder) -> String {
    folder
        .chips
        .iter()
        .enumerate()
        .map(|(i, c)| match c {
            Some(c) => {
                let mark = if folder.regular == Some(i as u8) { " (Regular)" } else { "" };
                format!("{} {}{mark}", crate::names::chip(content, c.id), c.code.letter())
            }
            None => "-".into(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Count;
    use crate::testing::exe6_content;
    use nettai_battle::content::ChipClass;

    /// A battle of the live navi on both sides, to ask EXE6's rules.
    fn rules(content: &std::sync::Arc<Content>) -> Battle {
        crate::check::set_up(content, &crate::pick::live(content, "exe6", 1, None).unwrap()).unwrap()
    }

    /// Random folders keep EXE6's folder rules, with a Regular chip that
    /// fits; the pool is the chips a save of the side's version can collect.
    #[test]
    fn random_folders_are_legal() {
        let content = exe6_content();
        let mut b = rules(&content);
        let pool = pool(&content, "exe6", &mut b, 0);
        // No Program Advance, no dark chip, none past the pack's (the
        // BeastOut chip), none of the arm chips. The Japanese
        // game's chips are folder chips (GunDelEX and Django's aren't in
        // the US games').
        let keys: Vec<&str> = pool.iter().map(|&c| nettai_content_api::keys::local(&content.defs.chip(c).key)).collect();
        assert!(keys.len() > 250, "{} chips", keys.len());
        for key in ["cannon", "roll", "gun_del_sol_1", "gun_del_sol_ex", "area_grab", "otenko", "count", "django", "double_beast"] {
            assert!(keys.contains(&key), "{key}");
        }
        for key in ["dark_sword", "beast_out", "giga_cannon_1", "bat_cannon_1", "punch_arm", "synchro_trigger"] {
            assert!(!keys.contains(&key), "{key}");
        }
        // (The Regular chip: one within the fresh navi's Regular memory,
        // when the folder drew one.)
        let memory = b.stats[0].reg_up;
        let mut regulars = 0;
        for seed in 0..20 {
            let f = random_folder(&content, "exe6", &mut b, 0, &mut Picks::new(seed));
            assert_eq!(problems(&mut b, 0, &f.into()), Vec::new(), "seed {seed}: {}", describe(&content, &f.into()));
            if let Some(r) = f.regular {
                assert!(content.chip(f.chips[r as usize].id).mb <= memory);
                regulars += 1;
            }
        }
        assert!(regulars > 0, "no folder of twenty has a chip within the Regular memory ({memory} MB)");
        // Another seed, another folder; the same seed, the same.
        let mut one = |seed| random_folder(&content, "exe6", &mut b, 0, &mut Picks::new(seed));
        assert_ne!(one(1).chips, one(2).chips);
        assert_eq!(one(3).chips, one(3).chips);
    }

    /// What EXE6's rules refuse, each problem typed with its numbers and the
    /// folder's entry it is of.
    #[test]
    fn the_rules_refuse() {
        let content = exe6_content();
        let mut b = rules(&content);
        let id = |key: &str| content.defs.chip_by_key(key).unwrap();
        let chip = |key: &str| FolderChip::new(id(key), content.chip(id(key)).codes[0]);
        let base = |chips: [FolderChip; FOLDER_SIZE]| SavedFolder { chips, regular: None, tags: None };
        let mut said = |f: &SavedFolder| -> Vec<(Wrong, Option<usize>)> { problems(&mut b, 0, &(*f).into()).into_iter().map(|p| (p.what, p.entry)).collect() };
        // Five Recov10s (4 MB) and the rest plain chips is legal; a sixth
        // isn't.
        let mut chips = [chip("recovery_10"); FOLDER_SIZE];
        let mut plain = ["cannon", "air_shot", "vulcan_1", "spreader_1", "mini_bomb", "sword"].iter().cycle();
        for c in chips.iter_mut().skip(5) {
            *c = chip(plain.next().unwrap());
        }
        assert_eq!(said(&base(chips)), Vec::new());
        let mut six = chips;
        six[5] = chip("recovery_10");
        assert!(said(&base(six)).contains(&(Wrong::Copies { chip: id("recovery_10"), count: Count { used: 6, limit: 5 } }, None)));
        // A code the chip doesn't come in.
        let mut code = chips;
        code[0].code = ChipCode(25);
        assert_eq!(said(&base(code)), [(Wrong::ChipCode { chip: id("recovery_10"), code: ChipCode(25) }, Some(0))]);
        // Six Mega chips; two Giga chips.
        let mut megas = chips;
        for (i, key) in ["roll", "roll_v2", "heatman", "elecman", "slashman", "eraseman"].iter().enumerate() {
            megas[10 + i] = chip(key);
        }
        assert_eq!(said(&base(megas)), [(Wrong::Class { class: ChipClass::Mega, count: Count { used: 6, limit: 5 } }, None)]);
        let mut gigas = chips;
        gigas[10] = chip("bass");
        gigas[11] = chip("delta_ray_edge");
        assert!(said(&base(gigas)).contains(&(Wrong::Class { class: ChipClass::Giga, count: Count { used: 2, limit: 1 } }, None)));
        // A Regular chip past the Regular memory (Roll3 is 60 MB).
        let mut regular = base(chips);
        regular.chips[10] = chip("roll_v3");
        regular.regular = Some(10);
        assert_eq!(said(&regular), [(Wrong::RegularMemory { chip: id("roll_v3"), count: Count { used: 60, limit: 50 } }, Some(10))]);
        // Tag chips: two entries of 60 MB together at most, not the Regular.
        let mut tags = base(chips);
        tags.tags = Some((5, 6));
        assert_eq!(said(&tags), Vec::new());
        tags.chips[6] = chip("roll_v3");
        assert_eq!(said(&tags), [(Wrong::TagMemory(Count { used: 60 + content.chip(id("cannon")).mb as u32, limit: 60 }), None)]);
        tags.chips[6] = chip("air_shot");
        tags.regular = Some(5);
        assert_eq!(said(&tags), [(Wrong::TagRegular, None)]);
        // A chip no folder holds, and the sentence a log gets.
        let mut dark = chips;
        dark[0] = chip("dark_sword");
        assert_eq!(said(&base(dark)), [(Wrong::ChipNotAllowed { chip: id("dark_sword") }, Some(0))]);
        let logged = problems(&mut b, 0, &base(dark).into());
        assert_eq!(logged[0].text, "entry 0: dark_sword is no chip a folder can hold");
    }

    /// A folder being made: an empty entry is none of the rules', and a
    /// problem's entry is the folder's, whatever is empty before it.
    #[test]
    fn a_problems_entry_is_the_folders() {
        let content = exe6_content();
        let mut b = rules(&content);
        let cannon = content.defs.chip_by_key("cannon").unwrap();
        let mut f = Folder::EMPTY;
        f.chips[7] = Some(FolderChip::new(cannon, ChipCode(25)));
        let said = problems_of(&mut b, 0, &f, false);
        assert_eq!(said.iter().map(|p| (&p.what, p.entry)).collect::<Vec<_>>(), [(&Wrong::ChipCode { chip: cannon, code: ChipCode(25) }, Some(7))]);
        // Whole, it is short of a folder's size too.
        assert!(problems(&mut b, 0, &f).iter().any(|p| p.what == Wrong::FolderSize(Count { used: 1, limit: 30 })));
    }

    /// The folder's view: the limits, what the folder holds against them,
    /// and why a chip can't go in now, read for any chip without asking the
    /// rules again.
    #[test]
    fn a_view_says_what_a_folder_can_take() {
        let content = exe6_content();
        let mut b = rules(&content);
        let id = |key: &str| content.defs.chip_by_key(key).unwrap();
        let chip = |key: &str| Some(FolderChip::new(id(key), content.chip(id(key)).codes[0]));
        let mut f = Folder::EMPTY;
        for (i, key) in ["recovery_10", "recovery_10", "recovery_10", "recovery_10", "recovery_10", "roll", "roll_v2", "heatman", "elecman", "slashman"].iter().enumerate() {
            f.chips[i] = chip(key);
        }
        // (A Giga chip: a build may hold either version's.)
        f.chips[10] = chip("bass");
        let v = View::of(&content, "exe6", &mut b, 0, &f).unwrap();
        assert_eq!((v.size, v.chips, v.mega, v.giga, v.dark), (30, 11, Tally { used: 5, limit: Some(5) }, Tally { used: 1, limit: Some(1) }, None));
        assert_eq!((v.regular_memory, v.tag_memory), (Some(b.stats[0].reg_up as u32), Some(60)));
        assert_eq!(v.problems, Vec::new());
        assert_eq!(v.refusal(id("cannon")), None);
        assert_eq!(v.refusal(id("recovery_10")), Some(&Wrong::Copies { chip: id("recovery_10"), count: Count { used: 5, limit: 5 } }));
        assert_eq!(v.refusal(id("eraseman")), Some(&Wrong::Class { class: ChipClass::Mega, count: Count { used: 5, limit: 5 } }));
        assert_eq!(v.refusal(id("dark_sword")), Some(&Wrong::ChipNotAllowed { chip: id("dark_sword") }));
        assert!(!v.lists(id("dark_sword")) && !v.lists(id("punch_arm")) && v.lists(id("cannon")));
        // A Giga chip: the folder has its one copy of it, and any other,
        // of either version, is past the Giga limit.
        assert!(v.lists(id("bass")) && matches!(v.refusal(id("bass")), Some(Wrong::Copies { .. })));
        for key in ["bass_anomaly", "big_hook", "meteor_knuckle"] {
            assert!(v.lists(id(key)));
            assert!(matches!(v.refusal(id(key)), Some(Wrong::Class { class: ChipClass::Giga, .. })), "{key}");
        }
        // A whole folder takes none.
        let mut whole = f;
        for c in whole.chips.iter_mut().filter(|c| c.is_none()) {
            *c = chip("cannon");
        }
        let v = View::of(&content, "exe6", &mut b, 0, &whole).unwrap();
        assert_eq!(v.refusal(id("air_shot")), Some(&Wrong::FolderSize(Count { used: 30, limit: 30 })));
        // (Twenty Cannons: its copies' problem is each Cannon entry's.)
        assert!(v.problems.iter().any(|p| matches!(p.what, Wrong::Copies { .. })));
        assert_eq!(v.entry_problems(&content, &whole, 29).len(), 1);
        assert_eq!(v.entry_problems(&content, &whole, 0), Vec::<&Problem>::new());
    }

    /// The Regular and tag marks, asked of the folder with a mark as it
    /// would be.
    #[test]
    fn marks_are_asked_as_they_would_be() {
        let content = exe6_content();
        let mut b = rules(&content);
        let id = |key: &str| content.defs.chip_by_key(key).unwrap();
        let chip = |key: &str| Some(FolderChip::new(id(key), content.chip(id(key)).codes[0]));
        let mut f = Folder::EMPTY;
        (f.chips[0], f.chips[1], f.chips[2]) = (chip("cannon"), chip("roll_v3"), chip("air_shot"));
        let with = |regular: Option<u8>, tags: Option<(u8, u8)>| Folder { regular, tags, ..f };
        assert_eq!(mark_problems(&mut b, 0, &with(Some(0), None)), Vec::new());
        assert!(matches!(mark_problems(&mut b, 0, &with(Some(1), None))[0].what, Wrong::RegularMemory { .. }));
        assert_eq!(mark_problems(&mut b, 0, &with(None, Some((0, 2)))), Vec::new());
        assert!(matches!(mark_problems(&mut b, 0, &with(None, Some((0, 1))))[0].what, Wrong::TagMemory(_)));
        assert_eq!(mark_problems(&mut b, 0, &with(Some(0), Some((0, 2))))[0].what, Wrong::TagRegular);
        assert_eq!(mark_problems(&mut b, 0, &with(Some(9), None))[0].what, Wrong::RegularEntry);
        assert_eq!(mark_problems(&mut b, 0, &with(None, Some((0, 9))))[0].what, Wrong::TagEntries);
    }
}
