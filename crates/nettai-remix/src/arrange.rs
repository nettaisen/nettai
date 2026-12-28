//! A game's song written for the DS game's instruments.

use crate::beat::RUSH;
use crate::recipe::{Drum, Echoes, Instrument, Recipe, Role, Song};
use crate::score::{self, Control, Note, Part, Score};
use crate::seq::{self, Command, Sequence, Track};
use m4a::SongId;
use std::collections::BTreeMap;

const BEAT: u32 = seq::QUARTER;
const SIXTEENTH: u32 = BEAT / 4;
const EIGHTH: u32 = BEAT / 2;
const BAR: u32 = 4 * BEAT;
/// Full: the parts' own volumes set how loud a song is.
const VOLUME: u8 = 127;
/// The delayed copy of a melody: how late it plays, and what of its volume.
const DELAY: u32 = 30;
const DELAY_VOLUME: f32 = 0.56;
const DELAY_PAN: u8 = 112;
/// How sharp it is, in 128ths of a semitone: a step of the DS game's bends, which go an octave each way.
const DELAY_SHARP: i16 = 12;
/// How far a part's bends go before it says, in semitones.
const BEND_RANGE: u8 = 2;
/// A part's volume before its recipe gives one.
const LEVEL: u8 = 80;
/// What the melodies and chords keep of theirs: the DS game's mixes have the
/// bass and the drums in front (3 dB, where the GBA's have them level).
const BEHIND: f32 = 0.84;
/// The kit's program, and its keys.
const KIT: u16 = 0;
const KICK: u8 = 84;
const SNARE: u8 = 86;
const CRASH: u8 = 49;
/// The hi-hats, closed and open, on the left and on the right.
const HATS: [[u8; 2]; 2] = [[75, 76], [77, 78]];
/// The hi-hats' bar: the 16th, open or not, and how hard.
const GROOVE: [(u32, bool, u8); 13] = [
    (0, false, 80),
    (1, false, 60),
    (2, true, 70),
    (4, false, 80),
    (5, false, 60),
    (6, true, 70),
    (8, false, 80),
    (9, false, 60),
    (10, true, 70),
    (12, false, 80),
    (13, false, 60),
    (14, false, 100),
    (15, false, 60),
];
/// Its fourth bar's second half: a 16th on the left, a 16th on the right.
const GROOVE_TURN: [u8; 8] = [80, 60, 100, 60, 80, 60, 100, 60];
/// The bars of a phrase, and the hits a song needs in the last one's second
/// half to have a fill there.
const PHRASE: u32 = 8;
const FILL_FROM: usize = 4;
/// The kit's toms, and those of a bar that is a break of the song's own: no beat goes over it.
const TOMS: [u8; 5] = [87, 88, 89, 91, 93];
const BREAK_FROM: usize = 3;
/// The hi-hats a bar of the song's own needs for the groove to take it.
const GROOVE_FROM: usize = 6;
/// The held pad's program, and the lowest key it plays.
const PAD: u16 = 77;
const PAD_LOW: u8 = 55;
const PAD_LEVEL: u8 = 50;
/// How long a held note fades out for, if it's longer than a bar, and what of its volume it ends at.
const FADE: u32 = 2 * BEAT;
const FADE_TO: f32 = 0.32;
/// A slide up into a note: semitones under it, a tick each.
const SLIDE: [f32; 2] = [-3.0, -1.5];
/// A held note's end before the next one's start.
const GAP: u32 = 2;

/// A track being written: commands by when they run.
#[derive(Default)]
struct Writer {
    events: Vec<(u32, Command)>,
    loop_start: Option<u32>,
    end: u32,
}

impl Writer {
    fn new(part: &Part) -> Writer {
        Writer { events: vec![(0, Command::NoteWait(false))], loop_start: part.loop_start, end: part.end }
    }

    fn add(&mut self, at: u32, command: Command) {
        self.events.push((at, command));
    }

    /// The same, `by` ticks later, its loop with it.
    fn delayed(mut self, by: u32) -> Writer {
        for (at, _) in &mut self.events {
            *at += by;
        }
        self.loop_start = self.loop_start.map(|s| s + by);
        self.end += by;
        self
    }

