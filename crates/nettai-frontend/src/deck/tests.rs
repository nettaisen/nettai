//! Each game played on its deck, by the keys alone and by the pointer alone.

use super::*;
use crate::driver::{InFight, LivePlayer, OnCustomScreen, Opponent};
use crate::player::Player;
use crate::pointer::{LONG_PRESS, PointerButton, PointerEvent, PointerKind};
use nettai_battle::Content;
use nettai_battle::custom::layer::ListStage;
use nettai_battle::perspective::ResultWords;
use std::sync::Arc;

const WIDE: Room = Room { shape: Shape::Wide, width: 1280.0, height: 800.0, touch: false, seat: Seat::Alone };
const SIDEWAYS: Room = Room { shape: Shape::Sideways, width: 734.0, height: 372.0, touch: true, seat: Seat::Alone };
const UPRIGHT: Room = Room { shape: Shape::Upright, width: 390.0, height: 800.0, touch: true, seat: Seat::Alone };
const ROOMS: [Room; 3] = [WIDE, SIDEWAYS, UPRIGHT];

fn content_of(game: &str) -> Arc<Content> {
    match game {
        "exe4" => nettai_match::testing::exe4_content(),
        "exe5" => nettai_match::testing::exe5_content(),
        _ => nettai_match::testing::exe6_content(),
    }
}

/// A match of `game`, each side MegaMan with a folder of `chips` over and
/// over, and `more` of the left side's lines, played against a dummy that
/// stands still.
fn player(game: &str, chips: &[(&str, &str)], more: &str, room: Room) -> Player {
    let content = content_of(game);
    playing(&content, game, chips, more, room)
}

fn playing(content: &Arc<Content>, game: &str, chips: &[(&str, &str)], more: &str, room: Room) -> Player {
    let folder: String = (0..30).map(|k| chips[k % chips.len()]).map(|(chip, code)| format!("{{ chip = \"{chip}\", code = \"{code}\" }},")).collect();
    let beast = |mine: &str| if game == "exe6" && !mine.contains("cybeast") { "cybeast = \"falzar_beast\"\n" } else { "" };
    let (left, right) = (beast(more), beast(""));
    let text = format!("game = \"{game}\"\nseed = 7\n[[round]]\n[left]\nnavi = \"megaman\"\n{left}{more}\nfolder = [{folder}]\n[right]\nnavi = \"megaman\"\n{right}folder = [{folder}]\n");
    let m = nettai_match::parse(content, &text).unwrap_or_else(|p| panic!("{game}: {p:?}\n{text}"));
    let live = LivePlayer::against(nettai_match::Set::of(content, &m, 7), Opponent { in_fight: InFight::StandsStill, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
    let mut p = Player::with(nettai_render::Renderer::new(Default::default()), None, None, Box::new(live));
    p.set_deck(Some(room));
    p
}

fn chooses(p: &Player) -> bool {
    p.battle().presented(0).is_some_and(|s| s.screen.phase == Phase::Choosing) && !p.layers()[0].unwrap().is_up()
}

fn fights(p: &Player) -> bool {
    p.battle().round.mode == mode::FIGHTING && p.battle().fight.state == nettai_battle::battle::fight::FIGHTING
}

fn until(p: &mut Player, what: &str, come: impl Fn(&Player) -> bool) {
    for _ in 0..4000 {
        if come(p) {
            return;
        }
        assert!(p.tick(Keys::empty()), "the battle stopped before {what}");
    }
    panic!("{what} never came");
}

/// A key pressed and let go.
fn press(p: &mut Player, key: Keys) {
    for held in [key, key, Keys::empty(), Keys::empty()] {
        p.tick(held);
    }
}

fn focus(p: &Player) -> Option<Item> {
    p.deck_items().into_iter().find(|i| i.focus)
}

fn picks(p: &Player) -> Vec<u8> {
    p.battle().presented(0).unwrap().screen.selection().to_vec()
}

/// The keys go to `t`, a step at a time, the way that brings them nearer.
fn go(p: &mut Player, t: Target) {
    for _ in 0..24 {
        let here = focus(p).unwrap_or_else(|| panic!("nothing in focus on the way to {t:?}"));
        if here.target == Some(t) {
            return;
        }
        let items = p.deck_items();
        let to = items.iter().find(|i| i.target == Some(t)).unwrap_or_else(|| panic!("no {t:?}")).at.middle();
        let away = |i: Target| {
            let (x, y) = items.iter().find(|j| j.target == Some(i)).unwrap().at.middle();
            (x - to.0).abs() + (y - to.1).abs()
        };
        let best = [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT]
            .into_iter()
            .filter_map(|k| Some((k, toward(&items, here.target.unwrap(), k)?)))
            .min_by(|a, b| away(a.1).total_cmp(&away(b.1)));
        press(p, best.unwrap_or_else(|| panic!("no way from {here:?}")).0);
    }
    panic!("the keys never came to {t:?}");
}

fn point(p: &mut Player, kind: PointerKind, button: PointerButton, (x, y): (f32, f32)) {
    p.point_deck(PointerEvent { kind, button, x, y });
}

fn middle_of(p: &Player, t: Target) -> (f32, f32) {
    p.deck_items().iter().find(|i| i.target == Some(t)).unwrap_or_else(|| panic!("no {t:?}")).at.middle()
}

/// A click, or a tap, on `t`.
fn click(p: &mut Player, t: Target) {
    let at = middle_of(p, t);
    point(p, PointerKind::Down, PointerButton::Primary, at);
    point(p, PointerKind::Up, PointerButton::Primary, at);
    for _ in 0..4 {
        p.tick(Keys::empty());
    }
}

fn item(p: &Player, is: impl Fn(&Item) -> bool) -> Option<Item> {
    p.deck_items().into_iter().find(is)
}

/// A choice made with what the test plays by.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Keys,
    Pointer,
}

impl By {
    fn choose(self, p: &mut Player, t: Target) {
        match self {
            By::Keys => {
                go(p, t);
                press(p, Keys::A);
            }
            By::Pointer => click(p, t),
        }
    }
}

const BOTH: [By; 2] = [By::Keys, By::Pointer];

fn button(p: &Player, name: &str) -> Option<Item> {
    let content = p.battle().content.clone();
    item(p, |i| matches!(i.kind, Kind::Button(b) if content.defs.button(b).name == name))
}

/// Chips every game has, that go together.
const PLAIN: [(&str, &str); 3] = [("cannon", "*"), ("air_shot", "*"), ("mini_bomb", "*")];

/// Every target can be reached by the keys from every other, on every
/// layout; no two items that take a press are over each other.
#[test]
fn the_keys_reach_everything() {
    for game in ["exe4", "exe5", "exe6"] {
        for room in ROOMS {
            let more = if game == "exe6" { "cybeast = \"gregar_beast\"\ncrosses = [\"heat_cross\", \"elec_cross\", \"slash_cross\", \"erase_cross\", \"charge_cross\"]" } else { "" };
            let mut p = player(game, &PLAIN, more, room);
            until(&mut p, "the custom screen", chooses);
            for list in [false, true] {
                if list {
                    if game != "exe6" {
                        continue;
                    }
                    click(&mut p, Target::FormTab);
                    until(&mut p, "the list", |p| matches!(p.layers()[0].unwrap().list_stage(), Some(ListStage::Up(n)) if n > 2));
                }
                let items = p.deck_items();
                let targets: Vec<Target> = items.iter().filter_map(|i| i.target).collect();
                assert!(targets.len() >= 6, "{game} {room:?}: {targets:?}");
                for &from in &targets {
                    let mut seen = vec![from];
                    let mut at = 0;
                    while at < seen.len() {
                        for k in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                            if let Some(t) = toward(&items, seen[at], k).filter(|t| !seen.contains(t)) {
                                seen.push(t);
                            }
                        }
                        at += 1;
                    }
                    assert_eq!(seen.len(), targets.len(), "{game} {room:?}: from {from:?} the keys reach {seen:?} of {targets:?}");
                }
                apart(&items, room);
            }
        }
    }
}

/// The items are in the room, and none that takes a press is over another.
fn apart(items: &[Item], room: Room) {
    let presses = |i: &Item| i.target.is_some() || !i.keys.is_empty() || matches!(i.kind, Kind::Switch(_) | Kind::ChargedMove | Kind::BackSpecial | Kind::Menu | Kind::Mic);
    for (n, a) in items.iter().enumerate() {
        assert!(a.at.x >= 0.0 && a.at.y >= 0.0 && a.at.right() <= room.width + 0.1 && a.at.bottom() <= room.height + 0.1, "{a:?} is in {room:?}");
        for b in items[n + 1..].iter().filter(|b| presses(a) && presses(b)) {
            let over = a.at.x + 0.1 < b.at.right() && b.at.x + 0.1 < a.at.right() && a.at.y + 0.1 < b.at.bottom() && b.at.y + 0.1 < a.at.bottom();
            assert!(!over, "{room:?}: {a:?} is over {b:?}");
        }
    }
}

