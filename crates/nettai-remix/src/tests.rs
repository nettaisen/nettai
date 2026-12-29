use super::*;
use crate::recipe::Role;
use m4a::bank::*;
use crate::seq::Command as Ds;

/// A recipe's songs name volumes and parts as the arranger looks them up, or it is refused.
#[test]
fn a_recipe_is_checked() {
    let with = |song: &str| Recipe::parse(&format!("[voices]\n[kit]\n[songs.1]\n{song}"), "g/remix.toml");
    assert!(with("levels = { t0v2 = 127, drums = 80, pad = 43 }\nparts.t1 = { program = 6 }\nparts.t1v7 = { program = 6 }").is_ok());
    for wrong in ["levels = { t0v2 = 128 }", "levels = { bass = 1 }", "levels = { t0vx = 1 }", "parts.x1 = { program = 6 }", "looped.t1 = { instrument = { program = 6 }, level = 9 }", "level = 1"] {
        assert!(with(wrong).unwrap_err().starts_with("g/remix.toml: "), "{wrong}");
    }
}

const KIT: VoicegroupId = VoicegroupId(1);

/// A bar's melody on a square, looping from its second beat, and a kick on each of its beats.
fn sound() -> m4a::SoundBank {
    let voice = |kind| Voice { kind, key: 60, pan: None, length: 0, envelope: Envelope::default() };
    let note = |gate, key| Command::Note { gate, key: Some(key), velocity: Some(127) };
    let melody = vec![
        Command::Tempo(75),
        Command::Volume(127),
        Command::Voice(0),
        note(24, 72),
        Command::Wait(24),
        // (The loop: a tied note over its first beat, then two more.)
        note(0, 74),
        Command::Wait(24),
        Command::EndTie { key: Some(74) },
        note(24, 76),
        Command::Wait(48),
        Command::Goto(5),
    ];
    let mut drums = vec![Command::Volume(127), Command::Voice(1)];
    (0..4).for_each(|_| drums.extend([note(6, 36), Command::Wait(24)]));
    drums.push(Command::Goto(4));
    let square = voice(VoiceKind::Square2 { duty: 2, fixed: false });
    let song = Song {
        player: PlayerId(0),
        priority: 0,
        reverb: None,
        voicegroup: VoicegroupId(0),
        tracks: vec![Track { commands: melody }, Track { commands: drums }],
    };
    m4a::SoundBank {
        mixer: MixerConfig { mix_rate: 10512, ds_channels: 4, master_volume: 15, reverb: 0, dac_resolution: 1 },
        players: vec![],
        songs: vec![Some(song)],
        voicegroups: vec![Voicegroup { voices: vec![square, voice(VoiceKind::Drums { kit: KIT })] }, Voicegroup { voices: vec![square; 128] }],
        key_maps: vec![],
        samples: vec![],
        waves: vec![],
    }
}

fn recipe(song: &str) -> Recipe {
    toml::from_str(&format!(
        "[voices]\nsquare_2 = {{ program = 60, shift = -12, role = \"lead\" }}\n[kit]\n36 = \"kick\"\n[songs]\n0 = {{ lead_in = 0{song} }}"
    ))
    .expect("a recipe")
}

/// A note's start, key and length.
type Played = (u32, u8, u32);

/// A track's notes, and its loop's start and end.
fn read(track: &crate::seq::Track) -> (Vec<Played>, Option<(u32, u32)>) {
    let (mut now, mut start, mut notes) = (0, None, Vec::new());
    for command in &track.commands {
        match *command {
            Ds::Wait(n) => now += n,
            Ds::LoopStart(0) => start = Some(now),
            Ds::Note { key, length, .. } => notes.push((now, key, length)),
            Ds::LoopEnd => return (notes, start.map(|s| (s, now))),
            _ => {}
        }
    }
    (notes, None)
}

