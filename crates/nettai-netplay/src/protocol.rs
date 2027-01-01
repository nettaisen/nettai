//! nettai's netplay protocol on rennet: what each player's stream of
//! elements carries, and its wire form.
//!
//! A player's peer sends its player's input for every tick, in order, on
//! one rennet stream ([`rennet::OutStream`] / [`rennet::InStream`]): the
//! transport is a datagram channel that loses, reorders and duplicates,
//! and rennet makes it an ordered stream again (docs/design/rollback.md
//! §4.6). This module names the stream's [`Element`]s and the per-frame
//! [`Meta`], and packs them byte-minimally:
//!
//! - [`Element::Tick`]: one tick of the player's input: its word
//!   (`nettai_battle::PlayerTick::word`: their held buttons, a party switch
//!   request, their microphone's level and their custom screen's
//!   choice: 20 bits), if it isn't the tick before's, and the sender's
//!   present delay (its player's input delay), on its first tick and where
//!   it changed. The delay is no input and no part of the simulation, but
//!   what the other peer's replay needs to show the sender's custom screen
//!   as they saw it (their screen layer read the battle one tick more than
//!   that before their word lands: nettai-replay's `Tick::input_delays`).
//! - [`Element::Check`]: the digest of a settled state, every so many ticks
//!   (the host's to say, the same on both peers): the other peer compares it
//!   with its own ([`crate::peer::Peer::out_of_sync`]).
//! - [`Element::RoundEnd`] and [`Element::MatchEnd`]: the in-band marks.
//!   The sender's round is over, the last one too, with the digest of the
//!   state it ended in, and what follows is the next round's input; the
//!   match is over for the sender, and nothing follows: played to its end
//!   if that came right after the last round's, or else the sender left
//!   ([`crate::peer::Peer::remote_left`]).
//! - [`Meta`]: the sender's tick advantage (getgud's
//!   `local_tick_advantage`) as of its newest input, for clock sync.
//!
//! An element is a control byte, then what its bits announce, in their
//! order, as a replay's tick is (nettai-replay):
//!
//! ```text
//! bits 0 and 1 the mark: 0 none (a tick), 1 a check, 2 the round's end, 3 the match's end (each an element of
//!              its own, no tick); the digest (u64, little-endian) follows a check and a round's end
//! bit 2        the tick's word follows (LEB128): it isn't the tick before's
//! bit 3        the sender's present delay follows (a byte), from this tick on
//! bits 4 to 7  0
//! ```
//!
//! The marks are a replay's, in the same bits. So a tick like the one before is one byte, 0; one with another word is
//! two (only A, B, the directions and SELECT held) to four (a choice). The
//! tick before is the stream's, which comes whole and in order whatever the
//! datagrams do: the link keeps its word ([`crate::link`]), 0 before the
//! first tick, and carried across a round's end.

use std::io::{self, Read, Write};

use nettai_battle::PlayerTick;
use rennet::{read_svarint, read_uvarint, write_svarint, write_uvarint};

/// The protocol's version: peers whose versions differ can't play together
/// (the handshake refuses). It stands for everything two peers must agree
/// on that the content's version doesn't say:
///
/// - the stream's elements and their wire form (this module): a tick is its
///   buttons, its switch request, its microphone's level, its custom screen's choice, and the round's and the match's end and the sender's present delay are
///   markers;
/// - the lobby and the handshake (nettai-frontend's `lobby`): the lobby's
///   messages (the compatibility fields, the match's settings with their
///   stamp, the player's name, a clock for the round trip), the Hello's
///   commitment (SHA-256 of the agreed settings' hash and the Reveal's
///   bytes), the Reveal (the revisions it is of, a nonce and the side, in
///   nettai-match's binary: a side's facts in the order of its game's
///   rules' setup, definitions by their handles in the content both name),
///   the loading that follows it, and a refusal's reason;
/// - how the match is set up from the agreed settings, both sides and both
///   nonces (the seed), which both peers must do alike: what a round's
///   setup holds is in every digest of the round.
///
/// A change to any of them is a new version. (The engine's own version,
/// which the lobby compares too, is the crates' and doesn't change with the
/// engine: this number is what tells two engines apart. Where it wasn't
/// raised and should have been, the loading's digest of the match's start
/// tells two setups apart before the first tick.)
///
/// A peer of another version is told from its first field, which every
/// version's lobby messages and refusals start with, and nothing after it
/// is read of such a peer. Peers accept each other when their [`line`]
/// (`major.minor`) matches.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The part of a protocol version two peers must share (`major.minor`, e.g. `"2.0"` of `"2.0.1"`).
pub fn line(version: &str) -> &str {
    match version.match_indices('.').nth(1) {
        Some((i, _)) => &version[..i],
        None => version,
    }
}

