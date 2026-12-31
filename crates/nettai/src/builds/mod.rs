//! A player's builds (docs/app.md §8): each a side of one game they made, named and kept. What any screen
//! needs of them is here, with no screen's code:
//!
//! - the files ([`store`]: a build's name, its side, what is kept aside while its navi takes none of it), and
//!   a game's builds listed and checked for a list ([`shelf`]);
//! - a build from a save ([`import`]);
//! - what a screen shows of one: the overview's model ([`overview`]), the pictures of what it holds
//!   ([`pictures`]), and a typed problem in the player's words ([`words`]); a build has no version
//!   (docs/design/versions.md §3.3: a new build's starting group has its tag, [`Kit::version_tags`]);
//! - a game's kit for all of that ([`Kit`], [`kit`]): its builds data (`nettai_match::build::Builds`), its
//!   pictures and its library's order, made once a game;
//! - its edits ([`edit`]: the folder's, a list's), the library's order ([`order`]), and the views of the tabs to
//!   come, kept from the first app's creator: the NaviCust's grid ([`grid`]), a patch card's lines ([`cards`]),
//!   the auto battle data ([`auto`]).
//!
//! What a game says of its builds (its versions as groups in the order every list shows them, a new build from
//! one, the forms a build chooses, a build checked with its problems typed, its overview, a chip's row and its
//! sorts) is nettai-match's `build`.

use crate::games::{Names, Ready};
use crate::shell::Shell;
use nettai_battle::Content;
use nettai_content_api::Registry;
use nettai_match::build::{Builds, Choice, Group, Preset, TEXT_TABLE};
use nettai_match::ruleset::{Item, Rulesets};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

// (What the tabs to come will call isn't called yet.)
pub mod auto;
pub mod cards;
/// A player as every large picture of them has them.
pub mod cast;
pub mod edit;
pub mod grid;
pub mod import;
pub mod order;
pub mod overview;
pub mod party;
pub mod pictures;
pub mod portraits;
pub mod posters;
pub mod shelf;
pub mod store;
pub mod words;

/// Things of one version among a list of them in their versions' order: its heading (none: the list has none), its first's
/// place and how many ([`Kit::version_groups`]).
pub struct VersionGroup {
    pub head: nettai_ui::VersionTag,
    pub first: usize,
    pub count: usize,
}

impl From<VersionGroup> for nettai_ui::NaviGroup {
    fn from(g: VersionGroup) -> Self {
        nettai_ui::NaviGroup { head: g.head, first: g.first as i32, count: g.count as i32 }
    }
}

/// What the builds' views need of a game, made once: its builds data, its pictures and its library's order.
pub struct Kit {
    pub game: String,
    pub ready: Rc<Ready>,
    pub builds: Builds,
    pub pictures: pictures::Pictures,
    pub order: order::Order,
    /// The auto battle data's lists (read of the rules once).
    auto_layout: OnceCell<Option<auto::Layout>>,
    /// What the NaviCust's grid reads of the game (once).
    grid: OnceCell<Option<grid::GridData>>,
    /// The game's rulesets (read of its rules once).
    rulesets: OnceCell<Option<Arc<Rulesets>>>,
    /// The compat tables of the game's content (read once): a save's import, a card's number.
    compat: OnceCell<Option<import::Compat>>,
}

/// `rows` shown in `model`'s rows' places, where they are as many, so what is drawn of each stays; else the model they are
/// shown by.
pub fn in_place<T: Clone + 'static>(model: &slint::ModelRc<T>, rows: Vec<T>) -> Result<(), slint::ModelRc<T>> {
    use slint::Model;
    if model.row_count() != rows.len() {
        return Err(slint::ModelRc::new(slint::VecModel::from(rows)));
    }
    for (k, r) in rows.into_iter().enumerate() {
        model.set_row_data(k, r);
    }
    Ok(())
}

impl Kit {
    pub fn content(&self) -> &Arc<Content> {
        self.ready.content()
    }

    /// The auto battle data's lists, as the game's rules lay them out (`auto::Layout`: their `MODULE`); none where
    /// its setup takes no such data.
    pub fn auto_layout(&self) -> Option<&auto::Layout> {
        self.auto_layout.get_or_init(|| auto::Layout::read(self.content(), module_data(self.content(), &self.game, auto::MODULE).as_ref())).as_ref()
    }

