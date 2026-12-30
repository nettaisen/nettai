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