/// Two chips picked, the first taken back, a chip described, the hand sent
/// and in the fight on its cards; the next chip used; and the custom screen
/// opened again from the full gauge.
#[test]
fn a_turn_is_played() {
    for game in ["exe4", "exe5", "exe6"] {
        for by in BOTH {
            for room in ROOMS {
                let label = format!("{game} {by:?} {:?}", room.shape);
                let mut p = player(game, &PLAIN, "", room);
                until(&mut p, "the custom screen", chooses);
                by.choose(&mut p, Target::Slot(0));
                assert_eq!(picks(&p), [0], "{label}");
                assert_eq!(item(&p, |i| i.picked == 1).and_then(|i| i.target), Some(Target::Pick(0)), "{label}: a picked card is its pick");
                let second = p.deck_items().iter().find(|i| i.kind == Kind::Chip && i.picked == 0 && !i.dim).and_then(|i| i.target).unwrap();
                by.choose(&mut p, second);
                assert_eq!(picks(&p).len(), 2, "{label}");
                by.choose(&mut p, Target::Pick(0));
                assert_eq!(second, Target::Slot(picks(&p)[0]), "{label}: the first taken back alone");
                // Described, by R or a right-click: still there as the cursor moves, of what it is on, and closed
                // by one press, which does no more.
                match by {
                    By::Keys => press(&mut p, Keys::R),
                    By::Pointer => {
                        let at = middle_of(&p, Target::Slot(0));
                        point(&mut p, PointerKind::Down, PointerButton::Secondary, at);
                        for _ in 0..4 {
                            p.tick(Keys::empty());
                        }
                    }
                }
                let read = item(&p, |i| i.kind == Kind::Description).unwrap_or_else(|| panic!("{label}: no description"));
                assert_eq!(read.chip, item(&p, |i| i.kind == Kind::Chip).unwrap().chip, "{label}");
                for _ in 0..40 {
                    p.tick(Keys::empty());
                }
                assert!(item(&p, |i| i.kind == Kind::Description).is_some(), "{label}: it stays until it is closed");
                if by == By::Keys {
                    press(&mut p, Keys::RIGHT);
                    let (read, on) = (item(&p, |i| i.kind == Kind::Description), focus(&p).unwrap());
                    assert_eq!(read.expect("still open").chip, on.chip, "{label}: it follows the cursor");
                    press(&mut p, Keys::LEFT);
                }
                match by {
                    By::Keys => press(&mut p, Keys::R),
                    By::Pointer => {
                        let at = middle_of(&p, Target::Slot(0));
                        point(&mut p, PointerKind::Down, PointerButton::Secondary, at);
                    }
                }
                for _ in 0..12 {
                    p.tick(Keys::empty());
                }
                assert!(chooses(&p) && item(&p, |i| i.kind == Kind::Description).is_none(), "{label}: one press closes the description");
                assert_eq!(picks(&p).len(), 1, "{label}: and chooses nothing");
                by.choose(&mut p, Target::Slot(0));
                let picked = picks(&p);
                assert_eq!(picked.len(), 2);
                by.choose(&mut p, Target::Slot(OK_SLOT));
                until(&mut p, "the fight", fights);
                let items = p.deck_items();
                apart(&items, room);
                let shown: Vec<(u8, bool)> = items.iter().filter(|i| i.kind == Kind::Chip).map(|i| (i.picked, i.dim)).collect();
                assert_eq!(shown, [(0, false)], "{label}: the queue is the chip after the next one");
                // (The fight's first ticks take no press.)
                until(&mut p, "a chip to use", |p| item(p, |i| i.kind == Kind::Next && !i.dim).is_some());
                let next = item(&p, |i| i.kind == Kind::Next).unwrap();
                assert!(next.chip.is_some() && !next.dim && next.keys == Keys::A, "{label}: {next:?}");
                assert_eq!(items.iter().any(|i| i.kind == Kind::Buster), room.touch, "{label}: the pad is touch's");
                assert_eq!(items.iter().filter(|i| i.kind == Kind::Direction).count(), if room.touch { 4 } else { 0 });
                press(&mut p, Keys::A);
                until(&mut p, "the chip's use", |p| item(p, |i| i.kind == Kind::Chip).is_none() && item(p, |i| i.kind == Kind::Next && i.chip.is_some()).is_some());
                until(&mut p, "the full gauge", |p| item(p, |i| i.kind == Kind::Custom && !i.dim).is_some());
                apart(&p.deck_items(), room);
                let custom = item(&p, |i| i.kind == Kind::Custom && !i.dim).unwrap();
                if room.touch {
                    // (As a GBA's: R over A, and B left of it and no higher.)
                    let [next, buster] = [Kind::Next, Kind::Buster].map(|k| item(&p, |i| i.kind == k).unwrap().at);
                    assert!(custom.at.bottom() < next.y && (custom.at.right() - next.right()).abs() < 0.1, "{label}: Custom is where R is");
                    assert!(buster.middle().0 < next.middle().0 && buster.middle().1 >= next.middle().1, "{label}: the buster is where B is");
                }
                press(&mut p, custom.keys);
                until(&mut p, "the second custom screen", chooses);
                assert_eq!(p.battle().round.turn, 2, "{label}");
            }
        }
    }
}

/// The open description is empty with the pointer on nothing, but not as it
/// crosses from card to card; by touch it keeps what was held. Only its own
/// button closes it.
#[test]
fn a_description_of_nothing_is_empty() {
    for room in [WIDE, UPRIGHT] {
        let mut p = player("exe6", &PLAIN, "", room);
        until(&mut p, "the custom screen", chooses);
        let read = |p: &Player| item(p, |i| i.kind == Kind::Description).expect("it stays open").chip;
        let goes = |p: &mut Player, at: (f32, f32), ticks: u8| {
            point(p, PointerKind::Moved, PointerButton::Primary, at);
            for _ in 0..ticks {
                p.tick(Keys::empty());
            }
        };
        let (one, two) = (middle_of(&p, Target::Slot(0)), middle_of(&p, Target::Slot(1)));
        let chip = |p: &Player, s: u8| item(p, |i| i.kind == Kind::Chip && i.slot == Some(s)).unwrap().chip;
        point(&mut p, PointerKind::Down, PointerButton::Secondary, one);
        goes(&mut p, one, 4);
        assert_eq!(read(&p), chip(&p, 0));
        goes(&mut p, (1.0, 1.0), LINGERS / 2);
        assert_eq!(read(&p), chip(&p, 0), "on its way");
        goes(&mut p, two, 4);
        assert_eq!(read(&p), chip(&p, 1));
        goes(&mut p, (1.0, 1.0), 2 * LINGERS);
        assert_eq!(read(&p), if room.touch { chip(&p, 1) } else { None });
        goes(&mut p, one, 4);
        assert_eq!(read(&p), chip(&p, 0), "on a card again");
        // Its own button closes it and nothing else does: B takes a pick
        // back, and a click on nothing does nothing.
        click(&mut p, Target::Slot(0));
        assert_eq!(picks(&p), [0]);
        press(&mut p, Keys::B);
        assert!(picks(&p).is_empty(), "B is the picks'");
        for kind in [PointerKind::Down, PointerKind::Up] {
            point(&mut p, kind, PointerButton::Primary, (1.0, 1.0));
        }
        goes(&mut p, (1.0, 1.0), 4);
        read(&p);
        press(&mut p, Keys::R);
        assert!(item(&p, |i| i.kind == Kind::Description).is_none());
    }
}

/// The Cross chosen is described on its button: by R there, by a right-click,
/// and by an open description as the cursor comes over it.
#[test]
fn the_chosen_form_is_described_on_its_button() {
    for by in BOTH {
        let mut p = player("exe6", &PLAIN, "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]", WIDE);
        until(&mut p, "the custom screen", chooses);
        let read = |p: &Player| item(p, |i| i.kind == Kind::Description).map(|i| (i.chip, i.form));
        let over = |p: &mut Player, t: Target| match by {
            By::Keys => go(p, t),
            By::Pointer => {
                let at = middle_of(p, t);
                point(p, PointerKind::Moved, PointerButton::Primary, at);
                for _ in 0..4 {
                    p.tick(Keys::empty());
                }
            }
        };
        click(&mut p, Target::FormTab);
        until(&mut p, "the list", |p| matches!(p.layers()[0].unwrap().list_stage(), Some(ListStage::Up(n)) if n > 2));
        click(&mut p, Target::Form(1));
        until(&mut p, "the Cross", chooses);
        let cross = item(&p, |i| i.kind == Kind::FormTab).unwrap().form;
        assert!(cross.is_some() && read(&p).is_none(), "{by:?}");
        over(&mut p, Target::FormTab);
        match by {
            By::Keys => press(&mut p, Keys::R),
            By::Pointer => {
                let at = middle_of(&p, Target::FormTab);
                point(&mut p, PointerKind::Down, PointerButton::Secondary, at);
                point(&mut p, PointerKind::Up, PointerButton::Secondary, at);
                p.tick(Keys::empty());
            }
        }
        assert_eq!(read(&p), Some((None, cross)), "{by:?}");
        over(&mut p, Target::Slot(0));
        assert!(read(&p).unwrap().0.is_some(), "{by:?}: the card's");
        over(&mut p, Target::FormTab);
        assert_eq!(read(&p), Some((None, cross)), "{by:?}: and the Cross's again");
        assert_eq!(item(&p, |i| i.kind == Kind::FormTab).unwrap().form, cross, "{by:?}: it is kept");
    }
}

/// A finger held on a card describes it, and its letting go picks nothing.
#[test]
fn a_long_press_describes() {
    let mut p = player("exe6", &PLAIN, "", UPRIGHT);
    until(&mut p, "the custom screen", chooses);
    let at = middle_of(&p, Target::Slot(1));
    point(&mut p, PointerKind::Down, PointerButton::Primary, at);
    for _ in 0..LONG_PRESS + 3 {
        p.tick(Keys::empty());
    }
    assert!(item(&p, |i| i.kind == Kind::Description).is_some());
    point(&mut p, PointerKind::Up, PointerButton::Primary, at);
    for _ in 0..30 {
        p.tick(Keys::empty());
    }
    assert!(picks(&p).is_empty());
}

/// EXE6's Crosses in the cards' place: chosen, on its tab, and un-chosen
/// with the picks kept; DustCross's chute the turn after; Beast Out; and
/// ChpShufl.
#[test]
fn exe6s_buttons() {
    let crosses = "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]";
    for by in BOTH {
        for room in ROOMS {
            let label = format!("{by:?} {:?}", room.shape);
            let mut p = player("exe6", &PLAIN, crosses, room);
            until(&mut p, "the custom screen", chooses);
            by.choose(&mut p, Target::Slot(0));
            let open = |p: &mut Player| {
                match by {
                    // (UP from the top opens it, as in the game.)
                    By::Keys => {
                        go(p, Target::Slot(1));
                        press(p, Keys::UP);
                    }
                    By::Pointer => click(p, Target::FormTab),
                }
                until(p, "the list", |p| matches!(p.layers()[0].unwrap().list_stage(), Some(ListStage::Up(n)) if n > 2));
            };
            open(&mut p);
            let forms: Vec<Item> = p.deck_items().into_iter().filter(|i| i.kind == Kind::Form).collect();
            assert_eq!(forms.len(), 2, "{label}");
            assert!(forms.iter().all(|i| i.form.is_some()) && item(&p, |i| i.kind == Kind::Chip && i.picked == 0 && i.at.y >= forms[0].at.y && i.at.x >= forms[0].at.x && i.at.x < forms[1].at.right()).is_none());
            by.choose(&mut p, Target::Form(1));
            until(&mut p, "the Cross", chooses);
            assert_eq!(item(&p, |i| i.kind == Kind::FormTab).unwrap().form, forms[1].form, "{label}");
            assert!(button(&p, "beast_out").unwrap().dim, "{label}: a Cross or the Beast");
            assert_eq!(picks(&p), [0], "{label}");
            // (Its button takes it back, with no list; UP goes to the button
            // alone.)
            if let By::Keys = by {
                go(&mut p, Target::Slot(1));
                press(&mut p, Keys::UP);
                assert!(item(&p, |i| i.kind == Kind::FormTab).unwrap().form.is_some(), "{label}: UP takes nothing back");
            }
            by.choose(&mut p, Target::FormTab);
            assert!(item(&p, |i| i.kind == Kind::Form).is_none(), "{label}: no list");
            until(&mut p, "the cards", |p| chooses(p) && item(p, |i| i.kind == Kind::FormTab).unwrap().form.is_none());
            assert_eq!(picks(&p), [0], "{label}: the pick is kept");
            open(&mut p);
            by.choose(&mut p, Target::Form(1));
            until(&mut p, "the Cross", chooses);
            by.choose(&mut p, Target::Slot(OK_SLOT));
            until(&mut p, "the full gauge", |p| item(p, |i| i.kind == Kind::Custom && !i.dim).is_some());
            press(&mut p, Keys::L);
            until(&mut p, "the second custom screen", chooses);
            // The chute: a chip picked and scrapped.
            by.choose(&mut p, Target::Slot(0));
            let chute = button(&p, "scrap").unwrap_or_else(|| panic!("{label}: no chute"));
            assert!(!chute.dim, "{label}");
            by.choose(&mut p, chute.target.unwrap());
            assert!(!chooses(&p), "{label}: it scraps");
            until(&mut p, "the cards", chooses);
            assert!(picks(&p).is_empty(), "{label}");
        }
        // Beast Out, a pick of its own that a press takes back.
        let mut p = player("exe6", &PLAIN, crosses, WIDE);
        until(&mut p, "the custom screen", chooses);
        let beast = button(&p, "beast_out").unwrap();
        by.choose(&mut p, beast.target.unwrap());
        until(&mut p, "the Beast", chooses);
        let beast = button(&p, "beast_out").unwrap();
        assert_eq!((beast.picked, beast.target), (1, Some(Target::Pick(0))));
        assert!(item(&p, |i| i.kind == Kind::FormTab).unwrap().dim);
        by.choose(&mut p, beast.target.unwrap());
        assert!(picks(&p).is_empty());
    }
}

