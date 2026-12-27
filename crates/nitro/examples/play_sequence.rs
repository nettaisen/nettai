//! Play a DS game's sequence into a WAV file:
//!
//!     play_sequence <rom.nds> <archive's path in it> <sequence> <seconds> <out.wav> [track]

use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [rom, path, id, seconds, out, track @ ..] = args.as_slice() else {
        eprintln!("usage: play_sequence <rom.nds> <archive's path in it> <sequence> <seconds> <out.wav> [track]");
        std::process::exit(2)
    };
    let rom = std::fs::read(rom).expect("the ROM reads");
    let archive = nitro::Archive::new(nitro::ds_file(&rom, path).expect("the ROM has the archive")).expect("a sound archive");
    let id: u16 = id.parse().expect("a sequence's number");
    let (info, sequence) = (archive.seq_info(id).expect("a sequence"), archive.sequence(id).expect("a sequence"));
    let bank = archive.bank(info.bank).expect("its bank");
    let mut player = nitro::Player::new(Arc::new(bank), Arc::new(sequence), 32768);
    player.set_solo(track.first().map(|t| t.parse().expect("a track's number")));
    let mut samples = vec![[0f32; 2]; (seconds.parse::<f64>().expect("seconds") * 32768.0) as usize];
    player.mix(&mut samples, 1.0);
    let data: Vec<u8> = samples.iter().flatten().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    wav.extend(32768u32.to_le_bytes());
    wav.extend((32768u32 * 4).to_le_bytes());
    wav.extend(b"\x04\0\x10\0data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    std::fs::write(out, wav).expect("the WAV file writes");
}
