//! The band of the chips that dim the battle (docs/design/battle-deck.md, "The dimming band"): one sweeps it in over the
//! window from its user's side; a chip that cuts in on it takes the greater part of the band, behind a slanted edge, and
//! the one that waits, which attacks after it, has the rest. None of it holds the battle up: the telops are the
//! battle's, and this is how they are drawn.

use super::bands::{LEAVE, SWEEP, eased};
use nettai_frontend::deck::{Item, Kind};
use std::time::Duration;
use web_time::Instant;

/// The part of the window's width the newer of two chips has.
const NEWER: f32 = 0.64;
/// How far in from its side the mark of a cut-in taken is, of the width, before its telop comes.
const WEDGE: f32 = 0.15;
const WEDGE_IN: Duration = Duration::from_millis(120);
/// How long a chip's light is over it as it comes.
const FLASH: Duration = Duration::from_millis(150);

/// A side's chip.
#[derive(Clone, Copy, Debug)]
struct Up {
    item: Item,
    since: Instant,
    /// Its telop is up.
    named: bool,
    /// The part of the width it came to have.
    share: f32,
}

/// What the window keeps of it, by side: the player's, on the left, and the other's.
#[derive(Default)]
pub struct DimmingBand {
    sides: [Option<Up>; 2],
    /// The edge between them: from where, to where, and since when.
    edge: Option<(f32, f32, Instant)>,
    /// Since when each side's cut-in is taken, its telop to come.
    taken: [Option<Instant>; 2],
    /// Whose is the newer.
    newer: u8,
    gone: Option<Instant>,
}

/// A side's chip as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    pub item: Item,
    /// The light over it, 1 as it comes.
    pub flash: f32,
    /// The part of the width it came to have: what is written on it fits that, and stays as large when it is cut in on.
    pub share: f32,
}

/// The band as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub sides: [Option<Side>; 2],
    /// Where the edge between the sides is, of the width.
    pub edge: f32,
    pub newer: u8,
    /// How far in each side's mark of a cut-in taken is, of the width.
    pub wedges: [f32; 2],
    /// How far it is swept out again, the way the newer came in.
    pub gone: f32,
}

impl DimmingBand {
    /// The band to draw of the deck's `items` at `now`.
    pub fn follow(&mut self, items: &[Item], now: Instant, motion: bool) -> Option<Shown> {
        let of = |kind: Kind| items.iter().find(|i| i.kind == kind).copied();
        let telops = [0, 1].map(|k| of(Kind::Dimming(k)));
        let taken = [0, 1].map(|k| of(Kind::CutIn(k)).is_some());
        if telops.iter().all(Option::is_none) && taken == [false; 2] {
            if self.sides.iter().all(Option::is_none) {
                return None;
            }
            self.gone.get_or_insert(now);
        } else if self.gone.is_some() {
            *self = DimmingBand::default();
        }
        if self.gone.is_none() {
            self.turn(telops, taken, now, motion);
        }
        let gone = self.gone.map_or(0.0, |since| eased(since, LEAVE, now, motion));
        if gone >= 1.0 {
            *self = DimmingBand::default();
            return None;
        }
        let (from, to, since) = self.edge?;
        let sides = std::array::from_fn(|k| {
            let up = self.sides[k]?;
            Some(Side { item: up.item, flash: 1.0 - eased(up.since, FLASH, now, motion), share: up.share })
        });
        let wedges = self.taken.map(|since| since.map_or(0.0, |since| WEDGE * eased(since, WEDGE_IN, now, motion)));
        Some(Shown { sides, edge: from + (to - from) * eased(since, SWEEP, now, motion), newer: self.newer, wedges, gone })
    }

