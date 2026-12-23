//! Game content: the typed data a battle runs on.
//!
//! [`Content`] holds everything the simulation reads that isn't rules
//! code: chips, navis and forms, stages, the rules' tables (collision
//! types, panel rules, status effects...), the identities (what an object
//! is taken for and wears), the registries of what the content defines,
//! and every sprite's animation timing. It never changes during a battle and is
//! shared between battles and their snapshots through an `Arc`:
//!
//! ```ignore
//! let (content, _report) = nettai_content::load::load_battle(&content_dir, "exe6")?;
//! let content = Arc::new(content);
//! let setup = RoundSetup { content: content.hash(), ..setup };
//! let battle = Battle::new(setup, content.clone());
//! let chip = battle.content.chip(hand[0]);
//! ```
//!
//! See docs/design/content-pack.md for the content root and this API.
//!
//! The engine does no file IO: a loader outside it (nettai-content) reads a
//! content root (EXE6's is the committed content/exe6) into this model, and
//! tests build small content sets in code. Everything a battle reads is the
//! content's, the sprites' timing too: a game's assets (extracted from the
//! user's ROMs by `nettai-extract`) are only what a frontend draws and plays.
//!
//! Content has an identity, [`Content::hash`], which a round's setup
//! carries (`RoundSetup::content`) so that netplay peers can check they
//! run the same content. The content itself is not part of a snapshot or
//! of the state digest.
//!
//! What the content defines is by handle: each key interns to a dense
//! handle at load ([`Defs`]). The engine has no navi, form or other
//! content by the original's numbers (docs/design/content-model-v2.md
//! §3.2, §12): compat's numbers are exe6-compat's.

mod background_pool;
mod chips;
mod custom;
mod defs;
mod flags;
mod identity;
pub(crate) mod names;
mod navis;
mod reader;
mod roles;
mod rules;
mod scripts;
pub(crate) mod sections;
mod sprites;
mod stages;
pub mod strings;
mod views;
#[cfg(any(test, feature = "test-content"))]
pub mod testing;

pub use background_pool::{BackgroundPool, pool_key};
pub use chips::*;
pub use custom::*;
pub use defs::*;
pub use identity::{ActorBody, BodyPart, FieldLook, IceSize, Identity, IdentityClass, IdentityOwner, OverlayHooks, Parts};
pub use navis::*;
pub use roles::*;
pub use rules::*;
pub use scripts::*;
pub use sprites::*;
pub use stages::*;
pub use views::*;

use nettai_content_api::{ChipHandle, ContentSeries, ContentVersion, FormHandle, NaviHandle, StageHandle, WeaponHandle};
use serde::{Deserialize, Serialize};

/// A definition's value that only what shows reads (the custom screen's
/// layer, a frontend), outside the simulation: out of the content's hash,
/// so that what it is made from (the strings it is counted from) can change
/// and the content stays the same content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Shown<T>(pub T);

impl<T> std::hash::Hash for Shown<T> {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

impl<T> std::ops::Deref for Shown<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// An attack's primary element (a chip's element, a navi's or form's). In
/// a content file, an `Element` value (`Element.fire`: the byte it is,
/// without secondary elements).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Element {
    #[default]
    Null = 0,
    Fire = 1,
    Aqua = 2,
    Elec = 3,
    Wood = 4,
}

impl Element {
    /// The element whose number is `n` (none past the wood).
    pub fn of_number(n: u8) -> Option<Element> {
        [Element::Null, Element::Fire, Element::Aqua, Element::Elec, Element::Wood].get(n as usize).copied()
    }
}

impl<'de> Deserialize<'de> for Element {
    /// An `Element` value's byte: a primary element of the five, without
    /// secondary elements.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Element, D::Error> {
        use serde::de::Error;
        match serde_json::Value::deserialize(d)? {
            serde_json::Value::Number(n) => n.as_u64().and_then(|n| u8::try_from(n).ok()).and_then(Element::of_number).ok_or_else(|| {
                D::Error::custom(format!("element byte {n}: an element here is one of the five (`Element.null`, `.fire`, `.aqua`, `.elec`, `.wood`), without secondary elements"))
            }),
            serde_json::Value::String(s) => Err(D::Error::custom(format!("{s:?} is a string: an element is an `Element` value (`Element.{s}`)"))),
            v => Err(D::Error::custom(format!("an element is an `Element` value (`Element.fire`), not {v}"))),
        }
    }
}

