//! The battle content: the content directory's packs ([`index`]: content/'s
//! game packs and the support packs they depend on), which define a game's
//! battle, name its assets and time its sprites. A game's assets themselves
//! (its graphics and sound) are extracted from its ROMs (`nettai_extract`).
//!
//! - Battle content: the Luau modules that define the chips, navis, forms,
//!   weapons, stages, rules and sprites' timing, and the code that runs
//!   them ([`index`]), loaded alone into the engine's
//!   `nettai_battle::Content` ([`load::load_battle`]); what a game's assets
//!   hold of it, for drawing and sound, is [`load::asset_numbers`].
//! - Custom assets: the backgrounds, sprites and songs a game makes from
//!   files of its own (a sprite by its module, a background by its
//!   `backgrounds.toml`, a song by its `music.toml`), added to its assets
//!   after its ROMs' ([`custom`]).
//! - Backgrounds and music: a game's `backgrounds.toml` and `music.toml`,
//!   each background's music, its battle themes and the backgrounds its
//!   link battles draw on ([`presentation`]); presentation, out of the
//!   content's hash.
//! - Display text: the content's `locales/<language>/*.toml`, by
//!   definition key; the own language's is the content's strings, which the
//!   battle counts the chatbox's timing from, the others a frontend's alone
//!   ([`locale`]).
//! - The library order: a game's `library.toml`, the order its library
//!   screens list its chips in by category, and its NaviCust programs' and
//!   patch cards' orders, which menus list things in ([`library`]).
//! - The look: a game's `look.toml`, the colors the app's menus are drawn
//!   in while it is selected and the pattern of their backdrop ([`look`]).
//! - Chip art: a game's `chip_art/`, HD pictures of its chips that the
//!   Legacy Collection has none of ([`chip_art`]).
//! - Portraits: a game's `portraits.toml`, which of the Legacy Collection's
//!   pictures is each navi's and form's ([`portraits`]).
//! - The remix recipe: a game's `remix.toml`, which of Rockman EXE 5 DS's
//!   instruments plays each part of its songs ([`remix`]).
//! - Bundles: a game's content as it is published, one deterministic tar
//!   named by its SHA-256 ([`bundle`]), and an app's store of them,
//!   unpacked ([`store`]; docs/design/content-deployment.md).
//!
//! What a check or a load found is said in a [`report::Report`].

#![forbid(unsafe_code)]

/// The content bundle format's version (`nettai-content`'s `Cargo.toml`): bundles are published and fetched by its line (`major.minor`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod bundle;
pub mod chip_art;
pub mod custom;
pub mod index;
pub mod library;
pub mod lint;
pub mod load;
pub mod locale;
pub mod look;
pub mod portraits;
pub mod presentation;
pub mod remix;
pub mod report;
pub mod store;
