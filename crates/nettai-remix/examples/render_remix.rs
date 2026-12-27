//! Render games' songs as remixed, into WAV files:
//!
//!     render_remix <exe5.nds> <out folder> <game>:<song>... [--seconds S] [--recipe FILE] [--solos]
//!
//! `--recipe FILE` arranges by that recipe, not the game's own (to try one).
//! With `--solos`, each track of the remix and of the game's own song is a file
//! of its own too (`ds<n>`, `gba<n>`), and `-parts.txt` says which part each is.

use std::sync::Arc;

const RATE: u32 = 32768;

fn write(path: &str, samples: &[[f32; 2]]) {
    let mut w = Vec::with_capacity(44 + samples.len() * 8);
    w.extend(b"RIFF");
    w.extend((36 + samples.len() as u32 * 8).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
    w.extend(RATE.to_le_bytes());
    w.extend((RATE * 8).to_le_bytes());
    w.extend(b"\x08\0\x20\0data");
    w.extend((samples.len() as u32 * 8).to_le_bytes());
    w.extend(samples.iter().flatten().flat_map(|s| s.to_le_bytes()));
    std::fs::write(path, w).expect("the WAV file writes");
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let solos = args.iter().position(|a| a == "--solos").map(|i| args.remove(i)).is_some();
    let seconds: f64 = args.iter().position(|a| a == "--seconds").map_or(60.0, |i| {
        args.remove(i);
        args.remove(i).parse().expect("seconds")
    });
    let tried = args.iter().position(|a| a == "--recipe").map(|i| {
        args.remove(i);
        toml::from_str(&std::fs::read_to_string(args.remove(i)).expect("the recipe reads")).expect("a recipe")
    });
    let n = (seconds * RATE as f64) as usize;
    let remixer = nettai_remix::sound_archive(&std::fs::read(&args[0]).expect("the DS ROM reads")).and_then(nettai_remix::Remixer::new).expect("a DS ROM with its music");
    let roms = nettai_extract::RomSource::from_env().expect("the games' ROMs");
    let mut games = std::collections::BTreeMap::<&str, Vec<u16>>::new();
    for a in &args[2..] {
        let (game, song) = a.split_once(':').expect("game:song");
        games.entry(game).or_default().push(song.parse().expect("a song's number"));
    }
    for (game, songs) in games {
        let (_, extracted) = nettai_content::load::extract(&nettai_content::index::content(), game, &roms).expect("the game's sound");
        let sound = Arc::new(extracted.sound);
        let recipe: nettai_remix::Recipe = tried.clone().or_else(|| nettai_remix::Recipe::of(game)).expect("a game with a recipe");
        let remixes = remixer.remix_by(&recipe, &sound);
        for song in songs {
            let Some(sequence) = remixes.songs.get(&song) else {
                eprintln!("{game}:{song}: no remix");
                continue;
            };
            let base = format!("{}/{game}-{song}", args[1]);
            let render = |solo| {
                let mut player = nitro::Player::new(remixes.bank.clone(), sequence.clone(), RATE);
                player.set_solo(solo);
                let mut out = vec![[0.0; 2]; n];
                player.mix(&mut out, 1.0);
                out
            };
            write(&format!("{base}.wav"), &render(None));
            let own = |solo: Option<usize>| {
                let mut driver = m4a::Driver::new(sound.clone());
                driver.start(m4a::SongId(song));
                let player = sound.song(m4a::SongId(song)).expect("the song").player;
                let mut out = Vec::with_capacity(n + 600);
                while out.len() < n {
                    if let Some(t) = solo {
                        driver.set_volume(player, !(1 << t), 0);
                    }
                    driver.step_frame();
                    driver.take_output(&mut out);
                }
                out.truncate(n);
                out
            };
            write(&format!("{base}-gba.wav"), &own(None));
            if solos {
                let names = nettai_remix::arrange_named(&recipe, song, &sound).map(|a| a.1);
                std::fs::write(format!("{base}-parts.txt"), names.unwrap_or_default().join("\n")).expect("the parts write");
                std::thread::scope(|s| {
                    for t in 0..sequence.tracks.len() {
                        let (base, render) = (&base, &render);
                        s.spawn(move || write(&format!("{base}-ds{t}.wav"), &render(Some(t))));
                    }
                    for t in 0..sound.song(m4a::SongId(song)).expect("the song").tracks.len() {
                        let (base, own) = (&base, &own);
                        s.spawn(move || write(&format!("{base}-gba{t}.wav"), &own(Some(t))));
                    }
                });
            }
            eprintln!("{base}");
        }
    }
}