/// The rollback horizon, in elements (ticks, besides the rare marker):
/// the widest gap a player's stream may have at the other peer
/// before that peer gives up on it ([`rennet::HorizonExceeded`]), and the
/// most unconfirmed elements a sender keeps to send again. getgud itself
/// has no limit; a peer's stall guard (`max_lead`) bounds how far its
/// player's input runs ahead of the other's, and each side's lead adds up,
/// so a gap reaches at most twice the stall guard. [`max_lead`] keeps the
/// stall guard below half the horizon. 240 ticks are four seconds.
pub const HORIZON: u32 = 240;

/// The largest stall guard a horizon allows: a gap reaches up to twice the
/// stall guard, plus the markers in it.
pub fn max_lead(horizon: u32) -> u32 {
    horizon.saturating_sub(MARGIN) / 2
}

/// The elements a horizon leaves for markers in a gap.
const MARGIN: u32 = 16;

/// The protocol: rennet's `Protocol` for nettai's input streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Netplay;

impl rennet::Protocol for Netplay {
    type Element = Element;
    type Meta = Meta;
    /// A sender's window is at most a horizon of elements.
    const MAX_RUN: usize = HORIZON as usize;
}

/// One datagram of the protocol.
pub type Frame = rennet::Frame<Netplay>;

/// One element of a player's stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Element {
    /// One tick of the player's input.
    Tick {
        /// Its word (`PlayerTick::word`: the buttons they hold, their switch
        /// request, their microphone's level and their custom screen's
        /// choice), or none: the tick before's.
        word: Option<u32>,
        /// The sender's present delay from this tick on, if it is told here
        /// (presentation: one tick less than the ticks between the battle
        /// its player's custom screen layer read and the tick their word
        /// lands on).
        delay: Option<u8>,
    },
    /// The digest of the sender's settled state where a check was due: the
    /// checks come in the order of their ticks, which both peers know.
    Check(u64),
    /// The sender's round is over, in a state of this digest: the elements
    /// after it are the next round's.
    RoundEnd(u64),
    /// The match is over for the sender: nothing follows.
    MatchEnd,
}

/// The control byte's marks, in its low two bits (a replay's:
/// `nettai_replay::Mark`).
const CHECK: u8 = 1;
const ROUND_END: u8 = 2;
const MATCH_END: u8 = 3;
/// Its other bits: the word follows, the delay follows.
const WORD: u8 = 1 << 2;
const DELAY: u8 = 1 << 3;

impl rennet::Codec for Element {
    fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        let mark = |w: &mut W, mark: u8, digest: u64| {
            w.write_all(&[mark])?;
            w.write_all(&digest.to_le_bytes())
        };
        match *self {
            Element::Tick { word, delay } => {
                let control = if word.is_some() { WORD } else { 0 } | if delay.is_some() { DELAY } else { 0 };
                w.write_all(&[control])?;
                if let Some(word) = word {
                    write_uvarint(w, word as u64)?;
                }
                if let Some(delay) = delay {
                    w.write_all(&[delay])?;
                }
                Ok(())
            }
            Element::Check(digest) => mark(w, CHECK, digest),
            Element::RoundEnd(digest) => mark(w, ROUND_END, digest),
            Element::MatchEnd => w.write_all(&[MATCH_END]),
        }
    }

    fn decode<R: Read>(r: &mut R) -> io::Result<Option<Element>> {
        // The run's end: no byte left.
        let mut control = [0u8; 1];
        if r.read(&mut control)? == 0 {
            return Ok(None);
        }
        let digest = |r: &mut R| -> io::Result<u64> {
            let mut digest = [0u8; 8];
            r.read_exact(&mut digest)?;
            Ok(u64::from_le_bytes(digest))
        };
        Ok(Some(match control[0] {
            CHECK => Element::Check(digest(r)?),
            ROUND_END => Element::RoundEnd(digest(r)?),
            MATCH_END => Element::MatchEnd,
            c if c & !(WORD | DELAY) == 0 => {
                let word = if c & WORD != 0 {
                    let word = u32::try_from(read_uvarint(r)?).ok().filter(|w| w >> PlayerTick::WORD_BITS == 0);
                    Some(word.ok_or_else(|| invalid("a tick's word out of range"))?)
                } else {
                    None
                };
                let delay = if c & DELAY != 0 {
                    let mut delay = [0u8; 1];
                    r.read_exact(&mut delay)?;
                    Some(delay[0])
                } else {
                    None
                };
                Element::Tick { word, delay }
            }
            c => return Err(invalid(&format!("an element's control byte 0x{c:02x} is none a peer writes"))),
        }))
    }
}

/// What rides on every frame besides the elements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// The sender's tick advantage as of its newest input (getgud's
    /// `local_tick_advantage`), for the receiver's clock sync.
    pub tick_advantage: i16,
}

impl rennet::Codec for Meta {
    fn encode<W: Write>(&self, w: &mut W) -> io::Result<()> {
        write_svarint(w, self.tick_advantage as i64)
    }

