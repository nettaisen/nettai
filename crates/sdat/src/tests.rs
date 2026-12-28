use crate::bank::{Bank, Envelope, Instrument, Region, Source};
use crate::seq::Command;
use crate::{Archive, Player, Sequence, Track, ds_file};
use std::sync::Arc;

const RATE: u32 = 32768;

fn player(tracks: Vec<Vec<Command>>) -> Player {
    let envelope = Envelope { attack: 127, decay: 127, sustain: 127, release: 127 };
    let region = Region { source: Source::Square { duty: 3 }, base_key: 60, envelope, pan: 64 };
    let bank = Bank { instruments: vec![Some(Instrument { low: 0, regions: vec![(127, region)] })], waves: vec![] };
    let tracks = tracks.into_iter().map(|commands| Track { commands }).collect();
    Player::new(Arc::new(bank), Arc::new(Sequence { volume: 127, tracks }), RATE)
}

fn note(key: u8, length: u32) -> Command {
    Command::Note { key, velocity: 127, length }
}

fn seconds(player: &mut Player, s: f32) -> Vec<[f32; 2]> {
    let mut out = vec![[0.0; 2]; (s * RATE as f32) as usize];
    player.mix(&mut out, 1.0);
    out
}

fn loudest(out: &[[f32; 2]]) -> f32 {
    out.iter().flatten().fold(0.0, |m, s| m.max(s.abs()))
}

/// A tone's pitch in Hz, by its rising edges.
fn pitch(out: &[[f32; 2]]) -> f32 {
    out.windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f32 / (out.len() as f32 / RATE as f32)
}

#[test]
fn a_note_sounds_at_its_key_for_its_length() {
    // (At 120 beats a minute a quarter is half a second.)
    let mut p = player(vec![vec![Command::Tempo(120), Command::NoteWait(false), note(69, 48), Command::Wait(96), Command::End]]);
    let sounding = seconds(&mut p, 0.4);
    let a = pitch(&sounding[RATE as usize / 10..]);
    assert!((a - 440.0).abs() < 8.0, "A4: {a} Hz");
    seconds(&mut p, 0.3);
    assert_eq!(loudest(&seconds(&mut p, 0.2)), 0.0, "it ended");
    seconds(&mut p, 0.5);
    assert!(!p.is_playing());
}

#[test]
fn pitch_and_tempo_are_a_hosts_to_change() {
    let song = || vec![vec![Command::Tempo(120), Command::LoopStart(0), note(69, 48), Command::LoopEnd]];
    let mut up = player(song());
    up.set_pitch(12.0);
    let a = pitch(&seconds(&mut up, 0.4)[RATE as usize / 10..]);
    assert!((a - 880.0).abs() < 16.0, "an octave up: {a} Hz");
    let mut fast = player(song());
    fast.set_tempo_scale(2.0);
    seconds(&mut fast, 2.1);
    let mut own = player(song());
    seconds(&mut own, 2.1);
    assert_eq!((fast.loops(), own.loops()), (Some(8), Some(4)));
}

#[test]
fn a_copy_goes_on_as_the_player_does() {
    let mut p = player(vec![vec![Command::Tempo(120), Command::ModDepth(20), Command::LoopStart(0), note(60, 30), note(67, 30), Command::LoopEnd]]);
    seconds(&mut p, 0.7);
    let mut copy = p.clone();
    // (However the samples are asked for.)
    let whole = seconds(&mut p, 0.5);
    let mut frames = vec![[0.0; 2]; whole.len()];
    frames.chunks_mut(549).for_each(|frame| copy.mix(frame, 1.0));
    assert_eq!(whole, frames);
}

#[test]
fn a_solo_track_is_heard_alone() {
    let solo = |track| {
        let mut p = player(vec![vec![Command::Tempo(120), Command::Wait(480), Command::End], vec![note(60, 480), Command::End]]);
        p.set_solo(Some(track));
        loudest(&seconds(&mut p, 0.3))
    };
    assert_eq!(solo(0), 0.0);
    assert!(solo(1) > 0.0);
}

/// What isn't a DS sound archive, or stops short, is refused, not read past.
#[test]
fn other_files_are_refused() {
    assert!(Archive::new(&[]).is_err());
    assert!(Archive::new(&[0; 64]).is_err());
    let mut short = b"SDAT".to_vec();
    short.resize(0x40, 0xFF);
    assert!(Archive::new(&short).and_then(|a| a.sequences()).is_err());
    assert!(ds_file(&[0; 0x20], "data/sound_data.sdat").is_err());
}
