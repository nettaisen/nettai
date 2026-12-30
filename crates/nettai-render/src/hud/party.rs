//! A party battle's partners in the original's own picture (nettai's: the GBA has no party battle, and the DS shows its
//! party on its other screen): under the emotion window a smaller one for each partner, its HP under it as the HP under
//! an object is, and after the last a column with a light for each switch the round allows, dark once it is made. (Not beside the
//! emotion window: the "????" of a trap set and "COUNTER HIT!" are there. And no lower than it must be: a navi in the
//! back row has its chips' icons there.)
//!
//! With the sharp HUD the HP is in the numbers' font, as every other number is.
//!
//! A host asks for it ([`HudState::party`]) with what the battle doesn't hold: which member each of its two switches
//! names, and how many the rules allow. Without that nothing here is drawn, and the picture is the original's.

use super::{EMOTION_WINDOW_Y, HudState, MadeTiles, block};
use crate::compose::SpritePart;
use crate::numbers::{DIGITS as DIGIT_SET, Face, Fitted};
use crate::seat::Seat;
use crate::textlayer::{Rect, TextItem, TextSink};
use nettai_assets::{Palette, Tiles};
use nettai_battle::Battle;
use nettai_battle::content::Emotion;
use nettai_battle::setup::NaviStats;

/// What a host says of a side's party, for its HUD to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PartyTabs {
    /// The members the two switches name, left and right.
    pub members: [Option<u8>; 2],
    /// The member on its way in, whose window blinks white.
    pub coming: Option<u8>,
    /// The switches the round allows (none: without a limit).
    pub limit: Option<u8>,
}

/// The tiles a side's party makes in a frame: two windows, their HP, the lights.
pub(super) const TILES: usize = 5;

/// Where the first window is, from the HUD's left edge, and from one to the next.
const FIRST: i32 = 2;
const STEP: i32 = 25;
/// The windows' row, a row under the emotion window; their numbers', over their last two.
const WINDOWS_Y: i32 = EMOTION_WINDOW_Y + 17;
const NUMBERS_Y: i32 = WINDOWS_Y + 14;
/// The lights' column, and the most of them: the DS's panel has five.
const LIGHTS_WIDTH: usize = 9;
const MOST: usize = 5;
/// The window: its columns, and the row from which its right end slants, as the emotion window's does.
const WIDTH: usize = 24;
const SLANT: usize = 8;
/// The most columns of a face left out at its left, and those of it a window has inside its border.
const CROP: usize = 9;
const INSIDE: usize = WIDTH - 2;

const WHITE: u16 = 0x7FFF;
const DARK: u16 = rgb(33, 33, 41);
const DIM: u16 = rgb(165, 173, 189);

/// The digits of a partner's HP, 5 by 7, a row a byte (the original's are 8 wide: four don't fit under a window).
const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b11011, 0b11011, 0b11011, 0b11011, 0b11011, 0b01110],
    [0b00110, 0b01110, 0b00110, 0b00110, 0b00110, 0b00110, 0b01111],
    [0b01110, 0b11011, 0b00011, 0b00110, 0b01100, 0b11000, 0b11111],
    [0b11110, 0b00011, 0b00011, 0b01110, 0b00011, 0b00011, 0b11110],
    [0b00110, 0b01110, 0b11010, 0b11010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b11000, 0b11110, 0b00011, 0b00011, 0b11011, 0b01110],
    [0b01110, 0b11000, 0b11110, 0b11011, 0b11011, 0b11011, 0b01110],
    [0b11111, 0b11011, 0b00011, 0b00110, 0b00110, 0b01100, 0b01100],
    [0b01110, 0b11011, 0b11011, 0b01110, 0b11011, 0b11011, 0b01110],
    [0b01110, 0b11011, 0b11011, 0b11011, 0b01111, 0b00011, 0b01110],
];

const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    r >> 3 | g >> 3 << 5 | b >> 3 << 10
}