/// A soul's unison by its button, and what its next screen adds: EXE4's and
/// EXE5's Shuffle, EXE5's Arm Change and capsules, NumberSoul's ten chips.
#[test]
fn the_souls_buttons() {
    for (game, form, chip, code) in [
        ("exe4", "search_soul", "invisible", "*"),
        ("exe4", "number_soul", "attack_10", "*"),
        ("exe5", "search_soul", "circle_gun", "A"),
        ("exe5", "colonel_soul", "silence", "*"),
        ("exe5", "meddy_soul", "recovery_30", "*"),
        ("exe5", "number_soul", "attack_10", "*"),
    ] {
        let content = content_of(game);
        for by in BOTH {
            for room in ROOMS {
                let label = format!("{game} {form} {by:?} {:?}", room.shape);
                let mut p = playing(&content, game, &[(chip, code), ("cannon", "*")], "", room);
                until(&mut p, "the custom screen", chooses);
                assert!(button(&p, "soul").unwrap().dim, "{label}: nothing to unite with yet");
                let fits = item(&p, |i| i.kind == Kind::Chip && i.chip.is_some_and(|c| nettai_content_api::keys::local(&content.defs.chip(c).key) == chip)).unwrap();
                by.choose(&mut p, fits.target.unwrap());
                let soul = button(&p, "soul").unwrap();
                assert!(!soul.dim && soul.form.is_some(), "{label}: {soul:?}");
                by.choose(&mut p, soul.target.unwrap());
                until(&mut p, "the unison", chooses);
                let soul = button(&p, "soul").unwrap();
                assert!(soul.picked == 1 && soul.form.is_some(), "{label}: {soul:?}");
                by.choose(&mut p, Target::Slot(OK_SLOT));
                until(&mut p, "the full gauge", |p| item(p, |i| i.kind == Kind::Custom && !i.dim).is_some());
                press(&mut p, Keys::L);
                until(&mut p, "the second custom screen", chooses);
                apart(&p.deck_items(), room);
                let cards = p.deck_items().iter().filter(|i| matches!(i.kind, Kind::Chip | Kind::Blank)).count();
                match form {
                    "number_soul" => assert_eq!(cards, 10, "{label}"),
                    "search_soul" => {
                        let shuffle = item(&p, |i| i.uses == 3).unwrap_or_else(|| panic!("{label}: no Shuffle"));
                        by.choose(&mut p, shuffle.target.unwrap());
                        // (It goes through one hand after another until it lands.)
                        let hand = |p: &Player| p.deck_items().into_iter().filter(|i| i.kind == Kind::Chip && i.slot.is_some()).map(|i| (i.slot, i.chip, i.code)).collect::<Vec<_>>();
                        let mut hands = vec![hand(&p)];
                        let mut shuffled = false;
                        for _ in 0..60 {
                            p.tick(Keys::empty());
                            shuffled |= item(&p, |i| i.shuffled).is_some();
                            if hands.last() != Some(&hand(&p)) {
                                hands.push(hand(&p));
                            }
                        }
                        assert!(hands.len() > 4, "{label}: {} hands", hands.len());
                        assert!(shuffled || game == "exe4", "{label}");
                        assert!(item(&p, |i| i.shuffled).is_none(), "{label}: over");
                        until(&mut p, "the new deal", chooses);
                        assert!(item(&p, |i| i.uses == 2).is_some(), "{label}");
                    }
                    "colonel_soul" => {
                        let lent = item(&p, |i| i.kind == Kind::Chip && !i.dim).unwrap();
                        by.choose(&mut p, lent.target.unwrap());
                        let arm = button(&p, "arm_change").unwrap();
                        if arm.dim {
                            continue;
                        }
                        by.choose(&mut p, arm.target.unwrap());
                        until(&mut p, "the arm chip", chooses);
                        let arm = button(&p, "arm_change").unwrap();
                        assert!(arm.on && arm.chip == lent.chip, "{label}: {arm:?}");
                        // (Its card went there, and left its place in the hand.)
                        let at = |held: bool| item(&p, |i| i.slot == lent.slot && i.held == held).unwrap();
                        assert!(at(true).chip == lent.chip && at(true).at == arm.at && at(true).key == arm.key, "{label}");
                        assert_eq!((at(false).kind, at(false).at), (Kind::Blank, lent.at), "{label}");
                        by.choose(&mut p, arm.target.unwrap());
                        assert!(!button(&p, "arm_change").unwrap().on, "{label}: released");
                        assert!(item(&p, |i| i.held).is_none() && item(&p, |i| i.slot == lent.slot).unwrap().chip == lent.chip, "{label}: back in the hand");
                    }
                    _ => {
                        // (Its capsules are cards, in the hand's last two cells.)
                        let capsule = |p: &Player, s: u8| item(p, |i| i.kind == Kind::Chip && !i.beside && i.slot == Some(s)).unwrap_or_else(|| panic!("{label}: no capsule in {s}"));
                        assert!(capsule(&p, 8).dim && capsule(&p, 9).dim, "{label}: nothing to mix one into");
                        let Some(cannon) = item(&p, |i| i.kind == Kind::Chip && i.slot < Some(8) && i.damage != ShownDamage::None) else { continue };
                        by.choose(&mut p, cannon.target.unwrap());
                        let used = capsule(&p, 9);
                        assert!(!used.dim && used.picked == 0, "{label}");
                        by.choose(&mut p, used.target.unwrap());
                        until(&mut p, "the capsule in the chip", |p| chooses(p) && item(p, |i| i.mixed.is_some()).is_some());
                        let (mixed, used) = (item(&p, |i| i.slot == cannon.slot).unwrap(), capsule(&p, 9));
                        assert!(mixed.mixed == used.chip && used.picked == mixed.picked && !used.dim, "{label}: {used:?}");
                        assert_eq!(capsule(&p, 8).picked, 0, "{label}");
                        by.choose(&mut p, Target::Slot(OK_SLOT));
                        until(&mut p, "the fight", fights);
                        assert_eq!(item(&p, |i| i.kind == Kind::Next).unwrap().mixed, used.chip, "{label}");
                    }
                }
            }
        }
    }
}

/// The hand is in the game's cells, ten at most, five to a row upright and all in one
/// row else; a button two cells wide has the last two, and what is by OK in
/// the game is after them.
#[test]
fn the_hand_is_in_the_games_cells() {
    for room in ROOMS {
        let mut p = player("exe6", &PLAIN, "cybeast = \"falzar_beast\"\ncrosses = [\"dust_cross\"]", room);
        until(&mut p, "the custom screen", chooses);
        let items = p.deck_items();
        let cells: Vec<&Item> = items.iter().filter(|i| matches!(i.kind, Kind::Chip | Kind::Blank) && !i.beside).collect();
        // (But those the game hides: past what the hand can hold.)
        let shown: Vec<u8> = {
            let presented = p.battle().presented(0).unwrap();
            (0..10).filter(|&s| presented.screen.slots[s as usize].kind != SlotKind::Hidden).collect()
        };
        assert!(shown.len() < 10, "{room:?}: the last cells are hidden");
        assert_eq!(cells.iter().map(|i| i.slot.unwrap()).collect::<Vec<_>>(), shown, "{room:?}");
        let top = cells.iter().filter(|i| i.at.y == cells[0].at.y).count();
        assert_eq!(top, if room.shape == Shape::Upright { 5 } else { shown.len() }, "{room:?}");
        let end = cells.iter().map(|i| i.at.right()).fold(0.0, f32::max);
        let ok = items.iter().find(|i| i.kind == Kind::Ok).unwrap().at;
        for i in items.iter().filter(|i| i.beside || i.kind == Kind::FormTab) {
            assert!(room.shape == Shape::Upright || i.at.x >= end && i.at.right() <= ok.x, "{room:?}: {i:?}");
        }
        // (The queue's cards are the hand's in size.)
        let size = |i: &Item| (i.at.w.round(), i.at.h.round());
        let cell = size(cells[0]);
        let mut picked = 0;
        for s in 0..5 {
            if item(&p, |i| i.target == Some(Target::Slot(s)) && !i.dim).is_some() {
                click(&mut p, Target::Slot(s));
                picked += 1;
            }
        }
        assert!(picked > 1);
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        let queue: Vec<_> = p.deck_items().iter().filter(|i| i.kind == Kind::Chip).map(size).collect();
        assert_eq!(queue, vec![cell; picked - 1], "{room:?}");
    }
}

/// The strip at the top says the turn while the player chooses, and is dim
/// from their OK to the fight; it goes from plate to plate, clear of the
/// warning's place, and the gauge fills it in the fight alone.
#[test]
fn the_strip_says_the_turn() {
    for room in [WIDE, SIDEWAYS, UPRIGHT] {
        let mut p = player("exe6", &PLAIN, "", room);
        until(&mut p, "the custom screen", chooses);
        let at = |kind| item(&p, |i| i.kind == kind).unwrap().at;
        let mut across = vec![at(Kind::Gauge)];
        if room.shape != Shape::Upright {
            across.extend([at(Kind::Me), at(Kind::Foe)]);
            across.sort_by(|a, b| a.x.total_cmp(&b.x));
            assert!(across.windows(2).all(|w| (w[0].right() - w[1].x).abs() < 0.1), "it joins the plates: {across:?}");
            // (Under the gauge, clear of the turn's tab, 140 wide, and of the plate.)
            let (warning, strip) = (room.warning(), at(Kind::Gauge));
            assert!(warning.x > strip.middle().0 + 70.0 && warning.right() < at(Kind::Foe).x && warning.y > strip.y + 0.6 * strip.h, "{warning:?}");
        } else {
            assert!(across[0].y > at(Kind::Me).bottom());
        }
    }
    let mut p = player("exe6", &PLAIN, "", WIDE);
    let gauge = |p: &Player| item(p, |i| i.kind == Kind::Gauge).unwrap().most;
    let turn = |p: &Player| item(p, |i| i.kind == Kind::Clock).unwrap().value;
    let clock = |p: &Player| item(p, |i| i.kind == Kind::Clock).map(|i| (i.on, i.dim)).unwrap();
    until(&mut p, "the strip", |p| item(p, |i| i.kind == Kind::Clock).is_some());
    let left = |p: &Player| item(p, |i| i.kind == Kind::Clock).unwrap().turns_left;
    assert_eq!((p.battle().round.turn, turn(&p), left(&p)), (0, 1, 15), "before the first custom screen");
    until(&mut p, "the custom screen", chooses);
    assert_eq!((clock(&p), turn(&p), gauge(&p)), ((true, false), 1, 0));
    click(&mut p, Target::Slot(OK_SLOT));
    until(&mut p, "the choice sent", |p| item(p, |i| i.kind == Kind::Waiting).is_some());
    assert_eq!((clock(&p), left(&p)), ((true, true), 15));
    // (The turn has begun only as its banner is up.)
    until(&mut p, "the turn's banner", |p| says(p).is_some());
    assert_eq!((says(&p), left(&p)), (Some(Announcement::Turn(1)), 0));
    until(&mut p, "the fight", |p| fights(p) && says(p).is_none());
    assert_eq!(left(&p), 0);
    assert_eq!((clock(&p), turn(&p)), ((false, false), 1));
    assert!(gauge(&p) > 0);
}

