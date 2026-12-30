//! The same for Roll, GutsMan, WindMan, SearchMan, FireMan and ThunderMan.

use super::*;

/// Her arrow flies the row; her barrier takes 10 HP of a hit for her.
#[test]
fn roll_charges_an_arrow_and_a_barrier() {
    for side in 0..2 {
        for (at, reached) in [((5, 2), true), ((4, 2), true), ((5, 1), false)] {
            let mut b = against("roll", side, (2, 2), at);
            let d = damage(&b, side, 10, 10);
            let expected: &[i32] = if reached { &[d] } else { &[] };
            assert_eq!(charged(&mut b, side, 0, 120), expected, "side {side}'s arrow at {at:?}");
        }
        let mut b = against("roll", side, (2, 2), (5, 2));
        assert_eq!(charged(&mut b, side, 1, 200), [0; 0], "side {side}'s barrier");
        let full = hp(&b, side);
        let mut shoot = [PlayerTick::default(); 2];
        shoot[1 - side] = PlayerTick::buttons(Keys::B);
        b.tick(&shoot, Default::default());
        run(&mut b, 40);
        assert_eq!(hp(&b, side), full, "side {side}'s barrier takes a shot");
    }
}

/// His hammer's quake drops a rock on the other navi wherever they stand; his fist flies the row and pushes back.
#[test]
fn gutsman_charges_a_hammer_and_a_fist() {
    for side in 0..2 {
        for at in [(5, 2), (5, 1)] {
            let mut b = against("gutsman", side, (2, 2), at);
            let d = damage(&b, side, 60, 10);
            assert_eq!(charged(&mut b, side, 0, 160), [d], "side {side}'s rock at {at:?}");
        }
        let mut b = against("gutsman", side, (2, 2), (4, 2));
        let d = damage(&b, side, 40, 20);
        assert_eq!(charged(&mut b, side, 1, 90), [d], "side {side}'s fist");
        let pushed = b.objects.get(b.player(1 - side as u8).unwrap()).panel.x;
        // (A panel, and on ice another.)
        assert!(if side == 0 { pushed > 4 } else { pushed < 3 }, "side {side}'s fist pushes back, to {pushed}");
        let mut b = against("gutsman", side, (2, 2), (5, 1));
        assert_eq!(charged(&mut b, side, 1, 90), [0; 0], "side {side}'s fist down another row");
    }
}

/// Six quick presses of B fire five shots, once; five don't.
#[test]
fn gutsman_fires_his_machine_gun() {
    for side in 0..2 {
        for (presses, shots) in [(6, 5), (5, 0)] {
            let mut b = against("gutsman", side, (3, 2), (4, 2));
            let d = damage(&b, side, 2, 2);
            let mut taken = Vec::new();
            for t in 0..presses * 4 {
                let mut held = [PlayerTick::default(); 2];
                held[side] = PlayerTick::buttons(if t % 4 < 2 { Keys::B } else { Keys::empty() });
                let before = hp(&b, 1 - side);
                b.tick(&held, Default::default());
                taken.push(before - hp(&b, 1 - side));
            }
            taken.extend(hits(&mut b, side, 200));
            assert_eq!(taken.iter().filter(|&&n| n == d).count(), shots, "side {side}, {presses} presses: {taken:?}");
        }
    }
}