#[test]
fn a_song_keeps_its_notes_and_its_form() {
    let (sequence, names) = arrange_named(&recipe(""), 0, &sound()).expect("an arrangement");
    assert_eq!(names, ["t0v0", "t0v0 copy", "drums"]);
    let (melody, looped) = read(&sequence.tracks[0]);
    assert_eq!(melody, [(0, 60, 48), (48, 62, 48), (96, 64, 48)], "at the DS's ticks, an octave down");
    assert_eq!(looped, Some((48, 192)));
    assert_eq!(sequence.tracks[0].commands.iter().filter(|c| matches!(c, Ds::Tempo(150))).count(), 2, "set at its start and as it loops");
    // The copy is the melody late, loop and all.
    let (copy, copied) = read(&sequence.tracks[1]);
    let late = copy[0].0;
    assert!(late > 0);
    assert_eq!(copy, melody.iter().map(|&(at, key, length)| (at + late, key, length)).collect::<Vec<_>>());
    assert_eq!(copied, Some((48 + late, 192 + late)));
    // It's sharp of it, though the song has no bends.
    let sharp = |n: usize| sequence.tracks[n].commands.iter().any(|c| matches!(c, Ds::Bend(1..)));
    assert!(sharp(1) && !sharp(0));
    assert_eq!(read(&sequence.tracks[2]).0.iter().map(|n| n.0).collect::<Vec<_>>(), [0, 48, 96, 144]);
}

#[test]
fn a_recipe_gives_a_part_its_instrument_and_volume() {
    let recipe = recipe(", parts = { t0 = { program = 7, role = \"bass\" } }, levels = { t0v0 = 33 }");
    assert_eq!(recipe.songs[&0].parts["t0"].role, Role::Bass);
    let (sequence, names) = arrange_named(&recipe, 0, &sound()).expect("an arrangement");
    assert_eq!(names, ["t0v0", "drums"], "only a lead has a copy");
    let commands = &sequence.tracks[0].commands;
    assert!(commands.contains(&Ds::Program(7)) && commands.contains(&Ds::Volume(33)));
}

/// A part goes to another instrument where the song's loop starts, each half with the loop.
#[test]
fn another_instrument_takes_the_loop() {
    let recipe = recipe(", looped = { t0v0 = { instrument = { program = 74, shift = -24 }, level = 50 } }");
    let (sequence, names) = arrange_named(&recipe, 0, &sound()).expect("an arrangement");
    assert_eq!(names, ["t0v0 looped", "t0v0", "t0v0 copy", "drums"]);
    assert_eq!(read(&sequence.tracks[0]), (vec![(48, 50, 48), (96, 52, 48)], Some((48, 192))));
    assert_eq!(read(&sequence.tracks[1]), (vec![(0, 60, 48)], Some((48, 192))));
    assert!(sequence.tracks[0].commands.contains(&Ds::Program(74)));
}

/// A note's echoes are as far under it as the DS game's, or held through.
#[test]
fn echoes_fall_away_or_are_held() {
    let mut sound = sound();
    let song = sound.songs[0].as_mut().expect("the song");
    let note = |key, velocity| Command::Note { gate: 6, key: Some(key), velocity: Some(velocity) };
    let mut commands = vec![Command::Voice(0)];
    [(60, 100), (60, 80), (60, 60), (62, 100)].into_iter().for_each(|(k, v)| commands.extend([note(k, v), Command::Wait(6)]));
    commands.push(Command::Fine);
    song.tracks[0].commands = commands;
    let play = |held| {
        let recipe = recipe(&format!(", parts = {{ t0 = {{ program = 74, held = {held} }} }}"));
        arrange_named(&recipe, 0, &sound).expect("an arrangement").0.tracks.swap_remove(0)
    };
    assert_eq!(read(&play(true)).0, [(0, 60, 34), (36, 62, 12)]);
    let track = play(false);
    assert_eq!(read(&track).0, [(0, 60, 12), (12, 60, 12), (24, 60, 12), (36, 62, 12)]);
    let hard: Vec<u32> =
        track.commands.iter().filter_map(|c| if let Ds::Note { velocity, .. } = *c { Some(velocity.into()) } else { None }).collect();
    assert_eq!(hard.iter().map(|v| (v * 100 + hard[0] / 2) / hard[0]).collect::<Vec<_>>(), [100, 80, 60, 100], "the DS's own");
}

/// Held notes off the beat are short, and long ones rest before the next.
#[test]
fn a_held_lead_is_clipped() {
    let mut sound = sound();
    let song = sound.songs[0].as_mut().expect("the song");
    let mut commands = vec![Command::Voice(0)];
    for (gate, key) in [(12, 60), (12, 62), (36, 64), (24, 65), (12, 67), (120, 69)] {
        commands.extend([Command::Note { gate, key: Some(key), velocity: Some(127) }, Command::Wait(gate)]);
    }
    commands.push(Command::Fine);
    song.tracks[0].commands = commands;
    let recipe = recipe(", parts = { t0 = { program = 71, held = true } }");
    let track = &arrange_named(&recipe, 0, &sound).expect("an arrangement").0.tracks[0];
    assert_eq!(read(track).0, [(0, 60, 22), (24, 62, 12), (48, 64, 60), (120, 65, 24), (168, 67, 12), (192, 69, 240)]);
    let volumes: Vec<u8> = track.commands.iter().filter_map(|c| if let Ds::Volume(v) = c { Some(*v) } else { None }).collect();
    assert!(volumes.len() > 9 && volumes[volumes.len() - 1] < volumes[0] / 2, "the last fades: {volumes:?}");
}

