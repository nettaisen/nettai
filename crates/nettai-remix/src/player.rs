//! Plays a [`Sequence`] on a [`Bank`] as the DS's sound driver does: its 192 Hz update, tempo counter, envelopes, volume
//! and pan curves, vibrato, sweep and portamento.
//!
//! It mixes in floating point with interpolated samples and as many voices as a song asks for, where the DS has 16
//! channels and no interpolation.

use crate::bank::{Bank, Envelope, Region, Source, Wave};
use crate::seq::{Command, QUARTER, Sequence};
use std::sync::Arc;

/// The driver's updates a second: the DS's bus clock by its timer.
pub const UPDATE_RATE: f64 = 33_513_982.0 / (64.0 * 2728.0);
/// The tempo counter's worth of a tick.
const TICK: f64 = 240.0;
/// Silence, in the driver's tenths of a decibel.
const SILENT: i32 = -723;
/// Commands a track runs in one tick before it is taken to be stuck.
const STUCK: usize = 100_000;
/// How much of what [`Player::skip`] passes is played, unheard, for the notes that still sound after it: eight bars.
const WARM: u32 = 8 * 4 * QUARTER;
/// Voices at once; more, and the quietest gives way.
const VOICES: usize = 64;

/// A 0 to 127 volume in tenths of a decibel (its square's).
fn decibels(volume: u8) -> i32 {
    match volume {
        0 => SILENT,
        127.. => 0,
        v => ((400.0 * (v as f64 / 127.0).log10()).round() as i32).max(SILENT + 1),
    }
}

/// What an attack leaves of the level's distance from full, in 256ths an update.
fn attack(rate: u8) -> i32 {
    const FAST: [u8; 19] = [0, 1, 5, 14, 26, 38, 51, 63, 73, 84, 92, 100, 109, 116, 123, 127, 132, 137, 143];
    match rate {
        109.. => FAST[127 - rate.min(127) as usize] as i32,
        r => 255 - r as i32,
    }
}

