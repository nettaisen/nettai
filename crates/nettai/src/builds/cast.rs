//! A player as every large picture of them has them: their navi as it is worn (a form's art, a dark MegaMan's, else its
//! own), and their party's others behind it (EXE5's). A [`Cast`] is made of a build, of a battle or of what a replay was
//! played out to, each with the whole party, and [`Artist::draw`] is the one way it is drawn, whatever the place: a half of
//! the window before a match, a match's result, a build's overview, a replay's tile. A place added is a [`Place`] here.

use super::party;
use super::pictures::{DARK, DARK_MEGAMAN, game_face, gathered};
use super::portraits::{Portraits, Whose};
use crate::replays::Starts;
use nettai_battle::kinds::player::emotion_name;
use nettai_battle::{Battle, Content};
use nettai_content_api::keys::local;
use nettai_content_api::{FormHandle, NaviHandle};
use nettai_match::Side;
use nettai_match::build::Face;
use nettai_render::figures::{self, Shape, Spot};
use nettai_render::graphics::GameGraphics;
use nettai_render::pictures::{self, Image};
use std::sync::Arc;

/// Who a picture of a player is of.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cast {
    navi: NaviHandle,
    /// The face it has on (none: its own).
    face: Option<Face>,
    /// Its party's others, in order.
    partners: Vec<NaviHandle>,
}

impl Cast {
    /// A build's, that starts its round with `face`.
    pub fn of_side(content: &Content, side: &Side, face: Option<Face>) -> Cast {
        Cast { navi: side.navi(content), face, partners: party::navis(content, side) }
    }

    /// A navi that no build says more of.
    pub fn alone(navi: NaviHandle) -> Cast {
        Cast { navi, face: None, partners: Vec::new() }
    }

    /// Side `side`'s as it fights now: the navi on the field, the others behind it.
    pub fn of_battle(b: &Battle, side: usize) -> Cast {
        let stats = &b.stats[side];
        // (In a form its emotion is the form's plain one, but a dark MegaMan's.)
        let emotion = if emotion_name(b, side as u8) == DARK { DARK } else { "" };
        let face = b.content.navi(stats.navi).changes_form().then(|| Face::Form(stats.form, emotion.into(), false));
        Cast { navi: stats.navi, face, partners: Cast::others(b, side) }
    }

    /// The navis of side `side`'s party but the one on the field.
    pub fn others(b: &Battle, side: usize) -> Vec<NaviHandle> {
        let party = &b.party[side];
        party.members().iter().enumerate().filter(|&(m, _)| m != party.active as usize).map(|(_, s)| s.navi).collect()
    }

    /// One known by its keys in `content`: the navi, what it starts as, and its partners.
    pub fn of_keys(content: &Content, navi: &str, starts: Option<&Starts>, partners: &[String]) -> Cast {
        let face = starts.map(|s| Face::Form(content.form_by_key(&s.form), s.emotion.clone(), s.variant));
        Cast { navi: content.navi_by_key(navi), face, partners: partners.iter().map(|key| content.navi_by_key(key)).collect() }
    }
}

impl Cast {
    /// Whose art its navi is shown with.
    pub fn worn_by<'a>(&self, artist: &'a Artist) -> Whose<'a> {
        artist.worn(self.navi, self.face.as_ref())
    }
}

/// Where a cast is drawn.
#[derive(Clone, Copy)]
pub enum Place {
    /// Their half of the window before a match, the head at the spot, in shades of the color.
    Half(Spot, u32),
    /// A match's result, in shades of `tint`; `beside`: the partners are at the navi's side, not over it.
    Result { beside: bool, tint: u32 },
    /// A build's overview. (None where there is no art: it shows the game's faces smaller, [`Artist::own_together`].)
    Overview,
    /// A replay's tile, at its foot: a party as in a half, in shades of the color; one alone, their head.
    Tile(u32),
}

/// A navi's head before its party in a tile, which is wide and small.
const IN_TILE: Spot = ([0.5, 0.42], 0.46);

/// What a cast is drawn with: a game's portraits and its own faces.
#[derive(Clone)]
pub struct Artist {
    pub portraits: Arc<Portraits>,
    pub graphics: Arc<GameGraphics>,
    pub content: Arc<Content>,
}