/// A 16th struck again at once is one note where the recipe joins them; of a bass's, only those on the beat.
#[test]
fn notes_struck_twice_join() {
    let mut sound = sound();
    let song = sound.songs[0].as_mut().expect("the song");
    let note = |key| Command::Note { gate: 6, key: Some(key), velocity: Some(127) };
    let mut commands = vec![Command::Voice(0)];
    [60, 60, 72, 72].into_iter().for_each(|key| commands.extend([note(key), Command::Wait(6)]));
    commands.push(Command::Fine);
    song.tracks[0].commands = commands;
    let played = |role| {
        let recipe = recipe(&format!(", parts = {{ t0 = {{ program = 58, role = \"{role}\", join = true }} }}"));
        read(&arrange_named(&recipe, 0, &sound).expect("an arrangement").0.tracks[0]).0
    };
    assert_eq!(played("lead"), [(0, 60, 24), (24, 72, 24)]);
    assert_eq!(played("bass"), [(0, 60, 24), (24, 72, 12), (36, 72, 12)]);
}

/// A beat takes the place of the song's own kicks.
#[test]
fn a_beat_takes_the_songs_drums() {
    let kicks = |beat| {
        let (sequence, _) = arrange_named(&recipe(&format!(", beat = \"{beat}\"")), 0, &sound()).expect("an arrangement");
        read(&sequence.tracks[2]).0.iter().filter(|n| n.1 == 84).map(|n| n.0 / 12).collect::<Vec<_>>()
    };
    assert_eq!(kicks("floor"), [0, 4, 8, 12]);
    assert_eq!(kicks("backbeat"), [0, 6, 10]);
}

/// nettai's own instruments have every program and drum the recipes name, each with a sound that starts, ends and loops cleanly.
#[test]
fn the_instruments_play_every_recipe() {
    let bank = instruments::bank();
    for game in ["exe4", "exe5", "exe6"] {
        let file = nettai_content::index::content().join(game).join("remix.toml");
        let recipe = Recipe::parse(&std::fs::read_to_string(file).expect("the recipe reads"), game).expect("a recipe");
        let songs = || recipe.songs.values();
        let instruments = recipe.voices.values().chain(songs().flat_map(|s| s.parts.values().chain(s.looped.values().map(|l| &l.instrument))));
        for program in instruments.map(|i| i.program) {
            assert!(bank.region(program, 60).is_some(), "{game}: {program}");
        }
        for drum in recipe.kit.values() {
            let recipe::Drum::Key(key) = *drum else { continue };
            assert!(bank.instruments[0].as_ref().is_some_and(|kit| kit.regions.iter().any(|r| r.0 == key)), "{game}: drum {key}");
        }
    }
    for wave in &bank.waves {
        assert!(wave.data.iter().all(|x| x.is_finite()) && wave.data.iter().any(|x| x.abs() > 0.05));
        if let Some(start) = wave.loop_start {
            let (seam, before) = (wave.data[start] - wave.data[wave.data.len() - 1], wave.data[start] - wave.data[start - 1]);
            assert!((seam - before).abs() < 0.02, "{seam} {before}");
        }
    }
}

/// Rockman EXE 5 DS's own arrangements of the virus battles play on them too: every program its sequences 21 and 37 to 41 name, and
/// every drum of the first kit's.
#[test]
fn the_instruments_play_the_ds_games_own_virus_battles() {
    let bank = instruments::bank();
    let programs = [
        2, 5, 6, 10, 21, 22, 23, 27, 28, 30, 31, 34, 42, 46, 47, 48, 49, 50, 51, 52, 53, 55, 56, 57, 58, 59, 60, 62, 65, 67, 68, 71, 72, 73, 75, 76, 77, 79, 81, 82, 84, 85, 86, 87,
    ];
    for program in programs {
        assert!(bank.region(program, 60).is_some(), "{program}");
    }
    for key in [42, 44, 46, 49, 71, 72, 74, 76, 78, 84, 89, 90, 91, 92, 93] {
        assert!(bank.instruments[0].as_ref().is_some_and(|kit| kit.regions.iter().any(|r| r.0 == key)), "drum {key}");
    }
}
