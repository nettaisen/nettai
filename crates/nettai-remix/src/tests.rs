use super::*;
use crate::recipe::Role;
use m4a::bank::*;
use sdat::seq::Command as Ds;

/// Every game's recipe reads, and names songs, volumes and parts as the arranger looks them up.
#[test]
fn the_games_recipes_read() {
    for game in ["exe4", "exe5", "exe6"] {
        let recipe = Recipe::of(game).expect("a recipe");
        assert!(!recipe.songs.is_empty() && !recipe.kit.is_empty() && !recipe.voices.is_empty(), "{game}");
        for (id, song) in &recipe.songs {
            let part = |name: &str| {
                let rest = name.strip_prefix('t')?;
                let (track, program) = rest.split_once('v').unwrap_or((rest, "0"));
                Some(track.parse::<u8>().is_ok() && program.parse::<u8>().is_ok())
            };
            assert!(song.parts.keys().all(|name| part(name) == Some(true)), "{game} {id}: {:?}", song.parts.keys());
            for (name, &level) in &song.levels {
                assert!(level <= 127 && (name == "drums" || name == "pad" || part(name) == Some(true)), "{game} {id}: {name}");
            }
        }
    }
    assert!(Recipe::of("exe1").is_none());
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
fn read(track: &sdat::Track) -> (Vec<Played>, Option<(u32, u32)>) {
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

/// Only the DS game's ROM is taken: another's, or a file that is no ROM, is refused.
#[test]
fn another_file_is_not_the_ds_games() {
    let mut rom = vec![0; 0x200];
    assert!(sound_archive(&rom).is_err() && sound_archive(&[]).is_err());
    rom[0xC..0x10].copy_from_slice(b"BR6E");
    assert!(sound_archive(&rom).is_err());
    // (Its code, but nothing in it.)
    rom[0xC..0x10].copy_from_slice(b"A5TE");
    assert!(sound_archive(&rom).is_err());
    assert!(Remixer::new(&rom).is_err());
}
