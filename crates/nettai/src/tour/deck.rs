//! The screenshot pass's steps for the battle deck (docs/design/battle-deck.md), walked only where they are asked for
//! (`NETTAI_TOUR_ONLY=deck`): a battle of the selected game against a dummy that stands still, with the build that
//! has the most on its deck, clicked through a turn (chips picked, the form list or the soul's button, a
//! description, the hand sent, the fight, the full gauge) into the next custom screen, a shot at each.
//! At a UI scale past 100% (`NETTAI_TOUR_SCALE=150`) it is as a phone held sideways has it.

use crate::settings::Style;
use super::{SETTLE, Step, write};
use crate::battle::{BattleMusic, BattleStart, Play};
use crate::screens::ScreenId;
use crate::shell::App;
use i_slint_backend_winit::winit::keyboard::KeyCode;
use nettai_battle::perspective::Announcement;
use nettai_battle::custom::layer::Target;
use nettai_battle::input::Keys;
use nettai_frontend::deck::{Decked, Item, Kind};
use nettai_frontend::pointer::{PointerButton, PointerEvent, PointerKind};
use nettai_frontend::driver::{InFight, LivePlayer, OnCustomScreen, Opponent};
use nettai_ui::{BattleKind, Theme};
use slint::ComponentHandle;

/// Each game's sides: the lines over the folder, and the chips it has over and over.
fn build(game: &str) -> (&'static str, &'static [(&'static str, &'static str)]) {
    // (`NETTAI_TOUR_DECK=telops`: chips that dim the battle under a telop, and a trap.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "telops" || d == "foe") {
        let lines = if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" };
        let trap = if game == "exe4" { "anti_sword" } else { "anti_damage" };
        let lines = if game == "exe5" { "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]\n" } else { lines };
        return (lines, if trap == "anti_sword" { &[("invisible", "*"), ("anti_sword", "*")] } else { &[("invisible", "*"), ("anti_damage", "*")] });
    }
    // (`NETTAI_TOUR_DECK=cuts`: navis that dim the battle, on both sides.)
    // (`NETTAI_TOUR_DECK=used`: the other player uses chips that don't dim the battle.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "used" || d == "telop_film") || counter().is_some() {
        return (if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" }, &[("cannon", "*")]);
    }
    // (`NETTAI_TOUR_DECK=anti_navi`: a navi chip into the other player's AntiNavi, `anti_navi_mine`: theirs into the
    // player's, `anti_navi_both`: the player's with one set on each side. Filmed: `film.rgba`.)
    if let Some(mine) = anti_navi() {
        return (if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" }, if mine { &[("anti_navi", "*")] } else { &[("protoman", "B")] });
    }
    // (`NETTAI_TOUR_DECK=beasts`: EXE6's Gregar and Falzar, as `cuts`.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "beasts") {
        return ("cybeast = \"falzar_beast\"\n", &[("gregar", "X"), ("falzar", "X")]);
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "cuts") {
        let lines = if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" };
        return (lines, &[("protoman", "B"), ("roll", "R"), ("invisible", "*")]);
    }
    // (`NETTAI_TOUR_DECK=advance`: a Program Advance as it is made, a few frames of it.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "advance") {
        let lines = if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" };
        return (lines, &[("sword", "S"), ("wide_sword", "S"), ("long_sword", "S")]);
    }
    // (`NETTAI_TOUR_DECK=traps`: traps alone, on both sides.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "traps") {
        let lines = if game == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" };
        return (lines, if game == "exe4" { &[("anti_sword", "*")] } else { &[("anti_damage", "*")] });
    }
    // (`NETTAI_TOUR_DECK=chaos`: dark chips, which EXE5's souls take as Chaos Unison.)
    if game == "exe5" && std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "chaos") {
        return ("", &[("recovery_30", "*"), ("dark_sword", "Z"), ("dark_circle", "R"), ("dark_thunder", "M")]);
    }
    // (`NETTAI_TOUR_DECK=soul`: an EXE4 MegaMan who isn't dark, so that he can unite.)
    if game == "exe4" && std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "soul") {
        return ("", &[("invisible", "*"), ("cannon", "*"), ("sword", "S"), ("mini_bomb", "*")]);
    }
    // (`NETTAI_TOUR_DECK=shuffle`: EXE6's re-deal, in motion; an AreaGrab in the fight; and DustCross's chute.)
    // (`NETTAI_TOUR_DECK=signs`: the rules' buttons the app draws: EXE6's chute, EXE5's Arm Change, EXE4's Shuffle.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "signs") {
        return match game {
            "exe4" => ("", &[("invisible", "*"), ("invisible", "*"), ("cannon", "*")]),
            "exe5" if std::env::var("NETTAI_TOUR_LANGS").is_ok_and(|l| l != "en") => ("", &[("silence", "*"), ("silence", "*"), ("cannon", "*")]),
            "exe5" => ("", &[("recovery_30", "*"), ("recovery_30", "*"), ("cannon", "*")]),
            _ => ("cybeast = \"falzar_beast\"\ncrosses = [\"dust_cross\"]\n", &[("cannon", "*"), ("sword", "S")]),
        };
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "shuffle") {
        return (
            "cybeast = \"falzar_beast\"\ncrosses = [\"dust_cross\"]\nnavicust_programs = [{ program = \"chip_shuffle\", color = \"green\", x = 3, y = 3 }]\n",
            &[("area_grab", "*"), ("cannon", "*"), ("sword", "S"), ("wide_sword", "S"), ("recovery_30", "*"), ("long_sword", "S")],
        );
    }
    match game {
        // (The Regular chip, which starts the hand, isn't one a soul takes.)
        "exe4" => ("karma = 0\n", &[("invisible", "*"), ("cannon", "*"), ("sword", "S"), ("mini_bomb", "*")]),
        "exe5" => ("", &[("recovery_30", "*"), ("cannon", "*"), ("sword", "S"), ("mini_bomb", "*")]),
        _ => (
            "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"tomahawk_cross\", \"tengu_cross\", \"ground_cross\", \"dust_cross\"]\n",
            &[("cannon", "*"), ("sword", "S"), ("wide_sword", "S"), ("long_sword", "S"), ("recovery_30", "*")],
        ),
    }
}

/// Whether the tour is of AntiNavi, and whether it is the player's alone.
fn anti_navi() -> Option<bool> {
    std::env::var("NETTAI_TOUR_DECK").ok().and_then(|d| match d.as_str() {
        "anti_navi" | "anti_navi_both" => Some(false),
        "anti_navi_mine" => Some(true),
        _ => None,
    })
}

/// AntiNavi's tour: who uses a chip, one after another once the last one's dimming is over.
fn anti_navi_uses() -> &'static [bool] {
    match std::env::var("NETTAI_TOUR_DECK").as_deref() {
        Ok("anti_navi") => &[false, true],
        Ok("anti_navi_mine") => &[true, false],
        _ => &[false, true, true],
    }
}