bitflags::bitflags! {
    /// Secondary-element bits: an attack's extra elements, or what a navi is
    /// weak to. In a content file, a set of names (`{ sword = true }`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct SecondaryElements: u8 {
        const BREAK = 0x10;
        const WIND = 0x20;
        const CURSOR = 0x40;
        const SWORD = 0x80;
        const _ = !0;
    }
}

impl SecondaryElements {
    /// The secondary elements of an element byte (`Object::element`): its
    /// high nibble (its low one is the primary element's number).
    pub const fn of_element_byte(byte: u8) -> SecondaryElements {
        SecondaryElements::from_bits_retain(byte & 0xF0)
    }

    pub(crate) const NAMES: &[(u32, &str)] = &[
        (Self::BREAK.bits() as u32, "break"),
        (Self::WIND.bits() as u32, "wind"),
        (Self::CURSOR.bits() as u32, "cursor"),
        (Self::SWORD.bits() as u32, "sword"),
    ];
}

flags::serde_flags!(SecondaryElements);

/// A panel relative to another, `dx` toward the facing side. In a
/// content file, `[dx, dy]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PanelOffset {
    pub dx: i8,
    pub dy: i8,
}

impl Serialize for PanelOffset {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        [self.dx, self.dy].serialize(s)
    }
}

impl<'de> Deserialize<'de> for PanelOffset {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<PanelOffset, D::Error> {
        let [dx, dy] = <[i8; 2]>::deserialize(d)?;
        Ok(PanelOffset { dx, dy })
    }
}

/// A test on a panel's flags word (`field::PanelFlags`): all of `require`
/// set and none of `forbid`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelCondition {
    #[serde(with = "flags::bits")]
    pub require: crate::field::PanelFlags,
    #[serde(with = "flags::bits")]
    pub forbid: crate::field::PanelFlags,
}

/// A hit region content defines (`new.region`): panels around the
/// anchor, or the whole field's panels that meet a condition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Region {
    Panels(Vec<PanelOffset>),
    Field(PanelCondition),
}

/// A banner asset: its handle over the banners the content names
/// (`AssetNames`; what number the game's graphics give it is the frontend's
/// to look up). The engine names
/// none itself: what the rules show it gets by role (`Roles::banner`) or
/// from a definition (a navi's win and lose banners, the banners that
/// hold).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BannerId(pub u16);

/// A background: its handle over the round's backgrounds, the game's own
/// (its asset table's: a stage's, the rules' link pick's) and then the
/// background pool's others ([`BackgroundPool`]: another game's). A round's
/// settings hold one; no tick reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BackgroundId(pub u16);

/// A mugshot asset: its handle over the mugshots the content names (a link
/// navi's face, a form's faces). Presentation only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MugshotId(pub u16);

/// The identity of a content set: a stable hash of all of it. What this
/// process keeps of a content it keeps by this (its runtimes, what a replay
/// played out to), and publishing tells by it whether the code changed. No
/// peer or replay names it: they go by the content's version
/// ([`Content::version`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ContentHash(pub u64);

impl std::fmt::Display for ContentHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// The module of a game's builds (`exe6:rules/builds`): what tools read
/// of them, as data (nettai-match's `build`), and its `groups`, which are
/// the game's versions (docs/design/versions.md §2.2).
pub const BUILDS_MODULE: &str = "rules/builds";

