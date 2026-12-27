//! Sequences (`SSEQ`) as typed commands, their jumps resolved.

use crate::archive::{Error, Result, bytes, magic, u8, u16, u32};
use std::collections::HashMap;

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
    /// The archive's volume for it.
    pub volume: u8,
    pub tracks: Vec<Track>,
}

pub(crate) fn read(d: &[u8], volume: u8) -> Result<Sequence> {
    magic(d, b"SSEQ", "not a DS sequence")?;
    let base = u32(d, 0x18)?;
    let mut at = base;
    let mut starts = Vec::new();
    if u8(d, at)? == 0xFE {
        at += 3;
    }
    while u8(d, at)? == 0x93 {
        starts.push(base + address(d, at + 2)?);
        at += 5;
    }
    starts.insert(0, at);
    let tracks = starts.into_iter().map(|start| track(d, base, start)).collect::<Result<_>>()?;
    Ok(Sequence { volume, tracks })
}

fn address(d: &[u8], at: usize) -> Result<usize> {
    let b = bytes(d, at, 3)?;
    Ok(b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16)
}

fn number(d: &[u8], at: &mut usize) -> Result<u32> {
    let mut value = 0u32;
    loop {
        let b = u8(d, *at)?;
        *at += 1;
        value = value << 7 | (b & 0x7F) as u32;
        if b & 0x80 == 0 {
            return Ok(value);
        }
    }
}

/// A track from `start`: its own run of commands, then each run it jumps to
/// or calls that isn't read yet.
fn track(d: &[u8], base: usize, start: usize) -> Result<Track> {
    let mut commands = Vec::new();
    let mut place: HashMap<usize, u32> = HashMap::new();
    // Jumps and calls waiting for their targets' places.
    let mut targets: Vec<(usize, usize)> = Vec::new();
    let mut runs = vec![start];
    while let Some(run) = runs.pop() {
        let mut at = run;
        loop {
            if let Some(&known) = place.get(&at) {
                if at != run {
                    commands.push(Command::Jump(known));
                }
                break;
            }
            place.insert(at, commands.len() as u32);
            let op = u8(d, at)?;
            at += 1;
            let byte = |at: &mut usize| -> Result<u8> {
                *at += 1;
                u8(d, *at - 1)
            };
            let wide = |at: &mut usize| -> Result<u16> {
                *at += 2;
                u16(d, *at - 2)
            };
            let command = match op {
                0..=0x7F => {
                    let velocity = byte(&mut at)?;
                    Command::Note { key: op, velocity, length: number(d, &mut at)? }
                }
                0x80 => Command::Wait(number(d, &mut at)?),
                0x81 => Command::Program(number(d, &mut at)? as u16),
                0x94 | 0x95 => {
                    let target = base + address(d, at)?;
                    at += 3;
                    targets.push((commands.len(), target));
                    runs.push(target);
                    if op == 0x94 { Command::Jump(0) } else { Command::Call(0) }
                }
                0xC0 => Command::Pan(byte(&mut at)?),
                0xC1 => Command::Volume(byte(&mut at)?),
                0xC2 => Command::MainVolume(byte(&mut at)?),
                0xC3 => Command::Transpose(byte(&mut at)? as i8),
                0xC4 => Command::Bend(byte(&mut at)? as i8),
                0xC5 => Command::BendRange(byte(&mut at)?),
                0xC7 => Command::NoteWait(byte(&mut at)? != 0),
                0xC8 => Command::Tie(byte(&mut at)? != 0),
                0xC9 => Command::PortamentoKey(byte(&mut at)?),
                0xCA => Command::ModDepth(byte(&mut at)?),
                0xCB => Command::ModSpeed(byte(&mut at)?),
                0xCC => Command::ModType(byte(&mut at)?),
                0xCD => Command::ModRange(byte(&mut at)?),
                0xCE => Command::Portamento(byte(&mut at)? != 0),
                0xCF => Command::PortamentoTime(byte(&mut at)?),
                0xD0 => Command::Attack(byte(&mut at)?),
                0xD1 => Command::Decay(byte(&mut at)?),
                0xD2 => Command::Sustain(byte(&mut at)?),
                0xD3 => Command::Release(byte(&mut at)?),
                0xD4 => Command::LoopStart(byte(&mut at)?),
                0xD5 => Command::Expression(byte(&mut at)?),
                // Channel priority: a player with a voice for every note has no use for it.
                0xC6 => {
                    at += 1;
                    Command::Wait(0)
                }
                0xE0 => Command::ModDelay(wide(&mut at)?),
                0xE1 => Command::Tempo(wide(&mut at)?),
                0xE3 => Command::Sweep(wide(&mut at)? as i16),
                0xFC => Command::LoopEnd,
                0xFD => Command::Return,
                0xFF => Command::End,
                _ => return Err(Error("a sequence command this doesn't read")),
            };
            commands.push(command);
            if matches!(command, Command::Jump(_) | Command::Return | Command::End) {
                break;
            }
        }
    }
    for (at, target) in targets {
        let to = place[&target];
        commands[at] = match commands[at] {
            Command::Jump(_) => Command::Jump(to),
            _ => Command::Call(to),
        };
    }
    Ok(Track { commands })
}