/// Film AntiNavi at work.
fn film_anti_navi(add: &mut dyn FnMut(u64, Step)) {
    let state = std::cell::Cell::new(None);
    film(add, 1400, move |player| {
        let uses = anti_navi_uses();
        let (mut used, mut still) = state.get().unwrap_or((0, web_time::Instant::now()));
        if player.battle().is_dimmed() {
            still = web_time::Instant::now();
        }
        let rest = still.elapsed().as_millis();
        if used == uses.len() && rest > 1500 {
            return false;
        }
        if used < uses.len() && rest > 900 {
            for held in [Keys::A, Keys::empty()] {
                let none = Keys::empty();
                if let Some(live) = player.live_mut() {
                    live.set_second_pad(Some(if uses[used] { none } else { held }));
                }
                player.tick(if uses[used] { held } else { none });
            }
            used += 1;
            still = web_time::Instant::now();
        }
        state.set(Some((used, still)));
        true
    });
}

/// Whether the tour is of a counter hit, and whether the player lands it (`NETTAI_TOUR_DECK=counter`, `countered`).
fn counter() -> Option<bool> {
    std::env::var("NETTAI_TOUR_DECK").ok().and_then(|d| match d.as_str() {
        "counter" => Some(true),
        "countered" => Some(false),
        _ => None,
    })
}

/// Film a counter hit: one side uses a Cannon and the other a little after or before it, till one comes in its window.
fn film_counter(add: &mut dyn FnMut(u64, Step), mine: bool) {
    let told = move |player: &nettai_frontend::Player| player.deck_items().iter().any(|i| i.kind == Kind::CounterHit(u8::from(!mine)));
    add(
        SETTLE,
        Box::new(move |ui, app, _| {
            ui.global::<Theme>().set_motion(true);
            let mut app = app.borrow_mut();
            let Some(b) = app.shell.battle.as_mut() else { return };
            let player = &mut b.stage.player;
            if let Some(live) = player.live_mut() {
                live.set_opponent(Opponent { in_fight: InFight::SecondPad, on_custom_screen: OnCustomScreen::PicksFirst });
            }
            // (Ticks since the screen or the fight began, and how many fights there were.)
            let (mut at, mut was, mut turn) = (0, false, 0);
            for _ in 0..12_000 {
                if told(player) {
                    break;
                }
                let fighting = player.battle().round.mode == nettai_battle::battle::mode::FIGHTING;
                if fighting != was {
                    (at, was, turn) = (0, fighting, turn + i32::from(fighting));
                }
                at += 1;
                // (Both pick alike; in the fight, one hits the other a little sooner or later after its use each time.)
                let (own, other) = if fighting {
                    let uses = |from: i32| if at > 120 && (at % 120 - from).abs() < 2 { Keys::A } else { Keys::empty() };
                    let (hit, hits) = (uses(40), uses(24 + (at / 120 * 3 + turn * 5) % 24));
                    let (own, other) = if mine { (hits, hit) } else { (hit, hits) };
                    (if at > 700 && at % 8 < 2 { Keys::L } else { own }, other)
                } else {
                    // (The player's cards are pressed as a mouse does: the keys start on OK.)
                    if at == 60 && let Some((x, y)) = player.deck_items().iter().find(|i| i.kind == Kind::Chip && i.picked == 0).map(|i| i.at.middle()) {
                        for kind in [PointerKind::Down, PointerKind::Up] {
                            player.point_deck(PointerEvent { kind, button: PointerButton::Primary, x, y });
                        }
                    }
                    let key = match at {
                        60 | 61 => Keys::A,
                        120.. if at % 32 < 2 => Keys::START,
                        120.. if at % 32 / 2 == 8 => Keys::A,
                        _ => Keys::empty(),
                    };
                    (if at < 120 { Keys::empty() } else { key }, key)
                };
                if let Some(live) = player.live_mut() {
                    live.set_second_pad(Some(other));
                }
                player.tick(own);
            }
            if let Some(live) = player.live_mut() {
                live.set_second_pad(None);
            }
        }),
    );
    film(add, 40, move |player| told(player));
}

/// Film the other player's telops, whose Cannons are used one soon after another.
fn film_telops(add: &mut dyn FnMut(u64, Step)) {
    let up = |player: &nettai_frontend::Player| player.deck_items().iter().any(|i| i.kind == Kind::Telop(1));
    add(
        SETTLE,
        Box::new(move |ui, app, _| {
            ui.global::<Theme>().set_motion(true);
            let mut app = app.borrow_mut();
            let Some(b) = app.shell.battle.as_mut() else { return };
            let player = &mut b.stage.player;
            if let Some(live) = player.live_mut() {
                live.set_opponent(Opponent { in_fight: InFight::AttacksAtRandom, on_custom_screen: OnCustomScreen::PicksFirst });
            }
            for at in 0..12_000 {
                if up(player) {
                    break;
                }
                let choosing = player.battle().round.mode != nettai_battle::battle::mode::FIGHTING;
                player.tick(match at % 32 {
                    0 | 1 if choosing => Keys::START,
                    16 | 17 if choosing => Keys::A,
                    _ => Keys::empty(),
                });
            }
        }),
    );
    film(add, 260, |_| true);
}

/// Whether the tour's deck is `named`.
fn deck_is(named: &str) -> bool {
    std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == named)
}

/// Whether the picture is on its way from black or to it.
fn fading(player: &mut nettai_frontend::Player) -> bool {
    let gone = nettai_render::render::screen_fade(player.battle()).share();
    gone > 0.0 && gone < 1.0
}