/// Everything the simulation reads besides its own state and code. See
/// the module docs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Content {
    /// Rules stated as Rust tables, which the rules' sections replace
    /// (a tool's decode of a ROM's, a test's content of a few modules);
    /// none: the rules state every rule (a game's content, and the
    /// engine's test content).
    pub base_rules: Option<Rules>,
    /// The game's tables (what its rules state, over the Rust tables),
    /// made by [`Content::define`]: what a battle reads
    /// (docs/design/rules-in-luau.md §2.3; a match plays one game,
    /// docs/design/content-model-v2.md §4.0). None until then, and for
    /// modules of no game that state none (a test's: no rules, no Rust
    /// tables): the engine has no game's rules of its own to give them. A
    /// game pack that states none doesn't load. Read by [`Content::rules`].
    pub rules: Option<Rules>,
    /// The assets the content names (`asset.sound("throw")`,
    /// `asset.sprite("bomb")`), whose places are their handles: made by
    /// [`Content::define`] (docs/design/content-model-v2.md §6.3). No asset
    /// is read: what number the game's assets give each is a frontend's
    /// (`nettai_content_api::AssetNumbers`).
    pub assets: nettai_content_api::AssetNames,
    /// The names the game defines, by kind (`PanelType.cracked`): what its
    /// value tables hold (made by [`Content::define`]).
    pub names: nettai_content_api::GameNames,
    /// The assets the content makes from files of its own, not its ROMs'
    /// (its `backgrounds.toml`'s, `music.toml`'s and `sprites.toml`'s, which
    /// also times a ROM's sprite otherwise): made by [`Content::define`], and
    /// added to the game's assets as they load (`nettai_content::custom`).
    /// Presentation, left out of the hash.
    pub custom_assets: nettai_content_api::CustomAssets,
    /// Each background's music (its `backgrounds.toml`'s): what a round
    /// drawn on it plays where the player picked none
    /// ([`Content::music_of_background`]). Made by [`Content::define`].
    /// Presentation, left out of the hash.
    pub background_music: nettai_content_api::BackgroundMusic,
    /// The game's backgrounds and music as its `backgrounds.toml` and
    /// `music.toml` state them (the loader reads them with its locales):
    /// what [`Content::define`] makes its backgrounds' names, its custom
    /// backgrounds and songs and its backgrounds' music of, its battle
    /// themes and the backgrounds its link battles pick and draw their
    /// stages on. Presentation, left out of the hash.
    pub presentation: nettai_content_api::Presentation,
    /// The pack's scripts (see `scripts`).
    pub scripts: Scripts,
    /// What the content defines: the registries and their handles, and the
    /// functions the scripts implement (see `defs`). Made from the rest by
    /// [`Content::define`].
    pub defs: Defs,
    /// The content's own language's strings (`strings`: a content root's
    /// `locales/`), which the define phase counts the chatbox's timing
    /// from; presentation besides, left out of the hash.
    pub strings: strings::Strings,
    /// Every background of the content's games, which a round may be drawn
    /// on whatever its game (the loader reads it from the content's
    /// locales): the handles past the game's own ([`BackgroundId`]).
    /// Presentation, left out of the hash (`background_pool`).
    pub background_pool: BackgroundPool,
    /// The content's hash once [`Content::hash`] has walked it: no part of
    /// the content (left out of its hash and its equality; a copy computes
    /// its own). [`Content::define`] and [`Content::rules_mut`] forget it;
    /// a caller that changes the content's fields itself after hashing it
    /// hashes a copy instead.
    pub hash_cache: HashCache,
}

/// A content's hash, kept once computed ([`Content::hash_cache`]).
#[derive(Debug, Default)]
pub struct HashCache(std::sync::OnceLock<ContentHash>);

impl HashCache {
    /// Forget the hash: the content changed.
    pub fn clear(&mut self) {
        self.0 = std::sync::OnceLock::new();
    }
}

impl Clone for HashCache {
    /// A copy computes its own (a copy is made to be changed).
    fn clone(&self) -> HashCache {
        HashCache::default()
    }
}

impl PartialEq for HashCache {
    fn eq(&self, _: &HashCache) -> bool {
        true
    }
}

impl Eq for HashCache {}

