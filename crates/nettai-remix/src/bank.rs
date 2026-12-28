//! Instrument banks and their waves, as the DS's sound driver takes them.

/// A sample.
#[derive(Clone, Debug, PartialEq)]
pub struct Wave {
    /// Its rate at its region's base key, Hz.
    pub rate: u32,
    /// Where it loops from, if it does: to its end and back.
    pub loop_start: Option<usize>,
    pub data: Vec<f32>,
}

/// What a region's notes sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A wave, by its place in [`Bank::waves`].
    Wave(usize),
    /// The square channels' wave: high for `duty + 1` eighths.
    Square { duty: u8 },
    Noise,
}

/// An envelope, in the driver's 0 to 127 rates and level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
}

/// What a key of an instrument plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub source: Source,
    /// The key it sounds at its own rate.
    pub base_key: u8,
    pub envelope: Envelope,
    /// 64: center.
    pub pan: u8,
}

/// An instrument: regions, each up to and including a key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Instrument {
    /// The lowest key it plays.
    pub low: u8,
    /// By each region's highest key, rising.
    pub regions: Vec<(u8, Region)>,
}

impl Instrument {
    pub fn region(&self, key: u8) -> Option<&Region> {
        (key >= self.low).then(|| self.regions.iter().find(|(top, _)| key <= *top).map(|(_, r)| r)).flatten()
    }
}

/// A bank: instruments by program number (`None`: nothing there).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bank {
    pub instruments: Vec<Option<Instrument>>,
    pub waves: Vec<Wave>,
}

impl Bank {
    pub fn region(&self, program: u16, key: u8) -> Option<&Region> {
        self.instruments.get(program as usize)?.as_ref()?.region(key)
    }
}