    fn decode<R: Read>(r: &mut R) -> io::Result<Option<Meta>> {
        // Every frame has one: a missing meta is a truncated frame.
        let tick_advantage = i16::try_from(read_svarint(r)?).map_err(|_| invalid("tick advantage out of range"))?;
        Ok(Some(Meta { tick_advantage }))
    }
}

pub(crate) fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_battle::input::Keys;
    use nettai_battle::CustomScreenChoice;
    use rennet::Codec;

    fn bytes(e: Element) -> Vec<u8> {
        let mut out = Vec::new();
        e.encode(&mut out).unwrap();
        out
    }

    fn held(keys: Keys) -> u32 {
        PlayerTick::buttons(keys).word()
    }

    fn roundtrip(e: Element) {
        let b = bytes(e);
        let mut r = &b[..];
        assert_eq!(Element::decode(&mut r).unwrap(), Some(e), "{b:02x?}");
        assert!(r.is_empty(), "{e:?} left {r:02x?}");
    }

    fn tick(word: u32) -> Element {
        Element::Tick { word: Some(word), delay: None }
    }

    /// A tick like the one before is a byte; A, B, the directions and
    /// SELECT two, other buttons, a switch or the microphone three, a choice
    /// four; the delay a byte more; a mark nine, with its digest, but the
    /// match's end one.
    #[test]
    fn element_bytes() {
        assert_eq!(bytes(Element::Tick { word: None, delay: None }), [0x00]);
        assert_eq!(bytes(tick(held(Keys::A))), [0x04, 0x01]);
        assert_eq!(bytes(tick(0)), [0x04, 0x00]);
        assert_eq!(bytes(Element::Tick { word: None, delay: Some(4) }), [0x08, 4]);
        assert_eq!(bytes(Element::Tick { word: Some(held(Keys::B)), delay: Some(255) }), [0x0C, 0x02, 255]);
        assert_eq!(bytes(Element::Check(5)), [0x01, 5, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(bytes(Element::RoundEnd(6)), [0x02, 6, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(bytes(Element::MatchEnd), [0x03]);
        let player = |switch_to, mic, choice| PlayerTick { switch_to, mic, choice, ..PlayerTick::buttons(Keys::empty()) }.word();
        for (word, len) in [
            (held(Keys::DOWN | Keys::LEFT | Keys::B | Keys::SELECT), 2),
            (held(Keys::BUTTONS), 3),
            (player(Some(1), 0, None), 3),
            (player(None, PlayerTick::LOUDEST, None), 3),
            (player(None, 0, Some(CustomScreenChoice::Ok)), 4),
            (PlayerTick { held: Keys::BUTTONS, switch_to: Some(2), mic: PlayerTick::LOUDEST, choice: Some(CustomScreenChoice::Release(11)) }.word(), 4),
        ] {
            assert_eq!(bytes(tick(word)).len(), len, "{word:x}");
        }
    }

    #[test]
    fn elements_roundtrip() {
        let choice = |c| PlayerTick { choice: Some(c), ..PlayerTick::buttons(Keys::empty()) }.word();
        let words = [0, held(Keys::A), held(Keys::START | Keys::L), held(Keys::BUTTONS), 0xF_FFFF, choice(CustomScreenChoice::Ok), choice(CustomScreenChoice::Release(11))];
        for word in words.map(Some).into_iter().chain([None]) {
            for delay in [None, Some(0), Some(4), Some(255)] {
                roundtrip(Element::Tick { word, delay });
            }
        }
        roundtrip(Element::Check(u64::MAX));
        roundtrip(Element::RoundEnd(1 << 63 | 5));
        roundtrip(Element::MatchEnd);
    }

    /// A frame: base, ack, meta and the run, byte for byte.
    #[test]
    fn frame_bytes() {
        let f = Frame::new(300, 298, Meta { tick_advantage: -2 }, vec![tick(held(Keys::A)), Element::RoundEnd(7), Element::Tick { word: None, delay: None }]);
        let b = f.to_vec();
        // base 300 (two bytes), ack -2 from it, advantage -2, then the elements.
        assert_eq!(b, [0xAC, 0x02, 0x03, 0x03, 0x04, 0x01, 0x02, 7, 0, 0, 0, 0, 0, 0, 0, 0x00]);
        assert_eq!(Frame::decode(&mut &b[..]).unwrap(), f);
    }

    #[test]
    fn malformed_elements_are_errors() {
        // A bit there isn't, a mark with a word, and a digest, a word and a
        // delay cut short.
        for b in [&[0x10][..], &[0x07, 0x01], &[0x01], &[0x02, 1, 2, 3, 4, 5, 6, 7], &[0x04], &[0x04, 0x80], &[0x08]] {
            assert!(Element::decode(&mut &b[..]).is_err(), "{b:02x?}");
        }
        // A word past its 20 bits.
        for word in [1 << 20, 1 << 32] {
            let mut b = vec![WORD];
            write_uvarint(&mut b, word).unwrap();
            assert!(Element::decode(&mut &b[..]).is_err(), "{word:x}");
        }
    }
}
