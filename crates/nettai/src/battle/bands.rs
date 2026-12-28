//! What the deck's banners are drawn as, and the strip at the top, on their way (docs/design/battle-deck.md, "The
//! banners"): each sweeps in from a side and out again behind a lit edge, over the one before it. None of it holds
//! the battle up: a banner comes as the battle's does, and this is how it is drawn.

use nettai_battle::perspective::Announcement;
use nettai_frontend::deck::{Item, Kind};
use nettai_ui::{BandEdge, BandTone};
use std::time::Duration;
use web_time::Instant;

/// How long a sweep takes, and one that leaves (the theme's `settle` and `leave`).
pub(super) const SWEEP: Duration = Duration::from_millis(200);
pub(super) const LEAVE: Duration = Duration::from_millis(120);
/// How long a round's end takes to: it is far higher than a turn's, and has art on it.
const END_LEAVE: Duration = Duration::from_millis(260);

/// How far something that began at `since` is, 0 to 1: fast, then settling.
pub(super) fn eased(since: Instant, over: Duration, now: Instant, motion: bool) -> f32 {
    if !motion {
        return 1.0;
    }
    let t = (now.saturating_duration_since(since).as_secs_f32() / over.as_secs_f32()).min(1.0);
    1.0 - (1.0 - t).powi(3)
}

