//! Sequences: the DS's sound driver's commands, track by track.

/// A quarter note, in ticks.
pub const QUARTER: u32 = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// `length` in ticks; 0: until the track's next note.
    Note { key: u8, velocity: u8, length: u32 },
    Wait(u32),
    Program(u16),
    Jump(u32),
    Call(u32),
    Return,
    /// Play what follows to its [`Command::LoopEnd`] this many times (0: for good).
    LoopStart(u8),
    LoopEnd,
    /// 64: center.
    Pan(u8),
    Volume(u8),
    /// The whole sequence's.
    MainVolume(u8),
    Expression(u8),
    /// Semitones.
    Transpose(i8),
    /// In 1/128 of the range.
    Bend(i8),
    /// Semitones.
    BendRange(u8),
    /// Whether a note holds the track until it ends.
    NoteWait(bool),
    /// Whether notes run into each other, one voice playing all.
    Tie(bool),
    ModDepth(u8),
    ModSpeed(u8),
    /// 0: pitch, 1: volume, 2: pan.
    ModType(u8),
    ModRange(u8),
    /// In the driver's updates.
    ModDelay(u16),
    /// Slide from this key.
    PortamentoKey(u8),
    Portamento(bool),
    PortamentoTime(u8),
    /// Slide into each note from this far, in 1/64 semitone.
    Sweep(i16),
    /// The instrument's envelope, a rate at a time (255: its own again).
    Attack(u8),
    Decay(u8),
    Sustain(u8),
    Release(u8),
    /// Beats a minute.
    Tempo(u16),
    End,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub commands: Vec<Command>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sequence {
    /// The volume of the whole.
    pub volume: u8,
    pub tracks: Vec<Track>,
}