/// What the banner over the field says.
fn says(p: &Player) -> Option<Announcement> {
    p.deck_items().iter().find_map(|i| if let Kind::Banner(says) = i.kind { Some(says) } else { None })
}

/// Sends the hand: START alone on the deck; on the game's own screen it goes
/// to OK, which A presses.
fn sends(p: &mut Player) {
    let deck = !p.deck_items().is_empty();
    press(p, Keys::START);
    if !deck {
        press(p, Keys::A);
    }
}

/// START sends the picks from wherever the focus is.
#[test]
fn start_sends_the_picks() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &PLAIN, "", WIDE);
        until(&mut p, "the custom screen", chooses);
        assert!(p.press_key(0) && !focus(&p).is_some_and(|i| i.kind == Kind::Ok), "{game}");
        press(&mut p, Keys::empty());
        let picked = picks(&p);
        press(&mut p, Keys::START);
        assert!(!p.battle().presented(0).is_some_and(|s| s.screen.phase == Phase::Choosing), "{game}");
        until(&mut p, "the fight", fights);
        assert_eq!((picked.len(), item(&p, |i| i.kind == Kind::Next).unwrap().chip.is_some()), (1, true), "{game}");
    }
}

/// The last turn's strip says so, and in its fight the time left, filling
/// as it goes; no custom screen is offered, however long the gauge fills.
#[test]
fn the_last_turn_is_timed() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &PLAIN, "", WIDE);
        let strip = |p: &Player| (item(p, |i| i.kind == Kind::Clock).unwrap(), item(p, |i| i.kind == Kind::Gauge).unwrap());
        for n in 0.. {
            if p.battle().late_turns() && chooses(&p) {
                break;
            }
            assert!(n < 40_000, "{game}: turn {} never ended", p.battle().round.turn);
            assert!(!p.battle().late_turns() || !fights(&p), "{game}: its custom screen first");
            if let Some(clock) = item(&p, |i| i.kind == Kind::Clock) {
                assert_eq!(clock.last, p.battle().late_turns(), "{game}");
            }
            if chooses(&p) {
                sends(&mut p);
            } else if item(&p, |i| i.kind == Kind::Custom).is_some() {
                press(&mut p, Keys::L);
            } else {
                assert!(p.tick(Keys::empty()), "{game}");
            }
        }
        let (clock, gauge) = strip(&p);
        assert_eq!((clock.last, clock.on, clock.seconds, gauge.most, clock.turns_left), (true, true, 0, 0, 1), "{game}");
        sends(&mut p);
        until(&mut p, "the last turn's banner", |p| says(p) == Some(Announcement::FinalTurn));
        // (Not timed till it starts.)
        until(&mut p, "the fight", |p| {
            let (clock, _) = strip(p);
            assert!(clock.most > 0 || clock.seconds == 0, "{game}");
            fights(p) && clock.most > 0
        });
        let (mut said, mut filled) = (Vec::new(), 0);
        while fights(&p) {
            let (clock, gauge) = strip(&p);
            assert!(clock.last && gauge.value >= filled, "{game}");
            filled = gauge.value;
            if said.last() != Some(&clock.seconds) {
                said.push(clock.seconds);
            }
            assert!(item(&p, |i| i.kind == Kind::Custom).is_none(), "{game}");
            p.tick(Keys::empty());
        }
        assert_eq!((said, filled), ((0..=10).rev().collect(), LAST_TURN), "{game}");
        // The time up, the judge as its numbers roll and as they stand, and the ruling: one after another, with nothing
        // between them, and the strip as the time up left it.
        let mut told: Vec<Announcement> = Vec::new();
        while p.battle().round.mode == mode::FIGHTING {
            let now = says(&p);
            assert!((strip(&p).0.seconds, strip(&p).1.value) == (0, LAST_TURN) && item(&p, |i| i.kind == Kind::Custom).is_none(), "{game}");
            match (now, told.last_mut()) {
                (Some(Announcement::Judge { rolls: true, .. }), Some(Announcement::Judge { rolls: true, .. })) => {}
                (Some(now), last) if last.as_deref() != Some(&now) => told.push(now),
                (None, _) => assert!(matches!(told.last(), Some(Announcement::Draw | Announcement::Result(_))), "{game}: {told:?}"),
                _ => {}
            }
            if !p.tick(Keys::empty()) {
                break;
            }
        }
        let taken = [0, 1].map(|side| p.battle().fight.judge.damage[1 - side]);
        let end = match taken {
            [a, b] if a == b => Announcement::Draw,
            [a, b] if a < b => Announcement::Result(if game == "exe6" { ResultWords::NaviWins } else { ResultWords::YouWin }),
            _ => Announcement::Result(ResultWords::YouLose),
        };
        assert!(matches!(told[..], [Announcement::TimeUp, Announcement::Judge { rolls: true, .. }, ..]), "{game}: {told:?}");
        assert_eq!(told[2..], [Announcement::Judge { taken, rolls: false, ruled: false }, Announcement::Judge { taken, rolls: false, ruled: true }, end], "{game}");
    }
}

/// The number row's keys: each picks its chip and takes it back, on the
/// deck and on the game's own screen; nothing past the hand or in the fight,
/// nor over the game's description, which the deck's isn't in the way of.
#[test]
fn a_chip_is_picked_by_its_number() {
    for room in [Some(WIDE), None] {
        let mut p = player("exe6", &PLAIN, "", WIDE);
        p.set_deck(room);
        assert!(!p.press_key(0), "before the custom screen");
        until(&mut p, "the custom screen", chooses);
        let mut slot = |s: u8| {
            let took = p.press_key(s);
            for _ in 0..4 {
                p.tick(Keys::empty());
            }
            (took, picks(&p))
        };
        assert_eq!(slot(2), (true, vec![2]), "{room:?}");
        assert_eq!(slot(0), (true, vec![2, 0]));
        assert_eq!(slot(2).1.contains(&2), false, "taken back");
        let before = slot(9);
        assert_eq!(slot(9), before, "no chip there");
        press(&mut p, Keys::R);
        assert_eq!(p.press_key(1), room.is_some(), "a description is read");
        for _ in 0..40 {
            p.tick(Keys::empty());
        }
        press(&mut p, Keys::B);
        until(&mut p, "the chips again", chooses);
        sends(&mut p);
        until(&mut p, "the fight", fights);
        assert!(!p.press_key(1), "in the fight");
    }
}

/// The two keys after the number row's ten press the buttons beside the hand,
/// each the one that says so: EXE6's Cross list, which its key closes again,
/// and Beast Out; in a game with no form list, the only one.
#[test]
fn the_buttons_beside_the_hand_have_keys() {
    let keys = |p: &Player| p.deck_items().iter().filter(|i| i.key.is_some_and(|k| k >= 10)).map(|i| (i.kind == Kind::FormTab, i.key.unwrap())).collect::<Vec<_>>();
    let crosses = "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]";
    for room in [Some(WIDE), None] {
        let mut p = player("exe6", &PLAIN, crosses, WIDE);
        p.set_deck(room);
        until(&mut p, "the custom screen", chooses);
        if room.is_some() {
            let mut found = keys(&p);
            found.sort_by_key(|k| k.1);
            assert_eq!(found, [(true, 10), (false, 11)]);
        }
        let up = |p: &Player| p.session().driver.layers()[0].is_some_and(|l| l.list_stage().is_some());
        for open in [true, false] {
            assert!(p.press_key(10), "{room:?}");
            for _ in 0..40 {
                p.tick(Keys::empty());
            }
            assert_eq!(up(&p), open, "{room:?}");
        }
        assert!(!p.press_key(12), "{room:?}");
    }
    let mut p = player("exe5", &PLAIN, "", WIDE);
    until(&mut p, "the custom screen", chooses);
    assert_eq!(keys(&p), [(false, 10)]);
}

/// Where the focus hides, a direction or A shows it where it was before
/// anything goes by it, and the number row and the pointer hide it again.
/// START goes from a card to OK, and from OK or nothing sends the picks.
#[test]
fn the_focus_hides_until_a_key_asks() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &PLAIN, "", WIDE);
        p.hide_deck_focus(true);
        until(&mut p, "the custom screen", chooses);
        let at = |p: &Player| focus(p).and_then(|i| i.target);
        assert_eq!(at(&p), None, "{game}");
        p.press_key(2);
        press(&mut p, Keys::empty());
        assert_eq!((at(&p), picks(&p).len()), (None, 1), "{game}");
        press(&mut p, Keys::RIGHT);
        assert_eq!((at(&p), picks(&p).len()), (Some(Target::Slot(0)), 1), "{game}");
        press(&mut p, Keys::RIGHT);
        assert_eq!(at(&p), Some(Target::Slot(1)), "{game}");
        p.press_key(2);
        press(&mut p, Keys::empty());
        assert_eq!((at(&p), picks(&p).len()), (None, 0), "{game}");
        press(&mut p, Keys::LEFT);
        assert_eq!(at(&p), Some(Target::Slot(1)), "{game}");
        click(&mut p, Target::Slot(0));
        assert_eq!((at(&p), picks(&p).len()), (None, 1), "{game}");
        press(&mut p, Keys::A);
        assert_eq!(picks(&p).len(), 1, "{game}");
        assert!(at(&p).is_some(), "{game}");
        press(&mut p, Keys::START);
        assert_eq!(at(&p), Some(Target::Slot(nettai_battle::custom::screen::OK_SLOT)), "{game}");
        assert!(chooses(&p), "{game}");
        press(&mut p, Keys::START);
        assert!(!chooses(&p), "{game}");
    }
}

/// A keyboard's START chooses in the form list, once its key has opened it.
#[test]
fn start_chooses_a_form() {
    let mut p = player("exe6", &PLAIN, "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]", WIDE);
    p.hide_deck_focus(true);
    until(&mut p, "the custom screen", chooses);
    p.press_key(10);
    until(&mut p, "the list", |p| focus(p).is_some_and(|i| matches!(i.target, Some(Target::Form(_)))));
    for _ in 0..40 {
        p.tick(Keys::empty());
    }
    press(&mut p, Keys::START);
    until(&mut p, "the form", |p| item(p, |i| i.kind == Kind::FormTab).is_some_and(|i| i.form.is_some()));
    until(&mut p, "the cards again", chooses);
}

