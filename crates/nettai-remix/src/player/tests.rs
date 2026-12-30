use crate::bank::{Bank, Envelope, Instrument, Region, Source};
use crate::player::Player;
use crate::seq::{Command, Sequence, Track};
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
    fast.set_tempo(240.0);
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

#[test]
fn skipped_to_it_is_as_if_played() {
    // Two tracks that loop apart, over longer than what a skip plays unheard.
    let tune = |lengths: [u32; 3]| {
        let mut commands = vec![Command::Tempo(120), Command::LoopStart(0)];
        commands.extend((0..).zip(lengths).map(|(n, length)| note(60 + 5 * n, length)));
        commands.push(Command::LoopEnd);
        commands
    };
    let song = || player(vec![tune([48, 96, 24]), tune([36, 500, 12])]);
    for wanted in [1u32, 100, 5000] {
        let mut played = song();
        // (A tick is two updates at this tempo.)
        let mut ticks = 0;
        while ticks < wanted {
            ticks += played.update();
        }
        let mut skipped = song();
        skipped.skip(wanted);
        let places = |p: &Player| p.tracks.iter().map(|t| (t.at, t.wait, t.jumps)).collect::<Vec<_>>();
        let sounding = |p: &Player| p.voices.iter().map(|v| (v.track, v.key, v.left, v.level, v.age)).collect::<Vec<_>>();
        assert_eq!((places(&skipped), sounding(&skipped)), (places(&played), sounding(&played)), "{wanted} ticks");
        assert!(loudest(&seconds(&mut skipped, 0.05)) > 0.0);
    }
}
