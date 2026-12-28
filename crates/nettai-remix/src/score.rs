//! A game's song as a score: each track's notes and controls, at the DS's
//! ticks (two to one of the game's).

use m4a::bank::{Command, SoundBank, Song, Track, Voice, VoiceKind, VoicegroupId};
use std::collections::HashMap;

/// DS ticks to one of the game's.
pub const TICKS: u32 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Note {
    pub at: u32,
    pub length: u32,
    /// As it sounds, its track's key shift added.
    pub key: u8,
    /// The kit's key it names, on a drum kit.
    pub kit_key: Option<u8>,
    pub velocity: u8,
    /// The voicegroup's program, and the voice it plays there.
    pub program: u8,
    pub voice: Voice,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Volume(u8),
    Pan(u8),
    /// 64: none.
    Bend(u8),
    BendRange(u8),
}

#[derive(Clone, Debug, Default)]
pub struct Part {
    pub notes: Vec<Note>,
    pub controls: Vec<(u32, Control)>,
    /// Where it loops from, if it does: at its end.
    pub loop_start: Option<u32>,
    pub end: u32,
}

#[derive(Clone, Debug)]
pub struct Score {
    /// Beats a minute.
    pub tempo: Vec<(u32, u16)>,
    pub tracks: Vec<Part>,
}

/// Commands read before a track is taken to be stuck.
const STUCK: usize = 1_000_000;

pub fn read(bank: &SoundBank, song: &Song) -> Score {
    let mut tempo = Vec::new();
    let tracks = song.tracks.iter().map(|t| track(bank, song, t, &mut tempo)).collect();
    Score { tempo, tracks }
}

fn track(bank: &SoundBank, song: &Song, track: &Track, tempo: &mut Vec<(u32, u16)>) -> Part {
    let mut part = Part::default();
    let (mut at, mut tick) = (0usize, 0u32);
    let (mut program, mut key, mut velocity, mut shift) = (0u8, 60u8, 127u8, 0i8);
    let mut calls = Vec::new();
    let mut repeats: HashMap<usize, u8> = HashMap::new();
    let mut reached: HashMap<usize, u32> = HashMap::new();
    // Tied notes sounding: each one's place in the part's notes.
    let mut ties: Vec<(u8, usize)> = Vec::new();
    for _ in 0..STUCK {
        reached.entry(at).or_insert(tick);
        let Some(&command) = track.commands.get(at) else { break };
        at += 1;
        match command {
            Command::Note { gate, key: k, velocity: v } => {
                (key, velocity) = (k.unwrap_or(key), v.unwrap_or(velocity));
                let Some((voice, kit_key)) = voice(bank, song, program, key) else { continue };
                let sounded = (key as i16 + shift as i16).clamp(0, 127) as u8;
                if gate == 0 {
                    ties.push((key, part.notes.len()));
                }
                part.notes.push(Note { at: tick, length: gate as u32 * TICKS, key: sounded, kit_key, velocity, program, voice });
            }
            Command::EndTie { key: k } => {
                key = k.unwrap_or(key);
                if let Some(i) = ties.iter().position(|t| t.0 == key) {
                    let note = &mut part.notes[ties.remove(i).1];
                    note.length = (tick - note.at).max(1);
                }
            }
            Command::Wait(n) => tick += n as u32 * TICKS,
            Command::Voice(v) => program = v,
            Command::KeyShift(s) => shift = s,
            Command::Tempo(half) => tempo.push((tick, half as u16 * 2)),
            Command::Volume(v) => part.controls.push((tick, Control::Volume(v))),
            Command::Pan(v) => part.controls.push((tick, Control::Pan(v))),
            Command::Bend(v) => part.controls.push((tick, Control::Bend(v))),
            Command::BendRange(v) => part.controls.push((tick, Control::BendRange(v))),
            Command::Call(to) => calls.push(std::mem::replace(&mut at, to as usize)),
            Command::Return => {
                if let Some(back) = calls.pop() {
                    at = back;
                }
            }
            Command::Repeat { count, target } => {
                let done = repeats.entry(at).or_insert(0);
                *done += 1;
                if *done < count {
                    at = target as usize;
                } else {
                    repeats.remove(&at);
                }
            }
            Command::Goto(to) => {
                part.loop_start = reached.get(&(to as usize)).copied().filter(|&start| start < tick);
                break;
            }
            Command::Fine => break,
            // The driver's own vibrato, echo and tuning: the DS parts have theirs.
            _ => {}
        }
    }
    for (_, i) in ties {
        part.notes[i].length = (tick - part.notes[i].at).max(1);
    }
    part.end = tick;
    part
}

/// The voice a key of a program plays, and the key's name in its kit.
fn voice(bank: &SoundBank, song: &Song, program: u8, key: u8) -> Option<(Voice, Option<u8>)> {
    let group = |g: VoicegroupId, i: usize| bank.voicegroups.get(g.0 as usize)?.voices.get(i).copied();
    let voice = group(song.voicegroup, program as usize)?;
    match voice.kind {
        VoiceKind::Drums { kit } => Some((group(kit, key as usize)?, Some(key))),
        VoiceKind::Split { group: g, map } => Some((group(g, bank.key_maps.get(map.0 as usize)?.0[key as usize & 127] as usize)?, None)),
        VoiceKind::Silent => None,
        _ => Some((voice, None)),
    }
}

/// A voice's name in a recipe.
pub fn voice_name(voice: &Voice) -> String {
    match voice.kind {
        VoiceKind::DirectSound { sample, .. } => format!("sample_{}", sample.0),
        VoiceKind::Square1 { duty, .. } | VoiceKind::Square2 { duty, .. } => format!("square_{duty}"),
        VoiceKind::Wave { wave, .. } => format!("wave_{}", wave.0),
        VoiceKind::Noise { .. } => "noise".into(),
        _ => "none".into(),
    }
}