impl std::hash::Hash for HashCache {
    /// Nothing: the hash is of the content, not of itself.
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// docs/design/content-model-v2.md §4.0: a support pack defines nothing a
/// game has ([`nettai_content_api::GAME_LISTS`]: its makers take the game's
/// ids). (What a game has needs no check of its own: a module nothing
/// requires never runs, so it defines nothing.)
fn check_support(scripts: &Scripts, definitions: &nettai_content_api::Definitions) -> Result<(), nettai_content_api::ContentError> {
    use nettai_content_api::{ContentError, GAME_LISTS, PackKind, keys};
    for d in &definitions.defs {
        if !GAME_LISTS.iter().any(|(_, rs)| rs.contains(&d.registry)) {
            continue;
        }
        let Some(pack) = keys::root_of(&d.module) else { continue };
        if scripts.manifest(pack).is_some_and(|p| p.kind == PackKind::Support) {
            return Err(ContentError::new(format!(
                "{}.luau: {} {}: support pack {pack} defines nothing a game has (its makers take the game's ids)",
                keys::module_path(&d.module),
                d.registry,
                d.key
            )));
        }
    }
    Ok(())
}

impl Content {
    /// Run the define phase over the scripts and build the registries
    /// (docs/design/content-model-v2.md §7.3). A battle needs defined
    /// content; loaders call this once the data and scripts are in.
    pub fn define(&mut self) -> Result<(), nettai_content_api::ContentError> {
        self.hash_cache.clear();
        if self.scripts.modules.is_empty() && self.scripts.packs.is_empty() {
            let definitions = Default::default();
            sections::build(self, &definitions)?;
            self.defs = Defs::build(self, definitions)?;
            return Ok(());
        }
        self.scripts.check_packs().map_err(nettai_content_api::ContentError::new)?;
        if let [_, _, ..] = self.scripts.games()[..] {
            return Err(nettai_content_api::ContentError::new(format!(
                "content holds one game, and these are {} (docs/design/content-model-v2.md §4.0: a match plays one game)",
                self.scripts.games().join(" and ")
            )));
        }
        // (The game's builds, whose groups are its versions.)
        let mut builds: Vec<String> = self.scripts.games().iter().map(|g| format!("{g}{}{BUILDS_MODULE}", nettai_content_api::keys::SEPARATOR)).collect();
        if builds.is_empty() {
            // (Content without packs: a game of no name, its modules' own.)
            builds = self.scripts.modules.keys().filter(|m| nettai_content_api::keys::local(m) == BUILDS_MODULE).cloned().collect();
        }
        let nettai_luau::DefinePhase { definitions, compiled, assets, mut recipes, names, module_data } =
            nettai_luau::define(&self.scripts.pack_to_define().with_data_of(builds.clone()), nettai_luau::Options::default())?;
        self.scripts.recipe = self.scripts.games().first().and_then(|g| recipes.remove(g));
        // The assets the modules name.
        self.assets = assets.names;
        self.present();
        // What the load read is the content's modules from here on (those
        // it read from the packs' folders with those held in memory).
        for (name, source) in compiled.sources() {
            if !self.scripts.modules.contains_key(name) {
                self.scripts.modules.insert(name.to_string(), source.to_string());
            }
        }
        self.scripts.compiled = CompiledModules(compiled);
        check_support(&self.scripts, &definitions)?;
        // The rule sections into the rules' typed tables.
        sections::build(self, &definitions)?;
        // (The definitions name chip families and panel types: the game's,
        // its rules'.)
        let families = self.rules.as_ref().map(|r| r.chip_families.clone()).unwrap_or_default();
        let panel_types = self.rules.as_ref().map(|r| r.panels.names.clone()).unwrap_or_default();
        let side_stats = self.rules.as_ref().map(|r| r.side_stats.clone()).unwrap_or_default();
        self.defs = rules::reading_side_stats(&side_stats, || {
            crate::field::reading_panel_types(&panel_types, || chips::reading_families(&families, || Defs::build(self, definitions)))
        })?;
        // (The rules' references to definitions, which have their handles
        // now.)
        crate::field::reading_panel_types(&panel_types, || chips::reading_families(&families, || sections::link(self)))?;
        // (The forms' faces, keyed by the rules' emotions.)
        navis::check_faces(self)?;
        // The names the game defines: what the modules read of them is
        // the game's.
        let versions = builds
            .iter()
            .filter_map(|m| module_data.get(m))
            .flat_map(|d| match d.field("groups") {
                nettai_content_api::Data::List(groups) => groups.iter().filter_map(|g| g.field("id").str().map(str::to_string)).collect(),
                _ => Vec::new(),
            })
            .collect();
        self.names = names::game_names(self, versions);
        nettai_luau::check_names(&names, &self.names)?;
        self.check_background_music()?;
        self.count_strings();
        Ok(())
    }

