//! What moves of the deck's pieces: how lit each is, how far a bar is on its way, how much of what fades shows. It is worked
//! out here, of the battle's time and what the pieces were, and the window draws the numbers it is given
//! (`DeckItem.moves`): it has no clock of its own for any of it. So what a deck shows is what the ticks before it make it,
//! and a replay paused, slowed, sought, looked at in a preview or made a video of has it as it was played.

use nettai_ui::{DeckItem, DeckKind, DeckMoves, DeckTurn};
use slint::SharedString;
use std::time::Duration;

/// How long what changes takes, as the app's own does (the theme's `quick`, `settle` and `set-piece`).
const QUICK: Duration = Duration::from_millis(110);
pub(super) const SETTLE: Duration = Duration::from_millis(200);
pub(super) const SET_PIECE: Duration = Duration::from_millis(480);

/// The time the deck is shown at, and whether things move; and whether something is still on its way then.
pub(super) struct At {
    pub now: Duration,
    pub motion: bool,
    pub moving: bool,
}

/// How something gets from what it was to what it is.
#[derive(Clone, Copy)]
pub(super) enum Ease {
    Linear,
    /// Off at once, and slower to its end.
    Out,
    /// Slow at both its ends.
    InOut,
}

/// A number on its way to what it is now, from wherever it was as that changed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Way {
    /// Where it started, where it goes, since when; none: it was never anywhere.
    of: Option<(f32, f32, Duration)>,
}

impl Way {
    /// Where it is, as it is to be `to`. The first time it is there.
    pub fn go(&mut self, to: f32, over: Duration, ease: Ease, at: &mut At) -> f32 {
        let Some((from, was, since)) = self.of.filter(|_| at.motion) else {
            self.of = Some((to, to, at.now));
            return to;
        };
        let t = (at.now.saturating_sub(since).as_secs_f32() / over.as_secs_f32()).min(1.0);
        let eased = match ease {
            Ease::Linear => t,
            Ease::Out => 1.0 - (1.0 - t).powi(2),
            Ease::InOut => t * t * (3.0 - 2.0 * t),
        };
        let here = if t < 1.0 { from + (was - from) * eased } else { was };
        if was != to {
            self.of = Some((here, to, at.now));
        }
        at.moving |= here != to;
        here
    }
}

/// A light that is 1 as what it is of changes, and goes out.
#[derive(Clone, Debug, Default)]
struct Light {
    of: Option<(SharedString, i32)>,
    since: Option<Duration>,
}

impl Light {
    /// How lit it is, `of` being what it is of now; `news`: it is lit by the first of them too.
    fn shine(&mut self, of: (SharedString, i32), news: bool, over: Duration, at: &mut At) -> f32 {
        if self.of.as_ref() != Some(&of) {
            let first = self.of.replace(of).is_none();
            if !first || news {
                self.since = Some(at.now);
            }
        }
        let Some(since) = self.since.filter(|_| at.motion) else { return 0.0 };
        let left = 1.0 - at.now.saturating_sub(since).as_secs_f32() / over.as_secs_f32();
        if left <= 0.0 {
            self.since = None;
            return 0.0;
        }
        at.moving = true;
        left
    }
}

/// A row's piece: what of it was where.
#[derive(Default)]
struct Piece {
    kind: Option<DeckKind>,
    light: Light,
    chosen: Way,
    filled: Way,
    hover: Way,
    held: Way,
    clear: Way,
    lift: Way,
    comes: Way,
    hp: Way,
    trail: Way,
    /// Whose HP a plate or a party's switch had last.
    member: Option<i32>,
    shown: Way,
    striped: Way,
    points: Way,
    quiet: Way,
    told: Way,
    /// The gauge's, as it had something last: how full, whether that was all, and whether it was the last turn's.
    kept: (f32, bool, bool),
    /// The turn, as it was said last, and before that.
    turn: Option<DeckTurn>,
    turn_was: DeckTurn,
}

/// The pieces, by their rows.
#[derive(Default)]
pub(super) struct Motion(Vec<Piece>);