/// While the Cross list is open the number row chooses in it, from the top, on
/// the deck and on the picture; its button's key still closes it, and the
/// cards' are for nothing till then.
#[test]
fn the_number_row_chooses_a_form() {
    let crosses = "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]";
    for room in [Some(WIDE), None] {
        let mut p = player("exe6", &PLAIN, crosses, WIDE);
        p.set_deck(room);
        until(&mut p, "the custom screen", chooses);
        assert!(p.press_key(10));
        for _ in 0..40 {
            p.tick(Keys::empty());
        }
        if room.is_some() {
            let keys: Vec<_> = p.deck_items().iter().filter_map(|i| i.key.map(|k| (i.kind, k))).collect();
            assert_eq!(keys, [(Kind::Form, 0), (Kind::Form, 1), (Kind::FormTab, 10)]);
        }
        assert!(!p.press_key(2), "{room:?}: past the list");
        let form = p.session().battle.presented(0).unwrap().form_list.unwrap().forms[1];
        assert!(form.is_some() && p.press_key(1), "{room:?}");
        for _ in 0..200 {
            p.tick(Keys::empty());
        }
        let list = p.session().battle.presented(0).unwrap().form_list.unwrap();
        assert_eq!(list.chosen.and_then(|k| list.forms[k as usize]), form, "{room:?}");
        assert!(picks(&p).is_empty(), "{room:?}: no chip was picked");
    }
}

/// SELECT takes the last pick back, one a press.
#[test]
fn select_takes_the_last_pick_back() {
    let mut p = player("exe6", &PLAIN, "", WIDE);
    until(&mut p, "the custom screen", chooses);
    for k in [0, 1] {
        p.press_key(k);
        press(&mut p, Keys::empty());
    }
    let both = picks(&p);
    assert_eq!(both.len(), 2);
    for left in [1, 0, 0] {
        press(&mut p, Keys::SELECT);
        assert_eq!(picks(&p), both[..left]);
    }
}

/// A party battle's switches are on the deck, on the custom screen and in the
/// fight, over nothing else of it.
#[test]
fn a_partys_switches() {
    for room in ROOMS {
        let mut p = player("exe5", &[("cannon", "*")], "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]", room);
        let switches = |p: &Player| p.deck_items().iter().filter(|i| matches!(i.kind, Kind::Switch(_))).count();
        until(&mut p, "the custom screen", chooses);
        assert_eq!(switches(&p), 2, "{room:?}");
        apart(&p.deck_items(), room);
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", |p| p.battle().round.mode == mode::FIGHTING);
        assert_eq!(switches(&p), 2, "{room:?}");
        apart(&p.deck_items(), room);
        // (A telop's place is the same in every battle, and clear of them.)
        let places = room.places(0);
        for s in places.switches.into_iter().chain([places.switches_left]) {
            for (k, t) in places.telops.into_iter().enumerate() {
                // (But upright the player's own has their place while it is up.)
                if room.shape != Shape::Upright && k == 0 {
                    continue;
                }
                assert!(s.x >= t.right() || s.right() <= t.x || s.bottom() <= t.y || s.y >= t.bottom(), "{room:?}: a switch is over a telop");
            }
        }
        // (A button's member comes in, in the fight.)
        until(&mut p, "the fight", fights);
        let party = |p: &Player| crate::party::view(p.battle(), 0).unwrap();
        let mut panel = crate::party::Panel::default();
        panel.follow(Some(&party(&p)));
        let member = panel.member(0).unwrap();
        assert_ne!(party(&p).active, member);
        p.ask_switch(member);
        until(&mut p, "the switch", |p| party(p).active == member);
        assert_eq!(switches(&p), 2, "{room:?}");
    }
}

/// The host's line over the battle is over nothing of the deck, on the custom
/// screen and in the fight, with a party's switches and without: but for a
/// description upright, which it gives way to.
#[test]
fn the_notice_is_over_nothing() {
    for room in ROOMS {
        for party in [false, true] {
            let more = if party { "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]" } else { "" };
            let mut p = player("exe5", &[("cannon", "*")], more, room);
            let clear = |p: &Player| {
                let notice = room.notice(party);
                assert!(notice.w >= 160.0 && notice.x >= 0.0 && notice.right() <= room.width, "{room:?}: {notice:?}");
                for i in p.deck_items().iter().filter(|i| i.kind != Kind::Description) {
                    let over = i.at.x < notice.right() && notice.x < i.at.right() && i.at.y < notice.bottom() && notice.y < i.at.bottom();
                    assert!(!over, "{room:?}: the notice is over {i:?}");
                }
                let telops = room.places(0).telops;
                assert!(telops.iter().all(|t| t.right() <= notice.x || t.x >= notice.right() || t.bottom() <= notice.y), "{room:?}: the notice is over a telop");
            };
            until(&mut p, "the custom screen", chooses);
            clear(&p);
            click(&mut p, Target::Slot(0));
            click(&mut p, Target::Slot(OK_SLOT));
            until(&mut p, "the fight", fights);
            clear(&p);
        }
    }
}

/// No switch is made while the player's own telop is up, so on a phone held
/// sideways it has the switches' place; they are back as it goes.
#[test]
fn the_players_telop_has_the_switches_place() {
    let mut p = player("exe5", &[("anti_damage", "*")], "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]", SIDEWAYS);
    until(&mut p, "the custom screen", chooses);
    click(&mut p, Target::Slot(0));
    click(&mut p, Target::Slot(OK_SLOT));
    until(&mut p, "the fight", fights);
    let party = |p: &Player| crate::party::view(p.battle(), 0).unwrap();
    let mut panel = crate::party::Panel::default();
    panel.follow(Some(&party(&p)));
    let (member, active) = (panel.member(0).unwrap(), party(&p).active);
    let switches = |p: &Player| p.deck_items().iter().filter(|i| matches!(i.kind, Kind::Switch(_))).count();
    let telop = |p: &Player| item(p, |i| i.kind == Kind::Dimming(0)).is_some();
    press(&mut p, Keys::A);
    until(&mut p, "the telop", telop);
    while telop(&p) {
        assert_eq!(switches(&p), 0);
        assert_eq!(party(&p).active, active, "no switch under the telop");
        p.ask_switch(member);
        p.tick(Keys::empty());
    }
    assert_eq!(switches(&p), 2);
    until(&mut p, "the battle undimmed", |p| !p.battle().is_dimmed());
    assert_eq!(party(&p).active, active, "none was kept for after it");
}

/// Chips left over stay in the hand where a custom screen sends none: OK says
/// how many, until one is picked, and they are in the queue again as they were.
#[test]
fn a_hand_is_kept_where_none_is_picked() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &PLAIN, "", SIDEWAYS);
        let ok = |p: &Player| item(p, |i| i.kind == Kind::Ok).unwrap();
        let hand = |p: &Player| p.deck_items().iter().filter(|i| matches!(i.kind, Kind::Chip | Kind::Next)).map(|i| (i.kind, i.chip, i.code, i.damage)).collect::<Vec<_>>();
        until(&mut p, "the custom screen", chooses);
        assert_eq!((ok(&p).value, ok(&p).most), (0, 0), "{game}: there is no hand yet");
        click(&mut p, Target::Slot(0));
        let second = p.deck_items().iter().find(|i| i.kind == Kind::Chip && i.picked == 0 && !i.dim).and_then(|i| i.target).unwrap();
        click(&mut p, second);
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        let was = hand(&p);
        assert!(was.len() == 2 && was.iter().all(|c| c.1.is_some() && (c.0 == Kind::Next || c.2 == Some('*'))), "{game}: {was:?}");
        until(&mut p, "the full gauge", |p| item(p, |i| i.kind == Kind::Custom && !i.dim).is_some());
        press(&mut p, Keys::L);
        until(&mut p, "the second custom screen", chooses);
        assert_eq!((ok(&p).value, ok(&p).most), (0, 2), "{game}: both are kept");
        click(&mut p, Target::Slot(0));
        assert_eq!((ok(&p).value, ok(&p).most), (1, 0), "{game}: a pick takes their place");
        click(&mut p, Target::Pick(0));
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight again", fights);
        assert_eq!(hand(&p), was, "{game}");
    }
}

/// The next chip is lit only while a press uses it: not from a press till that chip is used, nor while the battle is
/// dimmed for one.
#[test]
fn the_next_chip_is_lit_while_a_press_uses_it() {
    for (game, trap) in [("exe4", "anti_sword"), ("exe5", "anti_damage"), ("exe6", "anti_damage")] {
        let mut p = player(game, &[(trap, "*")], "", WIDE);
        until(&mut p, "the custom screen", chooses);
        for slot in [0, 1, 2, OK_SLOT] {
            click(&mut p, Target::Slot(slot));
        }
        let lit = |p: &Player| item(p, |i| i.kind == Kind::Next).is_some_and(|i| !i.dim);
        let left = |p: &Player| p.battle().hands[0].remaining();
        until(&mut p, "a chip to use", |p| lit(p));
        for used in 1..=2 {
            let had = left(&p);
            press(&mut p, Keys::A);
            until(&mut p, "its dimming", |p| {
                assert!(p.battle().is_dimmed() || left(p) < had || !lit(p), "{game}: asked for already");
                p.battle().is_dimmed()
            });
            assert_eq!(left(&p), had - 1, "{game}: use {used}");
            while p.battle().is_dimmed() {
                assert!(!lit(&p), "{game}: dimmed");
                p.tick(Keys::empty());
            }
            until(&mut p, "the next to use", |p| lit(p));
        }
    }
}

/// At each tick of a fight with chips that don't dim it, a press uses the next chip where that is lit, and doesn't where it isn't.
#[test]
fn a_press_uses_the_next_chip_where_it_is_lit() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &[("cannon", "*")], "", WIDE);
        until(&mut p, "the custom screen", chooses);
        for slot in [0, 1, 2, OK_SLOT] {
            click(&mut p, Target::Slot(slot));
        }
        use nettai_battle::input::PlayerTick;
        let lit = |p: &Player| item(p, |i| i.kind == Kind::Next).is_some_and(|i| !i.dim);
        let left = |b: &nettai_battle::battle::Battle| b.hands[0].remaining();
        until(&mut p, "a chip to use", |p| lit(p));
        // (A step, a shot, a chip, and what comes after each.)
        let (mut was, mut saw) = (Keys::empty(), [0; 2]);
        for tick in 0..240 {
            let keys = match tick {
                20..24 => Keys::LEFT,
                60..64 => Keys::B,
                100..102 => Keys::A,
                _ => Keys::empty(),
            };
            // (Held, A is no press, and B let go of with it is the shot, which goes first.)
            if !was.intersects(Keys::A | Keys::B) {
                let mut b = p.battle().clone();
                let had = left(&b);
                for k in 0..60 {
                    b.tick(&[PlayerTick::buttons(if k == 0 { Keys::A } else { Keys::empty() }), PlayerTick::default()], Default::default());
                }
                assert_eq!(left(&b) < had, lit(&p), "{game}: tick {tick}");
                saw[usize::from(lit(&p))] += 1;
            }
            p.tick(keys);
            was = keys;
        }
        assert!(saw.iter().all(|&n| n > 20), "{game}: {saw:?}");
    }
}

