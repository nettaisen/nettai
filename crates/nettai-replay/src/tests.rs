use super::*;

fn head() -> Head {
    Head { engine: "0.1.0".into(), game: "exe6".into(), content: "1.2.3".into() }
}

fn info() -> Info {
    Info { when: 1_790_000_000, side: 1, open_setups: false, names: ["Lan".into(), String::new()] }
}

/// OK's number in a word's choice (bits 14 to 19: `PlayerTick::word`).
const OK: u32 = 25;

/// A set of two rounds: input that changes now and then (a custom screen's
/// choice now and then), side 1's input delay changing once, a digest
/// every 60 ticks and at each round's end.
fn ticks() -> Vec<Tick> {
    let mut out: Vec<Tick> = (0..300u32)
        .map(|i| Tick {
            inputs: [
                if i % 20 < 5 { 0x001 } else if i % 70 == 11 { OK << 14 } else { 0 },
                if i % 33 < 3 { 0x220 } else if i % 50 == 7 { 0x1600 } else { 0x200 },
            ],
            input_delays: [0, if i < 120 { 4 } else { 2 }],
            mark: if i % 60 == 0 { Mark::Check(i as u64 * 7) } else { Mark::None },
        })
        .collect();
    out[149].mark = Mark::RoundEnded(1);
    out[299].mark = Mark::SetEnded(2);
    out
}

/// How long a string of under 128 bytes is in the file.
fn string_len(s: &str) -> usize {
    1 + s.len()
}

fn head_len() -> usize {
    let h = head();
    string_len(&h.engine) + string_len(&h.game) + string_len(&h.content)
}

fn written_with(info: &Info, ticks: &[Tick]) -> Vec<u8> {
    let mut w = Writer::new(Vec::new(), &head(), b"the match", info).unwrap();
    for t in ticks {
        w.tick(t).unwrap();
    }
    w.into_inner()
}

fn written(ticks: &[Tick]) -> Vec<u8> {
    written_with(&info(), ticks)
}

/// Why bytes don't read, as a reader is told.
fn refused(bytes: &[u8]) -> String {
    Replay::read(bytes).unwrap_err().to_string()
}

/// A replay reads back as it was written, each round where its mark is; a
/// tick that changes nothing is one byte.
#[test]
fn a_replay_reads_back() {
    let ticks = ticks();
    let bytes = written(&ticks);
    let r = Replay::read(&bytes).unwrap();
    assert_eq!((r.head, r.match_bytes.as_slice(), r.info), (head(), b"the match".as_slice(), info()));
    assert_eq!((r.ticks, r.end), (ticks.clone(), End::Set));
    let r = Replay::read(&bytes).unwrap();
    assert_eq!(r.rounds().iter().map(|t| t.len()).collect::<Vec<_>>(), [150, 150]);
    assert_eq!(r.round_starts(), [0, 150]);
    let header = bytes.len() - written(&[]).len();
    assert!(header < 300 * 2, "{header} bytes of input");
}

/// A round starts on the tick after a round's end, but for a mark on the
/// input's last tick: a set cut after its second round's end has two
/// rounds, not a third of no ticks.
#[test]
fn a_round_starts_after_each_rounds_end() {
    let mut cut = ticks();
    cut[299].mark = Mark::RoundEnded(2);
    let r = Replay::read(&written(&cut)).unwrap();
    assert_eq!((r.end, r.round_starts()), (End::Open, vec![0, 150]));
    let r = Replay::read(&written(&cut[..200])).unwrap();
    assert_eq!(r.round_starts(), [0, 150]);
    let r = Replay::read(&written(&[])).unwrap();
    assert_eq!(r.round_starts(), [0]);
}

/// The recording side and open setups are the info's flags, read back as
/// written; a flag it doesn't have is refused.
#[test]
fn the_infos_flags_read_back() {
    let flags_at = 4 + 1 + VERSION.len() + head_len() + 8;
    for (flags, side, open_setups) in [(0, 0, false), (1, 1, false), (2, 0, true), (3, 1, true)] {
        let info = Info { side, open_setups, ..info() };
        let bytes = written_with(&info, &ticks());
        assert_eq!(bytes[flags_at], flags);
        assert_eq!(Replay::read(&bytes).unwrap().info, info);
    }
    let blank = Info { when: 0, side: 1, open_setups: true, names: Default::default() };
    assert_eq!(Info::of(1), blank);
    let mut other = written(&[]);
    other[flags_at] = 4;
    assert_eq!(refused(&other), "the info's flags 0x04 are none a writer writes");
}