    fn finish(mut self) -> Track {
        // (In the order written at a tick, the loop's start before any.)
        self.events.sort_by_key(|e| e.0);
        let mut commands = Vec::new();
        let (mut now, mut to_start) = (0, self.loop_start);
        let wait = |commands: &mut Vec<Command>, now: &mut u32, to: u32| {
            if to > *now {
                commands.push(Command::Wait(to - *now));
                *now = to;
            }
        };
        for (at, command) in self.events.into_iter().filter(|e| e.0 < self.end) {
            if let Some(start) = to_start.filter(|&s| s <= at) {
                wait(&mut commands, &mut now, start);
                commands.push(Command::LoopStart(0));
                to_start = None;
            }
            wait(&mut commands, &mut now, at);
            commands.push(command);
        }
        if let Some(start) = to_start {
            wait(&mut commands, &mut now, start);
            commands.push(Command::LoopStart(0));
        }
        wait(&mut commands, &mut now, self.end);
        commands.push(if self.loop_start.is_some() { Command::LoopEnd } else { Command::End });
        Track { commands }
    }
}

/// The game's volumes and velocities are amplitudes; the DS's, their roots.
fn root(value: u8) -> u8 {
    (127.0 * (value.min(127) as f32 / 127.0).sqrt()).round() as u8
}

fn behind(level: u8) -> u8 {
    (level as f32 * BEHIND).round() as u8
}

/// `notes` with each 16th struck again at once on its key as one note: the GBA's
/// way to a hard start, which the DS game leaves out. A bass's only on the
/// beat: its octaves above stay as they are.
fn joined(notes: &[Note], role: Role, lead_in: u32) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    // (Whether the last is one already.)
    let mut whole = false;
    for &note in notes {
        let again = |last: &&mut Note| {
            let on_beat = last.at % BEAT == lead_in % BEAT;
            last.key == note.key && last.at + SIXTEENTH == note.at && (role != Role::Bass || on_beat)
        };
        if let Some(last) = out.last_mut().filter(|_| !whole).filter(again) {
            last.length = SIXTEENTH + note.length;
            whole = true;
        } else {
            out.push(note);
            whole = false;
        }
    }
    out
}

/// `notes` with their echoes as the DS game's leads play them. Quiet ones are
/// twice as many decibels under their note: that game's have the same
/// velocities, 80, 60 and 40 to its 100, and its are squared.
fn echoed(notes: &[Note], echoes: Echoes, lead_in: u32) -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    // How hard the note was struck that an echo is of.
    let mut struck = 0u8;
    for &note in notes {
        let last = out.last_mut().filter(|last| last.key == note.key && last.at + last.length + GAP >= note.at && note.velocity < struck);
        match (last, echoes) {
            (Some(last), Echoes::Held) => last.length = note.at + note.length - last.at,
            (Some(_), Echoes::Quiet) => {
                let velocity = (struck as f32 * (note.velocity as f32 / struck as f32).powi(2)).round().max(1.0) as u8;
                out.push(Note { velocity, ..note });
            }
            (None, _) => {
                struck = note.velocity;
                out.push(note);
            }
        }
    }
    if echoes == Echoes::Held {
        for n in 1..out.len() {
            let (from, room) = (out[n - 1].at, out[n].at.saturating_sub(out[n - 1].at));
            // (To the nearest 8th: a song's notes may be a tick off its bars.)
            let off_beat = (from + BEAT + SIXTEENTH - lead_in % BEAT) / EIGHTH % 2 == 1;
            let most = match out[n - 1].length {
                length @ (EIGHTH | BEAT) if off_beat => length / 2,
                length @ BEAT.. => length - SIXTEENTH,
                length => length,
            };
            out[n - 1].length = most.min(room.saturating_sub(GAP).max(1));
        }
    }
    out
}

/// Song `id` of `sound` arranged by `recipe`; `None` if either lacks it.
pub fn arrange(recipe: &Recipe, id: u16, sound: &m4a::SoundBank) -> Option<Sequence> {
    arrange_named(recipe, id, sound).map(|(sequence, _)| sequence)
}

