//! Fight action encoding (20 joint actions: 5 directions × A × B).

use crate::spec;
use nettai_battle::input::Keys;

/// The directions of a fight action, by its index's quotient by 4: none,
/// up, down, toward the other side, away from it.
pub const DIRECTIONS: usize = 5;

/// The buttons fight action `action` holds (toward the other side is a
/// side's RIGHT and away its LEFT, for either side: each console shows its
/// own player on the left, and the engine reads LEFT as back and RIGHT as
/// forward). Out of range: none.
pub fn fight_buttons(action: i32) -> Keys {
    if !(0..spec::FIGHT_ACTIONS as i32).contains(&action) {
        return Keys::empty();
    }
    let a = action as u16;
    let dir = [Keys::empty(), Keys::UP, Keys::DOWN, Keys::RIGHT, Keys::LEFT][(a / 4) as usize];
    dir | if a & 2 != 0 { Keys::A } else { Keys::empty() } | if a & 1 != 0 { Keys::B } else { Keys::empty() }
}

/// The fight action holding `buttons` (directions other than one of the
/// five, and other buttons, left out).
pub fn fight_action(buttons: Keys) -> i32 {
    let dir = if buttons.contains(Keys::UP) {
        1
    } else if buttons.contains(Keys::DOWN) {
        2
    } else if buttons.contains(Keys::RIGHT) {
        3
    } else if buttons.contains(Keys::LEFT) {
        4
    } else {
        0
    };
    dir * 4 + if buttons.contains(Keys::A) { 2 } else { 0 } + if buttons.contains(Keys::B) { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fight_actions_are_directions_by_a_by_b() {
        for a in 0..spec::FIGHT_ACTIONS as i32 {
            let k = fight_buttons(a);
            assert_eq!(fight_action(k), a, "round-trip action {a}");
        }
        assert_eq!(fight_buttons(-1), Keys::empty());
        assert_eq!(fight_buttons(spec::FIGHT_ACTIONS as i32), Keys::empty());
    }
}
