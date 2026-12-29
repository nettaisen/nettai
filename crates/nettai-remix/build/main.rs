//! Makes the instruments (`synth`) as the crate is built, since it takes seconds, and hands them to `src/instruments.rs`:
//! `waves.pcm`, every wave's samples one after another (16 bits, little-endian), and `bank.rs`, which says what each is.

#[allow(dead_code)]
#[path = "../src/bank.rs"]
mod bank;
mod passages;
mod synth;

use bank::Source;
use std::fmt::Write;

fn main() {
    println!("cargo::rerun-if-changed=build");
    println!("cargo::rerun-if-changed=src/bank.rs");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo says where to write"));
    let bank = synth::bank();
    let mut pcm = Vec::new();
    let mut text = String::from("const WAVES: &[Made] = &[\n");
    for wave in &bank.waves {
        // (At its own full scale: a wave's peaks may be over 1.)
        let peak = wave.data.iter().fold(0f32, |m, x| m.max(x.abs()));
        pcm.extend(wave.data.iter().flat_map(|x| ((x / peak * i16::MAX as f32).round() as i16).to_le_bytes()));
        writeln!(text, "    Made {{ rate: {}, loop_start: {:?}, len: {}, peak: {peak:?} }},", wave.rate, wave.loop_start, wave.data.len()).expect("a string writes");
    }
    text.push_str("];\nconst REGIONS: &[(usize, u8, Region)] = &[\n");
    for (program, instrument) in bank.instruments.iter().enumerate() {
        for (key, region) in instrument.iter().flat_map(|i| &i.regions) {
            let Source::Wave(wave) = region.source else { unreachable!("every instrument plays a wave") };
            writeln!(text, "    ({program}, {key}, Region {{ source: Source::Wave({wave}), base_key: {}, envelope: {:?}, pan: {} }}),", region.base_key, region.envelope, region.pan).expect("a string writes");
        }
    }
    text.push_str("];\n");
    std::fs::write(out.join("waves.pcm"), pcm).expect("the waves write");
    std::fs::write(out.join("bank.rs"), text).expect("the bank writes");
}
