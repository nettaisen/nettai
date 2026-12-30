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

/// `navi`'s charged move `place` from `at` on a MegaMan at each of `on`, twice over, on either side: each time it takes
/// off what it says, hit by hit, in units of the move's damage, `at_1` and `per_level`.
fn deals(navi: &str, place: u8, (at_1, per_level): (i32, i32), at: (u8, u8), on: &[((u8, u8), &[i32])]) {
    for side in 0..2 {
        for &(megaman_at, hits) in on {
            let mut b = against(navi, side, at, megaman_at);
            let d = damage(&b, side, at_1, per_level);
            let hits: Vec<_> = hits.iter().map(|n| n * d).collect();
            for time in ["first", "second"] {
                assert_eq!(charged(&mut b, side, place, 150), hits, "side {side}'s {navi} at {megaman_at:?}, the {time} time");
            }
        }
    }
}

/// The die comes down three columns ahead, over who stands right before him, and takes off its damage times its face,
/// from the panels around too.
#[test]
fn numberman_throws_a_die() {
    let mut faces = std::collections::BTreeSet::new();
    for side in 0..2 {
        for wait in 0..24 {
            let mut b = against("numberman", side, (2, 2), (5, if wait % 2 == 0 { 2 } else { 1 }));
            run(&mut b, wait);
            let d = damage(&b, side, 10, 10);
            let &[hit] = &charged(&mut b, side, 0, 150)[..] else { panic!("side {side}'s die hits once") };
            assert!(hit % d == 0 && (1..=6).contains(&(hit / d)), "side {side}'s die: {hit}");
            faces.insert(hit / d);
        }
    }
    assert!(faces.len() > 1, "the faces differ: {faces:?}");
    deals("numberman", 0, (10, 10), (3, 2), &[((4, 2), &[])]);
}

/// A ball rolls down each row.
#[test]
fn numberman_rolls_a_ball_on_each_row() {
    deals("numberman", 1, (20, 20), (2, 2), &[((5, 1), &[1]), ((5, 2), &[1]), ((5, 3), &[1])]);
}

/// The blade flies along his row, and hits as it is thrown at one near him too.
#[test]
fn metalman_throws_his_blade() {
    deals("metalman", 0, (20, 20), (2, 2), &[((4, 2), &[1]), ((6, 2), &[1]), ((5, 1), &[])]);
}

/// The fist hits the panel ahead.
#[test]
fn metalman_punches() {
    deals("metalman", 1, (90, 30), (3, 2), &[((4, 2), &[1]), ((5, 2), &[]), ((4, 1), &[])]);
}

/// The press runs out along his row, once a use, and pushes to the back.
#[test]
fn junkman_presses() {
    deals("junkman", 0, (60, 20), (3, 2), &[((4, 1), &[])]);
    for side in 0..2 {
        for megaman_at in [4, 5, 6] {
            let mut b = against("junkman", side, (3, 2), (megaman_at, 2));
            let d = damage(&b, side, 60, 20);
            assert_eq!(charged(&mut b, side, 0, 150), [d], "side {side}'s press at column {megaman_at}");
            let x = b.objects.get(b.player(1 - side as u8).unwrap()).panel.x;
            assert_eq!(if side == 0 { x } else { 7 - x }, 6, "side {side}'s press pushes");
        }
    }
}

/// Poltrgst does nothing with no obstacle to throw, and his junk is none.
#[test]
fn junkman_has_nothing_to_throw() {
    deals("junkman", 1, (60, 20), (2, 2), &[((5, 1), &[])]);
}

/// The shot comes down two and three columns ahead, over who stands right before him.
#[test]
fn aquaman_lobs_a_shot() {
    deals("aquaman", 0, (20, 20), (2, 2), &[((4, 2), &[1]), ((5, 2), &[1]), ((6, 2), &[]), ((5, 1), &[])]);
}

/// His water guns stand by turns on his own side's outer rows and among the other side's, on the middle row; no more
/// come up while one stands.
#[test]
fn aquaman_sets_water_guns_by_turns() {
    for side in 0..2 {
        for (row, first, second) in [(1, 3, 0), (2, 0, 3), (3, 3, 0)] {
            // (Off its row: his buster shoots as B goes down.)
            let mut b = against("aquaman", side, (2, if row == 2 { 1 } else { 2 }), (5, row));
            let d = damage(&b, side, 20, 10);
            for sprays in [first, second] {
                let full = hp(&b, 1 - side);
                charged(&mut b, side, 1, 60);
                charged(&mut b, side, 1, 640);
                assert_eq!(full - hp(&b, 1 - side), d * sprays, "side {side}'s water guns on row {row}");
            }
        }
    }
}

/// One of the towers rises under the other navi, wherever that stands.
#[test]
fn woodman_raises_towers() {
    deals("woodman", 0, (40, 20), (2, 2), &[((4, 1), &[1]), ((5, 2), &[1]), ((6, 2), &[1])]);
}

/// Three leaves go down his row.
#[test]
fn woodman_shoots_leaves() {
    deals("woodman", 1, (10, 10), (2, 2), &[((4, 2), &[1, 1, 1]), ((6, 2), &[1, 1, 1]), ((5, 1), &[])]);
}

/// A low mood worries MegaMan alone; Full Synchro is any navi's.
#[test]
fn only_megaman_worries() {
    use nettai_battle::kinds::player::emotion_name;
    for side in 0..2 {
        let mut b = against("roll", side, (2, 2), (5, 2));
        for (mood, hers, his) in [(30, "normal", "worried"), (0x80, "normal", "normal"), (0xFF, "full_synchro", "full_synchro")] {
            b.stats.iter_mut().for_each(|s| s.mood = mood);
            assert_eq!((emotion_name(&b, side as u8), emotion_name(&b, 1 - side as u8)), (hers, his), "a mood of {mood}");
        }
    }
}