/// Film the damage judge (`NETTAI_TOUR_DECK=judge`, `judge_lost`, `judge_draw`), both players having shot at each other all the
/// battle: from a little before its time is up till its result is gone.
fn film_judge(add: &mut dyn FnMut(u64, Step), wins: Option<bool>) {
    add(
        SETTLE,
        Box::new(move |ui, app, _| {
            ui.global::<Theme>().set_motion(true);
            let mut app = app.borrow_mut();
            let Some(b) = app.shell.battle.as_mut() else { return };
            let player = &mut b.stage.player;
            if let Some(live) = player.live_mut() {
                live.set_opponent(Opponent { in_fight: InFight::SecondPad, on_custom_screen: OnCustomScreen::PicksFirst });
            }
            // (The last turn's fight goes on for 600 ticks from its banner.)
            let mut since = None;
            for tick in 0..200_000 {
                let choosing = player.deck_items().iter().any(|i| i.kind == Kind::Ok);
                if player.battle().announcement_for(0) == Some(Announcement::FinalTurn) {
                    since = Some(tick);
                }
                if since.is_some_and(|s| tick - s >= 540) {
                    break;
                }
                // (The loser of it shoots every other time. For a draw the one behind shoots, and nobody once they are
                // even: a shot at a time, till it has hit.)
                let taken = |side: u8| player.battle().player_actor(side).map_or(0, |a| player.battle().actors.get(a).total_damage_taken);
                let (hurt, foe) = (taken(0), taken(1));
                let shoots = |mine: bool| {
                    let now = match wins {
                        Some(wins) => tick % 8 < 2 && (wins == mine || tick % 16 < 8),
                        None => tick % 64 < 2 && if hurt == foe { mine && hurt < 30 } else { (hurt > foe) == mine },
                    };
                    if now { Keys::B } else { Keys::empty() }
                };
                let mine = if choosing { Keys::START } else if tick % 64 < 2 && wins.is_some() || tick % 64 == 32 { Keys::L } else { shoots(true) };
                if let Some(live) = player.live_mut() {
                    live.set_second_pad(Some(shoots(false)));
                }
                player.tick(if tick % 8 < 2 { mine } else { Keys::empty() });
            }
            if let Some(live) = player.live_mut() {
                live.set_second_pad(None);
            }
        }),
    );
    if deck_is("fade_out") {
        return film(add, 500, fading);
    }
    let told = std::cell::Cell::new(false);
    film(add, 600, move |player| {
        let says = player.battle().announcement_for(0);
        told.set(told.get() || matches!(says, Some(Announcement::Result(_) | Announcement::Draw)));
        !told.get() || says.is_some()
    });
}

/// Film the window, `most` frames at most, while `goes` says so of the battle before each: each frame half size, one
/// after another in `film.rgba`, and its milliseconds in `film.txt`.
fn film(add: &mut dyn FnMut(u64, Step), most: usize, goes: impl Fn(&mut nettai_frontend::Player) -> bool + 'static) {
    use std::io::Write;
    let goes = std::rc::Rc::new(goes);
    let began = std::rc::Rc::new(std::cell::Cell::new(None::<web_time::Instant>));
    let files = std::rc::Rc::new(std::cell::RefCell::new(None));
    for _ in 0..most {
        let (began, goes, files) = (began.clone(), goes.clone(), files.clone());
        add(
            10,
            Box::new(move |ui, app, tour| {
                let start = began.get().unwrap_or_else(web_time::Instant::now);
                began.set(Some(start));
                {
                    let mut a = app.borrow_mut();
                    let Some(b) = a.shell.battle.as_mut() else { return };
                    if !goes(&mut b.stage.player) {
                        return;
                    }
                }
                let ms = start.elapsed().as_millis();
                let Ok(shot) = ui.window().take_snapshot() else { return };
                let (w, h) = (shot.width() as usize, shot.height() as usize);
                let from = shot.as_bytes();
                let mut half = Vec::with_capacity(w * h);
                for y in (0..h).step_by(2) {
                    for x in (0..w).step_by(2) {
                        let at = |x: usize, y: usize, c: usize| u32::from(from[(y * w + x) * 4 + c]);
                        half.extend((0..4).map(|c| ((at(x, y, c) + at(x + 1, y, c) + at(x, y + 1, c) + at(x + 1, y + 1, c)) / 4) as u8));
                    }
                }
                let mut files = files.borrow_mut();
                let (film, times) = files.get_or_insert_with(|| {
                    let open = |name: &str| nettai_files::File::create(&tour.dir.join(name)).expect("the film's file");
                    (open("film.rgba"), open("film.txt"))
                });
                let _ = film.write_all(&half);
                let _ = writeln!(times, "{ms}");
            }),
        );
    }
}

/// Whether the tour is of the last turn, and whether the player wins there.
fn last() -> Option<bool> {
    std::env::var("NETTAI_TOUR_DECK").ok().and_then(|d| match d.as_str() {
        "last" => Some(true),
        "lost" => Some(false),
        _ => None,
    })
}

/// Whether the tour is of a party's own: the cards before a battle, and its switches on the game's own screens.
fn party() -> bool {
    std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "party")
}

fn start(app: &mut App) {
    let Some((game, ready)) = app.shell.ready() else { return };
    let (lines, chips) = build(&game);
    let folder: String = (0..30).map(|k| chips[k % chips.len()]).map(|(chip, code)| format!("{{ chip = \"{chip}\", code = \"{code}\" }},")).collect();
    // (`NETTAI_TOUR_DECK=full`: with EXE6's Number Open, a hand of ten; with EXE5's party, its switches.)
    let full = std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "full");
    let more = match game.to_string().as_str() {
        "exe6" if full => "navicust_programs = [{ program = \"number_open\", color = \"pink\", x = 3, y = 3 }]\n",
        // (`NETTAI_TOUR_DECK=bug`: EXE6's Humor where it brings the emotion bug.)
        "exe6" if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "bug") => "navicust_programs = [{ program = \"humor\", color = \"pink\", x = 2, y = 5 }]\n",
        "exe5" if full || std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| ["switch", "party", "last", "lost"].contains(&d.as_str())) => "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]\n",
        _ => "",
    };
    // (The Regular chip starts the hand: the player's trap, then the navi chips.)
    let both = std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "anti_navi_both");
    let navis = folder.clone();
    let folder = if both { folder.replacen("chip = \"protoman\", code = \"B\"", "chip = \"anti_navi\", code = \"*\"", 1) } else { folder };
    // (`NETTAI_TOUR_NAVI`: the navi both sides play.)
    let navi = std::env::var("NETTAI_TOUR_NAVI").unwrap_or_else(|_| "megaman".into());
    let side = format!("navi = \"{navi}\"\n{lines}{more}regular_chip = 0\nfolder = [{folder}]\n");
    // (`NETTAI_TOUR_DECK=foe`: an opponent of traps alone, which uses them.)
    let foe = std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "foe");
    let trap = if game.to_string() == "exe4" { "anti_sword" } else { "anti_damage" };
    let traps = format!("{{ chip = \"{trap}\", code = \"*\" }},").repeat(30);
    let other = if foe { format!("navi = \"megaman\"\n{lines}folder = [{traps}]\n") } else { side.clone() };
    let other = match anti_navi() {
        Some(true) => side.replace("anti_navi", "protoman").replace("\"*\"", "\"B\""),
        Some(false) => side.replace(&folder, &navis).replace("protoman", "anti_navi").replace("\"B\"", "\"*\""),
        None => other,
    };
    // (`NETTAI_TOUR_DECK=last`: against another navi.)
    let other = if last() == Some(true) && game.to_string() == "exe6" { side.replacen("megaman", "protoman", 1).replacen(lines, "cybeast = \"falzar_beast\"\n", 1) } else { other };
    let in_fight = if foe { InFight::AttacksAtRandom } else if last() == Some(false) { InFight::SecondPad } else { InFight::StandsStill };
    // (A bugged navi's has no time limit: its clock would draw the deck anew.)
    let time = if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "bug") { "" } else { "custom_screen_time = 60\n" };
    let text = format!("game = \"{game}\"\nseed = 7\n{time}[[round]]\n[left]\n{side}[right]\n{other}");
    let content = ready.content().clone();
    let made = nettai_match::parse(&content, &text).unwrap_or_else(|why| panic!("the deck's match: {why:?}"));
    let set = nettai_match::Set::of(&content, &made, 7);
    let live = LivePlayer::against(set.clone(), Opponent { in_fight, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
    app.shell.start_battle(BattleStart {
        owner: ScreenId::Practice,
        kind: BattleKind::Practice,
        game: game.to_string(),
        ready: None,
        set,
        play: Play::Drive(Box::new(live)),
        viewer: 0,
        recorder: None,
        // (`NETTAI_TOUR_DECK=party`: from the two cards on.)
        cards: party().then(|| ["Left", "Right"].map(|name| nettai_ui::VersusCard { name: name.into(), ..Default::default() })),
        music: BattleMusic::None,
        gate: None,
    });
}

/// A click on the first item `is` finds, with `button` (0 the primary, 1 the secondary); nothing where there is none.
fn click(is: impl Fn(&Item) -> bool + 'static, button: i32) -> Step {
    Box::new(move |_, app, _| {
        let mut app = app.borrow_mut();
        let found = app.shell.battle.as_ref().and_then(|b| b.stage.player.deck_items().into_iter().find(&is));
        if let Some(i) = found {
            let (x, y) = i.at.middle();
            app.shell.deck_pointer(0, button, x, y);
            app.shell.deck_pointer(1, button, x, y);
        }
    })
}

/// The button of `kind` pressed, and let go a moment after, as a finger's press is.
fn hold(add: &mut dyn FnMut(u64, Step), kind: Kind) {
    add(
        SETTLE,
        Box::new(move |_, app, _| {
            let mut app = app.borrow_mut();
            let found = app.shell.battle.as_ref().and_then(|b| b.stage.player.deck_items().into_iter().find(|i| i.kind == kind));
            if let Some(i) = found {
                let (x, y) = i.at.middle();
                app.shell.deck_pointer(0, 0, x, y);
            }
        }),
    );
    add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.deck_pointer(1, 0, 0.0, 0.0)));
}

