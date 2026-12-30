//! EXE4's other navis' charged moves (docs/design/exe4-navis.md §4.3), ProtoMan to WoodMan
//! (`first`: Roll to ThunderMan): each move by its buttons, on either side of the field, against a MegaMan who stands
//! where it reaches him or doesn't.

use nettai_battle::Battle;
use nettai_battle::input::{Keys, PlayerTick};

use super::fight;
use crate::testing::exe4_content;

mod first;

/// A fight of `navi`, side `side`, against MegaMan, both walked to where they stand, as the navi's side sees it (its
/// own columns 1 to 3).
fn against(navi: &str, side: usize, at: (u8, u8), megaman_at: (u8, u8)) -> Battle {
    let content = exe4_content();
    let mut m = crate::pick::live(&content, "exe4", 3, None).unwrap();
    m.sides[side].set_navi(&content, crate::ids::navi(&content, "exe4", navi).unwrap()).unwrap();
    let mut setup = m.round(&content, 7);
    setup.custom_screen_limit = Some(1);
    let mut b = Battle::new(setup, content);
    fight(&mut b);
    walk(&mut b, side, side, at);
    walk(&mut b, 1 - side, side, megaman_at);
    b
}

/// Walk `who`'s navi to `to`, as `seen` sees it, and stand.
fn walk(b: &mut Battle, who: usize, seen: usize, to: (u8, u8)) {
    let to = (if seen == 0 { to.0 } else { 7 - to.0 }, to.1);
    for t in 0..200 {
        let p = b.objects.get(b.player(who as u8).unwrap()).panel;
        let at = (p.x, p.y);
        let key = match () {
            // (Right is ahead, on either side.)
            _ if at.0 != to.0 => if (at.0 < to.0) == (who == 0) { Keys::RIGHT } else { Keys::LEFT },
            _ if at.1 < to.1 => Keys::DOWN,
            _ if at.1 > to.1 => Keys::UP,
            _ => {
                run(b, 12);
                return;
            }
        };
        let mut held = [PlayerTick::default(); 2];
        held[who] = PlayerTick::buttons(if t % 16 < 2 { key } else { Keys::empty() });
        b.tick(&held, Default::default());
    }
    panic!("side {who} never gets to {to:?}");
}

fn run(b: &mut Battle, ticks: u32) {
    for _ in 0..ticks {
        b.tick(&Default::default(), Default::default());
    }
}

fn hp(b: &Battle, side: usize) -> i32 {
    b.objects.get(b.player(side as u8).unwrap()).hp.into()
}

/// `side`'s charged move `place` (0 or 1), let go when it is charged to the tick, and what it takes off the other side
/// in the `ticks` after, hit by hit.
fn charged(b: &mut Battle, side: usize, place: u8, ticks: u32) -> Vec<i32> {
    let mut ask = [PlayerTick::default(); 2];
    ask[side].switch_to = Some(place);
    b.tick(&ask, Default::default());
    let weapon = b.stats[side].weapons.charge_shot.unwrap();
    let charge = b.content.weapon(weapon).charge_ticks[b.stats[side].charge as usize];
    let mut held = [PlayerTick::default(); 2];
    held[side] = PlayerTick::buttons(Keys::B);
    for _ in 0..charge + 2 {
        b.tick(&held, Default::default());
    }
    hits(b, side, ticks)
}

/// What comes off the side other than `side` in `ticks`, hit by hit.
fn hits(b: &mut Battle, side: usize, ticks: u32) -> Vec<i32> {
    let mut hits = Vec::new();
    let mut last = hp(b, 1 - side);
    for _ in 0..ticks {
        b.tick(&Default::default(), Default::default());
        let now = hp(b, 1 - side);
        if now != last {
            hits.push(last - now);
        }
        last = now;
    }
    hits
}

/// The damage `at_1` at Attack 1 and `per_level` more each level after comes to for `side`.
fn damage(b: &Battle, side: usize, at_1: i32, per_level: i32) -> i32 {
    at_1 + per_level * i32::from(b.stats[side].attack)
}

/// LongSwrd cuts the two panels ahead, WideSwrd the column.
#[test]
fn protoman_charges_two_swords() {
    for side in 0..2 {
        for (place, reached, missed) in [(0, [(4, 2), (4, 2)], (4, 1)), (1, [(4, 1), (4, 3)], (5, 2))] {
            for at in reached {
                let mut b = against("protoman", side, if place == 0 { (2, 2) } else { (3, 2) }, at);
                let d = damage(&b, side, 40, 20);
                assert_eq!(charged(&mut b, side, place, 60), [d], "side {side}'s sword {place} at {at:?}");
            }
            let mut b = against("protoman", side, (3, 2), missed);
            assert_eq!(charged(&mut b, side, place, 60), [0; 0], "side {side}'s sword {place} at {missed:?}");
        }
    }
}

/// B+Left guards for 60 ticks: a shot from ahead does nothing to him meanwhile.
#[test]
fn protoman_guards() {
    for side in 0..2 {
        let mut b = against("protoman", side, (2, 2), (5, 2));
        let shoot = PlayerTick::buttons(Keys::B);
        let mut held = [PlayerTick::default(); 2];
        held[side] = PlayerTick::buttons(Keys::LEFT | Keys::B);
        b.tick(&held, Default::default());
        let full = hp(&b, side);
        let mut shots = [PlayerTick::default(); 2];
        for t in 0..60 {
            shots[1 - side] = if t % 20 < 2 { shoot } else { PlayerTick::default() };
            b.tick(&shots, Default::default());
        }
        assert_eq!(hp(&b, side), full, "side {side} guards");
        for t in 0..60 {
            shots[1 - side] = if t % 20 < 2 { shoot } else { PlayerTick::default() };
            b.tick(&shots, Default::default());
        }
        assert!(hp(&b, side) < full, "side {side}'s guard ends");
    }
}