/// The next chip says it cuts in while the other player's telop is up and it
/// dims the battle too, and no other time; then a press does cut in.
#[test]
fn the_next_chip_says_it_cuts_in() {
    for (chips, cuts) in [([("invisible", "*")], true), ([("cannon", "*")], false)] {
        let content = content_of("exe6");
        let folder = |chip: &str| format!("folder = [{}]\n", format!("{{ chip = \"{chip}\", code = \"*\" }},").repeat(30));
        let side = |chip: &str| format!("navi = \"megaman\"\ncybeast = \"falzar_beast\"\n{}", folder(chip));
        let text = format!("game = \"exe6\"\nseed = 7\n[[round]]\n[left]\n{}[right]\n{}", side(chips[0].0), side("anti_damage"));
        let m = nettai_match::parse(&content, &text).unwrap();
        let live = LivePlayer::against(nettai_match::Set::of(&content, &m, 7), Opponent { in_fight: InFight::AttacksAtRandom, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
        let mut p = Player::with(nettai_render::Renderer::new(Default::default()), None, None, Box::new(live));
        p.set_deck(Some(WIDE));
        until(&mut p, "the custom screen", chooses);
        click(&mut p, Target::Slot(0));
        click(&mut p, Target::Slot(OK_SLOT));
        let next = |p: &Player| item(p, |i| i.kind == Kind::Next).is_some_and(|i| i.on);
        until(&mut p, "the other's telop", |p| {
            let up = item(p, |i| i.kind == Kind::Dimming(1) && i.most > 0).is_some();
            assert!(up || !next(p), "not before it");
            up
        });
        // (The bar's room is there with it, and stays once the time to is over.)
        let bar = |p: &Player| item(p, |i| i.kind == Kind::Dimming(1)).map(|i| i.on);
        assert_eq!(bar(&p), Some(true));
        assert_eq!(next(&p), cuts);
        press(&mut p, Keys::A);
        let used = p.battle().hands[0].remaining() == 0;
        assert_eq!(used, cuts, "a press cuts in where it says so");
        // (The cut-in taken shows from the press until its own telop is up, and never else.)
        let taken = |p: &Player| p.deck_items().iter().any(|i| matches!(i.kind, Kind::CutIn(_)));
        let mine = |p: &Player| item(p, |i| i.kind == Kind::CutIn(0)).is_some();
        assert_eq!((mine(&p), taken(&p)), (cuts, cuts));
        assert!(!next(&p));
        while let Some(on) = bar(&p) {
            assert!(on);
            assert_eq!(mine(&p), cuts);
            p.tick(Keys::empty());
        }
    }
}

/// The chip that was cut in on is under its user's plate from the last telop's end till it attacks.
#[test]
fn a_chip_cut_in_on_attacks_after() {
    for (game, chip) in [("exe4", "anti_sword"), ("exe5", "anti_damage"), ("exe6", "anti_damage"), ("exe6", "invisible")] {
        let mut p = player(game, &[(chip, "*")], "", WIDE);
        p.live_mut().unwrap().set_opponent(Opponent { in_fight: InFight::SecondPad, on_custom_screen: OnCustomScreen::PicksFirst });
        until(&mut p, "the custom screen", chooses);
        click(&mut p, Target::Slot(0));
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        let after = |p: &Player| [0, 1].into_iter().find_map(|k| item(p, |i| i.kind == Kind::AttacksAfter(k)).map(|_| k));
        let telop = |p: &Player| item(p, |i| matches!(i.kind, Kind::Dimming(_) | Kind::CutIn(_))).is_some();
        press(&mut p, Keys::A);
        until(&mut p, "the telop", |p| item(p, |i| i.kind == Kind::Dimming(0) && i.value > 0).is_some());
        for held in [Keys::A, Keys::A, Keys::empty()] {
            p.live_mut().unwrap().set_second_pad(Some(held));
            p.tick(Keys::empty());
        }
        let (mut waited, mut attacked) = (0, false);
        while p.battle().is_dimmed() {
            let now = after(&p);
            assert!(!(telop(&p) && now.is_some()), "{game}: not with a telop");
            // (Its own effect runs from the tick it isn't there.)
            let state = p.battle().dimming[0].state;
            waited += usize::from(now == Some(0));
            assert!(now.is_none() || state == nettai_battle::dimming::DimmingState::Waiting, "{game}: {now:?}");
            attacked |= waited > 0 && now.is_none() && state == nettai_battle::dimming::DimmingState::Running;
            p.tick(Keys::empty());
        }
        assert!(waited > 0 && attacked, "{game} {chip}");
        assert_eq!(after(&p), None);
    }
}

/// Gregar and Falzar hide the plates, the strip, Custom and the hand while they play; a finger's buttons stay.
#[test]
fn a_beast_hides_the_deck() {
    for chip in ["gregar", "falzar"] {
        for room in ROOMS {
            let mut p = player("exe6", &[(chip, "X")], "", room);
            until(&mut p, "the custom screen", chooses);
            click(&mut p, Target::Slot(0));
            click(&mut p, Target::Slot(OK_SLOT));
            until(&mut p, "the fight", fights);
            press(&mut p, Keys::A);
            let has = |p: &Player, kind: Kind| item(p, |i| i.kind == kind).is_some();
            until(&mut p, "the beast", |p| p.battle().hud_hidden.gauge);
            assert!(!has(&p, Kind::Me) && !has(&p, Kind::Foe) && !has(&p, Kind::Custom));
            assert!(!has(&p, Kind::Gauge) && !has(&p, Kind::Clock));
            assert_eq!(has(&p, Kind::Next), room.touch);
            until(&mut p, "its end", |p| !p.battle().hud_hidden.gauge);
            assert!(has(&p, Kind::Me) && has(&p, Kind::Foe) && has(&p, Kind::Next) && has(&p, Kind::Gauge));
        }
    }
}

/// A telop that can't be cut in on (a trap's that springs) has no bar from its first tick to its last.
#[test]
fn a_telop_with_no_cut_in_has_no_bar() {
    let content = content_of("exe6");
    let side = |chip: &str| format!("navi = \"megaman\"\ncybeast = \"falzar_beast\"\nfolder = [{}]\n", format!("{{ chip = \"{chip}\", code = \"*\" }},").repeat(30));
    let text = format!("game = \"exe6\"\nseed = 7\n[[round]]\n[left]\n{}[right]\n{}", side("recovery_30"), side("anti_recovery"));
    let m = nettai_match::parse(&content, &text).unwrap();
    let live = LivePlayer::against(nettai_match::Set::of(&content, &m, 7), Opponent { in_fight: InFight::AttacksAtRandom, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
    let mut p = Player::with(nettai_render::Renderer::new(Default::default()), None, None, Box::new(live));
    p.set_deck(Some(WIDE));
    until(&mut p, "the custom screen", chooses);
    click(&mut p, Target::Slot(0));
    click(&mut p, Target::Slot(OK_SLOT));
    let telop = |p: &Player| [0, 1].into_iter().find_map(|k| item(p, |i| i.kind == Kind::Dimming(k)));
    until(&mut p, "the trap's telop", |p| item(p, |i| i.kind == Kind::Dimming(1) && i.on).is_some());
    until(&mut p, "the trap set", |p| telop(p).is_none() && fights(p) && !p.battle().is_dimmed());
    press(&mut p, Keys::A);
    until(&mut p, "the trap springing", |p| p.battle().is_dimmed() && telop(p).is_some());
    while let Some(t) = telop(&p) {
        assert_eq!((t.on, t.most), (false, 0));
        p.tick(Keys::empty());
    }
}

/// A trap set is on its player's plate by name, and on the other player's
/// deck only as set; the chip used is said the same way, and the picture
/// leaves both to the deck.
#[test]
fn a_trap_is_named_to_its_player_alone() {
    for room in ROOMS {
        let mut p = player("exe6", &[("anti_damage", "*")], "", room);
        until(&mut p, "the custom screen", chooses);
        click(&mut p, Target::Slot(0));
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        let trap = item(&p, |i| i.kind == Kind::Next).unwrap().chip;
        // The two players' decks: this one's, and one of the other side's.
        let both = |p: &Player| {
            let layer = p.layers()[0].unwrap();
            [0, 1].map(|side| Deck::new(room).items(p.battle(), layer, side, [Some((100, 0)); 2]))
        };
        let of = |items: &[Item], kind: Kind| items.iter().find(|i| i.kind == kind).copied();
        press(&mut p, Keys::A);
        until(&mut p, "the telop", |p| item(p, |i| i.kind == Kind::Dimming(0)).is_some());
        let [mine, theirs] = both(&p);
        assert_eq!(of(&mine, Kind::Dimming(0)).unwrap().chip, trap);
        assert_eq!(of(&theirs, Kind::Dimming(1)).unwrap().chip, None, "hidden from the other player");
        apart(&mine, room);
        // (The other player's time to cut in runs out as the telop goes, a tick at a time.)
        let mut left = of(&theirs, Kind::Dimming(1)).unwrap().value;
        assert!(left > 30, "{left}");
        while let Some(t) = { p.tick(Keys::empty()); of(&both(&p)[1], Kind::Dimming(1)) } {
            assert_eq!((t.value, t.most > 0, t.on), (left - 1, true, true));
            left = t.value;
        }
        assert_eq!(left, 1);
        until(&mut p, "the trap", |p| item(p, |i| i.kind == Kind::Me).is_some_and(|i| i.on));
        let [mine, theirs] = both(&p);
        assert_eq!(of(&mine, Kind::Me).unwrap().chip, trap);
        assert!(!of(&mine, Kind::Foe).unwrap().on && !of(&theirs, Kind::Me).unwrap().on);
        let foe = of(&theirs, Kind::Foe).unwrap();
        assert!(foe.on && foe.chip.is_none(), "{foe:?}");
    }
}

/// A trap says it is being set once each time one is, to both players, in another's place too.
#[test]
fn a_trap_in_anothers_place_is_set_anew() {
    for (game, chip) in [("exe4", "anti_sword"), ("exe5", "anti_damage"), ("exe6", "anti_damage")] {
        let mut p = player(game, &[(chip, "*")], "", WIDE);
        until(&mut p, "the custom screen", chooses);
        for slot in [0, 1, OK_SLOT] {
            click(&mut p, Target::Slot(slot));
        }
        until(&mut p, "the fight", fights);
        // (Whether one is set, and is being: on its player's plate, and on the other player's deck.)
        let says = |p: &Player| {
            let layer = p.layers()[0].unwrap();
            [(0, Kind::Me), (1, Kind::Foe)].map(|(side, kind)| {
                let items = Deck::new(WIDE).items(p.battle(), layer, side, [Some((100, 0)); 2]);
                items.iter().find(|i| i.kind == kind).map(|i| (i.on, i.fresh)).unwrap()
            })
        };
        assert_eq!(says(&p), [(false, false); 2]);
        for before in [false, true] {
            press(&mut p, Keys::A);
            until(&mut p, "the telop", |p| item(p, |i| i.kind == Kind::Dimming(0)).is_some());
            while item(&p, |i| i.kind == Kind::Dimming(0)).is_some() {
                assert_eq!(says(&p), [(before, false); 2], "{game}: not before it is set");
                p.tick(Keys::empty());
            }
            until(&mut p, "the trap", |p| says(p) == [(true, true); 2]);
            until(&mut p, "its dimming's end", |p| !p.battle().is_dimmed());
            // (Until the navi is free for the next.)
            for _ in 0..60 {
                assert_eq!(says(&p), [(true, false); 2], "{game}");
                p.tick(Keys::empty());
            }
        }
    }
}

/// EXE4's random trap (a patch card's B+Left) is set without its own player being told which, as its telop is; a trap
/// chip in its place is named.
#[test]
fn a_random_trap_is_not_named() {
    let mut p = player("exe4", &[("anti_sword", "*")], "patch_cards = [{ card = \"040_b_left_ability_activation\" }]", WIDE);
    until(&mut p, "the custom screen", chooses);
    click(&mut p, Target::Slot(0));
    click(&mut p, Target::Slot(OK_SLOT));
    until(&mut p, "the fight", fights);
    let mine = |p: &Player| item(p, |i| i.kind == Kind::Me).unwrap();
    // (Each random one is another of the eight: enough of them for one with an element and one without.)
    for named in [false, false, false, false, false, false, true] {
        press(&mut p, if named { Keys::A } else { Keys::B | Keys::LEFT });
        until(&mut p, "the telop", |p| item(p, |i| i.kind == Kind::Dimming(0)).is_some());
        assert_eq!(item(&p, |i| i.kind == Kind::Dimming(0)).unwrap().chip.is_some(), named);
        until(&mut p, "the trap", |p| mine(p).fresh);
        assert_eq!((mine(&p).on, mine(&p).chip.is_some()), (true, named));
        until(&mut p, "its dimming's end", |p| !p.battle().is_dimmed());
        for _ in 0..60 {
            assert_eq!((mine(&p).on, mine(&p).chip.is_some()), (true, named));
            p.tick(Keys::empty());
        }
    }
}

/// A Program Advance's chip is in the queue for the chips that made it.
#[test]
fn a_program_advance_takes_its_chips_places() {
    let mut p = player("exe6", &[("sword", "S"), ("wide_sword", "S"), ("long_sword", "S")], "", WIDE);
    until(&mut p, "the custom screen", chooses);
    let of = |p: &Player, name: &str| {
        let content = p.battle().content.clone();
        item(p, |i| i.kind == Kind::Chip && i.picked == 0 && nettai_content_api::keys::local(&content.defs.chip(i.chip.unwrap()).key) == name).and_then(|i| i.target)
    };
    let slots: Vec<Target> = ["sword", "wide_sword", "long_sword"].iter().filter_map(|n| of(&p, n)).collect();
    assert_eq!(slots.len(), 3, "the hand has one of each");
    for t in &slots {
        click(&mut p, *t);
    }
    click(&mut p, Target::Slot(OK_SLOT));
    until(&mut p, "the fight", |p| p.battle().round.mode == mode::FIGHTING && item(p, |i| i.kind == Kind::Next && i.chip.is_some()).is_some());
    let next = item(&p, |i| i.kind == Kind::Next).and_then(|i| i.chip).unwrap();
    let dealt = ["sword", "wide_sword", "long_sword"];
    assert!(!dealt.contains(&nettai_content_api::keys::local(&p.battle().content.defs.chip(next).key)), "the next chip is the Program Advance");
    assert!(item(&p, |i| i.kind == Kind::Chip).is_none(), "the three went into it");
}

/// The picks a Program Advance is made of light one after another, rise together, close up and are one card as wide as they were, in the
/// first one's slot, its name over it; then it is one of the queue's, and stays what it is in the fight. A pick that is no part of it
/// never lights.
#[test]
fn a_program_advance_is_made_in_the_hand() {
    let chips = [("sword", "S"), ("wide_sword", "S"), ("long_sword", "S")];
    for game in ["exe4", "exe5", "exe6"] {
        for room in ROOMS.into_iter().chain([Room { seat: Seat::Left, touch: false, ..WIDE }]) {
            let mut p = player(game, &chips, "", room);
            let of = |p: &Player, name: &str| {
                let content = p.battle().content.clone();
                item(p, |i| i.kind == Kind::Chip && i.picked == 0 && nettai_content_api::keys::local(&content.defs.chip(i.chip.unwrap()).key) == name)
            };
            until(&mut p, "the custom screen", chooses);
            let recipe: Vec<Item> = chips.iter().filter_map(|(n, _)| of(&p, n)).collect();
            assert_eq!(recipe.len(), 3, "{game}: the hand has one of each");
            // (One of them twice, first.)
            let first = item(&p, |i| i.kind == Kind::Chip && i.target.is_some() && recipe.iter().all(|r| r.slot != i.slot)).unwrap();
            let dealt: Vec<Item> = std::iter::once(first).chain(recipe).collect();
            for i in &dealt {
                click(&mut p, i.target.unwrap());
            }
            click(&mut p, Target::Slot(OK_SLOT));
            let cards = |p: &Player| p.deck_items().into_iter().filter(|i| i.kind == Kind::Chip).collect::<Vec<_>>();
            let (mut steps, mut wide, mut queued) = (Vec::new(), None, None);
            let mut since = Vec::new();
            until(&mut p, "the fight", |p| p.battle().presented(0).is_some_and(|s| s.screen.program_advance.is_some()));
            for _ in 0..1000 {
                if p.battle().presented(0).is_none() {
                    break;
                }
                let now = cards(&p);
                let named = item(&p, |i| i.kind == Kind::Advance).is_some();
                assert!(now.iter().all(|i| i.at.x >= 0.0 && i.at.right() <= room.width && i.at.y >= 0.0 && i.at.bottom() <= room.height), "{game}");
                assert!(item(&p, |i| i.kind == Kind::Waiting).is_some_and(|w| now.iter().all(|i| i.at.right() <= w.at.x || i.at.bottom() <= w.at.y)), "{game}: {room:?}");
                match now.iter().find(|i| i.parts[0].is_some()) {
                    None => {
                        assert_eq!(now.len(), 4, "{game}");
                        let count = |is: fn(&Item) -> bool| now.iter().filter(|i| is(i)).count();
                        assert!(now[0].waits, "{game}: the first is no part");
                        let step = (count(|i| !i.waits), count(|i| !i.waits && !i.lies), named);
                        if steps.last() != Some(&step) {
                            steps.push(step);
                        }
                    }
                    Some(made) => {
                        assert_eq!((now.len(), made.slot), (2, dealt[1].slot), "{game}");
                        assert_eq!(made.parts.iter().flatten().copied().collect::<Vec<_>>(), dealt[1..].iter().map(|i| i.chip.unwrap()).collect::<Vec<_>>());
                        assert_eq!(made.fresh, named, "{game}");
                        if made.fresh {
                            assert_eq!(item(&p, |i| i.kind == Kind::Advance).map(|i| i.since), Some(made.since), "{game}");
                            since.push(made.since);
                        }
                        *(if made.fresh { &mut wide } else { &mut queued }) = Some(*made);
                    }
                }
                p.tick(Keys::empty());
            }
            assert_eq!(steps, [(0, 0, false), (1, 0, false), (2, 0, false), (3, 3, false)], "{game}");
            assert!(since.iter().copied().eq(0..since.len() as u16) && since.len() > 30, "{game}: {since:?}");
            let (wide, queued) = (wide.unwrap(), queued.unwrap());
            assert!((wide.at.w - 3.0 * queued.at.w).abs() < 0.1 && wide.damage == queued.damage && wide.damage != ShownDamage::None, "{game}");
            until(&mut p, "the fight", fights);
            let made = cards(&p).into_iter().find(|i| i.parts[0].is_some()).unwrap();
            assert_eq!((made.chip, made.parts, made.slot), (wide.chip, wide.parts, wide.slot), "{game}");
        }
    }
}

/// A key held as the screen opens or as the fight starts belongs to neither
/// the other: the fight's direction moves nothing on the deck, and the
/// fight has its keys as they are.
#[test]
fn a_key_held_over_waits_to_be_let_go() {
    let mut p = player("exe6", &PLAIN, "", WIDE);
    while !chooses(&p) {
        p.tick(Keys::RIGHT | Keys::A);
    }
    for _ in 0..40 {
        p.tick(Keys::RIGHT | Keys::A);
    }
    assert_eq!(focus(&p).unwrap().target, Some(Target::Slot(0)));
    assert!(picks(&p).is_empty());
    press(&mut p, Keys::empty());
    press(&mut p, Keys::RIGHT);
    assert_eq!(focus(&p).unwrap().target, Some(Target::Slot(1)));
    // Held, it goes on.
    for _ in 0..40 {
        p.tick(Keys::RIGHT);
    }
    assert_ne!(focus(&p).unwrap().target, Some(Target::Slot(1)));
}

/// The chips picked are over the player's navi while the custom screen is
/// there, the first picked first and each next one two pixels up; one taken
/// back is gone from them, and in the fight the picture has its own.
#[test]
fn the_picks_are_over_the_navi() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &[("cannon", "A")], "", WIDE);
        until(&mut p, "the custom screen", chooses);
        assert!(p.picked_icons().is_empty(), "{game}");
        click(&mut p, Target::Slot(1));
        click(&mut p, Target::Slot(0));
        let icons = p.picked_icons();
        assert_eq!((icons.len(), icons[1].2), (2, icons[0].2 - 2.0), "{game}: {icons:?}");
        click(&mut p, Target::Pick(1));
        assert_eq!(p.picked_icons(), icons[..1], "{game}");
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        assert!(p.picked_icons().is_empty(), "{game}");
    }
}

/// A modifier picked after a chip it applies to has no icon over the navi;
/// picked first, or after a chip it does nothing for, it has its own.
#[test]
fn a_folded_modifier_is_not_over_the_navi() {
    for (game, modifier) in [("exe4", "attack_10"), ("exe5", "attack_10"), ("exe6", "attack_10"), ("exe6", "white_capsule")] {
        for (first, over) in [("cannon", 1), ("recovery_10", 2)] {
            let mut p = player(game, &[(first, "*"), (modifier, "*")], "", WIDE);
            until(&mut p, "the custom screen", chooses);
            let slots: Vec<_> = p.deck_items().into_iter().filter(|i| i.kind == Kind::Chip).filter_map(|i| Some((i.target?, i.chip?))).collect();
            let is = |c: nettai_content_api::ChipHandle| p.battle().content.chip(c).modifier.is_some();
            let plain = slots.iter().find(|s| !is(s.1)).expect("a chip").0;
            let plus = slots.iter().find(|s| is(s.1)).expect("a modifier").0;
            click(&mut p, plus);
            assert_eq!(p.picked_icons().len(), 1, "{game}: {modifier} first");
            click(&mut p, Target::Pick(0));
            click(&mut p, plain);
            click(&mut p, plus);
            assert_eq!((picks(&p).len(), p.picked_icons().len()), (2, over), "{game}: {modifier} after {first}");
        }
    }
}

/// The strip stays as it is once the round is decided, the last turn's time up.
#[test]
fn the_strip_stays_once_the_round_is_over() {
    let mut p = player("exe6", &PLAIN, "", WIDE);
    let strip = |p: &Player| p.deck_items().into_iter().filter(|i| matches!(i.kind, Kind::Gauge | Kind::Clock)).collect::<Vec<_>>();
    while !p.battle().is_decided() {
        if chooses(&p) {
            sends(&mut p);
        } else if item(&p, |i| i.kind == Kind::Custom).is_some_and(|i| !i.dim) {
            press(&mut p, Keys::L);
        } else {
            assert!(p.tick(Keys::empty()));
        }
    }
    assert!(p.battle().late_turns(), "time ran out");
    let (mut ended, was) = (0, strip(&p));
    assert_eq!(was.len(), 2);
    for tick in 0..600 {
        assert_eq!(strip(&p), was, "{tick} ticks after");
        ended += u32::from(p.battle().round.top == nettai_battle::battle::top::END);
        p.tick(Keys::empty());
    }
    assert!(ended > 0, "the round ended");
}

/// What the strip says from turn to turn: the turns left up to the turn's
/// banner, then its number, and neither a tick early or late.
#[test]
fn the_strip_changes_with_the_banner() {
    for game in ["exe4", "exe5", "exe6"] {
        let mut p = player(game, &PLAIN, "", WIDE);
        let mut said: Vec<(i32, u8)> = Vec::new();
        while p.battle().round.turn < 4 {
            if let Some(clock) = item(&p, |i| i.kind == Kind::Clock) {
                let now = (if clock.turns_left > 0 { 0 } else { clock.value }, clock.turns_left);
                if said.last() != Some(&now) {
                    said.push(now);
                }
            }
            if chooses(&p) {
                sends(&mut p);
            } else if item(&p, |i| i.kind == Kind::Custom).is_some() {
                press(&mut p, Keys::L);
            } else {
                assert!(p.tick(Keys::empty()), "{game}");
            }
        }
        let turn = |n: i32| [(0, 16 - n as u8), (n, 0)];
        assert_eq!(said, [turn(1), turn(2), turn(3)].concat(), "{game}");
    }
}

/// A counter hit is told clear of the other player's telop and of the plates, in every shape.
#[test]
fn a_counter_hit_is_clear_of_the_other_players_telop() {
    for (shape, width, height) in [(Shape::Wide, 1280.0, 800.0), (Shape::Wide, 1920.0, 620.0), (Shape::Sideways, 640.0, 400.0), (Shape::Sideways, 853.0, 533.0), (Shape::Upright, 390.0, 800.0)] {
        let places = Room { shape, width, height, touch: false, seat: Seat::Alone }.places(0);
        let (told, telop) = (places.counter, places.telops[1]);
        assert!(told.right() <= telop.x || told.y >= telop.bottom(), "{shape:?} {width}");
        assert!(told.x >= 0.0 && told.right() <= width && told.y >= places.foe.bottom(), "{shape:?} {width}");
    }
}

/// A turn's banner is on the middle line of a dimming chip's band, in every shape.
#[test]
fn banners_share_a_middle_line() {
    for (shape, width, height) in [(Shape::Wide, 1280.0, 800.0), (Shape::Wide, 1920.0, 620.0), (Shape::Sideways, 853.0, 533.0), (Shape::Upright, 390.0, 800.0)] {
        let places = Room { shape, width, height, touch: false, seat: Seat::Alone }.places(0);
        assert_eq!(places.banner.middle().1, places.dimming.middle().1, "{shape:?}");
        assert!(places.banner.y >= places.dimming.y && places.banner.h < places.dimming.h, "{shape:?}");
    }
}

/// What a side's navi is about to be is known from its choice to the end of the change: what a host shows of it changes
/// once, with neither the old nor another form in between; and the other player knows it from the turn's start.
#[test]
fn a_change_shows_once() {
    use nettai_battle::kinds::player::face_variant_any_form;
    let shown = |p: &Player, viewer: u8| {
        let b = p.battle();
        match crate::coming::coming(b, 0, viewer) {
            Some(c) => (c.navi, c.form, c.alternate),
            None => (b.stats[0].navi, b.stats[0].form, face_variant_any_form(b, 0)),
        }
    };
    let crosses = "cybeast = \"falzar_beast\"\ncrosses = [\"aqua_cross\", \"dust_cross\"]";
    let party = "party = [{ navi = \"protoman\" }, { navi = \"gyroman\" }]";
    for (what, game, chip, more) in [
        ("cross", "exe6", ("cannon", "*"), crosses),
        ("beast", "exe6", ("cannon", "*"), crosses),
        ("both", "exe6", ("cannon", "*"), crosses),
        ("soul", "exe4", ("invisible", "*"), ""),
        ("soul", "exe5", ("circle_gun", "A"), ""),
        ("chaos", "exe5", ("dark_sword", "Z"), ""),
        ("member", "exe5", ("cannon", "*"), party),
    ] {
        let mut p = player(game, &[chip, if game == "exe4" { ("cannon", "*") } else { chip }], more, WIDE);
        until(&mut p, "the custom screen", chooses);
        let was = shown(&p, 0);
        if what == "cross" || what == "both" {
            click(&mut p, Target::FormTab);
            until(&mut p, "the list", |p| matches!(p.layers()[0].unwrap().list_stage(), Some(ListStage::Up(n)) if n > 2));
            click(&mut p, Target::Form(0));
            until(&mut p, "the Cross", chooses);
        }
        if what == "beast" {
            let beast = button(&p, "beast_out").unwrap().target.unwrap();
            click(&mut p, beast);
            until(&mut p, "the Beast", chooses);
        }
        if what == "soul" || what == "chaos" {
            let content = p.battle().content.clone();
            let fits = item(&p, |i| i.kind == Kind::Chip && i.chip.is_some_and(|c| nettai_content_api::keys::local(&content.defs.chip(c).key) == chip.0)).unwrap();
            click(&mut p, fits.target.unwrap());
            let soul = button(&p, "soul").unwrap();
            assert!(!soul.dim && soul.form.is_some(), "{game} {what}: {soul:?}");
            click(&mut p, soul.target.unwrap());
            until(&mut p, "the unison", chooses);
        }
        if what == "member" {
            p.ask_switch(1);
            until(&mut p, "the switch", |p| crate::party::view(p.battle(), 0).unwrap().screen == Some(Some(1)));
            until(&mut p, "the cards", chooses);
        }
        let chosen = shown(&p, 0);
        assert_ne!(chosen, was, "{game} {what}: shown as it is chosen");
        assert_eq!(chosen.2, what == "chaos", "{game} {what}");
        assert_eq!(shown(&p, 1), was, "{game} {what}: the other player isn't told yet");
        click(&mut p, Target::Slot(OK_SLOT));
        let mut panel = crate::party::Panel::default();
        let mut told = false;
        let mut fought = 0;
        while fought < 60 {
            assert!(p.tick(Keys::empty()));
            assert_eq!(shown(&p, 0), chosen, "{game} {what}");
            told |= shown(&p, 1) == chosen;
            assert_eq!(shown(&p, 1), if told { chosen } else { was }, "{game} {what}: once for the other player too");
            panel.follow(crate::party::view(p.battle(), 0).as_ref());
            fought += usize::from(fights(&p) && !p.battle().is_dimmed());
        }
        let b = p.battle();
        assert_eq!((crate::coming::coming(b, 0, 0), b.stats[0].navi, b.stats[0].form), (None, chosen.0, chosen.1), "{game} {what}: it is what it was to be");
        // (A member in the fight: from the tick its switch is taken on.)
        if what == "member" {
            panel.follow(crate::party::view(p.battle(), 0).as_ref());
            assert_eq!([panel.member(0), panel.member(1)], [Some(0), Some(2)]);
            p.ask_switch(2);
            p.tick(Keys::empty());
            p.tick(Keys::empty());
            let chosen = shown(&p, 0);
            assert_ne!(chosen.0, navi_of(&p), "it is shown before it is in");
            for _ in 0..90 {
                assert!(p.tick(Keys::empty()));
                assert_eq!([shown(&p, 0), shown(&p, 1)], [chosen; 2]);
                panel.follow(crate::party::view(p.battle(), 0).as_ref());
            }
            assert_eq!([panel.member(0), panel.member(1)], [Some(0), Some(1)], "the one that left is on the button of the one that came");
            assert_eq!(navi_of(&p), chosen.0);
        }
    }
}

fn navi_of(p: &Player) -> nettai_content_api::NaviHandle {
    p.battle().stats[0].navi
}

/// A navi with two charged moves has their switch on the deck, over nothing
/// else of it, with the one that is on; a navi with one has none.
#[test]
fn a_navis_charged_move() {
    for room in ROOMS {
        let content = content_of("exe4");
        let navi = |navi: &str| {
            let side = format!("navi = \"{navi}\"\nfolder = [{}]\n", "{ chip = \"cannon\", code = \"A\" },".repeat(30));
            let m = nettai_match::parse(&content, &format!("game = \"exe4\"\nseed = 7\n[[round]]\n[left]\n{side}[right]\n{side}")).unwrap();
            let live = LivePlayer::against(nettai_match::Set::of(&content, &m, 7), Opponent { in_fight: InFight::StandsStill, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
            let mut p = Player::with(nettai_render::Renderer::new(Default::default()), None, None, Box::new(live));
            p.set_deck(Some(room));
            until(&mut p, "the custom screen", chooses);
            p
        };
        let on = |p: &Player| p.deck_items().iter().find(|i| i.kind == Kind::ChargedMove).map(|i| i.value);
        assert_eq!(on(&navi("megaman")), None, "{room:?}");
        // (WindMan's wind's switch beside it.)
        let special = |p: &Player| p.deck_items().iter().find(|i| i.kind == Kind::BackSpecial).map(|i| i.value);
        let mut windman = navi("windman");
        assert_eq!((special(&windman), on(&windman)), (Some(0), Some(0)), "{room:?}");
        apart(&windman.deck_items(), room);
        // (The app draws the deck again where an item changed.)
        for place in [1, 0] {
            windman.ask_switch(2);
            until(&mut windman, "the wind's switch", |p| special(p) == Some(place));
        }
        let mut p = navi("roll");
        assert_eq!(special(&p), None, "{room:?}");
        assert_eq!(on(&p), Some(0), "{room:?}");
        apart(&p.deck_items(), room);
        click(&mut p, Target::Slot(OK_SLOT));
        until(&mut p, "the fight", fights);
        apart(&p.deck_items(), room);
        // (The fight's first tick takes none.)
        (0..8).for_each(|_| assert!(p.tick(Keys::empty())));
        for place in [1, 0] {
            p.ask_switch(place);
            until(&mut p, "the switch", |p| on(p) == Some(place as i32));
        }
    }
}
