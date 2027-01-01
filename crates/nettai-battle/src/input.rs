//! Player input as the engine consumes it.


bitflags::bitflags! {
    /// GBA buttons (KEYINPUT order).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Keys: u16 {
        const A = 1 << 0;
        const B = 1 << 1;
        const SELECT = 1 << 2;
        const START = 1 << 3;
        const RIGHT = 1 << 4;
        const LEFT = 1 << 5;
        const UP = 1 << 6;
        const DOWN = 1 << 7;
        const R = 1 << 8;
        const L = 1 << 9;
        /// The ten buttons.
        const BUTTONS = 0x3FF;
        /// Bits the game always sets in a live input word (it uses them to tell
        /// a real packet from an empty one); no button has them.
        const PRESENT = 0xFC00;
        const _ = !0;
    }
}

impl Keys {
    /// The button of KEYINPUT bit `bit` (0..=9).
    pub const fn of_bit(bit: usize) -> Keys {
        Keys::from_bits_retain(1 << bit)
    }
}

/// A key's bit by its name ("a", "b", "select", "start", "right", "left",
/// "up", "down", "r", "l"): what a script names keys by.
pub fn key_named(name: &str) -> Option<Keys> {
    Some(match name {
        "a" => Keys::A,
        "b" => Keys::B,
        "select" => Keys::SELECT,
        "start" => Keys::START,
        "right" => Keys::RIGHT,
        "left" => Keys::LEFT,
        "up" => Keys::UP,
        "down" => Keys::DOWN,
        "r" => Keys::R,
        "l" => Keys::L,
        _ => return None,
    })
}

/// Held/pressed/released for one player, updated from each tick's input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InputRecord {
    pub held: Keys,
    pub pressed: Keys,
    pub released: Keys,
}

impl InputRecord {
    /// Apply this tick's held buttons.
    pub fn update(&mut self, held: Keys) {
        let old = self.held;
        self.held = held;
        self.pressed = held - old;
        self.released = old - held;
    }
}

/// A player's joypad as menus read it (the game's `eJoypad`, updated once
/// per frame by `main_static_80003E4`): held and newly pressed buttons, and
/// the held buttons that auto-repeat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Joypad {
    pub held: Keys,
    /// Buttons down this frame and not the last.
    pub pressed: Keys,
    /// Held buttons that repeat this frame: on the second frame of a hold,
    /// then, from the 17th frame on, every fifth frame.
    pub repeat: Keys,
    /// Frames each button has been held, capped at `REPEAT_DELAY`.
    hold_frames: [u8; 10],
    /// The repeat beat: counts 0..=4, one step per frame (a console-wide
    /// counter; a held button repeats on the frames it reads 0).
    phase: u8,
}

impl Joypad {
    /// Frames of holding before a button starts repeating.
    pub const REPEAT_DELAY: u8 = 16;
    /// Frames between repeats.
    pub const REPEAT_PERIOD: u8 = 5;

    /// A joypad with nothing held whose first update runs at repeat beat
    /// `phase` (0..=4).
    pub fn new(phase: u8) -> Joypad {
        Joypad { phase: (phase + Self::REPEAT_PERIOD - 1) % Self::REPEAT_PERIOD, ..Joypad::default() }
    }

    /// The repeat beat of the latest update.
    pub fn phase(&self) -> u8 {
        self.phase
    }

    /// One frame with these buttons held.
    pub fn update(&mut self, keys: Keys) {
        let keys = keys & Keys::BUTTONS;
        self.phase = (self.phase + 1) % Self::REPEAT_PERIOD;
        let old = self.held;
        let mut repeat = keys & old;
        for (bit, frames) in self.hold_frames.iter_mut().enumerate() {
            let button = Keys::of_bit(bit);
            if !repeat.contains(button) {
                *frames = 0;
            } else if *frames >= Self::REPEAT_DELAY {
                if self.phase != 0 {
                    repeat.remove(button);
                }
            } else {
                *frames += 1;
                if *frames != 1 {
                    repeat.remove(button);
                }
            }
        }
        self.held = keys;
        self.pressed = keys - old;
        self.repeat = repeat;
    }
}

