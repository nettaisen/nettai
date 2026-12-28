//! The Legacy Collection's own pictures of a game's things, as its recipe states them: where each is, not the picture
//! (`nettai_extract::gallery` reads it). A chip's is with the chip (`ChipArt::redrawn`).

use crate::Redrawn;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectionPictures {
    /// The patch cards as they were printed, by the cards' numbers in the game.
    pub patch_cards: BTreeMap<u16, PrintedCard>,
    /// The groups of illustrations the content names pictures of (its `portraits.toml`), by the name it calls each: the
    /// hash of the name of its picture 000.
    pub illustrations: BTreeMap<String, u32>,
    /// The faces of the forms in the form list's window, by the version whose forms they are.
    pub form_faces: BTreeMap<String, FaceSheet>,
}

/// A card's picture, small and large.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrintedCard {
    pub small: Option<Arc<Redrawn>>,
    pub large: Option<Arc<Redrawn>>,
}

/// A sheet of bars with faces on them, in one of the collection's games' own archives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaceSheet {
    /// The archive's name (`exe6`, without its extension), and the file's path in it. The sheet is a square of BGRA at
    /// the file's end.
    pub archive: String,
    pub file: String,
    /// How wide the square is.
    pub width: u16,
    /// A face's width and height.
    pub size: [u16; 2],
    /// The bar's two colors under the faces, the darker first, in RGB.
    pub bar: [[u8; 3]; 2],
    /// Where each form's are, left and top, in the order the version lists the forms.
    pub faces: Vec<FacePlaces>,
}

/// Where a form's face is under the cursor, there once the form is used (in gray), and off the cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FacePlaces {
    pub chosen: [u16; 2],
    pub used: [u16; 2],
    pub other: [u16; 2],
}