    /// The game's backgrounds and music, as its presentation states them
    /// ([`Content::presentation`]): its backgrounds' names (those its
    /// `backgrounds.toml` names and its own in the background pool, each
    /// once, in byte order: their places are their handles), its custom
    /// backgrounds and songs, and each background's music.
    fn present(&mut self) {
        let p = &self.presentation;
        let game = self.game().to_string();
        let mut names: Vec<String> = p.backgrounds.iter().chain(&p.link_battle).chain(&p.stage_background).cloned().collect();
        names.extend(self.background_pool.iter().filter(|(g, _)| *g == game).map(|(_, n)| n.to_string()));
        names.sort();
        names.dedup();
        self.assets.backgrounds = names;
        self.custom_assets.backgrounds = p.custom_backgrounds.clone();
        self.custom_assets.sounds = p.songs.clone();
        self.custom_assets.sprites = p.sprites.clone();
        self.background_music = p.music.clone();
    }

    /// Each background's music is one of the game's battle themes (its
    /// `music.toml`'s `themes`): what a host plays in place of the battle's
    /// own music is a theme, a song of the content's own one it names there.
    fn check_background_music(&self) -> Result<(), nettai_content_api::ContentError> {
        if self.rules.is_none() {
            return Ok(());
        }
        for (background, sound) in &self.background_music.0 {
            if !self.battle_themes().contains(sound) {
                return Err(nettai_content_api::ContentError::new(format!(
                    "backgrounds.toml: background {background:?}: its music {sound:?} is none of music.toml's themes (a background's music is a battle theme)"
                )));
            }
        }
        Ok(())
    }

    /// What the battle reads of the content's own strings, into the
    /// records: the descriptions' lines, the no-running messages'
    /// characters per line and which of them move the speaker's mouth
    /// (`strings`).
    fn count_strings(&mut self) {
        let w = &self.strings;
        for d in &mut self.defs.chips {
            let description = w.chip(&d.key).and_then(|c| c.description.as_deref());
            d.record.description_lines = Shown(strings::description_lines(description));
        }
        for d in &mut self.defs.forms {
            let description = w.form(&d.key).and_then(|f| f.description.as_deref());
            d.record.description_lines = Shown(strings::description_lines(description));
        }
        // (Which characters move a speaker's mouth is the game's rule; a
        // content with no rules has no chatbox to show one.)
        let talks = self.rules.as_ref().map(|r| r.custom_screen.talking_characters.clone()).unwrap_or_default();
        for d in &mut self.defs.navis {
            let message = w.navi(&d.key).and_then(|n| n.run_message.as_deref()).unwrap_or("");
            let m = &mut d.record.run_message;
            let (counts, talking) =
                if message.is_empty() { (Vec::new(), [0; 3]) } else { (strings::message_counts(message), strings::talking(message, &talks)) };
            (m.counts, m.talking) = (Shown(counts), Shown(talking));
        }
    }

    /// The content, defined (see [`Content::define`]); panics on a content
    /// error.
    pub fn defined(mut self) -> Content {
        self.define().unwrap_or_else(|e| panic!("content error: {e}"));
        self
    }

