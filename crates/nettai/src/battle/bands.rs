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

/// How far something that began at `since` is, 0 to 1: fast, then settling.
pub(super) fn eased(since: Instant, over: Duration, now: Instant, motion: bool) -> f32 {
    if !motion {
        return 1.0;
    }
    let t = (now.saturating_duration_since(since).as_secs_f32() / over.as_secs_f32()).min(1.0);
    1.0 - (1.0 - t).powi(3)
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
    /// The judge's: how far its halves are in, to the middle; and how far the winner's is over the other's.
    pub halves: f32,
    pub push: f32,
}

struct Up {
    says: Announcement,
    since: Instant,
    ruled: Option<Instant>,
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
    /// The banners to draw, from the back, and the lit edges on their way, as `says` is announced at `now`.
    pub fn follow(&mut self, says: Option<Announcement>, now: Instant, motion: bool) -> (Vec<Band>, Vec<BandEdge>) {
        match (self.0.last_mut().filter(|up| up.gone.is_none()), says) {
            (Some(up), Some(says)) if same(up.says, says) => up.says = says,
            (up, None) => {
                if let Some(up) = up {
                    up.gone = Some(now);
                }
            }
            (_, Some(says)) => self.0.push(Up { says, since: now, ruled: None, gone: None }),
        }
        if let Some(up) = self.0.last_mut()
            && matches!(up.says, Announcement::Judge { ruled: true, .. })
        {
            up.ruled.get_or_insert(now);
        }
        // (What the last one is wholly over is gone, and what has swept out.)
        let come = |up: &Up| eased(up.since, SWEEP, now, motion);
        if let Some(over) = self.0.iter().rposition(|up| come(up) >= 1.0) {
            self.0.drain(..over);
        }
        self.0.retain(|up| up.gone.is_none_or(|gone| eased(gone, LEAVE, now, motion) < 1.0));

        let (mut bands, mut edges) = (Vec::<Band>::new(), Vec::new());
        for up in &self.0 {
            let end = up.says.ends_battle();
            let mut edge = |at: f32, right: bool, tone| edges.push(BandEdge { at, right, tone, end });
            let t = come(up);
            let gone = up.gone.map_or(0.0, |gone| eased(gone, LEAVE, now, motion));
            // (A result comes from its winner's side.)
            let right = tone(up.says) != BandTone::Theirs;
            let judge = matches!(up.says, Announcement::Judge { .. });
            // What was up is left where this one isn't yet.
            for under in &mut bands {
                let (from, to) = match (judge, right) {
                    (true, _) => (t / 2.0, 1.0 - t / 2.0),
                    (false, true) => (t, 1.0),
                    (false, false) => (0.0, 1.0 - t),
                };
                (under.from, under.to) = (under.from.max(from), under.to.min(to));
            }
            let mut band = Band { says: up.says, from: 0.0, to: 1.0, halves: 1.0, push: 0.0 };
            if judge {
                band.halves = t;
                if t < 1.0 {
                    edge(t / 2.0, true, BandTone::Mine);
                    edge(1.0 - t / 2.0, false, BandTone::Theirs);
                }
                if let (Some(ruled), Some(won)) = (up.ruled, judged(up.says)) {
                    band.push = eased(ruled, SWEEP, now, motion);
                    if band.push < 1.0 {
                        let out = band.push / 2.0;
                        edge(if won { 0.5 + out } else { 0.5 - out }, won, if won { BandTone::Mine } else { BandTone::Theirs });
                    }
                }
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

    /// The judge's halves close over what was up; the winner's goes over the other's, and the result over both from the
    /// winner's side, each banner showing only where the next isn't.
    #[test]
    fn the_judge_is_swept_by_the_winner() {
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
            assert_eq!((both.len(), edges.len()), (2, 2));
            assert_eq!((both[0].from, both[0].to), (both[1].halves / 2.0, 1.0 - both[1].halves / 2.0));
            at += SWEEP * 2;
            assert_eq!(bands.follow(of(JUDGE), at, true).0.len(), 1);
            bands.follow(of(RULED), at, true);
            let (pushed, edges) = bands.follow(of(RULED), at + SWEEP / 2, true);
            assert!(pushed[0].push > 0.5 && pushed[0].push < 1.0);
            assert_eq!((edges[0].right, edges[0].at > 0.5), (won, won));
            at += SWEEP * 2;
            assert_eq!(bands.follow(of(RULED), at, true).0[0].push, 1.0);
            let result = Some(Announcement::Result(if won { ResultWords::NaviWins } else { ResultWords::YouLose }));
            bands.follow(result, at, true);
            let (both, _) = bands.follow(result, at + SWEEP / 2, true);
            assert_eq!(both.len(), 2);
            let (under, over) = if won { (both[0].from, both[1].to) } else { (both[0].to, both[1].from) };
            assert_eq!(under, over);
            assert_eq!(bands.follow(result, at + SWEEP, true).0.len(), 1);
        }
    }

    /// On even damage nobody's half is over the other's.
    #[test]
    fn a_draw_pushes_nothing() {
        let start = Instant::now();
        let mut bands = Bands::default();
        let even = Some(Announcement::Judge { taken: [340, 340], rolls: false, ruled: true });
        bands.follow(even, start, true);
        assert_eq!(bands.follow(even, start + SWEEP * 2, true).0[0].push, 0.0);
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