    /// Its NaviCust's boards and programs; none where its data don't fit the grid.
    pub fn grid(&self) -> Option<&grid::GridData> {
        self.grid.get_or_init(|| grid::read(self.content(), module_data(self.content(), &self.game, grid::MODULE).as_ref())).as_ref()
    }

    /// The game's ruleset categories, groups and presets (`nettai_match::ruleset::Rulesets`); none where it says
    /// nothing of its rulesets (why is in the log).
    pub fn rulesets(&self) -> Option<Arc<Rulesets>> {
        self.rulesets
            .get_or_init(|| match Rulesets::of(self.content(), &self.game) {
                Ok(r) => Some(Arc::new(r)),
                Err(why) => {
                    crate::errors::log(&format!("reading {}'s rulesets", self.game), &why);
                    None
                }
            })
            .clone()
    }

    /// The compat tables of the content the game is loaded from (`<content>/<game>/compat`), which a save's import
    /// and a card's number read; none where the game has none, or they don't read (why is in the log).
    pub fn compat(&self) -> Option<&import::Compat> {
        self.compat
            .get_or_init(|| {
                let read = import::Compat::of_content(&self.game, &self.ready.loaded.game.dir)?;
                read.map_err(|why| crate::errors::log(&format!("reading {}'s compat tables", self.game), &why)).ok()
            })
            .as_ref()
    }

    /// The number patch card `id` is printed with (`import::card_number`), as the game's content's tables say.
    pub fn card_number(&self, id: &str) -> Option<u8> {
        import::card_number(self.compat()?, id)
    }

    /// A version's (a group's) name, as the game's strings have it in `names`' language (its id where they have
    /// none).
    pub fn version_name(&self, names: &Names, id: &str) -> String {
        let key = self.builds.group(id).map(|g| g.text_key());
        key.and_then(|k| names.text(TEXT_TABLE, &k)).unwrap_or_else(|| id.to_string())
    }

    /// Every version's tag (a group's: its name in capitals, in its own color), in the game's order: what a new
    /// build starts from (Play's NEW BUILD).
    pub fn version_tags(&self, names: &Names) -> Vec<nettai_ui::VersionTag> {
        self.builds.groups.iter().map(|group| self.tag_of(names, group)).collect()
    }

    /// Where a thing of `registry` comes among its versions': those of none first, then in the versions' order.
    pub fn version_rank(&self, registry: Registry, item: &Item) -> usize {
        let rulesets = self.rulesets();
        let group = rulesets.as_ref().and_then(|r| r.group_of(registry, item));
        group.and_then(|g| self.builds.groups.iter().position(|o| o.id == g.id)).map_or(0, |at| at + 1)
    }

    /// Where navi `navi` comes in its game's own order, which every list of navis is in: the game's number of it (its actor
    /// record's), the game's own navi's the first.
    pub fn navi_number(&self, navi: nettai_content_api::NaviHandle) -> u8 {
        let content = self.content();
        content.identity(content.navi(navi).identity).record.ai_index
    }

    /// `items`, in their versions' order ([`Kit::version_rank`]), as each version's under its heading, those of none
    /// under `both`'s; under no heading where none is a version's.
    pub fn version_groups(&self, names: &Names, both: &nettai_ui::VersionTag, items: impl IntoIterator<Item = (Registry, Item)>) -> Vec<VersionGroup> {
        let mut groups: Vec<(usize, VersionGroup)> = Vec::new();
        for (at, (registry, item)) in items.into_iter().enumerate() {
            let rank = self.version_rank(registry, &item);
            if groups.last().is_none_or(|(last, _)| *last != rank) {
                let head = if rank == 0 { both.clone() } else { self.version_tag_of(names, registry, &item) };
                groups.push((rank, VersionGroup { head, first: at, count: 0 }));
            }
            groups.last_mut().expect("just pushed").1.count += 1;
        }
        if let [(0, only)] = &mut groups[..] {
            only.head = Default::default();
        }
        groups.into_iter().map(|(_, g)| g).collect()
    }

    /// The tag of the version item `item` of `registry` is one's own (a Giga chip, a soul, a Cross, a Beast form: a
    /// definition whose `version` names a group; a card's variant), for its mark in the build editor's rows; none
    /// (no text) where it is no version's.
    pub fn version_tag_of(&self, names: &Names, registry: Registry, item: &Item) -> nettai_ui::VersionTag {
        let rulesets = self.rulesets();
        let id = rulesets.as_ref().and_then(|r| r.group_of(registry, item)).map(|g| g.id.clone());
        id.and_then(|id| self.builds.group(&id)).map(|g| self.tag_of(names, g)).unwrap_or_default()
    }