/// The same, with what each of its tracks is: a part (`t1v7`), its delayed copy
/// (`t1v7 copy`), what takes it over (`t1v7 later`), `drums` or `pad`.
pub fn arrange_named(recipe: &Recipe, id: u16, sound: &m4a::SoundBank) -> Option<(Sequence, Vec<String>)> {
    let plan = recipe.songs.get(&id)?;
    let score = score::read(sound, sound.song(SongId(id))?);
    let (mut tracks, mut names) = (Vec::new(), Vec::new());
    let mut chords: Vec<(u32, u32)> = Vec::new();
    for (n, part) in score.tracks.iter().enumerate() {
        // Each of the track's programs is a part of its own.
        let mut programs: BTreeMap<u8, Vec<Note>> = BTreeMap::new();
        for note in part.notes.iter().filter(|n| n.kit_key.is_none()) {
            programs.entry(note.program).or_default().push(*note);
        }
        let mut played: Vec<(String, Vec<Note>, Instrument, u8)> = Vec::new();
        for (program, mut notes) in programs {
            let name = format!("t{n}v{program}");
            // What another instrument takes over is a part of its own too.
            if let Some(later) = plan.later.get(&name) {
                let rest = notes.split_off(notes.partition_point(|note| note.at < later.from * score::TICKS));
                played.push((format!("{name} later"), rest, later.instrument, later.level));
            }
            let named = plan.parts.get(&name).or_else(|| plan.parts.get(&format!("t{n}")));
            let Some(first) = notes.first() else { continue };
            let Some(&instrument) = named.or_else(|| recipe.voices.get(&score::voice_name(&first.voice))) else { continue };
            let own = plan.levels.get(&name).copied().unwrap_or(LEVEL);
            played.push((name, notes, instrument, own));
        }
        for (name, notes, instrument, own) in played {
            let slides: Vec<u32> = plan.slides.get(&name).into_iter().flatten().map(|at| at * score::TICKS).collect();
            let level = if instrument.role == Role::Bass { own } else { behind(own) };
            let notes = if instrument.join { joined(&notes, instrument.role, plan.lead_in * 2) } else { notes };
            let notes = instrument.echoes.map_or_else(|| notes.clone(), |echoes| echoed(&notes, echoes, plan.lead_in * 2));
            if instrument.role == Role::Backing {
                chords.extend(notes.iter().filter(|n| n.length >= BEAT).map(|n| (n.at, n.at + n.length)));
            }
            tracks.push(voice(part, &notes, &slides, instrument, level, false).finish());
            names.push(name.clone());
            if instrument.role == Role::Lead {
                let level = (level as f32 * DELAY_VOLUME).round() as u8;
                tracks.push(voice(part, &notes, &slides, instrument, level, true).delayed(DELAY).finish());
                names.push(format!("{name} copy"));
            }
        }
    }
    if let Some(track) = drums(&score, recipe, plan) {
        tracks.push(track);
        names.push("drums".into());
    }
    if plan.pad
        && let Some(track) = pad(&score, recipe, plan, &chords)
    {
        tracks.push(track);
        names.push("pad".into());
    }
    // The first track sets the tempo.
    let first: &mut Track = tracks.first_mut()?;
    *first = with_tempo(std::mem::take(first), &score);
    Some((Sequence { volume: VOLUME, tracks }, names))
}