/// How far a decay or a release falls an update, in 1/128 of a tenth of a decibel.
fn fall(rate: u8) -> i32 {
    match rate {
        127.. => 0xFFFF,
        126 => 0x3C00,
        r if r < 50 => 2 * r as i32 + 1,
        r => 0x1E00 / (126 - r as i32),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Attack,
    Decay,
    Sustain,
    Release,
}

/// A voice's oscillator.
#[derive(Clone, Copy, Debug)]
enum Oscillator {
    Wave { wave: usize, at: f64 },
    Square { duty: u8, phase: f64 },
    Noise { state: u16, phase: f64 },
}

#[derive(Clone, Debug)]
struct Voice {
    track: usize,
    region: Region,
    envelope: Envelope,
    key: u8,
    velocity: u8,
    /// Ticks left; `None`: until its track's next note.
    left: Option<u32>,
    phase: Phase,
    /// In 1/128 of a tenth of a decibel.
    level: i32,
    /// Updates since it started, and the vibrato's place.
    age: u32,
    lfo: u32,
    /// The pitch it slides from, in 1/64 semitone, over `slide_length`
    /// updates (or ticks, where the slide lasts the note).
    slide: i32,
    slide_length: u32,
    slide_at: u32,
    slide_by_tick: bool,
    oscillator: Oscillator,
    /// Where the mix stands (left, right, step a sample), heading for the
    /// update's own.
    gain: [f32; 2],
    /// What it gains a sample, and its pitch against its base key, till the next update.
    rise: [f32; 2],
    ratio: f64,
    fresh: bool,
}

#[derive(Clone, Debug)]
struct TrackState {
    at: usize,
    wait: u32,
    ended: bool,
    calls: Vec<usize>,
    loops: Vec<(usize, u8)>,
    jumps: u32,
    program: u16,
    pan: u8,
    volume: u8,
    expression: u8,
    transpose: i8,
    bend: i8,
    bend_range: u8,
    note_wait: bool,
    tie: bool,
    mod_depth: u8,
    mod_speed: u8,
    mod_type: u8,
    mod_range: u8,
    mod_delay: u16,
    portamento: bool,
    portamento_key: u8,
    portamento_time: u8,
    sweep: i16,
    /// Attack, decay, sustain, release in place of the instruments'.
    envelope: [Option<u8>; 4],
}

impl Default for TrackState {
    fn default() -> TrackState {
        TrackState {
            at: 0,
            wait: 0,
            ended: false,
            calls: Vec::new(),
            loops: Vec::new(),
            jumps: 0,
            program: 0,
            pan: 64,
            volume: 127,
            expression: 127,
            transpose: 0,
            bend: 0,
            bend_range: 2,
            note_wait: true,
            tie: false,
            mod_depth: 0,
            mod_speed: 16,
            mod_type: 0,
            mod_range: 1,
            mod_delay: 0,
            portamento: false,
            portamento_key: 60,
            portamento_time: 0,
            sweep: 0,
            envelope: [None; 4],
        }
    }
}

/// A sequence playing on a bank. A copy is the sound as it stands: played on,
/// each gives the same samples.
#[derive(Clone, Debug)]
pub struct Player {
    bank: Arc<Bank>,
    sequence: Arc<Sequence>,
    rate: f64,
    tracks: Vec<TrackState>,
    voices: Vec<Voice>,
    tempo: u16,
    main_volume: u8,
    counter: f64,
    /// Ticks played.
    ticks: u32,
    /// Samples until the next update.
    until_update: f64,
    /// The host's: a tempo in place of the sequence's, a pitch (semitones) over
    /// its own, and a track of its own to hear.
    host_tempo: Option<f64>,
    pitch: f32,
    solo: Option<usize>,
}

impl Player {
    /// `sequence` from its start, heard at `rate` samples a second.
    pub fn new(bank: Arc<Bank>, sequence: Arc<Sequence>, rate: u32) -> Player {
        Player {
            tracks: vec![TrackState::default(); sequence.tracks.len()],
            bank,
            sequence,
            rate: rate as f64,
            voices: Vec::new(),
            tempo: 120,
            main_volume: 127,
            counter: 0.0,
            ticks: 0,
            until_update: 0.0,
            host_tempo: None,
            pitch: 0.0,
            solo: None,
        }
    }

    pub fn sequence(&self) -> &Arc<Sequence> {
        &self.sequence
    }

    /// Play at this tempo, in beats a minute, whatever the sequence says.
    pub fn set_tempo(&mut self, tempo: f64) {
        self.host_tempo = Some(tempo);
    }

    /// Play this many semitones above the sequence's pitch.
    pub fn set_pitch(&mut self, semitones: f32) {
        self.pitch = semitones;
    }

    /// Sound one track's notes alone (`None`: every track's).
    pub fn set_solo(&mut self, track: Option<usize>) {
        self.solo = track;
    }

    /// The times its tracks have gone back to their loops: the fewest any
    /// playing one has; `None` once every track has ended.
    pub fn loops(&self) -> Option<u32> {
        self.tracks.iter().filter(|t| !t.ended).map(|t| t.jumps).min()
    }

    /// Whether anything still plays or sounds.
    pub fn is_playing(&self) -> bool {
        self.tracks.iter().any(|t| !t.ended) || !self.voices.is_empty()
    }

    /// End its tracks; the notes sounding release.
    pub fn stop(&mut self) {
        for t in &mut self.tracks {
            t.ended = true;
        }
        for v in &mut self.voices {
            v.phase = Phase::Release;
        }
    }

    /// Ticks played since the start.
    pub fn ticks(&self) -> u32 {
        self.ticks
    }

    /// Go `ticks` on, as if they had been played: what sounds then is as far along as it would be.
    pub fn skip(&mut self, ticks: u32) {
        let bare = ticks.saturating_sub(WARM);
        // (No track's notes: the commands alone.)
        let solo = self.solo.replace(usize::MAX);
        (0..bare).for_each(|_| self.tick());
        self.solo = solo;
        let samples = self.rate / UPDATE_RATE;
        let mut left = ticks - bare;
        while left > 0 {
            left = left.saturating_sub(self.update());
            self.aim(samples as usize, 1.0);
            self.pass(samples);
        }
        self.until_update = 0.0;
    }

    /// The voices `samples` on, unheard.
    fn pass(&mut self, samples: f64) {
        for v in &mut self.voices {
            match &mut v.oscillator {
                Oscillator::Wave { wave, at } => {
                    let wave = &self.bank.waves[*wave];
                    *at += v.ratio * wave.rate as f64 / self.rate * samples;
                    if sample(wave, at).is_none() {
                        v.level = SILENT * 128;
                        v.phase = Phase::Release;
                    }
                }
                Oscillator::Square { phase, .. } => {
                    let step = v.ratio * 440.0 * 2f64.powf((v.region.base_key as f64 - 69.0) / 12.0) / self.rate;
                    *phase = (*phase + step * samples).fract();
                }
                // (Noise is noise.)
                Oscillator::Noise { .. } => {}
            }
            // (Its level is the next update's at once.)
            v.fresh = true;
        }
    }

    /// Add the next samples (left, right) to `out`, at `gain`.
    pub fn mix(&mut self, out: &mut [[f32; 2]], gain: f32) {
        let mut done = 0;
        while done < out.len() {
            if self.until_update < 1.0 {
                self.update();
                self.until_update += self.rate / UPDATE_RATE;
                self.aim(self.until_update as usize, gain);
            }
            let n = (self.until_update as usize).min(out.len() - done);
            self.render(&mut out[done..done + n]);
            self.until_update -= n as f64;
            done += n;
        }
    }

    /// One update: how many ticks it ran.
    fn update(&mut self) -> u32 {
        for v in &mut self.voices {
            v.update();
        }
        self.voices.retain(|v| v.level > SILENT * 128 || v.phase == Phase::Attack);
        self.counter += self.host_tempo.unwrap_or(self.tempo as f64);
        let ticks = (self.counter / TICK) as u32;
        self.counter %= TICK;
        (0..ticks).for_each(|_| self.tick());
        ticks
    }

    fn tick(&mut self) {
        self.ticks += 1;
        for v in &mut self.voices {
            if v.slide_by_tick && v.slide_at < v.slide_length {
                v.slide_at += 1;
            }
            if let Some(left) = &mut v.left {
                *left = left.saturating_sub(1);
                if *left == 0 {
                    v.phase = Phase::Release;
                }
            }
        }
        for t in 0..self.tracks.len() {
            if self.tracks[t].ended {
                continue;
            }
            self.tracks[t].wait = self.tracks[t].wait.saturating_sub(1);
            let mut ran = 0;
            while self.tracks[t].wait == 0 && !self.tracks[t].ended {
                self.step(t);
                ran += 1;
                if ran == STUCK {
                    self.tracks[t].ended = true;
                }
            }
            // An ended track's held notes have nothing left to end them.
            if self.tracks[t].ended {
                for v in self.voices.iter_mut().filter(|v| v.track == t && v.left.is_none()) {
                    v.phase = Phase::Release;
                }
            }
        }
    }

    fn step(&mut self, track: usize) {
        let sequence = self.sequence.clone();
        let t = &mut self.tracks[track];
        let Some(&command) = sequence.tracks[track].commands.get(t.at) else {
            t.ended = true;
            return;
        };
        t.at += 1;
        match command {
            Command::Note { key, velocity, length } => {
                if t.note_wait {
                    t.wait = length;
                }
                self.note(track, key, velocity, length);
            }
            Command::Wait(n) => t.wait = n,
            Command::Program(p) => t.program = p,
            Command::Jump(to) => {
                if (to as usize) < t.at {
                    t.jumps += 1;
                }
                t.at = to as usize;
            }
            Command::Call(to) => t.calls.push(std::mem::replace(&mut t.at, to as usize)),
            Command::Return => match t.calls.pop() {
                Some(at) => t.at = at,
                None => t.ended = true,
            },
            Command::LoopStart(n) => t.loops.push((t.at, n)),
            Command::LoopEnd => match t.loops.last_mut() {
                Some((at, 0)) => {
                    t.jumps += 1;
                    t.at = *at;
                }
                Some((_, 1)) => {
                    t.loops.pop();
                }
                Some((at, n)) => {
                    *n -= 1;
                    t.at = *at;
                }
                None => {}
            },
            Command::Pan(v) => t.pan = v,
            Command::Volume(v) => t.volume = v,
            Command::MainVolume(v) => self.main_volume = v,
            Command::Expression(v) => t.expression = v,
            Command::Transpose(v) => t.transpose = v,
            Command::Bend(v) => t.bend = v,
            Command::BendRange(v) => t.bend_range = v,
            Command::NoteWait(v) => t.note_wait = v,
            Command::Tie(v) => {
                t.tie = v;
                for v in self.voices.iter_mut().filter(|v| v.track == track && v.left.is_none()) {
                    v.phase = Phase::Release;
                }
            }
            Command::ModDepth(v) => t.mod_depth = v,
            Command::ModSpeed(v) => t.mod_speed = v,
            Command::ModType(v) => t.mod_type = v,
            Command::ModRange(v) => t.mod_range = v,
            Command::ModDelay(v) => t.mod_delay = v,
            Command::PortamentoKey(v) => {
                t.portamento = true;
                t.portamento_key = (v as i16 + t.transpose as i16).clamp(0, 127) as u8;
            }
            Command::Portamento(v) => t.portamento = v,
            Command::PortamentoTime(v) => t.portamento_time = v,
            Command::Sweep(v) => t.sweep = v,
            Command::Attack(v) => t.envelope[0] = (v != 255).then_some(v),
            Command::Decay(v) => t.envelope[1] = (v != 255).then_some(v),
            Command::Sustain(v) => t.envelope[2] = (v != 255).then_some(v),
            Command::Release(v) => t.envelope[3] = (v != 255).then_some(v),
            Command::Tempo(v) => self.tempo = v,
            Command::End => t.ended = true,
        }
    }

    fn note(&mut self, track: usize, key: u8, velocity: u8, length: u32) {
        let t = &mut self.tracks[track];
        let key = (key as i16 + t.transpose as i16).clamp(0, 127) as u8;
        let from = std::mem::replace(&mut t.portamento_key, key);
        let left = (length > 0 && !t.tie).then_some(length);
        // (A tie's note goes on in the voice sounding.)
        let tied = t.tie.then(|| self.voices.iter_mut().find(|v| v.track == track && v.left.is_none() && v.phase != Phase::Release)).flatten();
        let mut slide = t.sweep as i32;
        if t.portamento {
            slide += (from as i32 - key as i32) * 64;
        }
        let (slide_length, slide_by_tick) = match t.portamento_time as u32 {
            0 => (length, true),
            time => ((time * time * slide.unsigned_abs()) >> 11, false),
        };
        if let Some(v) = tied {
            (v.key, v.velocity, v.slide, v.slide_length, v.slide_at, v.slide_by_tick) = (key, velocity, slide, slide_length, 0, slide_by_tick);
            return;
        }
        for v in self.voices.iter_mut().filter(|v| v.track == track && v.left.is_none()) {
            v.phase = Phase::Release;
        }
        let Some(&region) = self.bank.region(t.program, key) else { return };
        if self.solo.is_some_and(|s| s != track) {
            return;
        }
        let own = region.envelope;
        let envelope = Envelope {
            attack: t.envelope[0].unwrap_or(own.attack),
            decay: t.envelope[1].unwrap_or(own.decay),
            sustain: t.envelope[2].unwrap_or(own.sustain),
            release: t.envelope[3].unwrap_or(own.release),
        };
        if self.voices.len() >= VOICES
            && let Some(quietest) = (0..self.voices.len()).min_by_key(|&i| self.voices[i].level)
        {
            self.voices.swap_remove(quietest);
        }
        self.voices.push(Voice {
            track,
            region,
            envelope,
            key,
            velocity,
            left,
            phase: Phase::Attack,
            level: SILENT * 128,
            age: 0,
            lfo: 0,
            slide,
            slide_length,
            slide_at: 0,
            slide_by_tick,
            oscillator: match region.source {
                Source::Wave(wave) => Oscillator::Wave { wave, at: 0.0 },
                Source::Square { duty } => Oscillator::Square { duty, phase: 0.0 },
                Source::Noise => Oscillator::Noise { state: 0x7FFF, phase: 0.0 },
            },
            gain: [0.0; 2],
            rise: [0.0; 2],
            ratio: 1.0,
            fresh: true,
        });
        // The driver works a new voice's envelope out as it starts it.
        self.voices.last_mut().expect("just added").update();
    }

    /// Where the voices go by the next update, `samples` on: their levels
    /// (risen to evenly) and pitches. (Once an update, however the samples are
    /// asked for.)
    fn aim(&mut self, samples: usize, gain: f32) {
        let master = decibels(self.sequence.volume) + decibels(self.main_volume);
        for v in &mut self.voices {
            let t = &self.tracks[v.track];
            let mut volume = master + decibels(v.velocity) + decibels(t.volume) + decibels(t.expression) + (v.level >> 7);
            let mut pan = v.region.pan as f32 - 64.0 + t.pan as f32;
            // In semitones.
            let mut pitch = v.key as f32 - v.region.base_key as f32 + t.bend as f32 * t.bend_range as f32 / 128.0 + self.pitch;
            if v.slide_at < v.slide_length {
                pitch += v.slide as f32 / 64.0 * (v.slide_length - v.slide_at) as f32 / v.slide_length as f32;
            }
            if t.mod_depth > 0 && v.age > t.mod_delay as u32 {
                let swing = (v.lfo as f32 / 32768.0 * std::f32::consts::TAU).sin() * 127.0 * t.mod_depth as f32 * t.mod_range as f32 / 16384.0;
                match t.mod_type {
                    0 => pitch += swing,
                    1 => volume += (swing * 60.0) as i32,
                    _ => pan += swing * 64.0,
                }
                v.lfo = (v.lfo + ((t.mod_speed as u32) << 6)) & 0x7FFF;
            }
            let loudness = if volume <= SILENT { 0.0 } else { 10f32.powf(volume.min(0) as f32 / 200.0) * gain };
            let right = pan.clamp(0.0, 127.0) / 127.0;
            let goal = [loudness * (1.0 - right), loudness * right];
            if v.fresh {
                v.gain = goal;
                v.fresh = false;
            }
            let n = samples as f32;
            v.rise = [(goal[0] - v.gain[0]) / n, (goal[1] - v.gain[1]) / n];
            v.ratio = 2f64.powf(pitch as f64 / 12.0);
        }
    }

    /// The next samples, none past the next update.
    fn render(&mut self, out: &mut [[f32; 2]]) {
        for v in &mut self.voices {
            let (rise, ratio) = (v.rise, v.ratio);
            let mut place = |out: &mut [f32; 2], s: f32| {
                v.gain = [v.gain[0] + rise[0], v.gain[1] + rise[1]];
                out[0] += s * v.gain[0];
                out[1] += s * v.gain[1];
            };
            match &mut v.oscillator {
                Oscillator::Wave { wave, at } => {
                    let wave = &self.bank.waves[*wave];
                    let step = ratio * wave.rate as f64 / self.rate;
                    for o in out.iter_mut() {
                        let Some(s) = sample(wave, at) else {
                            v.level = SILENT * 128;
                            v.phase = Phase::Release;
                            break;
                        };
                        place(o, s);
                        *at += step;
                    }
                }
                Oscillator::Square { duty, phase } => {
                    let step = ratio * 440.0 * 2f64.powf((v.region.base_key as f64 - 69.0) / 12.0) / self.rate;
                    let high = (*duty as f64 + 1.0) / 8.0;
                    for o in out.iter_mut() {
                        // (Its edges rounded off over a sample: no harsher than the DS's.)
                        let edge = |from: f64| {
                            let d = (*phase - from).rem_euclid(1.0) / step;
                            if d < 1.0 { 2.0 * d - d * d - 1.0 } else if d > 1.0 / step - 1.0 { let d = d - 1.0 / step; d * d + 2.0 * d + 1.0 } else { 0.0 }
                        };
                        let s = if *phase < high { 1.0 } else { -1.0 } + edge(0.0) - edge(high);
                        place(o, s as f32);
                        *phase = (*phase + step).fract();
                    }
                }
                Oscillator::Noise { state, phase } => {
                    let step = (ratio * 440.0 * 2f64.powf((v.region.base_key as f64 - 69.0) / 12.0) * 8.0 / self.rate).min(8.0);
                    for o in out.iter_mut() {
                        *phase += step;
                        while *phase >= 1.0 {
                            *phase -= 1.0;
                            let bit = *state & 1;
                            *state = *state >> 1 ^ if bit != 0 { 0x6000 } else { 0 };
                        }
                        place(o, if *state & 1 != 0 { -1.0 } else { 1.0 });
                    }
                }
            }
        }
    }
}

impl Voice {
    fn update(&mut self) {
        self.age += 1;
        if !self.slide_by_tick && self.slide_at < self.slide_length {
            self.slide_at += 1;
        }
        match self.phase {
            Phase::Attack => {
                self.level = -((-self.level * attack(self.envelope.attack)) >> 8);
                if self.level == 0 {
                    self.phase = Phase::Decay;
                }
            }
            Phase::Decay => {
                let sustain = decibels(self.envelope.sustain) * 128;
                self.level -= fall(self.envelope.decay);
                if self.level <= sustain {
                    self.level = sustain;
                    self.phase = Phase::Sustain;
                }
            }
            Phase::Sustain => {}
            Phase::Release => self.level -= fall(self.envelope.release),
        }
    }
}

/// The wave at `at`, interpolated along a cubic through the samples around
/// it; `at` goes back round its loop. `None`: past its end.
fn sample(wave: &Wave, at: &mut f64) -> Option<f32> {
    let len = wave.data.len();
    if *at >= len as f64 {
        let start = wave.loop_start?;
        *at = start as f64 + (*at - start as f64) % (len - start) as f64;
    }
    let i = *at as usize;
    let f = (*at - i as f64) as f32;
    let next = |n: usize| match (n < len, wave.loop_start) {
        (true, _) => wave.data[n],
        (false, Some(start)) => wave.data[start + (n - len) % (len - start)],
        (false, None) => 0.0,
    };
    let (a, b, c, d) = (if i > 0 { wave.data[i - 1] } else { wave.data[0] }, wave.data[i], next(i + 1), next(i + 2));
    let slope = (c - a) / 2.0;
    let curve = a - 2.5 * b + 2.0 * c - 0.5 * d;
    let bend = (d - a) / 2.0 + 1.5 * (b - c);
    Some(((bend * f + curve) * f + slope) * f + b)
}

#[cfg(test)]
mod tests;
