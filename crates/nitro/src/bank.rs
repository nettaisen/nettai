//! Instrument banks (`SBNK`) and their waves (`SWAR`).

use crate::archive::{Error, Result, bytes, magic, u8, u16, u32};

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

/// A bank's file; `archives`: the waves of the four archives it may name.
pub(crate) fn read(d: &[u8], archives: Vec<Vec<Wave>>) -> Result<Bank> {
    magic(d, b"SBNK", "not a DS instrument bank")?;
    let starts: Vec<usize> = archives.iter().scan(0, |at, w| Some(std::mem::replace(at, *at + w.len()))).collect();
    let counts: Vec<usize> = archives.iter().map(Vec::len).collect();
    let region = |at: usize, kind: u8| -> Result<Option<Region>> {
        let (wave, archive) = (u16(d, at)? as usize, u16(d, at + 2)? as usize);
        let source = match kind {
            1 => match counts.get(archive) {
                Some(&n) if wave < n => Source::Wave(starts[archive] + wave),
                _ => return Err(Error("an instrument names a wave that isn't there")),
            },
            2 => Source::Square { duty: wave as u8 & 7 },
            3 => Source::Noise,
            _ => return Ok(None),
        };
        let &[base_key, attack, decay, sustain, release, pan] = bytes(d, at + 4, 6)? else { unreachable!("six bytes") };
        Ok(Some(Region { source, base_key, envelope: Envelope { attack, decay, sustain, release }, pan }))
    };
    let count = u32(d, 0x38)?;
    let mut instruments = Vec::with_capacity(count);
    for i in 0..count {
        let (kind, at) = (u8(d, 0x3C + 4 * i)?, u16(d, 0x3C + 4 * i + 1)? as usize);
        instruments.push(match kind {
            0 => None,
            // One region for every key.
            1..=15 => region(at, kind)?.map(|r| Instrument { low: 0, regions: vec![(127, r)] }),
            // A region a key, from a lowest to a highest.
            16 => {
                let (low, high) = (u8(d, at)?, u8(d, at + 1)?);
                let mut regions = Vec::new();
                for (j, key) in (low..=high).enumerate() {
                    let o = at + 2 + 12 * j;
                    if let Some(r) = region(o + 2, u8(d, o)?)? {
                        regions.push((key, r));
                    }
                }
                Some(Instrument { low, regions })
            }
            // Up to eight regions, by their highest keys.
            17 => {
                let mut regions = Vec::new();
                for (j, &top) in bytes(d, at, 8)?.iter().take_while(|&&top| top != 0).enumerate() {
                    let o = at + 8 + 12 * j;
                    if let Some(r) = region(o + 2, u8(d, o)?)? {
                        regions.push((top, r));
                    }
                }
                Some(Instrument { low: 0, regions })
            }
            _ => return Err(Error("an instrument of an unknown kind")),
        });
    }
    Ok(Bank { instruments, waves: archives.into_iter().flatten().collect() })
}

/// A wave archive's waves.
pub(crate) fn waves(d: &[u8]) -> Result<Vec<Wave>> {
    magic(d, b"SWAR", "not a DS wave archive")?;
    (0..u32(d, 0x38)?).map(|i| wave(d, u32(d, 0x3C + 4 * i)?)).collect()
}

fn wave(d: &[u8], at: usize) -> Result<Wave> {
    let (kind, looped, rate) = (u8(d, at)?, u8(d, at + 1)? != 0, u16(d, at + 2)? as u32);
    let (before_loop, after) = (u16(d, at + 6)? as usize, u32(d, at + 8)?);
    let raw = bytes(d, at + 12, 4 * (before_loop + after))?;
    let (data, loop_start): (Vec<f32>, usize) = match kind {
        0 => (raw.iter().map(|&b| b as i8 as f32 / 128.0).collect(), before_loop * 4),
        1 => (raw.as_chunks().0.iter().map(|&b| i16::from_le_bytes(b) as f32 / 32768.0).collect(), before_loop * 2),
        // (The first word is the decoder's starting state.)
        2 => (adpcm(raw)?, before_loop.saturating_sub(1) * 8),
        _ => return Err(Error("a wave of an unknown kind")),
    };
    let loop_start = (looped && loop_start < data.len()).then_some(loop_start);
    Ok(Wave { rate, loop_start, data })
}

/// IMA ADPCM, as the DS decodes it.
fn adpcm(raw: &[u8]) -> Result<Vec<f32>> {
    const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
    #[rustfmt::skip]
    const STEP: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
        107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
        876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
        5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
        27086, 29794, 32767,
    ];
    let mut sample = u16(raw, 0)? as i16 as i32;
    let mut index = (u8(raw, 2)? as i32).min(88);
    let mut out = Vec::with_capacity(2 * (raw.len() - 4));
    for nibble in raw[4..].iter().flat_map(|b| [b & 15, b >> 4]) {
        let step = STEP[index as usize];
        let mut diff = step >> 3;
        for (bit, part) in [(1, step >> 2), (2, step >> 1), (4, step)] {
            if nibble & bit != 0 {
                diff += part;
            }
        }
        sample = if nibble & 8 != 0 { (sample - diff).max(-0x7FFF) } else { (sample + diff).min(0x7FFF) };
        index = (index + INDEX[(nibble & 7) as usize]).clamp(0, 88);
        out.push(sample as f32 / 32768.0);
    }
    Ok(out)
}