/// The lights' colors: the box's edge and inside (the HP box's), a light's top, middle and foot, and a dark one.
const LIGHTS: Palette = [
    0, WHITE, rgb(57, 82, 107), rgb(255, 247, 165), rgb(255, 206, 49), rgb(222, 140, 16), rgb(41, 66, 82), 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// A picture of whole tiles, a palette index a pixel.
struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Canvas {
        let (width, height) = (width.next_multiple_of(8), height.next_multiple_of(8));
        Canvas { width, height, pixels: vec![0; width * height] }
    }

    fn put(&mut self, x: usize, y: usize, c: u8) {
        if x < self.width && y < self.height {
            self.pixels[Canvas::at(self.width, x, y)] = c;
        }
    }

    /// Where a pixel is in tiles laid `width` across.
    fn at(width: usize, x: usize, y: usize) -> usize {
        (y / 8 * (width / 8) + x / 8) * Tiles::TILE + y % 8 * 8 + x % 8
    }

    /// The picture as a sprite with its top left at `x` and `y`, its tiles kept in `made`.
    fn part(self, made: &MadeTiles, palette: Palette, x: i32, y: i32) -> Option<SpritePart<'_>> {
        let (w, h) = (self.width as u8, self.height as u8);
        Some(block(made.make(Tiles { pixels: self.pixels })?, w, h, palette, x, y))
    }
}

/// Each color of `p` as `f` makes it of its red, green and blue.
fn recolor(p: Palette, f: impl Fn([u32; 3]) -> [u32; 3]) -> Palette {
    p.map(|c| {
        let [r, g, b] = f([0, 5, 10].map(|s| (c as u32) >> s & 31));
        (r | g << 5 | b << 10) as u16
    })
}

/// A partner's window: its face as far as it fits (`white`: white all over), in a border of the face's own; and the
/// color of its palette that is the white.
fn window(face: &Tiles, ground: Option<u8>, white: bool) -> (Canvas, usize) {
    let pixel = |x: usize, y: usize| face.pixels.get(Canvas::at(32, x, y)).copied().unwrap_or(0);
    let edge = pixel(20, 0);
    // (As far left as the face reaches: a link navi's may leave its window's ground at its right.)
    let last = (0..32).rev().find(|&x| ground.is_none_or(|g| (2..14).filter(|&y| pixel(x, y) != g).count() > 4)).unwrap_or(31);
    let crop = (last + 1).saturating_sub(INSIDE).min(CROP);
    let blank = if edge == 1 { 2 } else { 1 };
    let mut c = Canvas::new(WIDTH, 16);
    for y in 0..16usize {
        let right = WIDTH - 1 - y.saturating_sub(SLANT);
        for x in 0..=right {
            let border = x == 0 || x == right || y == 0 || y == 15;
            c.put(x, y, if border { edge } else if white { blank } else { pixel(crop + x, y) });
        }
    }
    (c, blank as usize)
}

/// `hp` in the small digits with their outline, and its width.
fn number(hp: u16) -> (Canvas, usize) {
    let text = hp.to_string();
    let width = 6 * text.len() + 1;
    let mut c = Canvas::new(width, 9);
    for ink in [false, true] {
        for (k, d) in text.bytes().enumerate() {
            for (y, row) in DIGITS[(d - b'0') as usize].iter().enumerate() {
                for x in (0..5).filter(|x| row >> (4 - x) & 1 != 0) {
                    let (x, y) = (6 * k + x + 1, y + 1);
                    if ink {
                        c.put(x, y, 1);
                    } else {
                        (y - 1..y + 2).for_each(|y| (x - 1..x + 2).for_each(|x| c.put(x, y, 2)));
                    }
                }
            }
        }
    }
    (c, width)
}