/// A decision a player takes on their custom screen, which the screen takes
/// on the tick it comes in while it chooses (docs/design/custom-screen-actions.md
/// §2). Where the cursor is, what it hovers and what only shows (R's
/// description, L's message, SELECT's hiding, the form list's own cursor) are
/// the player's own screen layer's (`custom::layer`), outside the
/// simulation: the screen takes these alone. Each is checked as A on its slot
/// was: one that can't be taken now plays the refusal, or (a slot of another
/// kind) does nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CustomScreenChoice {
    /// The chip in a slot (0-11: a dealt chip, a link navi's own, one the
    /// rules offer) picked.
    Pick(u8),
    /// The rules' button on a slot (0-11, either cell of a button two wide)
    /// pressed: its `pressed` runs.
    Press(u8),
    /// OK, with what is picked (nothing picked too).
    Ok,
    /// B: the last pick taken back, or what the rules take back with none
    /// (`custom.unchoose_form`), in the screen's order.
    TakeBack,
    /// An entry (0-4) of the rules' form list chosen (their
    /// `custom.choose_form`: EXE6's Cross).
    ChooseForm(u8),
    /// The pick in this place (0-4) taken back, the picks after it moving
    /// up a place, and what it carries with it (a button attached to it, a
    /// chip a button was traded for: back in its place where it goes with
    /// the picks left, else back to the hand); B on the last pick.
    Unpick(u8),
    /// The form the rules' list chose un-chosen (`custom.unchoose_form`),
    /// the picks kept: B with nothing picked, with picks too.
    Unchoose,
    /// The chip the rules' button on a slot (0-11, either cell) holds
    /// (`custom.hold_last_pick`) released: back as a pick in the place it
    /// left where it goes with the picks, else back to the hand.
    Release(u8),
}

impl CustomScreenChoice {
    /// How many numbers the choices take, none's 0 with them.
    pub const CODES: u32 = 50;

    /// The choice's number (none is 0), below [`CustomScreenChoice::CODES`].
    pub const fn code(self) -> u32 {
        match self {
            CustomScreenChoice::Pick(s) => 1 + (s as u32 % 12),
            CustomScreenChoice::Press(s) => 13 + (s as u32 % 12),
            CustomScreenChoice::Ok => 25,
            CustomScreenChoice::TakeBack => 26,
            CustomScreenChoice::ChooseForm(e) => 27 + (e as u32 % 5),
            CustomScreenChoice::Unpick(k) => 32 + (k as u32 % 5),
            CustomScreenChoice::Unchoose => 37,
            CustomScreenChoice::Release(s) => 38 + (s as u32 % 12),
        }
    }

    /// The choice a number names; none for 0 and the numbers no choice has.
    pub const fn from_code(code: u32) -> Option<CustomScreenChoice> {
        Some(match code {
            1..=12 => CustomScreenChoice::Pick(code as u8 - 1),
            13..=24 => CustomScreenChoice::Press(code as u8 - 13),
            25 => CustomScreenChoice::Ok,
            26 => CustomScreenChoice::TakeBack,
            27..=31 => CustomScreenChoice::ChooseForm(code as u8 - 27),
            32..=36 => CustomScreenChoice::Unpick(code as u8 - 32),
            37 => CustomScreenChoice::Unchoose,
            38..=49 => CustomScreenChoice::Release(code as u8 - 38),
            _ => return None,
        })
    }

    /// A choice by its name, as a script names it (nettai-tool's `--keys`):
    /// `pick3`, `press11`, `ok`, `take_back`, `form2`, `unpick1`,
    /// `unchoose`, `release8`.
    pub fn named(name: &str) -> Option<CustomScreenChoice> {
        let number = |prefix: &str, max: u8| name.strip_prefix(prefix).and_then(|n| n.parse::<u8>().ok()).filter(|&n| n <= max);
        match name {
            "ok" => Some(CustomScreenChoice::Ok),
            "take_back" => Some(CustomScreenChoice::TakeBack),
            "unchoose" => Some(CustomScreenChoice::Unchoose),
            _ => number("pick", 11)
                .map(CustomScreenChoice::Pick)
                .or_else(|| number("press", 11).map(CustomScreenChoice::Press))
                .or_else(|| number("form", 4).map(CustomScreenChoice::ChooseForm))
                .or_else(|| number("unpick", 4).map(CustomScreenChoice::Unpick))
                .or_else(|| number("release", 11).map(CustomScreenChoice::Release)),
        }
    }
}

const _: () = assert!(CustomScreenChoice::CODES <= 1 << 6);

/// What one player contributes to a tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PlayerTick {
    /// The buttons the player holds on this tick (`Keys::BUTTONS`), which
    /// the fight reads. Their custom screen takes their choices
    /// instead (`choice`); the fight's record still takes the buttons
    /// through it, so a button held across the screen's close isn't a new
    /// press.
    pub held: Keys,
    /// The member of their side's party the player asks to switch to on
    /// this tick, if any (0 is the side's own navi, 1 and 2 its partners:
    /// `Battle::party`). A request is input, as the buttons are: the DS's
    /// battle packet carries it beside the keys (its +7, the member + 1,
    /// 0x020370C8), and the side's input record keeps it (+8). A side
    /// without partners asks for one of its navi's charged shots, where he
    /// has two (0 his first, 1 his second, 2 his other switch, the rules' to
    /// say: `charge_switch`), and
    /// else its request does nothing.
    pub switch_to: Option<u8>,
    /// How loud the player's microphone heard them on this tick: 0 not at
    /// all, 1 to 3 louder and louder ([`PlayerTick::LOUDEST`]). The DS's
    /// battle packet carries a level, 0 to 255 (its +5: the average of its
    /// sampler's last loud burst, 0x0215F208 +0x3E, which its input record
    /// keeps at +9), but the one thing that reads it, its shout
    /// (0x022261A4), tells only these four apart. A game's rules may hear
    /// it (`mic_heard`). No microphone is listened to: the host has a
    /// button for it (`Player::blow` in nettai-frontend).
    pub mic: u8,
    /// What the player chose on their custom screen this tick, if anything
    /// ([`CustomScreenChoice`]): taken if the screen chooses as it comes in,
    /// else nothing.
    pub choice: Option<CustomScreenChoice>,
}

