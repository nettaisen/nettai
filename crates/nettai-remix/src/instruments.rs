//! The instruments the songs are arranged on: nettai's own, by the DS game's program numbers, with no sample of any game
//! in them. `build/synth.rs` makes them from sines and noise as the crate is built.

use crate::bank::{Bank, Envelope, Instrument, Region, Source, Wave};
use std::sync::{Arc, LazyLock};

/// A wave as built: its samples are the next `len` of [`PCM`], full scale being `peak`.
struct Made {
    rate: u32,
    loop_start: Option<usize>,
    len: usize,
    peak: f32,
}

static PCM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/waves.pcm"));
// (`WAVES`; and `REGIONS`, each program's, by the highest key each plays.)
include!(concat!(env!("OUT_DIR"), "/bank.rs"));

static BANK: LazyLock<Arc<Bank>> = LazyLock::new(|| {
    let mut samples = PCM.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b));
    let waves = WAVES.iter().map(|made| {
        let data = samples.by_ref().take(made.len).map(|x| x as f32 / i16::MAX as f32 * made.peak).collect();
        Wave { rate: made.rate, loop_start: made.loop_start, data }
    });
    let mut bank = Bank { waves: waves.collect(), instruments: Vec::new() };
    for &(program, key, region) in REGIONS {
        bank.instruments.resize(bank.instruments.len().max(program + 1), None);
        bank.instruments[program].get_or_insert_with(Instrument::default).regions.push((key, region));
    }
    Arc::new(bank)
});

pub fn bank() -> Arc<Bank> {
    BANK.clone()
}