/// All a replay says of a side is its player's name and the match's bytes:
/// the head and the info are their listed fields and nothing more, so
/// there is no place a build's name could be.
#[test]
fn a_replay_holds_no_more_of_a_side_than_its_name_and_setup() {
    let bytes = written(&[]);
    let i = info();
    let info_len = 8 + 1 + string_len(&i.names[0]) + string_len(&i.names[1]);
    let at = 4 + string_len(VERSION) + head_len() + info_len;
    assert_eq!(bytes[at..at + 4], (b"the match".len() as u32).to_le_bytes());
    assert_eq!(&bytes[at + 4..], b"the match");
}

/// A file cut short: every whole tick before the cut, and the cut said;
/// one that stops between ticks is open; the head cut short is damaged.
#[test]
fn a_cut_file_reads_to_its_cut() {
    let ticks = ticks();
    let bytes = written(&ticks);
    let start = written(&[]).len();
    // (Tick 180's record: its control, its digest, then its input.)
    let at = written(&ticks[..180]).len();
    let r = Replay::read(&bytes[..at + 3]).unwrap();
    assert_eq!((r.ticks.len(), r.end), (180, End::Cut));
    let r = Replay::read(&bytes[..at]).unwrap();
    assert_eq!((r.ticks.len(), r.end), (180, End::Open));
    assert_eq!(Replay::read(&bytes[..start - 1]).unwrap_err(), ReadError::Damaged("the file ends inside its match".into()));
    assert_eq!(refused(&bytes[..20]), "the file ends inside its head");
    assert_eq!(refused(&bytes[..4]), "the file ends inside its start");
}

/// What isn't a replay, a replay of another layout (another version of
/// nettai's) and what no writer writes are each refused as what they are,
/// saying what.
#[test]
fn a_file_that_doesnt_read_is_refused_as_what_it_is() {
    let bytes = written(&ticks());
    let start = written(&[]).len();
    assert_eq!(Replay::read(b"PK\x03\x04").unwrap_err(), ReadError::NotAReplay);
    assert_eq!(refused(b"PK\x03\x04"), "not a replay (no \"NTRP\" at its start)");
    assert_eq!(Replay::read(b"").unwrap_err(), ReadError::NotAReplay);
    for other in ["1.0.0", "2.0.0", "3.1.0"] {
        let mut layout = MAGIC.to_vec();
        layout.push(other.len() as u8);
        layout.extend_from_slice(other.as_bytes());
        layout.extend_from_slice(&bytes[4 + 1 + VERSION.len()..]);
        assert_eq!(Replay::read(&layout).unwrap_err(), ReadError::OtherLayout { layout: other.into() });
        assert_eq!(refused(&layout), format!("a replay of format {other}; this reads {VERSION}"));
    }
    // A patch release of the same format line reads cleanly.
    let patched_ver = format!("{}.99", line(VERSION));
    let mut patched = MAGIC.to_vec();
    patched.push(patched_ver.len() as u8);
    patched.extend_from_slice(patched_ver.as_bytes());
    patched.extend_from_slice(&bytes[4 + 1 + VERSION.len()..]);
    assert!(Replay::read(&patched).is_ok());
    let mut bits = bytes.clone();
    bits[start] |= 0x80;
    assert_eq!(Replay::read(&bits).unwrap_err(), ReadError::Damaged("tick 0: its record's bits 0xad are none a writer writes".into()));
    // (The match's end with no round's before it.)
    let mut early = written(&[]);
    early.push(3);
    assert_eq!(refused(&early), "tick 0: its record's bits 0x03 are none a writer writes");
    let mut more = bytes.clone();
    more.push(0);
    assert_eq!(refused(&more), "1 bytes after the set's end");
}

/// A writer refuses what a reader would: a tick after the set's end.
#[test]
fn a_writer_refuses_a_tick_after_the_set() {
    let mut w = Writer::new(Vec::new(), &head(), b"", &info()).unwrap();
    w.tick(&Tick { mark: Mark::SetEnded(9), ..Tick::default() }).unwrap();
    assert!(w.ended());
    assert!(w.tick(&Tick::default()).is_err());
}

/// Each mark is its number in the control byte's low two bits, with the
/// digest after all but none; the set's end is its last round's and a byte
/// for the match's.
#[test]
fn marks_read_back() {
    let ticks = [Mark::None, Mark::Check(5), Mark::RoundEnded(6), Mark::SetEnded(7)].map(|mark| Tick { mark, ..Tick::default() });
    let bytes = written(&ticks);
    let start = written(&[]).len();
    assert_eq!([0, 1, 10, 19, 28].map(|at| bytes[start + at]), [0x00, 0x01, 0x02, 0x02, 0x03]);
    assert_eq!((bytes[start + 2], bytes[start + 11], bytes[start + 20], bytes.len()), (5, 6, 7, start + 29));
    assert_eq!(Replay::read(&bytes).unwrap().ticks, ticks);
    assert_eq!(ticks.map(|t| t.mark.digest()), [None, Some(5), Some(6), Some(7)]);
    assert_eq!(ticks.map(|t| t.mark.round_ended()), [false, false, true, true]);
    assert_eq!(ticks.map(|t| t.mark.set_ended()), [false, false, false, true]);
}