fn voice(part: &Part, notes: &[Note], slides: &[u32], instrument: Instrument, level: u8, copy: bool) -> Writer {
    let mut w = Writer::new(part);
    // Its bends and their ranges, for what slides from them.
    let mut set: Vec<(u32, i16, u8)> = vec![(0, 0, BEND_RANGE)];
    // (The vibrato and bends as the DS game sets its leads' and basses'.)
    let vibrato = match instrument.role {
        Role::Lead | Role::Echo => Some((6, 31)),
        Role::Bass => Some((3, 28)),
        Role::Backing => None,
    };
    w.add(0, Command::Program(instrument.program));
    w.add(0, Command::Volume(level));
    if let Some((depth, speed)) = vibrato {
        w.add(0, Command::ModDelay(14));
        w.add(0, Command::ModDepth(depth));
        w.add(0, Command::ModSpeed(speed));
    }
    if copy {
        w.add(0, Command::Pan(DELAY_PAN));
    }
    // (A little sharp, a copy rubs against the melody.)
    let (mut bend, mut range) = (0, BEND_RANGE);
    let bent = |bend: i16, range: u8| {
        let sharp = if copy { (DELAY_SHARP / range.max(1) as i16).max(1) } else { 0 };
        Command::Bend((bend + sharp).clamp(-128, 127) as i8)
    };
    if copy {
        w.add(0, bent(bend, range));
    }
    for &(at, control) in &part.controls {
        match control {
            Control::Volume(v) => w.add(at, Command::Expression(root(v))),
            Control::Pan(_) if copy => {}
            Control::Pan(v) => w.add(at, Command::Pan(v)),
            Control::Bend(v) => {
                bend = (v as i16 - 64) * 2;
                set.push((at, bend, range));
                w.add(at, bent(bend, range));
            }
            Control::BendRange(v) => {
                range = v;
                set.push((at, bend, range));
                w.add(at, Command::BendRange(v));
                if copy {
                    w.add(at, bent(bend, range));
                }
            }
        }
    }
    for &at in slides.iter().filter(|&&at| notes.iter().any(|n| n.at == at)) {
        let &(_, bend, range) = set.iter().rev().find(|s| s.0 <= at).unwrap_or(&set[0]);
        let under = SLIDE.map(|semitones| bend + (semitones * 128.0 / range.max(1) as f32) as i16);
        (at..).zip(under.into_iter().chain([bend])).for_each(|(at, bend)| w.add(at, bent(bend, range)));
    }
    for note in notes.iter().filter(|n| instrument.echoes == Some(Echoes::Held) && n.length > BAR) {
        let end = note.at + note.length;
        for at in (0..FADE).step_by(GAP as usize) {
            let left = 1.0 - (1.0 - FADE_TO) * at as f32 / FADE as f32;
            w.add(end - FADE + at, Command::Volume((level as f32 * left).round() as u8));
        }
        // (Back once it's silent.)
        w.add(end + GAP, Command::Volume(level));
    }
    for note in notes {
        let key = (note.key as i16 + instrument.shift as i16).clamp(0, 127) as u8;
        w.add(note.at, Command::Note { key, velocity: root(note.velocity), length: note.length.max(1) });
    }
    w
}

fn with_tempo(track: Track, score: &Score) -> Track {
    // Into the track's own time: its waits split where a tempo changes. The
    // tempo is set again as the loop goes back.
    let mut tempo = score.tempo.clone();
    let at_loop = |start: u32| score.tempo.iter().take_while(|t| t.0 <= start).last().map(|t| t.1);
    let (mut commands, mut now) = (Vec::new(), 0u32);
    let set = |commands: &mut Vec<Command>, tempo: &mut Vec<(u32, u16)>, now: u32| {
        while tempo.first().is_some_and(|t| t.0 <= now) {
            commands.push(Command::Tempo(tempo.remove(0).1));
        }
    };
    set(&mut commands, &mut tempo, 0);
    for command in track.commands {
        if let Command::Wait(n) = command {
            let to = now + n;
            while let Some(next) = tempo.first().map(|t| t.0).filter(|&t| t < to) {
                if next > now {
                    commands.push(Command::Wait(next - now));
                }
                now = next;
                set(&mut commands, &mut tempo, now);
            }
            commands.push(Command::Wait(to - now));
            now = to;
            set(&mut commands, &mut tempo, now);
        } else {
            commands.push(command);
            if command == Command::LoopStart(0) {
                commands.extend(at_loop(now).map(Command::Tempo));
            }
        }
    }
    Track { commands }
}