    /// The content's identity (a stable hash of all of it). Computing it
    /// walks everything (tens of milliseconds for a game's), so the content
    /// keeps it once computed ([`Content::hash_cache`]): every battle made
    /// and every round set up asks for it.
    pub fn hash(&self) -> ContentHash {
        *self.hash_cache.0.get_or_init(|| ContentHash(crate::digest::stable_hash(self)))
    }

    /// A hash of what the content's definitions, assets and state layouts
    /// are numbered by. A battle's state and a match's bytes hold those
    /// numbers, so contents that differ here don't play together or play each
    /// other's replays, however alike their behavior: publishing says so where
    /// a version calls them compatible.
    pub fn numbering(&self) -> ContentHash {
        let d = &self.defs;
        let definitions: Vec<_> = d.definitions.defs.iter().map(|x| (x.registry, &x.key)).zip(&d.handles).collect();
        let kinds: Vec<_> = d.kinds.iter().map(|k| &k.key).collect();
        let actions: Vec<_> = d.actions.iter().map(|a| &a.key).collect();
        let weapons: Vec<_> = d.weapons.iter().map(|w| &w.key).collect();
        ContentHash(crate::digest::stable_hash(&((&self.assets, &self.names, definitions), (kinds, actions, weapons, &d.schemas))))
    }

    /// The content's version: its game's manifest's (0.0.0 for a game held in
    /// memory, a test's).
    pub fn version(&self) -> ContentVersion {
        self.scripts.packs.iter().find_map(|p| p.version).unwrap_or_default()
    }

    /// What of its version a peer's content or a replay's must share with it
    /// to play on it.
    pub fn series(&self) -> ContentSeries {
        self.version().series()
    }

    /// The game's tables. (Content that states no rules has none: nothing
    /// that runs a battle is made of it.)
    pub fn rules(&self) -> &Rules {
        self.rules.as_ref().expect("the content states its rules (rules, defined)")
    }

    /// The game's battle themes (its `music.toml`'s `themes`), by their
    /// songs' names, in the order a list shows them: songs a player may pick
    /// as a battle's music in place of its game's own. Presentation, which no
    /// battle reads: a host plays the pick in place of
    /// [`Content::battle_music`].
    pub fn battle_themes(&self) -> &[String] {
        &self.presentation.battle_themes
    }

    /// The music of the game's background `background` (its name in the
    /// game; [`Content::background_music`]'s): one of its battle themes, by
    /// its song's name. None where its `backgrounds.toml` states none.
    pub fn music_of_background(&self, background: &str) -> Option<&str> {
        self.background_music.0.get(background).map(String::as_str)
    }

    /// The background the game's link battle stages are drawn on (its
    /// `backgrounds.toml`'s `stage`): a round's where it states none and
    /// none is picked, and where its own isn't here. None: it names none.
    pub fn stage_background(&self) -> Option<BackgroundId> {
        let name = self.presentation.stage_background.as_deref()?;
        self.background_handle(self.game(), name)
    }

    /// The backgrounds a link battle picks one of at random (its
    /// `backgrounds.toml`'s `link_battle`: the original's table, one there
    /// twice twice as likely), by their handles.
    pub fn link_battle_backgrounds(&self) -> Vec<BackgroundId> {
        let game = self.game();
        self.presentation.link_battle.iter().filter_map(|n| self.background_handle(game, n)).collect()
    }

    /// The game's tables, to change (tests, which play a rule another way).
    pub fn rules_mut(&mut self) -> &mut Rules {
        self.hash_cache.clear();
        self.rules.as_mut().expect("the content states its rules (rules, defined)")
    }

    /// The game the content is: its game pack's id (`exe6`); "" for content
    /// without packs (a test's modules alone).
    pub fn game(&self) -> &str {
        self.scripts.packs.iter().find(|p| p.kind == nettai_content_api::PackKind::Game).map_or("", |p| p.id.as_str())
    }

    /// A chip's record.
    pub fn chip(&self, h: ChipHandle) -> &ChipData {
        &self.defs.chip(h).record
    }

    /// A patch card.




    /// What a chip's record names, by handle.
    pub fn chip_links(&self, h: ChipHandle) -> &ChipLinks {
        &self.defs.chip(h).links
    }