impl Artist {
    fn navi(&self, navi: NaviHandle) -> Whose<'_> {
        Whose::Navi(local(&self.content.defs.navi(navi).key))
    }

    fn form(&self, form: FormHandle) -> Whose<'_> {
        Whose::Form(local(&self.content.defs.form(form).key))
    }

    /// Whose art is shown of a navi with `face` on: its form's, where that has some; a dark MegaMan's; else the navi's.
    pub fn worn(&self, navi: NaviHandle, face: Option<&Face>) -> Whose<'_> {
        let Some(Face::Form(form, emotion, _)) = face else { return self.navi(navi) };
        let form = self.form(*form);
        if self.portraits.has(form) {
            form
        } else if emotion == DARK && self.portraits.has(DARK_MEGAMAN) {
            DARK_MEGAMAN
        } else {
            self.navi(navi)
        }
    }

    /// `cast` in `place`, `width` by `height` pixels, looking right: the collection's art where it is shown (`redrawn`)
    /// and has the navi, else the game's own faces. None: there is neither.
    pub fn draw(&self, cast: &Cast, redrawn: bool, place: Place, width: u32, height: u32) -> Option<Image> {
        let art = if redrawn { self.art(cast, place, width, height) } else { None };
        art.or_else(|| match place {
            Place::Half(spot, tint) => self.faces(cast, spot, tint, width, height),
            Place::Result { tint, .. } => self.faces(cast, figures::HALF, tint, width, height),
            Place::Overview => None,
            Place::Tile(_) => self.own_together(cast).or_else(|| self.own(cast)),
        })
    }

    fn art(&self, cast: &Cast, place: Place, width: u32, height: u32) -> Option<Image> {
        let portraits = &self.portraits;
        let worn = self.worn(cast.navi, cast.face.as_ref());
        let front = if let Whose::Form(key) = worn { Whose::MemberForm(key) } else { worn };
        let behind: Vec<Whose> = cast.partners.iter().map(|&n| self.navi(n)).collect();
        let shape = Shape { width, height, ..Shape::default() };
        match place {
            Place::Half(spot, tint) => portraits.half(front, &behind, spot, tint, width, height).or_else(|| {
                // (A picture with a ground of its own is kept clear of the names over the half's outer side.)
                let clear = if width > height { 0.6 } else { 0.8 };
                Some(figures::beside(&portraits.large(worn, Shape { width: (width as f32 * clear) as u32, ..shape })?, tint, width))
            }),
            // (A form alone is on its own color, as on the banners.)
            Place::Result { .. } if behind.is_empty() && matches!(worn, Whose::Form(_)) => portraits.large(worn, shape),
            Place::Result { beside, tint } => portraits.party(front, &behind, beside, Some(tint), width, height).or_else(|| portraits.large(worn, shape)),
            Place::Overview => portraits.sheet(front, &behind, width, height).or_else(|| portraits.large(worn, shape)),
            Place::Tile(tint) => {
                // (Alone, a tile has room for the head.)
                let together = if behind.is_empty() { None } else { portraits.half(front, &behind, IN_TILE, tint, width, height) };
                let head = match worn {
                    Whose::Form(key) => Whose::Face(key),
                    Whose::Navi(key) => Whose::NaviFace(key),
                    other => other,
                };
                together.or_else(|| portraits.get(head, shape))
            }
        }
    }

    /// The game's own face of the navi as it is worn.
    fn own(&self, cast: &Cast) -> Option<Image> {
        let (view, content) = (self.graphics.view(), &self.content);
        let worn = match &cast.face {
            Some(Face::Form(form, emotion, variant)) => pictures::face(&view, content, *form, emotion, *variant).or_else(|| pictures::form_face(&view, content, *form)),
            Some(Face::Navi(navi)) => game_face(&view, content, *navi),
            None => None,
        };
        worn.or_else(|| game_face(&view, content, cast.navi))
    }

    fn partners(&self, cast: &Cast) -> Vec<Image> {
        cast.partners.iter().filter_map(|&n| game_face(&self.graphics.view(), &self.content, n)).collect()
    }

    fn faces(&self, cast: &Cast, spot: Spot, tint: u32, width: u32, height: u32) -> Option<Image> {
        Some(figures::faces(&self.own(cast)?, spot, &self.partners(cast).iter().collect::<Vec<_>>(), tint, width, height))
    }

    /// The game's own faces of a cast in one picture; none: it has no partners.
    pub fn own_together(&self, cast: &Cast) -> Option<Image> {
        gathered(&self.own(cast)?, &self.partners(cast))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In every place a cast's partners show, with the collection's art and with the game's own faces; the pictures go in
    /// the folder `NETTAI_CASTS` names, where it is set. Not run unless asked: it loads EXE5 from the player's files
    /// (`cargo test -p nettai --lib -- --ignored a_party_shows_in_every_place`).
    #[test]
    #[ignore]
    fn a_party_shows_in_every_place() {
        let loaded = nettai_frontend::game::load("exe5", &Default::default()).unwrap();
        let content = loaded.game.content.clone();
        let artist = Artist { portraits: Arc::new(Portraits::new(&loaded.game)), graphics: Arc::new(loaded.graphics.game_graphics()), content: content.clone() };
        let keys = |names: &[&str]| -> Vec<String> { names.iter().map(|n| nettai_match::ids::navi(&content, "exe5", n).map(|n| content.defs.navi(n).key.to_string()).unwrap()).collect() };
        let navis = keys(&["megaman", "protoman", "magnetman"]);
        let (alone, party) = (Cast::of_keys(&content, &navis[0], None, &[]), Cast::of_keys(&content, &navis[0], None, &navis[1..]));
        let places = [
            ("half", Place::Half(figures::HALF, 0xFF5D50), 700, 760),
            ("result", Place::Result { beside: true, tint: 0xFF5D50 }, 900, 760),
            ("overview", Place::Overview, 390, 1300),
            ("tile", Place::Tile(0xFF5D50), 208, 116),
        ];
        let art = artist.portraits.has(artist.navi(alone.navi));
        for (name, place, width, height) in places {
            for redrawn in [true, false] {
                let [one, all] = [&alone, &party].map(|cast| artist.draw(cast, redrawn, place, width, height));
                if matches!(place, Place::Overview) && !(redrawn && art) {
                    assert!(one.is_none() && all.is_none() && artist.own_together(&party).is_some());
                    continue;
                }
                let (one, all) = (one.unwrap(), all.unwrap());
                assert!(one.rgba != all.rgba, "{name}, redrawn {redrawn}: the partners don't show");
                let Some(out) = std::env::var_os("NETTAI_CASTS") else { continue };
                let file = std::fs::File::create(std::path::Path::new(&out).join(format!("{name}-{redrawn}.png"))).unwrap();
                let mut encoder = png::Encoder::new(file, all.width, all.height);
                encoder.set_color(png::ColorType::Rgba);
                encoder.write_header().unwrap().write_image_data(&all.rgba).unwrap();
            }
        }
    }
}