impl PlayerTick {
    /// A tick of these buttons alone.
    pub const fn buttons(held: Keys) -> PlayerTick {
        PlayerTick { held, switch_to: None, mic: 0, choice: None }
    }

    /// The tick with this choice besides.
    pub const fn with_choice(self, choice: Option<CustomScreenChoice>) -> PlayerTick {
        PlayerTick { choice, ..self }
    }

    /// The tick as one word, for the hosts that carry a tick as a number
    /// (netplay's wire, replays, a frontend's input), the same in each: the
    /// buttons in the low ten bits, from the lowest A, B, right, left, up,
    /// down (what a player holds most, which then takes one byte of LEB128),
    /// SELECT, START, R and L; the switch request in bits 10 and 11 (the member plus
    /// one, 0 none), the microphone's level in bits 12 and 13, and the screen's
    /// choice's number ([`CustomScreenChoice::code`], 0 none) in bits 14 to 19:
    /// 20 bits ([`PlayerTick::WORD_BITS`]).
    pub const fn word(self) -> u32 {
        let switch = match self.switch_to {
            Some(m) => (m as u32 & 3) + 1,
            None => 0,
        };
        let choice = match self.choice {
            Some(c) => c.code(),
            None => 0,
        };
        buttons_to_word(self.held) | (switch & 3) << 10 | (self.mic as u32 & 3) << 12 | (choice & 0x3F) << 14
    }

    /// The microphone's highest level.
    pub const LOUDEST: u8 = 3;

    /// The bits a word ([`PlayerTick::word`]) uses, from its lowest.
    pub const WORD_BITS: u32 = 20;

    /// The tick a word ([`PlayerTick::word`]) holds; a choice's number
    /// none has, and the bits past its 20, are ignored. (A word's switch
    /// field of 3 names member 2.)
    pub const fn from_word(word: u32) -> PlayerTick {
        let switch = (word >> 10) & 3;
        PlayerTick {
            held: buttons_from_word(word),
            switch_to: if switch == 0 { None } else { Some(switch as u8 - 1) },
            mic: ((word >> 12) & 3) as u8,
            choice: CustomScreenChoice::from_code((word >> 14) & 0x3F),
        }
    }

    /// The tick as a missing word of the player's is guessed from their
    /// last (netplay's prediction): its buttons and microphone carry on; a
    /// switch request and a choice are a tick's own, and happen once.
    pub const fn carried_on(self) -> PlayerTick {
        PlayerTick { switch_to: None, choice: None, ..self }
    }
}

/// The ten buttons in a tick word's order ([`PlayerTick::word`]): KEYINPUT's
/// with the directions ahead of SELECT and START.
const fn buttons_to_word(held: Keys) -> u32 {
    let k = held.bits() as u32;
    (k & 0x303) | (k & 0xF0) >> 2 | (k & 0x0C) << 4
}