    pub fn tag_of(&self, names: &Names, group: &Group) -> nettai_ui::VersionTag {
        let [_, r, g, b] = group.color.to_be_bytes();
        nettai_ui::VersionTag { text: self.version_name(names, &group.id).into(), tone: slint::Color::from_rgb_u8(r, g, b) }
    }
}

/// Preset `preset` of choice `choice` (EXE5's Light or Dark), by its name in the game's strings in `names`' language
/// (its id where they have none).
pub fn preset_name(names: &Names, choice: &Choice, preset: &Preset) -> String {
    names.text(TEXT_TABLE, &choice.text_key(preset)).unwrap_or_else(|| preset.id.clone())
}

thread_local! {
    /// The games' kits, each game's last few asked for ([`KITS_KEPT`]), the latest last.
    static KITS: RefCell<Vec<Rc<Kit>>> = const { RefCell::new(Vec::new()) };
}

/// How many kits of one game are kept: its own content's, and other content's of it (a replay's).
const KITS_KEPT: usize = 2;

/// The selected game's kit. None while the game loads, or if it says nothing of its builds (why is in the log).
pub fn kit(shell: &Shell) -> Option<Rc<Kit>> {
    let (game, ready) = shell.ready()?;
    kit_of(&game, &ready)
}

/// Game `game`'s kit, the game loaded.
pub fn kit_of(game: &str, ready: &Rc<Ready>) -> Option<Rc<Kit>> {
    // (A kit is of the game as it was loaded: one loaded again, on other content, has a new one.)
    let kept = KITS.with_borrow_mut(|kits| {
        let at = kits.iter().position(|kit| kit.game == game && Rc::ptr_eq(&kit.ready, ready))?;
        kits[at..].rotate_left(1);
        kits.last().cloned()
    });
    if kept.is_some() {
        return kept;
    }
    let builds = match Builds::of(ready.content(), game) {
        Ok(builds) => builds,
        Err(why) => {
            crate::errors::log(&format!("reading {game}'s builds data"), &why);
            return None;
        }
    };
    let kit = Rc::new(Kit {
        game: game.to_string(),
        ready: ready.clone(),
        builds,
        pictures: pictures::Pictures::new(ready.clone()),
        order: order::Order::load(&ready.loaded.game.dir, game),
        grid: OnceCell::new(),
        auto_layout: OnceCell::new(),
        rulesets: OnceCell::new(),
        compat: OnceCell::new(),
    });
    KITS.with_borrow_mut(|kits| {
        if kits.iter().filter(|kit| kit.game == game).count() >= KITS_KEPT
            && let Some(oldest) = kits.iter().position(|kit| kit.game == game)
        {
            kits.remove(oldest);
        }
        kits.push(kit.clone());
    });
    Some(kit)
}

/// What module `name` of `game`'s rules returned as the content loaded, as data (a function in it left out,
/// nothing called): the boards a grid draws, the lists the auto battle data are laid out in.
pub fn module_data(content: &Content, game: &str, name: &str) -> Option<nettai_content_api::Data> {
    nettai_battle::behavior::content_module_data(content, &format!("{game}:{name}"))?.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A replay's other content of a game has its kit beside the game's own: neither is made again as the other is asked for.
    #[test]
    fn a_games_contents_keep_their_kits() {
        let ready = || Rc::new(Ready::on_thread(crate::music::tests::loaded(nettai_match::testing::exe6_content())));
        let (own, others) = (ready(), [ready(), ready()]);
        let kit = kit_of("exe6", &own).unwrap();
        for other in &others {
            let of_other = kit_of("exe6", other).unwrap();
            assert!(!Rc::ptr_eq(&kit, &of_other));
            for _ in 0..2 {
                assert!(Rc::ptr_eq(&of_other, &kit_of("exe6", other).unwrap()));
                // (The game's own is asked for each frame.)
                assert!(Rc::ptr_eq(&kit, &kit_of("exe6", &own).unwrap()));
            }
        }
        // (The one not asked for since goes.)
        assert_eq!(KITS.with_borrow(Vec::len), KITS_KEPT);
    }
}