/// [`number`] with the sharp HUD: the numbers' font's digits in the small ones' places and as wide, with their outline,
/// their picture's top left at `x` and `y` (none: the text layer draws no numbers).
fn sharp_number(hp: u16, ink: u16, (x, y): (i32, i32), text: &TextSink) -> Option<TextItem> {
    if !text.draws_numbers() {
        return None;
    }
    let digits = hp.to_string();
    let rect = Rect::new(x, y, 6 * digits.len() as i32 + 1, 9);
    let glyphs = digits.chars().enumerate().map(|(k, c)| (c, [(6 * k + 1) as f32, 1.0, 5.0, 7.0])).collect();
    // (A digit's face is 6 of its cell's 8 pixels.)
    let across = 5.0 / 6.0;
    let set = DIGIT_SET.into();
    Some(TextItem::fitted(Fitted { glyphs, set, fill: vec![ink], rim: Some(DARK), shadow: None, face: Face::Digits, ids: Vec::new(), across }, rect))
}

/// The column of `limit` lights, `left` of them on, from its foot up (none: the round allows no switch).
fn lights(left: usize, limit: usize) -> Option<Canvas> {
    let (left, limit) = (left.min(MOST), limit.min(MOST));
    // (As tall as the windows; five are too many for that, two rows each and one between.)
    let (height, light) = match limit {
        0 => return None,
        1..=3 => (16, 3),
        4 => (16, 2),
        _ => (18, 2),
    };
    let mut c = Canvas::new(LIGHTS_WIDTH, height);
    for y in 0..height {
        for x in 0..LIGHTS_WIDTH {
            c.put(x, y, if x == 0 || x == LIGHTS_WIDTH - 1 || y == 0 || y == height - 1 { 1 } else { 2 });
        }
    }
    let top = (height - (limit * (light + 1) - 1)) / 2;
    for k in 0..limit {
        for y in 0..light {
            for x in 0..LIGHTS_WIDTH - 4 {
                let lit = if y == light - 1 { 5 } else if y == 0 || x == 0 { 3 } else { 4 };
                c.put(2 + x, top + k * (light + 1) + y, if k >= limit - left { lit } else { 6 });
            }
        }
    }
    Some(c)
}

/// Queue what `tabs` says of the party of `seat`'s side: its windows from `x` on, the HUD's left edge. What the text
/// layer draws of it is given back.
pub(super) fn draw<'a>(b: &Battle, graphics: &crate::graphics::Graphics<'a>, state: &HudState, made: &'a MadeTiles, tabs: &PartyTabs, (x, seat): (i32, Seat), text: &TextSink, out: &mut Vec<SpritePart<'a>>) -> Vec<TextItem> {
    let mut items = Vec::new();
    let side = seat.side as usize & 1;
    let party = &b.party[side];
    let left = tabs.limit.map(|l| l.saturating_sub(party.switches));
    // (While the emotion window blinks back to the navi before, the window that has that navi now has the one after.)
    let blinks = state.navi_face.before.filter(|_| state.navi_face.flash).zip(state.navi_face.navi);
    for (k, member) in tabs.members.into_iter().enumerate() {
        let Some((m, stats)) = member.and_then(|m| Some((m, party.member(m)?))) else { continue };
        let shown = blinks.filter(|(before, _)| *before == stats.navi).and_then(|(_, after)| party.member(party.member_of(after)?)).unwrap_or(stats);
        let at = x + FIRST + STEP * k as i32;
        let width = 6 * stats.hp.to_string().len() as i32 + 1;
        let place = (seat.x(at + WIDTH as i32 + 1 - width, width), NUMBERS_Y);
        let ink = if stats.hp == 0 { DIM } else { WHITE };
        match sharp_number(stats.hp, ink, place, text) {
            Some(item) => items.push(item),
            None => {
                let mut colors = [DARK; 16];
                (colors[0], colors[1]) = (0, ink);
                out.extend(number(stats.hp).0.part(made, colors, place.0, place.1));
            }
        }
        let Some((face, palette, ground)) = face_of(b, graphics, shown) else { continue };
        let white = tabs.coming == Some(m) && b.round.frames & 4 == 0;
        let (window, blank) = window(face, ground, white);
        let palette = if stats.hp == 0 {
            recolor(palette, |[r, g, b]| [(3 * r + 6 * g + b) * 6 / 100; 3])
        } else if white {
            std::array::from_fn(|c| if c == blank { WHITE } else { palette[c] })
        } else if left == Some(0) {
            recolor(palette, |c| c.map(|v| v * 45 / 100))
        } else {
            palette
        };
        out.extend(window.part(made, palette, seat.x(at, WIDTH as i32), WINDOWS_Y).map(|p| SpritePart { hflip: seat.mirrored(), ..p }));
    }
    if let Some(column) = tabs.limit.zip(left).and_then(|(limit, left)| lights(left as usize, limit as usize)) {
        let windows = tabs.members.iter().rposition(Option::is_some).map_or(0, |k| k as i32 + 1);
        out.extend(column.part(made, LIGHTS, seat.x(x + FIRST + STEP * windows + 1, LIGHTS_WIDTH as i32), WINDOWS_Y));
    }
    items
}