/// The song's drums on the DS's kit.
fn drums(score: &Score, recipe: &Recipe, plan: &Song) -> Option<Track> {
    let lead_in = plan.lead_in * 2;
    // The tracks that play a kit, or the noise alone; the longest one's loop is the drums'.
    let mut hits: Vec<(u32, Drum, u8)> = Vec::new();
    let mut form: Option<&Part> = None;
    for part in &score.tracks {
        let before = hits.len();
        hits.extend(part.notes.iter().filter_map(|n| Some((n.at, *recipe.kit.get(&n.kit_key?)?, n.velocity))));
        if hits.len() > before && form.is_none_or(|f| part.end > f.end) {
            form = Some(part);
        }
    }
    let form = form?;
    hits.sort_by_key(|h| h.0);
    let bar_of = |at: u32| (at + BAR).saturating_sub(lead_in) / BAR;
    let start_of = |bar: u32| (bar * BAR + lead_in).checked_sub(BAR);
    let mut by_bar: BTreeMap<u32, Vec<(u32, Drum, u8)>> = BTreeMap::new();
    for &hit in &hits {
        by_bar.entry(bar_of(hit.0)).or_default().push(hit);
    }
    // The phrases go from the loop's first bar.
    let first = form.loop_start.map_or(1, bar_of);
    let place = |bar: u32| (bar + PHRASE * first - first) % PHRASE;
    let loudest = |what: Drum| hits.iter().filter(|h| h.1 == what).map(|h| h.2).max().unwrap_or(127) as f32;
    let (kick, snare) = (loudest(Drum::Kick), loudest(Drum::Snare));
    let mut w = Writer::new(form);
    w.add(0, Command::Program(KIT));
    w.add(0, Command::Volume(plan.levels.get("drums").copied().unwrap_or(LEVEL)));
    let mut hit = |at: u32, key: u8, velocity: u8| w.add(at, Command::Note { key, velocity, length: SIXTEENTH });
    for (bar, own) in by_bar {
        let is_hat = |d: Drum| matches!(d, Drum::Hat | Drum::OpenHat);
        let is_tom = |d: Drum| matches!(d, Drum::Key(key) if TOMS.contains(&key));
        let count = |is: &dyn Fn(Drum) -> bool| own.iter().filter(|h| is(h.1)).count();
        let beat = plan
            .beat
            .zip(start_of(bar))
            .filter(|_| count(&|d| d == Drum::Kick) >= 2 && count(&is_tom) < BREAK_FROM);
        let groove = start_of(bar).filter(|_| beat.is_some() || count(&is_hat) >= GROOVE_FROM);
        if let Some(start) = groove {
            let turns = beat.is_some() && place(bar) % 4 == 3;
            for &(n, open, velocity) in GROOVE.iter().filter(|g| !turns || g.0 < 8) {
                hit(start + n * SIXTEENTH, HATS[(n / 4 % 2) as usize][open as usize], velocity);
            }
            for (n, velocity) in (0..).zip(GROOVE_TURN).filter(|_| turns) {
                hit(start + (8 + n) * SIXTEENTH, HATS[(n % 2) as usize][0], velocity);
            }
        }
        if let Some((beat, start)) = beat {
            let late = own.iter().filter(|h| h.0 >= start + BAR / 2 && (h.1 == Drum::Snare || is_tom(h.1))).count();
            let fills = place(bar) == PHRASE - 1 && late >= FILL_FROM;
            beat.kick().iter().for_each(|&(n, v)| hit(start + n * SIXTEENTH, KICK, v));
            beat.snare()
                .iter()
                .filter(|h| !fills || h.0 < 8)
                .for_each(|&(n, v)| hit(start + n * SIXTEENTH, SNARE, v));
            RUSH.iter().filter(|_| fills).for_each(|&(n, v)| hit(start + n * SIXTEENTH, SNARE, v));
        }
        for (at, drum, velocity) in own {
            let hard = |of: f32, most: f32| (most * (velocity as f32 / of).sqrt()).round().min(127.0) as u8;
            let side = ((at + BAR).saturating_sub(lead_in) / BEAT % 2) as usize;
            match drum {
                Drum::Hat | Drum::OpenHat if groove.is_some() => {}
                Drum::Kick | Drum::Snare if beat.is_some() => {}
                Drum::Hat => hit(at, HATS[side][0], hard(127.0, 100.0)),
                Drum::OpenHat => hit(at, HATS[side][1], hard(127.0, 100.0)),
                Drum::Kick => hit(at, KICK, hard(kick, 127.0)),
                Drum::Snare => hit(at, SNARE, hard(snare, 110.0)),
                Drum::Key(key) => hit(at, key, hard(127.0, 127.0)),
            }
        }
    }
    // A crash where the loop comes round, if the song has none of its own there.
    if let Some(start) = form.loop_start
        && !hits.iter().any(|h| h.1 == Drum::Key(CRASH) && h.0.abs_diff(start) < BEAT)
        && plan.pad
    {
        hit(start.next_multiple_of(BEAT) + lead_in % BEAT, CRASH, 90);
    }
    Some(w.finish())
}