/// What a turn's words are of: they change at once as its seconds go.
fn turn_of(turn: &DeckTurn) -> i32 {
    match turn {
        t if t.left > 0 => -t.left,
        t if t.last => if t.open || t.seconds > 0 { 1000 } else { 1001 },
        t => t.number,
    }
}

impl Motion {
    /// Says of each of `rows` how it is on its way. `members`: the party's member each plate is of, the left one's and the
    /// right one's.
    pub fn follow(&mut self, rows: &mut [DeckItem], members: [Option<u8>; 2], at: &mut At) {
        self.0.resize_with(rows.len(), Piece::default);
        for (item, piece) in rows.iter_mut().zip(&mut self.0) {
            if piece.kind != Some(item.kind) {
                *piece = Piece { kind: Some(item.kind), ..Piece::default() };
            }
            if item.kind != DeckKind::Nothing {
                let member = match item.kind {
                    DeckKind::Me => members[0].map(i32::from),
                    DeckKind::Foe => members[1].map(i32::from),
                    _ => Some(item.picked),
                };
                item.moves = piece.follow(item, member, at);
            }
            // (How many times it was told, or landed, is all this was for.)
            if matches!(item.kind, DeckKind::Telop | DeckKind::Chip) {
                item.value = 0;
            }
        }
    }
}