    /// The chip a zeroed chip field reads (`roles.chips.zeroed`: the chip
    /// the original's chip 0 is), if the game has one.
    pub fn zeroed_chip(&self) -> Option<ChipHandle> {
        self.defs.roles().try_chip(ChipRole::Zeroed)
    }

    /// The chip a chip field names: itself, or for none (a zeroed field)
    /// the game's zeroed chip, which is what the game reads.
    pub fn chip_or_zeroed(&self, h: Option<ChipHandle>) -> ChipHandle {
        h.unwrap_or_else(|| self.defs.roles().chip(ChipRole::Zeroed))
    }

    /// The record a chip field names (see [`Content::chip_or_zeroed`]).
    pub fn chip_field(&self, h: Option<ChipHandle>) -> &ChipData {
        self.chip(self.chip_or_zeroed(h))
    }

    /// A navi's data.
    pub fn navi(&self, h: NaviHandle) -> &NaviData {
        &self.defs.navi(h).record
    }

    /// The first navi that changes form (MegaMan), if the content has one
    /// (stand-in setups).
    pub fn form_changing_navi(&self) -> Option<NaviHandle> {
        self.defs.navis.iter().position(|n| n.record.changes_form()).map(|i| NaviHandle(i as u16))
    }

    /// The navi with this key (setups by name, tools and tests).
    pub fn navi_by_key(&self, key: &str) -> NaviHandle {
        self.defs.navi_by_key(key).unwrap_or_else(|| panic!("navi {key:?} is not in the content"))
    }

    /// One of MegaMan's forms.
    pub fn form(&self, h: FormHandle) -> &FormData {
        &self.defs.form(h).record
    }

    /// The form with this key (setups by name, tools and tests).
    pub fn form_by_key(&self, key: &str) -> FormHandle {
        self.defs.form_by_key(key).unwrap_or_else(|| panic!("form {key:?} is not in the content"))
    }

    /// The game's base form: what its navis are in before they change form
    /// (a link navi always).
    pub fn base_form(&self) -> FormHandle {
        self.defs.base_form.unwrap_or_else(|| panic!("the content has no base form"))
    }

    /// The base form of navi `navi`: the game's.
    pub fn base_form_for(&self, _navi: NaviHandle) -> FormHandle {
        self.base_form()
    }

    /// The identity of a navi in a form: the form's, or in the base form
    /// (which has none of its own) the navi's.
    pub fn form_identity(&self, navi: NaviHandle, form: FormHandle) -> Option<nettai_content_api::IdentityHandle> {
        self.form(form).identity.or(self.navi(navi).identity)
    }

    /// The battle sprite of a navi in a form (`sub_800FC9E`): its form's
    /// if it changes form, else its own.
    pub fn navi_sprite(&self, navi: NaviHandle, form: FormHandle) -> SpriteId {
        let n = self.navi(navi);
        if n.changes_form() { self.form(form).sprite } else { n.sprite }
    }

    /// A weapon.
    pub fn weapon(&self, h: WeaponHandle) -> &WeaponDef {
        self.defs.weapon(h)
    }

    /// The weapon with this key (setups by name, tools and tests).
    pub fn weapon_by_key(&self, key: &str) -> WeaponHandle {
        self.defs.weapon_by_key(key).unwrap_or_else(|| panic!("weapon {key:?} is not in the content"))
    }

    /// A status effect.
    pub fn status(&self, h: nettai_content_api::StatusHandle) -> StatusEffect {
        self.defs.statuses[h.index()].effect
    }


    /// A stage.
    pub fn stage(&self, h: StageHandle) -> &StageData {
        &self.defs.stage(h).record
    }