pub(super) fn steps(add: &mut dyn FnMut(u64, Step), lang: &'static str, size: &'static str) {
    let shot = |add: &mut dyn FnMut(u64, Step), name: &'static str| {
        // (`NETTAI_TOUR_PAD`: as a controller plays it.)
        if std::env::var_os("NETTAI_TOUR_PAD").is_some() {
            add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.nav.show_cursor(false, true)));
        }
        add(
            SETTLE * 2,
            Box::new(move |ui, _, tour| {
                drop(write(ui, tour, &format!("deck-{name}-{lang}-{size}")));
            }),
        );
    };
    let slot = |s: u8| move |i: &Item| i.target == Some(Target::Slot(s));
    add(
        SETTLE,
        Box::new(|ui, app, _| {
            ui.global::<Theme>().set_phone_app(super::scale().is_some_and(|s| s > 100));
            app.borrow_mut().shell.hold_cards = party();
            start(&mut app.borrow_mut());
        }),
    );
    if party() {
        add(2500, Box::new(|_, _, _| {}));
        shot(add, "party-cards");
        add(SETTLE, Box::new(|_, app, _| {
            let shell = &mut app.borrow_mut().shell;
            (shell.hold_cards, shell.settings.style) = (false, Some(Style::Enhanced));
        }));
        add(4000, Box::new(|_, _, _| {}));
        shot(add, "party-custom");
        for keys in [Keys::START, Keys::empty(), Keys::A] {
            add(SETTLE, Box::new(move |_, app, _| {
                if let Some(b) = app.borrow_mut().shell.battle.as_mut() {
                    b.stage.player.tick(keys);
                }
            }));
        }
        add(5000, Box::new(|_, _, _| {}));
        shot(add, "party-fight");
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=fade`: the battle coming from black; `fade_out`: going to it, after the judge.)
    if deck_is("fade") {
        film(add, 900, fading);
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    add(9000, Box::new(|_, _, _| {}));
    if let Some(mine) = counter() {
        return film_counter(add, mine);
    }
    // (`NETTAI_TOUR_DECK=telop_film`: the other player's telops as they come, over each other too, and go. Filmed.)
    if deck_is("telop_film") {
        return film_telops(add);
    }
    let judge = std::env::var("NETTAI_TOUR_DECK").ok().and_then(|d| match d.as_str() {
        "judge" | "fade_out" => Some(Some(true)),
        "judge_lost" => Some(Some(false)),
        "judge_draw" => Some(None),
        _ => None,
    });
    if let Some(wins) = judge {
        film_judge(add, wins);
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=bug`: a bugged navi's emotion window as it flickers: some of the shots, a tick or two on, have it black.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "bug") {
        add(5000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        for k in 0..8 {
            add(
                200,
                Box::new(|_, app, _| {
                    let mut app = app.borrow_mut();
                    let Some(b) = app.shell.battle.as_mut() else { return };
                    let player = &mut b.stage.player;
                    for _ in 0..600 {
                        player.tick(Keys::empty());
                        // (It is black for a tick more.)
                        let window = player.battle().consoles[0].emotion_window;
                        if window.is_black() && window.flicker_ticks == 9 {
                            break;
                        }
                    }
                }),
            );
            add(17, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-bug{k}-{lang}-{size}")))));
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=moods`: in the fight, each emotion the game has held on both sides.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "moods") {
        add(5000, Box::new(|_, _, _| {}));
        for (k, name) in ["mood0", "mood1", "mood2", "mood3", "mood4"].into_iter().enumerate() {
            add(
                SETTLE,
                Box::new(move |_, app, _| {
                    let mut app = app.borrow_mut();
                    let Some(b) = app.shell.battle.as_mut() else { return };
                    let player = &mut b.stage.player;
                    for tick in 0..2_000 {
                        if player.deck_items().iter().any(|i| i.kind == Kind::Next && !i.dim) {
                            break;
                        }
                        let sends = tick % 8 < 2 && player.deck_items().iter().any(|i| i.kind == Kind::Ok);
                        // (A chip picked first: the next one's card shows what the emotion does to it.)
                        player.tick(if sends && k == 0 && tick < 160 { Keys::A } else if sends { Keys::START } else { Keys::empty() });
                    }
                    let emotions = player.battle().game_rules().emotion.holdable();
                    let e = emotions.get(k % emotions.len().max(1)).map(|(e, _)| *e);
                    player.set_training(nettai_frontend::driver::Training { emotions: [e, e], ..Default::default() });
                    for _ in 0..30 {
                        player.tick(Keys::empty());
                    }
                }),
            );
            shot(add, name);
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "signs") {
        add(5000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
        add(SETTLE, click(|i| i.kind == Kind::Form, 0));
        add(SETTLE, click(|i| i.kind == Kind::Chip && !i.regular && !i.dim && i.damage == nettai_render::custom::ShownDamage::None, 0));
        shot(add, "unite");
        add(3000, click(|i| matches!(i.kind, Kind::Button(_)) && i.form.is_some(), 0));
        add(3000, click(|i| i.kind == Kind::Ok, 0));
        let on: fn(Keys) -> Step = |keys| {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                for t in 0..1100 {
                    b.stage.player.tick(if t % 8 < 2 { keys } else { Keys::empty() });
                }
            })
        };
        add(3000, on(Keys::L));
        add(3000, Box::new(|_, _, _| {}));
        shot(add, "sign");
        add(SETTLE, click(|i| i.kind == Kind::Chip && !i.dim && i.slot < Some(8) && i.damage != nettai_render::custom::ShownDamage::None, 0));
        add(
            SETTLE,
            Box::new(|_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                for keys in [Keys::RIGHT, Keys::RIGHT, Keys::empty(), Keys::empty()] {
                    b.stage.player.tick(keys);
                }
            }),
        );
        shot(add, "signed");
        add(40, click(|i| matches!(i.kind, Kind::Button(_) | Kind::Chip) && i.slot == Some(8), 0));
        for k in 0..16 {
            add(20, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-deal{k:02}-{lang}-{size}")))));
        }
        add(3000, Box::new(|_, _, _| {}));
        // (The first key shows what is in focus: the button.)
        add(
            SETTLE,
            Box::new(|_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                for keys in [Keys::RIGHT, Keys::empty()] {
                    b.stage.player.tick(keys);
                    b.stage.player.tick(keys);
                }
            }),
        );
        shot(add, "used");
        add(3000, click(|i| i.kind == Kind::Ok, 0));
        add(3000, Box::new(|_, _, _| {}));
        shot(add, "signs-fight");
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "shuffle") {
        add(5000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        shot(add, "shuffle");
        add(SETTLE, click(|i| i.slot == Some(0), 0));
        add(40, click(|i| matches!(i.kind, Kind::Button(_)) && i.slot == Some(8), 0));
        for k in 0..40 {
            add(20, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-deal{k:02}-{lang}-{size}")))));
        }
        add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
        add(SETTLE, click(|i| i.kind == Kind::Form, 0));
        add(3000, click(|i| i.kind == Kind::Ok, 0));
        add(4000, Box::new(|_, _, _| {}));
        let tick = |ticks: usize, keys: Keys| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                for t in 0..ticks {
                    b.stage.player.tick(if t % 8 < 2 { keys } else { Keys::empty() });
                }
            })
        };
        add(3000, tick(240, Keys::A));
        shot(add, "area");
        add(3000, tick(900, Keys::L));
        shot(add, "chute");
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "advance") {
        add(5000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        add(4000, Box::new(|_, _, _| {}));
        // (One of them twice, first: a pick that is no part of it.)
        for of in [None, Some("sword"), Some("wide_sword"), Some("long_sword")] {
            add(SETTLE, Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let found = app.shell.battle.as_ref().and_then(|b| {
                    let player = &b.stage.player;
                    let defs = &player.battle().content.defs;
                    let cards: Vec<Item> = player.deck_items().into_iter().filter(|i| i.kind == Kind::Chip && i.picked == 0).collect();
                    let named = |i: &Item| i.chip.is_some_and(|c| of.is_some_and(|of| nettai_content_api::keys::local(&defs.chip(c).key) == of));
                    let again = |(k, i): &(usize, &Item)| cards[..*k].iter().any(|j| j.chip == i.chip);
                    if of.is_some() { cards.iter().find(|i| named(i)).copied() } else { cards.iter().enumerate().find(again).map(|(_, i)| *i) }
                });
                if let Some(i) = found {
                    let (x, y) = i.at.middle();
                    app.shell.deck_pointer(0, 0, x, y);
                    app.shell.deck_pointer(1, 0, x, y);
                }
            }));
        }
        add(SETTLE, click(|i| i.kind == Kind::Ok, 0));
        for k in 0..60 {
            add(10, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-advance{k:02}-{lang}-{size}")))));
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=beast_out`: EXE6's Beast Out, its turns, and Beast Over after them.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "beast_out") {
        // (In motion, and the strip's own changes a frame at a time: full, the custom screen's opening, and its close.)
        add(5000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        let frames = |add: &mut dyn FnMut(u64, Step), name: &'static str, count: usize| {
            for k in 0..count {
                add(40, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-{name}{k:02}-{lang}-{size}")))));
            }
        };
        for (turn, (custom, name)) in
            [("beast-custom", "beast0"), ("beast-custom1", "beast1"), ("beast-custom2", "beast2"), ("beast-custom3", "beast3"), ("beast-custom4", "beast4")].into_iter().enumerate()
        {
            let full: Step = Box::new(|_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                b.stage.player.set_training(nettai_frontend::driver::Training { full_gauge: true, ..Default::default() });
            });
            add(SETTLE, full);
            if turn == 1 {
                frames(add, "full", 12);
            }
            add(
                1500,
                Box::new(|_, app, _| {
                    let mut app = app.borrow_mut();
                    let Some(b) = app.shell.battle.as_mut() else { return };
                    for keys in [Keys::L, Keys::L, Keys::empty()] {
                        b.stage.player.tick(keys);
                    }
                }),
            );
            if turn == 1 {
                frames(add, "open", 24);
            }
            add(1500, Box::new(|_, _, _| {}));
            shot(add, custom);
            add(SETTLE, click(|i| matches!(i.kind, Kind::Button(_)) && !i.dim, 0));
            // (A Cross in it, which is that Cross's beast.)
            if turn == 1 {
                add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
                shot(add, "beast-forms");
                add(SETTLE, click(|i| i.kind == Kind::Form, 0));
                shot(add, "beast-form");
            }
            add(3000, click(|i| i.kind == Kind::Ok, 0));
            if turn == 1 {
                frames(add, "close", 40);
            }
            add(3000, Box::new(|_, _, _| {}));
            if turn == 3 {
                shot(add, "beast-over");
            }
            add(3000, Box::new(|_, _, _| {}));
            shot(add, name);
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=last`: played on at once to the last turn, its custom screen, its fight and the results;
    // `lost`: which the other player wins.)
    if let Some(wins) = last() {
        let to = |fights: bool| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                let player = &mut b.stage.player;
                for tick in 0..60_000 {
                    let has = |player: &nettai_frontend::Player, kind| player.deck_items().iter().any(|i| i.kind == kind && !i.dim);
                    let choosing = has(player, Kind::Ok);
                    if player.battle().late_turns() && if fights { player.deck_items().iter().any(|i| i.kind == Kind::Next) } else { choosing } {
                        break;
                    }
                    let key = if choosing { Keys::START } else { Keys::L };
                    player.tick(if tick % 8 < 2 { key } else { Keys::empty() });
                }
            })
        };
        add(SETTLE, to(false));
        shot(add, "last-custom");
        // (Played on to a banner, for its picture.)
        let told = |is: fn(Announcement) -> bool| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                let player = &mut b.stage.player;
                for tick in 0..4_000 {
                    if player.deck_items().iter().any(|i| matches!(i.kind, Kind::Banner(says) if is(says))) {
                        break;
                    }
                    // (The hand sent, and the buster in the fight: the judge has a winner.)
                    let key = if player.deck_items().iter().any(|i| i.kind == Kind::Ok) { Keys::START } else { Keys::B };
                    let key = if tick % 8 < 2 { key } else { Keys::empty() };
                    let choosing = player.deck_items().iter().any(|i| i.kind == Kind::Ok);
                    if !wins && !choosing {
                        if let Some(live) = player.live_mut() {
                            live.set_second_pad(Some(key));
                        }
                        player.tick(Keys::empty());
                    } else {
                        if let Some(live) = player.live_mut() {
                            live.set_second_pad(None);
                        }
                        player.tick(key);
                    }
                }
            })
        };
        add(SETTLE, told(|says| says == Announcement::FinalTurn));
        shot(add, "last-banner");
        add(SETTLE, to(true));
        add(3000, Box::new(|_, _, _| {}));
        shot(add, "last-fight");
        add(5200, Box::new(|_, _, _| {}));
        shot(add, "last-full");
        add(SETTLE, told(|says| says == Announcement::TimeUp));
        shot(add, "last-time-up");
        add(SETTLE, told(|says| matches!(says, Announcement::Judge { rolls: false, .. })));
        shot(add, "last-judge");
        // (On their way, one after another: the winner's half over the other's, and the result over both.)
        add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        add(SETTLE, told(|says| matches!(says, Announcement::Judge { ruled: true, .. })));
        for name in ["last-sweep0", "last-sweep1", "last-sweep2", "last-sweep3", "last-sweep4", "last-sweep5", "last-sweep6", "last-sweep7"] {
            add(40, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-{name}-{lang}-{size}")))));
        }
        add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(false)));
        add(SETTLE, told(|says| matches!(says, Announcement::Draw | Announcement::Result(_))));
        // (Soon: the battle goes on under it.)
        add(40, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-last-result-{lang}-{size}")))));
        // (The set's own, as an online match shows it.)
        add(
            SETTLE,
            Box::new(move |ui, app, _| {
                let result = if wins { nettai_battle::BattleResult::Won } else { nettai_battle::BattleResult::Lost };
                crate::screens::play::tell_result(&mut app.borrow_mut().shell, result);
                ui.global::<nettai_ui::Shell>().set_battle(nettai_ui::BattleKind::Online);
            }),
        );
        shot(add, "last-match");
        add(SETTLE, Box::new(|ui, app, _| {
            let _ = crate::screens::play::tell_result(&mut app.borrow_mut().shell, nettai_battle::BattleResult::Drawn);
            ui.global::<nettai_ui::Shell>().set_battle(nettai_ui::BattleKind::Online);
        }));
        shot(add, "last-match-draw");
        add(SETTLE, Box::new(|ui, _, _| ui.global::<nettai_ui::PlayView>().set_result_shown(false)));
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=classic`: on the game's own screens: chips picked by the number row, and the form list.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "classic") {
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.settings.style = Some(Style::Enhanced)));
        for code in [KeyCode::Digit3, KeyCode::Digit1] {
            add(SETTLE, Box::new(move |_, app, _| _ = app.borrow_mut().key_of(code, true, None, false)));
        }
        shot(add, "classic-picked");
        let press = |key: Keys| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                for held in [key, key, Keys::empty(), Keys::empty()] {
                    b.stage.player.tick(held);
                }
            })
        };
        add(SETTLE, press(Keys::UP));
        add(1500, Box::new(|_, _, _| {}));
        shot(add, "classic-forms");
        add(SETTLE, press(Keys::DOWN));
        shot(add, "classic-forms-down");
        add(SETTLE, press(Keys::A));
        add(3000, Box::new(|_, _, _| {}));
        shot(add, "classic-form");
        add(
            SETTLE,
            Box::new(|_, app, _| {
                let mut app = app.borrow_mut();
                app.shell.settings.style = Some(Style::Modern);
                app.shell.end_battle();
            }),
        );
        return;
    }
    // (`NETTAI_TOUR_DECK=mic`: EXE5's microphone in the fight: not there, then a critical MegaMan's: at rest, breathed in,
    // and blown.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "mic") {
        let hold = |held: bool| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                app.shell.keys.held.set(crate::input::Acts::MIC, held);
            })
        };
        add(SETTLE, click(|i| i.kind == Kind::Ok, 0));
        add(5000, Box::new(|_, _, _| {}));
        shot(add, "mic-none");
        // (Held critical, as Practice's Emotion holds it.)
        add(
            SETTLE,
            Box::new(|_, app, _| {
                let mut app = app.borrow_mut();
                let player = &mut app.shell.battle.as_mut().expect("the battle").stage.player;
                let critical = player.battle().game_rules().emotion.by_name("critical");
                player.set_training(nettai_frontend::driver::Training { emotions: [critical, None], ..Default::default() });
            }),
        );
        shot(add, "mic");
        // (And the game's own picture of the face.)
        let classic = |classic: bool| -> Step { Box::new(move |_, app, _| app.borrow_mut().shell.settings.style = Some(if classic { Style::Enhanced } else { Style::Modern })) };
        add(SETTLE, classic(true));
        shot(add, "mic-classic");
        add(SETTLE, classic(false));
        add(SETTLE, hold(true));
        add(550, Box::new(|_, _, _| {}));
        shot(add, "mic-held");
        add(SETTLE, hold(false));
        shot(add, "mic-blown");
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    // (`NETTAI_TOUR_DECK=switch`: EXE5's party, a member chosen on the custom screen and one in the fight, in motion; then
    // the hand used up.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "switch") {
        let ask = |k: usize| -> Step {
            Box::new(move |_, app, _| {
                let mut app = app.borrow_mut();
                let Some(b) = app.shell.battle.as_mut() else { return };
                let side = b.stage.player.battle().setup.local_side;
                let at = nettai_frontend::party::view(b.stage.player.battle(), side).map_or(0, |v| v.active);
                b.stage.player.ask_switch((at + 1 + k as u8) % 3);
            })
        };
        add(SETTLE, click(slot(0), 0));
        shot(add, "switch-before");
        add(SETTLE, ask(0));
        add(1500, Box::new(|_, _, _| {}));
        shot(add, "switch-chosen");
        add(SETTLE, click(|i| i.kind == Kind::Ok, 0));
        add(5000, Box::new(|_, _, _| {}));
        shot(add, "switch-in");
        add(SETTLE, ask(0));
        for k in 0..12 {
            add(60, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-switch{k:02}-{lang}-{size}")))));
        }
        add(2000, Box::new(|_, _, _| {}));
        for _ in 0..30 {
            add(
                50,
                Box::new(|_, app, _| {
                    let mut app = app.borrow_mut();
                    let Some(b) = app.shell.battle.as_mut() else { return };
                    for keys in [Keys::A, Keys::A, Keys::empty()] {
                        b.stage.player.tick(keys);
                    }
                }),
            );
        }
        add(1500, Box::new(|_, _, _| {}));
        shot(add, "switch-empty");
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    shot(add, "custom");
    add(SETTLE, click(slot(0), 0));
    // (EXE4's and EXE5's soul button, lit by the chip just picked.)
    shot(add, "first");
    add(SETTLE, click(|i| i.kind == Kind::Chip && !i.beside && i.picked == 0 && !i.dim, 0));
    shot(add, "picked");
    // The mouse on a card, and off it.
    let over = |is: fn(&Item) -> bool| -> Step {
        Box::new(move |_, app, _| {
            let mut app = app.borrow_mut();
            let found = app.shell.battle.as_ref().and_then(|b| b.stage.player.deck_items().into_iter().find(is));
            if let Some(i) = found {
                let (x, y) = i.at.middle();
                app.shell.deck_pointer(2, 0, x, y);
            }
        })
    };
    add(SETTLE, over(|i| i.kind == Kind::Chip && !i.beside && i.picked == 0 && !i.dim));
    shot(add, "over");
    add(SETTLE, click(slot(2), 1));
    shot(add, "description");
    add(SETTLE, click(slot(2), 1));
    add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
    shot(add, "forms");
    add(SETTLE, click(|i| i.target == Some(Target::Form(4)), 0));
    // (A soul's button goes by the last chip picked: the second taken back.)
    if std::env::var("NETTAI_TOUR_DECK").map_or(true, |d| d != "chaos") {
        add(SETTLE, click(|i| i.target == Some(Target::Pick(1)), 0));
    }
    add(SETTLE, click(|i| matches!(i.kind, Kind::Button(_)) && i.form.is_some() && !i.dim, 0));
    add(2500, Box::new(|_, _, _| {}));
    shot(add, "form");
    // (The Cross taken back by its button, and chosen again.)
    add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
    add(SETTLE * 4, Box::new(|_, _, _| {}));
    shot(add, "unchosen");
    add(SETTLE, click(|i| i.kind == Kind::FormTab, 0));
    add(SETTLE * 4, Box::new(|_, _, _| {}));
    add(SETTLE, click(|i| i.target == Some(Target::Form(4)), 0));
    add(2500, Box::new(|_, _, _| {}));
    // (An online match's connection, and its panel; and the link down.)
    let link = |shown: bool, open: bool, warns: bool, down: i32| -> Step {
        Box::new(move |ui, _, _| {
            let shell = ui.global::<nettai_ui::Shell>();
            shell.set_connection_shown(shown);
            shell.set_connection_level(3);
            shell.set_connection_ping(42);
            shell.set_connection_down(down);
            shell.set_connection_warns(warns);
            shell.set_connection_open(open);
        })
    };
    for (name, open, warns, down) in [("link", false, false, -1), ("link-poor", false, true, -1), ("link-open", true, false, -1), ("link-down", false, true, 12)] {
        add(SETTLE, link(true, open, warns, down));
        shot(add, name);
    }
    add(SETTLE, link(false, false, false, -1));
    // (As many as go with them, for the queue.)
    for _ in 0..3 {
        add(SETTLE, click(|i| i.kind == Kind::Chip && !i.beside && i.picked == 0 && !i.dim, 0));
    }
    // (Its own motion, a frame on the way: the picks to the queue.)
    add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
    add(SETTLE, click(|i| i.kind == Kind::Ok, 0));
    let shots = std::rc::Rc::new(std::cell::Cell::new(0));
    let waited = std::rc::Rc::new(std::cell::Cell::new(false));
    let bannered = std::rc::Rc::new(std::cell::Cell::new(0));
    for _ in 0..200 {
        let (shots, waited, bannered) = (shots.clone(), waited.clone(), bannered.clone());
        add(
            20,
            Box::new(move |ui, app, tour| {
                let waits = app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| i.kind == Kind::Waiting));
                if waits && !waited.replace(true) {
                    drop(write(ui, tour, &format!("deck-waiting-{lang}-{size}")));
                }
                // (The turn's banner, once it is all there.)
                if app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| matches!(i.kind, Kind::Banner(_)))) {
                    bannered.set(bannered.get() + 1);
                    if bannered.get() == 8 {
                        drop(write(ui, tour, &format!("deck-turn-{lang}-{size}")));
                    }
                }
                let fight = app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| i.kind == Kind::Next));
                if fight && shots.get() < 4 {
                    drop(write(ui, tour, &format!("deck-queueing{}-{lang}-{size}", shots.get())));
                    shots.set(shots.get() + 1);
                }
            }),
        );
    }
    // (`NETTAI_TOUR_DECK=uses`, or `chaos`: a chip used and the next one coming to its button, in motion.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "uses" || d == "chaos") {
        add(4000, Box::new(|_, _, _| {}));
        shot(add, "before");
        let (first, shots) = (std::rc::Rc::new(std::cell::Cell::new(None)), std::rc::Rc::new(std::cell::Cell::new(0)));
        for _ in 0..200 {
            let (first, shots) = (first.clone(), shots.clone());
            add(
                16,
                Box::new(move |ui, app, tour| {
                    let slot = app.borrow().shell.battle.as_ref().and_then(|b| b.stage.player.deck_items().iter().find(|i| i.kind == Kind::Next).and_then(|i| i.slot));
                    if first.get().is_none() {
                        first.set(Some(slot));
                    }
                    // (Pressed until it is used.)
                    if first.get() == Some(slot) && let Some(b) = app.borrow_mut().shell.battle.as_mut() {
                        for keys in [Keys::A, Keys::A, Keys::empty()] {
                            b.stage.player.tick(keys);
                        }
                    }
                    if first.get() != Some(slot) && shots.get() < 16 {
                        drop(write(ui, tour, &format!("deck-uses{:02}-{lang}-{size}", shots.get())));
                        shots.set(shots.get() + 1);
                    }
                }),
            );
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(false)));
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "foe") {
        // (The opponent's telop, the first there is; and a trap of theirs, online: its mark and the connection on
        // one plate, the link well, poor and down.)
        let taken = std::rc::Rc::new(std::cell::Cell::new(false));
        let trapped = std::rc::Rc::new(std::cell::Cell::new(false));
        for _ in 0..200 {
            let (taken, trapped) = (taken.clone(), trapped.clone());
            add(
                100,
                Box::new(move |ui, app, tour| {
                    let set = app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| i.kind == Kind::Foe && i.on));
                    if set && !trapped.replace(true) {
                        let shell = ui.global::<nettai_ui::Shell>();
                        shell.set_connection_shown(true);
                        shell.set_connection_ping(42);
                        for (name, level, down) in [("well", 4, -1), ("poor", 1, -1), ("down", 0, 12)] {
                            shell.set_connection_level(level);
                            shell.set_connection_warns(level == 1);
                            shell.set_connection_down(down);
                            drop(write(ui, tour, &format!("deck-trap-{name}-{lang}-{size}")));
                        }
                        shell.set_connection_shown(false);
                        shell.set_connection_down(-1);
                    }
                    let up = app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| i.kind == Kind::Telop(1) && i.value > 0 && i.value < i.most * 3 / 4));
                    if up && !taken.replace(true) {
                        drop(write(ui, tour, &format!("deck-foe-{lang}-{size}")));
                    }
                }),
            );
        }
        return;
    }
    if anti_navi().is_some() {
        add(
            SETTLE,
            Box::new(|ui, app, _| {
                ui.global::<Theme>().set_motion(true);
                let mut app = app.borrow_mut();
                let Some(live) = app.shell.battle.as_mut().and_then(|b| b.stage.player.live_mut()) else { return };
                live.set_opponent(Opponent { in_fight: InFight::SecondPad, on_custom_screen: OnCustomScreen::PicksFirst });
            }),
        );
        film_anti_navi(add);
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| ["cuts", "traps", "beasts", "used"].contains(&d.as_str())) {
        // (Each cuts in on the other as long as they have a chip to: a shot of every few frames there is a band.)
        add(
            SETTLE,
            Box::new(|ui, app, _| {
                ui.global::<Theme>().set_motion(true);
                let mut app = app.borrow_mut();
                let Some(live) = app.shell.battle.as_mut().and_then(|b| b.stage.player.live_mut()) else { return };
                live.set_opponent(Opponent { in_fight: InFight::SecondPad, on_custom_screen: OnCustomScreen::PicksFirst });
            }),
        );
        let shots = std::rc::Rc::new(std::cell::Cell::new(0));
        for step in 0..500 {
            let shots = shots.clone();
            add(
                20,
                Box::new(move |ui, app, tour| {
                    let mut a = app.borrow_mut();
                    let Some(b) = a.shell.battle.as_mut() else { return };
                    let player = &mut b.stage.player;
                    let items = player.deck_items().to_vec();
                    // (Some way into the other's telop.)
                    let late = |kind| items.iter().any(|i| i.kind == kind && i.value > 0 && i.value < i.most * 3 / 5);
                    let up = items.iter().any(|i| matches!(i.kind, Kind::Dimming(_) | Kind::CutIn(_)));
                    let theirs = step % 100 == 0 && std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "used");
                    let mine = !theirs && (late(Kind::Dimming(1)) || !up && step % 100 == 0);
                    if mine || theirs || late(Kind::Dimming(0)) {
                        for held in [Keys::A, Keys::empty()] {
                            if let Some(live) = player.live_mut() {
                                live.set_second_pad(Some(if mine { Keys::empty() } else { held }));
                            }
                            player.tick(if mine { held } else { Keys::empty() });
                        }
                    }
                    let bare = player.battle().hud_hidden.gauge;
                    drop(a);
                    // (And its way out, the traps set, a chip that attacks after, and a beast.)
                    let up = up || bare || items.iter().any(|i| matches!(i.kind, Kind::AttacksAfter(_) | Kind::Telop(_)));
                    let set = items.iter().any(|i| matches!(i.kind, Kind::Me | Kind::Foe) && i.on);
                    let up = up || set || ui.global::<nettai_ui::DeckView>().get_dimming().shown;
                    if step % 2 == 0 && shots.get() < 90 && up {
                        drop(write(ui, tour, &format!("deck-cut{:02}-{lang}-{size}", shots.get())));
                        shots.set(shots.get() + 1);
                    }
                }),
            );
        }
        add(SETTLE, Box::new(|_, app, _| app.borrow_mut().shell.end_battle()));
        return;
    }
    add(7000, Box::new(|_, _, _| {}));
    shot(add, "fight");
    // (A chip used, its telop up; and what it left.)
    if std::env::var("NETTAI_TOUR_DECK").is_ok_and(|d| d == "telops") {
        // (The telop as it comes, in motion.)
        add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
        hold(add, Kind::Next);
        let shots = std::rc::Rc::new(std::cell::Cell::new(0));
        for _ in 0..60 {
            let shots = shots.clone();
            add(
                20,
                Box::new(move |ui, app, tour| {
                    let up = app.borrow().shell.battle.as_ref().is_some_and(|b| b.stage.player.deck_items().iter().any(|i| i.kind == Kind::Telop(0)));
                    if up && shots.get() < 6 {
                        drop(write(ui, tour, &format!("deck-telop{}-{lang}-{size}", shots.get())));
                        shots.set(shots.get() + 1);
                    }
                }),
            );
        }
        add(4000, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(false)));
    }
    for names in [["used0", "used1", "used2"], ["second0", "second1", "second2"]] {
        hold(add, Kind::Next);
        for name in names {
            shot(add, name);
        }
        add(4000, Box::new(|_, _, _| {}));
    }
    add(12000, Box::new(|_, _, _| {}));
    shot(add, "full");
    // (Its stripes going by.)
    add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(true)));
    for name in ["full0", "full1", "full2", "full3"] {
        add(130, Box::new(move |ui, _, tour| drop(write(ui, tour, &format!("deck-{name}-{lang}-{size}")))));
    }
    add(SETTLE, Box::new(|ui, _, _| ui.global::<Theme>().set_motion(false)));
    // (Held a moment, as a press is.)
    hold(add, Kind::Custom);
    add(3500, Box::new(|_, _, _| {}));
    shot(add, "second");
    add(
        SETTLE,
        Box::new(|ui, app, _| {
            app.borrow_mut().shell.end_battle();
            ui.global::<Theme>().set_phone_app(false);
        }),
    );
}