/// A member's face, its palette, and the color of its window's ground, where its window has one apart from the face.
fn face_of<'a>(b: &Battle, graphics: &crate::graphics::Graphics<'a>, stats: &NaviStats) -> Option<(&'a Tiles, Palette, Option<u8>)> {
    let mut problems = Default::default();
    if b.content.navi(stats.navi).changes_form() {
        let (tiles, palettes) = crate::lookups::form_face(graphics, &b.content, stats.form, Emotion::default(), false, &mut problems).1?;
        return Some((tiles, *palettes.first()?, None));
    }
    let (tiles, palettes, _) = crate::lookups::navi_face(graphics, &b.content, stats.navi, &mut problems)?;
    // (The box beside a link navi's face is of its ground alone.)
    let ground = graphics.bundle().hud.navi_box.pixels.get(Canvas::at(16, 2, 8)).copied();
    Some((tiles, *palettes.first()?, ground))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows((c, width): (Canvas, usize), height: usize) -> Vec<Vec<u8>> {
        (0..height).map(|y| (0..width).map(|x| c.pixels[Canvas::at(c.width, x, y)]).collect()).collect()
    }

    /// The lights that are on are the switches left, the column's lowest, up to the five a round can allow; none
    /// allowed, no column.
    #[test]
    fn a_light_a_switch_left() {
        for limit in 1..=MOST {
            for left in 0..=limit {
                let c = lights(left, limit).unwrap();
                let height = if limit == MOST { 18 } else { 16 };
                let column: Vec<u8> = rows((c, LIGHTS_WIDTH), height).iter().map(|row| row[4]).collect();
                // (A light's foot, or a dark one's; each apart from the next and from the frame.)
                let lit: Vec<bool> = (1..height).filter(|&y| column[y] == 2 && column[y - 1] > 2).map(|y| column[y - 1] == 5).collect();
                assert_eq!(lit, (0..limit).map(|k| k >= limit - left).collect::<Vec<_>>(), "{left} of {limit}");
                assert_eq!((column[1], column[height - 2]), (2, 2));
            }
        }
        assert!(lights(0, 0).is_none());
    }

    /// Every digit has its outline all round, within its number's width.
    #[test]
    fn a_number_is_outlined() {
        for hp in [0, 9, 1000, 2345, 6789] {
            let rows = rows(number(hp), 9);
            for (y, row) in rows.iter().enumerate() {
                for (x, _) in row.iter().enumerate().filter(|(_, c)| **c == 1) {
                    assert!((y - 1..y + 2).all(|y| (x - 1..x + 2).all(|x| rows[y][x] != 0)), "{hp} at {x}, {y}");
                }
            }
        }
    }
}