    /// The songs a battle of this content starts as its music, as a round
    /// starts (`Battle::mode_intro`): a link battle's (the roles'
    /// `link_battle`, and `link_battle_single` where the game has one) and
    /// each stage's own, in that order, each once. Not the result's (the
    /// winner's, the loser's), which stay the game's. A host that plays
    /// another song as the battle's music (a battle theme the player picked,
    /// [`Rules::battle_themes`]) plays it for these; the battle's cues are
    /// the same whatever it plays.
    pub fn battle_music(&self) -> Vec<crate::sound::SoundId> {
        let roles = self.defs.roles();
        let mut out = Vec::new();
        let link = [MusicRole::LinkBattle, MusicRole::LinkBattleSingle].into_iter().filter_map(|r| roles.try_music(r));
        for music in link.chain(self.defs.stages.iter().filter_map(|s| s.record.music)) {
            if !out.contains(&music) {
                out.push(music);
            }
        }
        out
    }

    /// The stage with this key (setups by name, tools and tests).
    pub fn stage_by_key(&self, key: &str) -> StageHandle {
        self.defs.stage_by_key(key).unwrap_or_else(|| panic!("stage {key:?} is not in the content"))
    }

    /// An identity; what an object without one is taken for, for none.
    pub fn identity(&self, h: Option<nettai_content_api::IdentityHandle>) -> &Identity {
        match h {
            Some(h) => &self.defs.identities[h.index()],
            None => Identity::none(),
        }
    }

    /// The actor record of an identity (`sub_80182B4`).
    pub fn navi_record(&self, h: Option<nettai_content_api::IdentityHandle>) -> NaviRecord {
        self.identity(h).record
    }

    /// An identity's sprite attach point `index` (`sub_8018810`): a navi's;
    /// every point of a field object is (0, 7), which the caller handles.
    pub fn attach_point(&self, h: Option<nettai_content_api::IdentityHandle>, index: usize) -> AttachPoint {
        let id = self.identity(h);
        self.try_attach_point(h, index).unwrap_or_else(|| {
            panic!("identity {:?} has no attach point {index} (sub_8018810 reads another actor's table)", id.key)
        })
    }

    /// [`Content::attach_point`], none where the identity states none
    /// (presentation: what draws by one says so rather than stop).
    pub fn try_attach_point(&self, h: Option<nettai_content_api::IdentityHandle>, index: usize) -> Option<AttachPoint> {
        self.identity(h).attach_points.get(index).copied()
    }

    /// The identity with this key (tools and tests).
    pub fn identity_by_key(&self, key: &str) -> nettai_content_api::IdentityHandle {
        self.defs.identity_by_key(key).unwrap_or_else(|| panic!("identity {key:?} is not in the content"))
    }

    /// A one-shot effect's look.
    pub fn effect(&self, h: nettai_content_api::EffectHandle) -> EffectSprite {
        self.defs.effects[h.index()]
    }

    /// A hit spark's look.
    pub fn spark(&self, h: nettai_content_api::SparkHandle) -> EffectSprite {
        self.defs.sparks[h.index()]
    }

    /// A hit region.
    pub fn region(&self, h: nettai_content_api::RegionHandle) -> &Region {
        &self.defs.regions[h.index()]
    }

    /// The panels around its anchor a hit region covers; none for no
    /// region and for a whole-field one (which has no offsets: the
    /// original's shape lookup doesn't know them).
    pub fn region_offsets(&self, region: Option<nettai_content_api::RegionHandle>) -> &[PanelOffset] {
        match region.map(|h| self.region(h)) {
            Some(Region::Panels(p)) => p,
            _ => &[],
        }
    }

    /// A collision type's flag word for `alliance`'s side (`sub_801A00E`).
    pub fn collision_type(&self, h: nettai_content_api::CollisionHandle, alliance: u8) -> crate::collision::CollisionTypes {
        self.defs.collisions[h.index()].flags[alliance as usize & 1]
    }

    /// The Program Advances, in the order they are tried (each chip holds
    /// the recipes that make it).
    pub fn program_advances(&self) -> &[ProgramAdvance] {
        &self.defs.program_advances
    }

    /// A link navi's own chip (none for MegaMan).
    pub fn navi_chip(&self, navi: NaviHandle) -> Option<(ChipHandle, ChipCode)> {
        self.defs.navi(navi).own_chip
    }
}