/// A pad on the song's harmony, half a bar at a time: two notes of the triad
/// its single lines spell, only ones they play. Where a chord of the song's own
/// sounds, it rests.
fn pad(score: &Score, recipe: &Recipe, plan: &Song, chords: &[(u32, u32)]) -> Option<Track> {
    const HALF: u32 = BAR / 2;
    let form = score.tracks.iter().max_by_key(|p| p.end)?;
    let mut lines: Vec<(u32, u32, u8, f32)> = Vec::new();
    for (n, part) in score.tracks.iter().enumerate() {
        for note in part.notes.iter().filter(|n| n.kit_key.is_none()) {
            let name = score::voice_name(&note.voice);
            // A sample may be a chord, or tuned to another key: the squares and the wave are what they say.
            if !name.starts_with("square") && !name.starts_with("wave") {
                continue;
            }
            let instrument = plan.parts.get(&format!("t{n}")).or_else(|| recipe.voices.get(&name));
            let bass = instrument.is_some_and(|i| i.role == Role::Bass);
            lines.push((note.at, note.at + note.length, note.key % 12, if bass { 2.0 } else { 1.0 }));
        }
    }
    let mut w = Writer::new(form);
    w.add(0, Command::Program(PAD));
    w.add(0, Command::Volume(behind(plan.levels.get("pad").copied().unwrap_or(PAD_LEVEL))));
    let mut held: Option<(u32, u32, [u8; 2])> = None;
    let mut last = [60u8, 64u8];
    let mut start = plan.lead_in * 2;
    let mut play = |held: Option<(u32, u32, [u8; 2])>| {
        if let Some((from, to, keys)) = held {
            keys.iter().for_each(|&key| w.add(from, Command::Note { key, velocity: 100, length: to - from }));
        }
    };
    while start + HALF <= form.end + plan.lead_in * 2 {
        let end = (start + HALF).min(form.end);
        let mut weight = [0f32; 12];
        for &(from, to, pitch, w) in &lines {
            let over = to.min(end).saturating_sub(from.max(start));
            weight[pitch as usize] += w * over as f32;
        }
        let total: f32 = weight.iter().sum();
        let taken = chords.iter().any(|&(from, to)| from < end && to > start);
        let triad = (0..12usize)
            .flat_map(|root| [(root, 3), (root, 4)])
            .map(|(root, third)| {
                let tones = [root, (root + third) % 12, (root + 7) % 12];
                (weight[tones[0]] * 1.2 + weight[tones[1]] + weight[tones[2]], tones)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let keys = triad.filter(|t| !taken && total > 0.0 && t.0 > total * 0.6).and_then(|(_, tones)| {
            let mut sounded: Vec<usize> = tones.into_iter().filter(|&t| weight[t] > total * 0.04).collect();
            // The third says most, the root least: the bass has it.
            sounded.sort_by_key(|&t| [2, 0, 1][tones.iter().position(|&x| x == t).unwrap_or(0)]);
            let &[a, b, ..] = sounded.as_slice() else { return None };
            let near = |tone: usize, to: u8| {
                (PAD_LOW..PAD_LOW + 16).filter(|k| (*k % 12) as usize == tone).min_by_key(|k| k.abs_diff(to)).unwrap_or(PAD_LOW)
            };
            let mut keys = [near(a, last[0]), near(b, last[1])];
            keys.sort();
            (keys[0] != keys[1]).then_some(keys)
        });
        match (held, keys) {
            (Some((from, to, was)), Some(keys)) if was == keys && to == start => held = Some((from, end, was)),
            _ => {
                play(held.take());
                held = keys.map(|keys| (start, end, keys));
            }
        }
        if let Some(keys) = keys {
            last = keys;
        }
        start += HALF;
    }
    play(held);
    Some(w.finish())
}