impl Piece {
    fn follow(&mut self, i: &DeckItem, member: Option<i32>, at: &mut At) -> DeckMoves {
        let on = |yes: bool| if yes { 1.0 } else { 0.0 };
        let card = matches!(i.kind, DeckKind::Chip | DeckKind::Blank) && !i.beside;
        let beside = matches!(i.kind, DeckKind::Button | DeckKind::FormTab) || i.kind == DeckKind::Chip && i.beside;
        let main = matches!(i.kind, DeckKind::Ok | DeckKind::Waiting | DeckKind::Custom | DeckKind::Next);
        // (Custom, lower than any button is.)
        let tab = i.height < 30.0;
        let picked = i.picked > 0;
        let holds = i.kind == DeckKind::FormTab && !i.text.is_empty();
        let lit = match i.kind {
            DeckKind::Waiting => false,
            _ => !i.dim,
        };
        let (chosen, filled) = match i.kind {
            _ if card => (picked || i.on, picked || i.on),
            _ if beside => (picked || i.on || holds, picked || holds),
            _ => (lit, lit),
        };
        let mut moves = DeckMoves {
            chosen: self.chosen.go(on(chosen), QUICK, Ease::Linear, at),
            filled: self.filled.go(on(filled), QUICK, Ease::Linear, at),
            hover: self.hover.go(on(i.over), QUICK, Ease::Linear, at),
            held: self.held.go(on(i.held), QUICK, Ease::Linear, at),
            clear: self.clear.go(on(!i.dim), QUICK, Ease::Linear, at),
            ..Default::default()
        };
        // What it is lit by: a chip picked, or landed from a shuffle (`value`); a button's switched on; each of the last
        // seconds, and Custom that can be pressed; what is set on a plate; a telop's chip; the gauge full; the turn.
        let none = SharedString::default;
        moves.lit = match i.kind {
            DeckKind::Blank => 0.0,
            _ if card => self.light.shine((none(), i.picked + 10 * i.value), false, SETTLE, at),
            _ if beside => self.light.shine((none(), i.picked + if i.on { 100 } else { 0 }), false, SETTLE, at),
            _ if main => {
                let last = (1..=10).contains(&i.seconds);
                let ready = i.kind == DeckKind::Custom && lit;
                self.light.shine((none(), i.value + i32::from(ready) + if last { i.seconds * 100 } else { 0 }), false, SETTLE, at)
            }
            DeckKind::Switch | DeckKind::ChargedMove => self.light.shine((none(), i.picked), false, SETTLE, at),
            // (One that was cut in on is just there as the band over it leaves.)
            DeckKind::Telop if i.dim => 0.0,
            DeckKind::Telop => self.light.shine((i.text.clone(), i.value), true, SET_PIECE, at),
            DeckKind::CounterHit => self.light.shine((none(), i.on.into()), true, SET_PIECE, at),
            DeckKind::Me | DeckKind::Foe => {
                let shine = self.light.shine((none(), i.fresh.into()), i.fresh, SET_PIECE, at);
                // (As it is set, not as it has been.)
                if i.fresh { shine } else { 0.0 }
            }
            _ => 0.0,
        };
        // (The pieces rise a little to the mouse or the focus, and go down as they are pressed. The hand's cards rise more, a
        // picked one stands up out of the hand, and one pressed doesn't go down: it is on its way up.)
        let still = matches!(i.kind, DeckKind::Menu | DeckKind::Mic | DeckKind::Buster);
        let rises = i.focus || i.over && !tab && !still && !matches!(i.kind, DeckKind::Switch | DeckKind::ChargedMove);
        let stands = if card && picked && !i.lies { 8.0 } else { 0.0 };
        let lift = if i.down && !(card && i.kind == DeckKind::Chip) && !still && i.kind != DeckKind::Direction {
            2.0
        } else {
            (if !rises { 0.0 } else if card && i.kind == DeckKind::Chip { -6.0 } else { -4.0 }) - stands
        };
        moves.lift = self.lift.go(lift, QUICK, Ease::Out, at);
        match i.kind {
            DeckKind::Custom => {
                // (It drops from the gauge.)
                if self.comes.of.is_none() {
                    self.comes.go(0.0, QUICK, Ease::Out, at);
                }
                moves.comes = self.comes.go(1.0, QUICK, Ease::Out, at);
            }
            DeckKind::Me | DeckKind::Foe | DeckKind::Switch => {
                // (Another member's HP is there at once: none was lost.)
                if std::mem::replace(&mut self.member, member) != member {
                    (self.hp, self.trail) = Default::default();
                }
                let left = if i.value > 0 && i.most > 0 { (i.value as f32 / i.most as f32).clamp(0.004, 1.0) } else { 0.0 };
                // (Both are off at once to where they go: HP that goes a little at a time, as a worn-out navi's, starts them
                // anew each time, and one slow to start would never get there.)
                moves.hp = self.hp.go(left, QUICK, Ease::Out, at);
                moves.trail = self.trail.go(left, 3 * SETTLE, Ease::Out, at);
            }
            DeckKind::Gauge => {
                let full = if i.most > 0 { (i.value as f32 / i.most as f32).clamp(0.0, 1.0) } else { 0.0 };
                let ready = full >= 1.0 && !i.last;
                // (What it had last, for as long as that takes to fade.)
                if full > 0.0 {
                    self.kept = (full, ready, i.last);
                }
                moves.shown = self.shown.go(on(full > 0.0), SETTLE, Ease::InOut, at);
                moves.striped = self.striped.go(on(self.kept.1), SETTLE, Ease::InOut, at);
                moves.points = self.points.go(on(i.on), SETTLE, Ease::InOut, at);
                moves.quiet = self.quiet.go(on(i.dim), SETTLE, Ease::InOut, at);
                moves.told = self.told.go(on(i.fresh), QUICK, Ease::Out, at);
                (moves.full, moves.last) = (self.kept.0, self.kept.2);
                let shine = self.light.shine((none(), ready.into()), false, SET_PIECE, at);
                moves.lit = if ready { shine } else { 0.0 };
            }
            DeckKind::Clock => {
                let turn = DeckTurn { number: i.value, left: i.turns_left, last: i.last, open: i.on || i.most == 0, seconds: i.seconds };
                let of = turn_of(&turn);
                // (The words before go before these come.)
                match self.turn.replace(turn.clone()) {
                    Some(was) if turn_of(&was) != of => self.turn_was = was,
                    _ => {}
                }
                moves.lit = self.light.shine((none(), of), false, 2 * SETTLE, at);
                moves.turn = if moves.lit > 0.5 { self.turn_was.clone() } else { turn };
            }
            _ => {}
        }
        moves
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> At {
        At { now: Duration::from_secs(1) + Duration::from_millis(ms), motion: true, moving: false }
    }

    /// A number is at once what it is first, goes to the next, and turns round from where it is.
    #[test]
    fn a_number_goes_its_way() {
        let mut way = Way::default();
        let mut go = |to: f32, ms: u64| {
            let mut at = at(ms);
            (way.go(to, QUICK, Ease::Linear, &mut at), at.moving)
        };
        assert_eq!(go(1.0, 0), (1.0, false));
        assert_eq!(go(0.0, 0), (1.0, true));
        let (half, moving) = go(0.0, 55);
        assert!((half - 0.5).abs() < 0.01 && moving);
        assert_eq!(go(1.0, 55).0, half);
        assert!((go(1.0, 110).0 - 0.75).abs() < 0.01);
        assert_eq!(go(1.0, 165), (1.0, false));
    }

    /// A telop's chip is lit as it comes and as another does; a card as it is picked, not as it is dealt.
    #[test]
    fn a_piece_is_lit_by_its_news() {
        let mut motion = Motion::default();
        let mut lit = |kind: DeckKind, text: &str, picked: i32, ms: u64| {
            let mut rows = [DeckItem { kind, text: text.into(), picked, ..Default::default() }];
            motion.follow(&mut rows, [None; 2], &mut at(ms));
            rows[0].moves.lit
        };
        assert_eq!(lit(DeckKind::Telop, "Cannon", 0, 0), 1.0);
        assert!((lit(DeckKind::Telop, "Cannon", 0, 240) - 0.5).abs() < 0.01);
        assert_eq!(lit(DeckKind::Telop, "Cannon", 0, 480), 0.0);
        assert_eq!(lit(DeckKind::Telop, "Sword", 0, 600), 1.0);
        assert_eq!(lit(DeckKind::Chip, "Sword", 0, 700), 0.0);
        let mut rows = [DeckItem { kind: DeckKind::Telop, text: "ProtoMan".into(), dim: true, ..Default::default() }];
        Motion::default().follow(&mut rows, [None; 2], &mut at(0));
        assert_eq!(rows[0].moves.lit, 0.0, "one that waits is no news");
        assert_eq!(lit(DeckKind::Chip, "Sword", 1, 700), 1.0);
    }

    /// A plate's or a switch's HP goes to what is left as its member loses some, and is another member's at once.
    #[test]
    fn another_members_hp_is_there_at_once() {
        for kind in [DeckKind::Me, DeckKind::Foe, DeckKind::Switch] {
            let mut motion = Motion::default();
            let mut bar = |picked: i32, value: i32, ms: u64| {
                let mut rows = [DeckItem { kind, picked: if kind == DeckKind::Switch { picked } else { 0 }, value, most: 100, ..Default::default() }];
                motion.follow(&mut rows, [Some(picked as u8); 2], &mut at(ms));
                (rows[0].moves.hp, rows[0].moves.trail)
            };
            assert_eq!(bar(1, 100, 0), (1.0, 1.0));
            assert_eq!(bar(0, 50, 100), (0.5, 0.5));
            assert_eq!(bar(0, 25, 200), (0.5, 0.5));
            let (hp, trail) = bar(0, 25, 255);
            assert!(0.25 < hp && hp < trail && trail < 0.5, "{hp} {trail}");
            assert_eq!(bar(1, 100, 260), (1.0, 1.0));
        }
    }

    /// The turn's words are the ones before until those are gone.
    #[test]
    fn a_turns_words_wait_for_the_last_ones() {
        let mut motion = Motion::default();
        let mut turn = |value: i32, ms: u64| {
            let mut rows = [DeckItem { kind: DeckKind::Clock, value, most: 60, ..Default::default() }];
            motion.follow(&mut rows, [None; 2], &mut at(ms));
            (rows[0].moves.turn.number, rows[0].moves.lit)
        };
        assert_eq!(turn(3, 0), (3, 0.0));
        assert_eq!(turn(4, 0), (3, 1.0));
        assert_eq!(turn(4, 150).0, 3);
        assert_eq!(turn(4, 250).0, 4);
        assert_eq!(turn(4, 400), (4, 0.0));
    }
}