/// The buttons of a tick word.
const fn buttons_from_word(word: u32) -> Keys {
    Keys::from_bits_retain(((word & 0x303) | (word & 0x3C) << 2 | (word & 0xC0) >> 4) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joypad_repeats_on_the_second_frame_then_every_fifth() {
        // Hold A from the first frame, which runs at beat 3.
        let mut j = Joypad::new(3);
        let mut pressed = Vec::new();
        let mut repeats = Vec::new();
        for frame in 0..40 {
            j.update(Keys::A);
            if j.pressed.contains(Keys::A) {
                pressed.push(frame);
            }
            if j.repeat.contains(Keys::A) {
                repeats.push(frame);
            }
        }
        assert_eq!(pressed, [0]);
        // Frame 1, then from frame 16 on the frames at beat 0 (frame f is
        // at beat (3 + f) % 5).
        assert_eq!(repeats, [1, 17, 22, 27, 32, 37]);
        j.update(Keys::empty());
        assert!(j.held.is_empty() && j.pressed.is_empty() && j.repeat.is_empty());
    }

    #[test]
    fn a_tick_word_holds_the_buttons_the_switch_the_microphone_and_the_choice() {
        let t = |held, switch_to, mic, choice| PlayerTick { held, switch_to, mic, choice };
        for t in [
            PlayerTick::buttons(Keys::empty()),
            PlayerTick::buttons(Keys::BUTTONS),
            t(Keys::A, Some(0), 0, None),
            t(Keys::L, Some(2), 1, Some(CustomScreenChoice::Ok)),
            t(Keys::empty(), None, 2, Some(CustomScreenChoice::ChooseForm(4))),
            t(Keys::A, None, 0, Some(CustomScreenChoice::Pick(11))),
            t(Keys::empty(), Some(1), 0, Some(CustomScreenChoice::Press(8))),
            t(Keys::empty(), None, 0, Some(CustomScreenChoice::TakeBack)),
            t(Keys::empty(), None, 0, Some(CustomScreenChoice::Unpick(4))),
            t(Keys::B, None, 0, Some(CustomScreenChoice::Unchoose)),
            t(Keys::BUTTONS, Some(2), PlayerTick::LOUDEST, Some(CustomScreenChoice::Release(11))),
            t(Keys::BUTTONS, Some(2), PlayerTick::LOUDEST, None),
        ] {
            assert_eq!(PlayerTick::from_word(t.word()), t);
        }
        // The buttons' bits, from the lowest; each set of them reads back.
        let order = [Keys::A, Keys::B, Keys::RIGHT, Keys::LEFT, Keys::UP, Keys::DOWN, Keys::SELECT, Keys::START, Keys::R, Keys::L];
        for (bit, key) in order.into_iter().enumerate() {
            assert_eq!(PlayerTick::buttons(key).word(), 1 << bit);
        }
        for held in (0..=Keys::BUTTONS.bits()).map(Keys::from_bits_retain) {
            assert_eq!(PlayerTick::from_word(PlayerTick::buttons(held).word()).held, held);
        }
        // Every field at its most fills the word's 20 bits.
        let most = t(Keys::BUTTONS, Some(2), PlayerTick::LOUDEST, CustomScreenChoice::from_code(CustomScreenChoice::CODES - 1));
        assert_eq!(most.word() >> PlayerTick::WORD_BITS, 0);
        assert!(most.word() >= 1 << (PlayerTick::WORD_BITS - 1));
    }

    #[test]
    fn a_word_holds_every_choice() {
        for choice in (0..CustomScreenChoice::CODES).map(CustomScreenChoice::from_code) {
            let t = PlayerTick { held: Keys::BUTTONS, switch_to: Some(2), mic: PlayerTick::LOUDEST, choice };
            assert_eq!(PlayerTick::from_word(t.word()), t);
        }
    }

    #[test]
    fn every_choice_has_its_own_number_and_name() {
        let all: Vec<CustomScreenChoice> = (0..12)
            .map(CustomScreenChoice::Pick)
            .chain((0..12).map(CustomScreenChoice::Press))
            .chain([CustomScreenChoice::Ok, CustomScreenChoice::TakeBack])
            .chain((0..5).map(CustomScreenChoice::ChooseForm))
            .chain((0..5).map(CustomScreenChoice::Unpick))
            .chain([CustomScreenChoice::Unchoose])
            .chain((0..12).map(CustomScreenChoice::Release))
            .collect();
        for (i, c) in all.iter().enumerate() {
            assert_eq!(CustomScreenChoice::from_code(c.code()), Some(*c));
            assert!(all[..i].iter().all(|d| d.code() != c.code()), "{c:?}");
            assert!((1..CustomScreenChoice::CODES).contains(&c.code()), "{c:?}");
        }
        assert_eq!(all.len() as u32 + 1, CustomScreenChoice::CODES);
        assert_eq!(CustomScreenChoice::from_code(0), None);
        assert_eq!(CustomScreenChoice::from_code(CustomScreenChoice::CODES), None);
        assert_eq!(CustomScreenChoice::named("unpick4"), Some(CustomScreenChoice::Unpick(4)));
        assert_eq!(CustomScreenChoice::named("unpick5"), None);
        assert_eq!(CustomScreenChoice::named("unchoose"), Some(CustomScreenChoice::Unchoose));
        assert_eq!(CustomScreenChoice::named("release9"), Some(CustomScreenChoice::Release(9)));
        assert_eq!(CustomScreenChoice::named("pick3"), Some(CustomScreenChoice::Pick(3)));
        assert_eq!(CustomScreenChoice::named("press11"), Some(CustomScreenChoice::Press(11)));
        assert_eq!(CustomScreenChoice::named("form2"), Some(CustomScreenChoice::ChooseForm(2)));
        assert_eq!(CustomScreenChoice::named("form5"), None);
        assert_eq!(CustomScreenChoice::named("take_back"), Some(CustomScreenChoice::TakeBack));
    }
}