/// The head names what a replay plays on, and what differs is said as what
/// it is.
#[test]
fn the_head_says_what_it_plays_on() {
    let h = head();
    assert_eq!(h.require("0.1.0", "exe6", "1.2.3"), Ok(()));
    let game = h.require("0.1.0", "exe5", "1.2.3").unwrap_err();
    assert_eq!(game, Mismatch::Game { replay: "exe6".into(), here: "exe5".into() });
    assert_eq!(game.to_string(), "the replay is of exe6, not exe5");
    let content = h.require("0.1.0", "exe6", "1.3.0").unwrap_err();
    assert_eq!(content, Mismatch::Content { replay: "1.2.3".into(), here: "1.3.0".into() });
    assert_eq!(content.to_string(), "the replay was made on content 1.2.3, this is 1.3.0");
    let engine = h.require("0.2.0", "exe6", "1.2.3").unwrap_err();
    assert_eq!(engine, Mismatch::Engine { replay: "0.1.0".into(), here: "0.2.0".into() });
    assert_eq!(engine.to_string(), "the replay was made on nettai 0.1.0, this is 0.2.0");
    // (A patch release of either plays it.)
    assert_eq!(h.require("0.1.7", "exe6", "1.2.0"), Ok(()));
    assert_eq!((line("0.7.3"), line("1.2.0-rc.1"), line("1.2")), ("0.7", "1.2", "1.2"));
}

/// A file's head reads by itself, whatever is wrong after it: a file cut
/// inside its info, or one whose ticks no writer writes, still says its
/// game. Bytes that aren't a replay, another layout's, and a file that
/// ends inside its head say nothing.
#[test]
fn a_head_reads_whatever_follows_it() {
    let bytes = written(&ticks());
    assert_eq!(Head::read(&bytes), Some(head()));
    let info_at = 4 + string_len(VERSION) + head_len();
    let cut = &bytes[..info_at + 6];
    assert!(Replay::read(cut).is_err());
    assert_eq!(Head::read(cut), Some(head()));
    let mut wrong = written(&[]);
    wrong.push(0xE0);
    assert!(Replay::read(&wrong).is_err());
    assert_eq!(Head::read(&wrong), Some(head()));
    let mut other = bytes.clone();
    other[4] = 1;
    assert_eq!(Head::read(&other), None);
    assert_eq!(Head::read(b"not a replay"), None);
    assert_eq!(Head::read(&bytes[..info_at - 3]), None);
}

/// A side's input delay is written as it changes, a byte after the inputs
/// (control bit 4 for side 0, 5 for side 1), and carried by the reader; an
/// input is LEB128: A alone one byte, a word with a custom screen's choice
/// (bits 14 to 19) three, any 32-bit word at most five; a word cut short is
/// the file's cut, one past 32 bits damage.
#[test]
fn input_delays_and_inputs_read_back() {
    // (A held, the highest choice's number.)
    let choice: u32 = 1 | 49 << 14;
    let ticks = [
        Tick { inputs: [0, 0], input_delays: [4, 0], ..Tick::default() },
        Tick { inputs: [choice, 0], input_delays: [4, 0], ..Tick::default() },
        Tick { inputs: [choice, 1], input_delays: [2, 7], ..Tick::default() },
        Tick { inputs: [u32::MAX, 1], input_delays: [2, 7], ..Tick::default() },
        Tick { inputs: [0, 0], input_delays: [2, 7], mark: Mark::SetEnded(3) },
    ];
    let bytes = written(&ticks);
    let start = written(&[]).len();
    // Side 0's delay alone; side 0's input alone (three bytes); both
    // delays and side 1's input (a byte); side 0's input (five bytes).
    assert_eq!(bytes[start..start + 2], [0x10, 4]);
    assert_eq!(bytes[start + 2..start + 6], [0x04, 0x81, 0x80, 0x31]);
    assert_eq!(bytes[start + 6..start + 10], [0x38, 0x01, 2, 7]);
    assert_eq!(bytes[start + 10..start + 16], [0x04, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
    let r = Replay::read(&bytes).unwrap();
    assert_eq!(r.ticks, ticks);
    // Cut inside side 0's input: the ticks before it.
    let r = Replay::read(&bytes[..start + 4]).unwrap();
    assert_eq!((r.ticks.len(), r.end), (1, End::Cut));
    // Past 32 bits.
    let mut past = bytes[..start + 10].to_vec();
    past.extend_from_slice(&[0x04, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F]);
    assert_eq!(refused(&past), "an input in its input is past 32 bits");
}