/// How far a banner that began to leave at `gone` is.
fn left(says: Announcement, gone: Instant, now: Instant, motion: bool) -> f32 {
    if !says.ends_battle() || !motion {
        return eased(gone, LEAVE, now, motion);
    }
    // (Slow at both its ends.)
    let t = (now.saturating_duration_since(gone).as_secs_f32() / END_LEAVE.as_secs_f32()).min(1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The strip at the top (the gauge and the turn on it): it sweeps out as a banner comes and in again after.
#[derive(Default)]
pub struct Strip {
    /// Whether it is hidden, and since when.
    hidden: Option<(bool, Instant)>,
    /// Its items as they were last there.
    was: Vec<Item>,
}

impl Strip {
    /// Leaves in `items` the strip's as they are drawn now (none once it is gone), and says the part of its width that
    /// shows.
    pub fn follow(&mut self, items: &mut Vec<Item>, now: Instant, motion: bool) -> (f32, f32) {
        let its = |i: &Item| matches!(i.kind, Kind::Gauge | Kind::Clock);
        let hidden = items.iter().any(|i| its(i) && i.hidden);
        let since = match self.hidden {
            Some((was, since)) if was == hidden => since,
            // (As the battle opens it is there, or not, at once.)
            None => now.checked_sub(SWEEP).unwrap_or(now),
            Some(_) => now,
        };
        self.hidden = Some((hidden, since));
        if !hidden {
            self.was = items.iter().filter(|i| its(i)).copied().collect();
            return (0.0, eased(since, SWEEP, now, motion));
        }
        let gone = eased(since, LEAVE, now, motion);
        items.retain(|i| !its(i));
        if gone < 1.0 {
            // (What it last said, not what it would say now.)
            items.extend(self.was.iter().copied());
        }
        (gone, 1.0)
    }
}

/// A banner as it is drawn: the part of the window's width that shows of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub says: Announcement,
    pub from: f32,
    pub to: f32,
    /// The judge's: how far its halves are in, to the middle; and how far the loser's is out again, or both on
    /// a draw, over the result.
    pub halves: f32,
    pub push: f32,
}

struct Up {
    says: Announcement,
    since: Instant,
    gone: Option<Instant>,
}

/// The banners up, the one before under the one that sweeps over it.
#[derive(Default)]
pub struct Bands(Vec<Up>);

/// The same banner, whatever its numbers are now.
fn same(a: Announcement, b: Announcement) -> bool {
    matches!((a, b), (Announcement::Judge { .. }, Announcement::Judge { .. })) || a == b
}

/// Whether the viewer's side won by the judge's numbers; none while they roll, or on a draw.
pub fn judged(says: Announcement) -> Option<bool> {
    match says {
        Announcement::Judge { taken: [mine, theirs], rolls: false, .. } if mine != theirs => Some(mine < theirs),
        _ => None,
    }
}

/// The color a banner is lit in.
pub fn tone(says: Announcement) -> BandTone {
    match says {
        Announcement::Round(_) | Announcement::Turn(_) => BandTone::Turn,
        Announcement::FinalTurn | Announcement::TimeUp => BandTone::Last,
        Announcement::Result(words) if words.won() => BandTone::Mine,
        Announcement::Result(_) => BandTone::Theirs,
        Announcement::Draw | Announcement::Judge { .. } => BandTone::Even,
    }
}

impl Bands {
    /// What the last banner up says.
    pub fn last(&self) -> Option<Announcement> {
        self.0.last().filter(|up| up.gone.is_none()).map(|up| up.says)
    }

    /// The banners to draw, from the back, and the lit edges on their way, as `says` is announced at `now`.
    pub fn follow(&mut self, says: Option<Announcement>, now: Instant, motion: bool) -> (Vec<Band>, Vec<BandEdge>) {
        match (self.0.last_mut().filter(|up| up.gone.is_none()), says) {
            (Some(up), Some(says)) if same(up.says, says) => up.says = says,
            (up, None) => {
                if let Some(up) = up {
                    up.gone = Some(now);
                }
            }
            (_, Some(says)) => self.0.push(Up { says, since: now, gone: None }),
        }
        // (What the last one is wholly over is gone, and what has swept out.)
        let come = |up: &Up| eased(up.since, SWEEP, now, motion);
        if let Some(over) = self.0.iter().rposition(|up| come(up) >= 1.0) {
            self.0.drain(..over);
        }
        self.0.retain(|up| up.gone.is_none_or(|gone| left(up.says, gone, now, motion) < 1.0));

        let (mut bands, mut edges) = (Vec::<Band>::new(), Vec::new());
        for up in &self.0 {
            let end = up.says.ends_battle();
            let mut edge = |at: f32, right: bool, tone| edges.push(BandEdge { at, right, tone, end });
            let t = come(up);
            let gone = up.gone.map_or(0.0, |gone| left(up.says, gone, now, motion));
            // (A result comes from its winner's side.)
            let right = tone(up.says) != BandTone::Theirs;
            let judge = matches!(up.says, Announcement::Judge { .. });
            // The result is under the judge at once, whose loser's half goes off it, or both on a draw.
            if let (Announcement::Result(_) | Announcement::Draw, Some(under)) = (up.says, bands.last_mut())
                && gone == 0.0
                && matches!(under.says, Announcement::Judge { .. })
            {
                under.push = t;
                let at = bands.len() - 1;
                bands.insert(at, Band { says: up.says, from: 0.0, to: 1.0, halves: 1.0, push: 0.0 });
                continue;
            }
            // What was up is left where this one isn't yet. (Under the judge, whose halves have slanted ends, all of it.)
            for under in bands.iter_mut().filter(|_| !judge) {
                let (from, to) = if right { (t, 1.0) } else { (0.0, 1.0 - t) };
                (under.from, under.to) = (under.from.max(from), under.to.min(to));
            }
            let mut band = Band { says: up.says, from: 0.0, to: 1.0, halves: 1.0, push: 0.0 };
            if judge {
                band.halves = t;
            } else {
                (band.from, band.to) = if right { (gone, t) } else { (1.0 - t, 1.0 - gone) };
                let at = match (gone > 0.0, right) {
                    (true, true) => gone,
                    (true, false) => 1.0 - gone,
                    (false, true) => t,
                    (false, false) => 1.0 - t,
                };
                if t < 1.0 || gone > 0.0 {
                    edge(at, right, tone(up.says));
                }
            }
            bands.push(band);
        }
        bands.retain(|band| band.from < band.to);
        (bands, edges)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_battle::perspective::ResultWords;

    const JUDGE: Announcement = Announcement::Judge { taken: [340, 520], rolls: false, ruled: false };
    const RULED: Announcement = Announcement::Judge { taken: [340, 520], rolls: false, ruled: true };

    /// A banner sweeps in from the left behind its edge, is whole, and sweeps out the same way; with Reduce motion it is
    /// there, and gone, at once.
    #[test]
    fn a_banner_sweeps_in_and_out() {
        let start = Instant::now();
        let mut bands = Bands::default();
        assert_eq!(bands.follow(None, start, true), (vec![], vec![]));
        let turn = Some(Announcement::Turn(3));
        bands.follow(turn, start, true);
        let (half, edges) = bands.follow(turn, start + SWEEP / 2, true);
        assert!(half[0].from == 0.0 && half[0].to > 0.5 && half[0].to < 1.0, "{half:?}");
        assert_eq!((edges.len(), edges[0].at, edges[0].right), (1, half[0].to, true));
        let (whole, edges) = bands.follow(turn, start + SWEEP, true);
        assert_eq!(((whole[0].from, whole[0].to), edges.len()), ((0.0, 1.0), 0));
        let end = start + SWEEP * 4;
        bands.follow(None, end, true);
        let (leaves, edges) = bands.follow(None, end + LEAVE / 2, true);
        assert!(leaves[0].from > 0.5 && leaves[0].to == 1.0 && edges.len() == 1, "{leaves:?}");
        assert_eq!(bands.follow(None, end + LEAVE, true), (vec![], vec![]));
        let mut still = Bands::default();
        let (whole, edges) = still.follow(turn, start, false);
        assert_eq!(((whole[0].from, whole[0].to), edges.len()), ((0.0, 1.0), 0));
        assert_eq!(still.follow(None, start, false), (vec![], vec![]));
    }

    /// A result leaves slower than a turn's banner, from its winner's side.
    #[test]
    fn a_result_takes_its_time_to_leave() {
        let start = Instant::now();
        let mut bands = Bands::default();
        let says = Announcement::Result(ResultWords::EnemyDeleted);
        bands.follow(Some(says), start, true);
        assert_eq!(bands.last(), Some(says));
        let end = start + SWEEP * 4;
        bands.follow(None, end, true);
        assert_eq!(bands.last(), None);
        let (leaves, _) = bands.follow(None, end + END_LEAVE / 2, true);
        assert!((leaves[0].from - 0.5).abs() < 0.01 && leaves[0].to == 1.0, "{leaves:?}");
        assert_eq!(bands.follow(None, end + END_LEAVE, true), (vec![], vec![]));
    }

    /// The judge's halves close over what was up and stay until the result, which is there under them as the loser's goes.
    #[test]
    fn the_loser_goes_as_the_result_comes() {
        for won in [true, false] {
            let of = |says| match says {
                Announcement::Judge { taken: [a, b], rolls, ruled } if !won => Some(Announcement::Judge { taken: [b, a], rolls, ruled }),
                says => Some(says),
            };
            let start = Instant::now();
            let mut bands = Bands::default();
            bands.follow(Some(Announcement::TimeUp), start, true);
            let mut at = start + SWEEP * 2;
            bands.follow(of(JUDGE), at, true);
            let (both, edges) = bands.follow(of(JUDGE), at + SWEEP / 2, true);
            assert_eq!((both.len(), edges.len()), (2, 0));
            assert!((both[0].from, both[0].to) == (0.0, 1.0) && both[1].halves > 0.5 && both[1].halves < 1.0);
            at += SWEEP * 2;
            assert_eq!(bands.follow(of(JUDGE), at, true).0.len(), 1);
            assert_eq!(bands.follow(of(RULED), at + SWEEP, true).0[0].push, 0.0);
            at += SWEEP * 2;
            let result = Some(Announcement::Result(if won { ResultWords::NaviWins } else { ResultWords::YouLose }));
            bands.follow(result, at, true);
            let (both, edges) = bands.follow(result, at + SWEEP / 2, true);
            assert_eq!((both.len(), edges.len(), Some(both[0].says)), (2, 0, result));
            assert_eq!((both[0].from, both[0].to), (0.0, 1.0));
            assert!(both[1].push > 0.5 && both[1].push < 1.0);
            assert_eq!(bands.follow(result, at + SWEEP, true).0.len(), 1);
        }
    }

    /// On even damage both halves go off the draw.
    #[test]
    fn both_go_as_a_draw_comes() {
        let start = Instant::now();
        let mut bands = Bands::default();
        bands.follow(Some(Announcement::Judge { taken: [340, 340], rolls: false, ruled: true }), start, true);
        let (at, draw) = (start + SWEEP * 2, Some(Announcement::Draw));
        bands.follow(draw, at, true);
        let (both, edges) = bands.follow(draw, at + SWEEP / 2, true);
        assert_eq!((both.len(), edges.len(), Some(both[0].says)), (2, 0, draw));
        assert!(both[1].push > 0.5 && both[1].push < 1.0);
        assert_eq!(bands.follow(draw, at + SWEEP, true).0.len(), 1);
    }

    /// The strip is there from the start, leaves saying what it said, and comes back with what it says then.
    #[test]
    fn the_strip_leaves_for_a_banner() {
        let clock = |value, hidden| vec![Item { value, hidden, ..Item::of(Kind::Clock) }];
        let start = Instant::now();
        let mut strip = Strip::default();
        let mut items = clock(2, false);
        assert_eq!(strip.follow(&mut items, start, true), (0.0, 1.0));
        items = clock(3, true);
        assert_eq!(strip.follow(&mut items, start, true), (0.0, 1.0));
        assert_eq!(items[0].value, 2);
        items = clock(3, true);
        strip.follow(&mut items, start + LEAVE, true);
        assert!(items.is_empty());
        items = clock(3, false);
        let back = start + SWEEP * 4;
        assert_eq!(strip.follow(&mut items, back, true), (0.0, 0.0));
        assert_eq!(items[0].value, 3);
        assert_eq!(strip.follow(&mut items, back + SWEEP, true), (0.0, 1.0));
    }
}