    /// The battle's telops are these now.
    fn turn(&mut self, telops: [Option<Item>; 2], taken: [bool; 2], now: Instant, motion: bool) {
        let alone = self.sides.iter().all(Option::is_none);
        let mut came = false;
        for (k, telop) in telops.iter().enumerate() {
            match (telop, &mut self.sides[k]) {
                (Some(item), Some(up)) if up.named && up.item.chip == item.chip => up.item = *item,
                (Some(item), side) => {
                    *side = Some(Up { item: *item, since: now, named: true, share: 1.0 });
                    self.newer = k as u8;
                    came = true;
                }
                (None, Some(up)) => {
                    up.named = false;
                    // (Nobody cuts in on it any more: it has no bar.)
                    up.item.value = 0;
                    up.item.on = false;
                }
                (None, None) => {}
            }
        }
        if came {
            let newer = match &self.sides[self.newer as usize ^ 1] {
                None => 1.0,
                // (EXE4's telops can both be up.)
                Some(up) if up.named => 0.5,
                Some(_) => NEWER,
            };
            if let Some(up) = &mut self.sides[self.newer as usize] {
                up.share = newer;
            }
            let to = if self.newer == 0 { newer } else { 1.0 - newer };
            let from = match self.edge {
                Some((from, to, since)) if !alone => from + (to - from) * eased(since, SWEEP, now, motion),
                _ => f32::from(self.newer),
            };
            // (From where its mark is, where that was further in.)
            let mark = if self.taken[self.newer as usize].is_some() { WEDGE } else { 0.0 };
            let from = if self.newer == 0 { from.max(mark) } else { from.min(1.0 - mark) };
            self.edge = Some((from, to, now));
        }
        for (since, taken) in self.taken.iter_mut().zip(taken) {
            *since = taken.then(|| since.unwrap_or(now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn telop(k: u8, value: i32) -> Item {
        Item { value, most: 58, on: true, ..Item::of(Kind::Dimming(k)) }
    }

    /// A chip sweeps in from its user's side, has the whole band, and leaves; with Reduce motion at once.
    #[test]
    fn a_chip_has_the_band() {
        for (k, whole) in [(0, 1.0), (1, 0.0)] {
            let start = Instant::now();
            let mut band = DimmingBand::default();
            assert_eq!(band.follow(&[], start, true), None);
            let first = band.follow(&[telop(k, 58)], start, true).unwrap();
            assert_eq!((first.edge, first.sides[k as usize].unwrap().flash), (1.0 - whole, 1.0));
            let half = band.follow(&[telop(k, 50)], start + SWEEP / 2, true).unwrap();
            assert!(half.edge > 0.0 && half.edge < 1.0);
            let there = band.follow(&[telop(k, 40)], start + SWEEP, true).unwrap();
            let side = there.sides[k as usize].unwrap();
            assert_eq!((there.edge, side.item.value, side.share, there.newer), (whole, 40, 1.0, k));
            let end = start + SWEEP * 4;
            assert_eq!(band.follow(&[], end, true).unwrap().gone, 0.0);
            assert!(band.follow(&[], end + LEAVE / 2, true).unwrap().gone > 0.5);
            assert_eq!(band.follow(&[], end + LEAVE, true), None);
            let mut still = DimmingBand::default();
            assert_eq!(still.follow(&[telop(k, 58)], start, false).unwrap().edge, whole);
            assert_eq!(still.follow(&[], start, false), None);
        }
    }

    /// A cut-in's mark comes in while the first telop ends; then the edge goes over from the mark, and the first chip
    /// waits. Cut in on again, it goes back, the new chip in the place of its user's first.
    #[test]
    fn cut_ins_go_back_and_forth() {
        let start = Instant::now();
        let mut band = DimmingBand::default();
        band.follow(&[telop(0, 58)], start, true);
        let mut at = start + SWEEP * 2;
        band.follow(&[telop(0, 20), Item::of(Kind::CutIn(1))], at, true);
        at += WEDGE_IN;
        let marked = band.follow(&[telop(0, 10), Item::of(Kind::CutIn(1))], at, true).unwrap();
        assert_eq!((marked.edge, marked.wedges), (1.0, [0.0, WEDGE]));
        // (Between the two telops nothing moves.)
        let between = band.follow(&[Item::of(Kind::CutIn(1))], at, true).unwrap();
        assert_eq!((between.edge, between.gone, between.sides[0].unwrap().item.on), (1.0, 0.0, false));
        let over = band.follow(&[telop(1, 58)], at, true).unwrap();
        assert_eq!((over.edge, over.wedges, over.newer), (1.0 - WEDGE, [0.0; 2], 1));
        assert!(!over.sides[0].unwrap().item.on && over.sides[1].unwrap().item.on);
        at += SWEEP;
        let there = band.follow(&[telop(1, 40), Item::of(Kind::CutIn(0))], at, true).unwrap();
        assert!((there.edge - (1.0 - NEWER)).abs() < 1e-6);
        // (What is written on the first stays as it came.)
        assert_eq!(there.sides.map(|s| s.unwrap().share), [1.0, NEWER]);
        let back = band.follow(&[telop(0, 58)], at + SWEEP, true).unwrap();
        assert_eq!((back.newer, back.sides[0].unwrap().flash, back.sides[0].unwrap().item.value), (0, 1.0, 58));
        assert!(!back.sides[1].unwrap().item.on && back.sides[0].unwrap().item.on);
        let back = band.follow(&[telop(0, 40)], at + SWEEP * 2, true).unwrap();
        assert!((back.edge - NEWER).abs() < 1e-6);
        // Another, after they left, starts anew.
        band.follow(&[], at + SWEEP * 3, true);
        let anew = band.follow(&[telop(1, 58)], at + SWEEP * 3, true).unwrap();
        assert_eq!((anew.edge, anew.sides[0]), (1.0, None));
    }
}
