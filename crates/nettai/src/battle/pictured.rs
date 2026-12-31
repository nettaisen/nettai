//! The battle deck over pictures made off the screen (a video of a replay in the Modern style, the pictures of one:
//! `super::shots`): the window's own components, drawn by the thread that makes them. That thread has a Slint of its own (its platform is a thread's), whose
//! clock is the replay's: a tick is a sixtieth of a second on it however long it takes to draw, so what moves in the
//! video moves as it does in the window. It draws with Slint's software renderer, on a clear ground, only what changed;
//! `nettai_frontend::video` lays it over each frame.

use super::deck::DeckState;
use super::party::PartyState;
use super::{Watched, show_watched_on};
use crate::builds::Kit;
use crate::games::Ready;
use crate::stage::{self, Fit};
use i_slint_renderer_software::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use nettai_frontend::deck::{Room, Seat, Shape};
use nettai_frontend::game::Loaded;
use nettai_frontend::video::{Drawing, Over, Picture, Sides};
use nettai_frontend::viewer::Viewer;
use nettai_ui::{DeckPicture, DeckView, Look, OtherDeck, Theme};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The room a deck is laid out in, in the UI's units: a wide window's.
const ROOM: (f32, f32) = (1280.0, 720.0);
/// The least width of one, in units: a narrower picture's room is this wide, and higher (the viewer's small picture's).
const NARROWEST: f32 = 1200.0;

/// How the window shows the decks, taken to the thread that makes the video.
pub struct Style {
    game: String,
    lang: &'static str,
    look: Look,
    motion: bool,
    fonts: slint::fontique_012::fontique::Collection,
}

impl Style {
    /// As the app opens, with no window (a check's).
    #[cfg(test)]
    pub fn plain(game: &str) -> Style {
        let platform = Offscreen { clock: Default::default(), made: Default::default() };
        slint::platform::set_platform(Box::new(platform)).expect("a thread with no platform");
        crate::lang::register_fonts();
        let ui = DeckPicture::new().expect("the deck");
        let look = ui.global::<Theme>().get_look();
        Style { game: game.to_string(), lang: "en", look, motion: true, fonts: slint::fontique_012::shared_collection() }
    }

    /// The window's now, game `game`'s look.
    pub fn of(shell: &crate::shell::Shell, game: &str) -> Style {
        let ui = shell.ui();
        let theme = ui.global::<Theme>();
        Style { game: game.to_string(), lang: shell.i18n.code, look: theme.get_look(), motion: theme.get_motion(), fonts: slint::fontique_012::shared_collection() }
    }
}

/// The thread's platform: windows nobody sees, on the replay's clock.
#[derive(Clone)]
struct Offscreen {
    clock: Rc<Cell<Duration>>,
    made: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
}

thread_local! {
    static HERE: RefCell<Option<Offscreen>> = const { RefCell::new(None) };
}

impl Offscreen {
    /// This thread's, made with `style`'s fonts the first time.
    fn here(style: &Style) -> Result<Offscreen, String> {
        HERE.with_borrow_mut(|here| {
            if let Some(here) = here {
                return Ok(here.clone());
            }
            let new = Offscreen { clock: Default::default(), made: Default::default() };
            slint::fontique_012::set_shared_collection(style.fonts.clone()).map_err(|e| e.to_string())?;
            slint::platform::set_platform(Box::new(new.clone())).map_err(|e| e.to_string())?;
            Ok(here.insert(new).clone())
        })
    }
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        *self.made.borrow_mut() = Some(window.clone());
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

/// One console's picture's deck.
struct Drawn {
    ui: DeckPicture,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<PremultipliedRgbaColor>,
    /// The pixels as they were given last.
    given: Drawing,
    deck: DeckState,
    party: PartyState,
}

/// The decks of a video's pictures.
pub struct DeckPictures {
    kit: Rc<Kit>,
    graphics: nettai_frontend::game::Graphics,
    style: Style,
    sides: Sides,
    room: Room,
    size: (u32, u32),
    fit: Fit,
    /// How many of the video's pixels a unit is, and whether the chips' pictures are the redrawn ones.
    factor: f32,
    redrawn: bool,
    clock: Rc<Cell<Duration>>,
    drawn: Vec<Drawn>,
    /// With both consoles on one screen, the right one's hand.
    other: (DeckState, PartyState),
}

impl DeckPictures {
    /// The decks of a video of `sides` whose pictures are `width` by `height` each, of the replay `viewer` plays, which
    /// draws its frames for them from now on. `game`: the game as this thread has it.
    pub fn start(style: Style, game: Loaded, viewer: &mut Viewer, sides: Sides, (width, height): (u32, u32)) -> Result<DeckPictures, String> {
        let said = |e: &dyn std::fmt::Display| format!("the battle deck can't be drawn: {e}");
        let Offscreen { clock, made } = Offscreen::here(&style).map_err(|e| said(&e))?;
        let enhancements = game.enhancements;
        let ready = Rc::new(Ready::on_thread(game));
        let kit = crate::builds::kit_of(&style.game, &ready).ok_or_else(|| said(&"its builds' data can't be read"))?;
        let graphics = ready.graphics(style.lang);
        let factor = (height as f32 / ROOM.1).min(width as f32 / NARROWEST);
        let seat = if sides == Sides::Both { Seat::Left } else { Seat::Alone };
        let room = Room { shape: Shape::Wide, width: width as f32 / factor, height: height as f32 / factor, touch: false, seat };
        // (Every one of the picture's pixels is drawn: the video is looked at whole.)
        let fit = stage::deck_fit(width as f32, height as f32, room.foot().1 * factor, room.head() * factor, 0, 1.0, true, enhancements);
        viewer.set_deck(Some(room));
        viewer.set_other_deck((sides != Sides::One).then_some(match sides {
            Sides::Both => Room { seat: Seat::Right, ..room },
            _ => room,
        }));
        let consoles = if sides == Sides::SideBySide { 2 } else { 1 };
        let mut drawn = Vec::new();
        for _ in 0..consoles {
            let ui = DeckPicture::new().map_err(|e| said(&e))?;
            let window = made.borrow_mut().take().ok_or_else(|| said(&"it has no window"))?;
            // (The rules' callbacks keep what they say themselves.)
            crate::lang::select(&ui, style.lang);
            let theme = ui.global::<Theme>();
            theme.set_look(style.look.clone());
            theme.set_was(style.look.clone());
            theme.set_motion(style.motion);
            window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: factor });
            window.set_size(PhysicalSize::new(width, height));
            ui.set_beside(sides == Sides::Both);
            let deck = ui.global::<DeckView>();
            deck.set_width(room.width);
            deck.set_height(room.height);
            ui.show().map_err(|e| said(&e))?;
            let pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            drawn.push(Drawn { ui, window, given: Arc::new(vec![[0; 4]; pixels.len()]), pixels, deck: Default::default(), party: Default::default() });
        }
        Ok(DeckPictures { kit, graphics, style, sides, room, size: (width, height), fit, factor, redrawn: enhancements.chips, clock, drawn, other: Default::default() })
    }

    /// The decks as the tick `viewer` is at has them.
    fn follow(&mut self, viewer: &mut Viewer) {
        let at = super::time_of_deck(viewer.time_shown());
        self.clock.set(at);
        slint::platform::update_timers_and_animations();
        let how = Watched {
            kit: &self.kit,
            graphics: &self.graphics,
            lang: self.style.lang,
            redrawn: self.redrawn.then_some(self.factor),
            field: self.room.foot().1 - stage::FIELD_PANELS * self.fit.scale as f32 / self.factor,
            motion: self.style.motion,
            now: at,
        };
        let side = viewer.view();
        for (n, Drawn { ui, deck, party, .. }) in self.drawn.iter_mut().enumerate() {
            let view = ui.global::<DeckView>();
            if n == 0 {
                show_watched_on(&view, deck, party, viewer, side, self.room, (0.0, 0.0), &how);
            } else {
                viewer.from_other_side(|viewer| show_watched_on(&view, deck, party, viewer, side ^ 1, self.room, (0.0, 0.0), &how));
            }
        }
        if self.sides == Sides::Both {
            let (deck, party) = &mut self.other;
            let view = self.drawn[0].ui.global::<OtherDeck>();
            let room = Room { seat: Seat::Right, ..self.room };
            viewer.from_other_side(|viewer| show_watched_on(&view, deck, party, viewer, side ^ 1, room, (0.0, 0.0), &how));
        }
    }
}

impl Over for DeckPictures {
    fn picture(&self) -> Picture {
        Picture { width: self.size.0, height: self.size.1, frame: self.fit.size(), scale: self.fit.scale }
    }

    fn start(&mut self, viewer: &mut Viewer) {
        for Drawn { ui, deck, party, .. } in &mut self.drawn {
            deck.forget(&ui.global::<DeckView>());
            *party = PartyState::default();
        }
        self.other.0.forget(&self.drawn[0].ui.global::<OtherDeck>());
        self.other.1 = PartyState::default();
        viewer.once_more(super::LEAD, |viewer| self.follow(viewer));
    }

    fn draw(&mut self, viewer: &mut Viewer) -> Vec<Drawing> {
        self.follow(viewer);
        let width = self.size.0 as usize;
        self.drawn
            .iter_mut()
            .map(|Drawn { window, pixels, given, .. }| {
                if window.draw_if_needed(|renderer| drop(renderer.render(pixels, width))) {
                    *given = Arc::new(pixels.iter().map(|p| [p.red, p.green, p.blue, p.alpha]).collect());
                }
                given.clone()
            })
            .collect()
    }
}

#[cfg(all(test, feature = "tour"))]
mod tests {
    use super::*;
    use crate::battle::{LEAD, deck, time_of_deck};
    use nettai_replay::Replay;
    use nettai_ui::{BandEdge, BandsShown, DeckBand, DeckItem, DeckKind, DimmingShown};
    use slint::{Model, ModelRc};

    /// What a deck tells its window, kept to be looked at.
    #[derive(Default)]
    struct Told {
        shown: Cell<bool>,
        items: RefCell<ModelRc<DeckItem>>,
        dark: Cell<f32>,
        stage: Cell<f32>,
        bands: RefCell<BandsShown>,
        dimming: RefCell<DimmingShown>,
    }

    impl deck::Shows for Told {
        fn shown(&self) -> bool {
            self.shown.get()
        }
        fn show(&self, shown: bool) {
            self.shown.set(shown);
        }
        fn items(&self, items: ModelRc<DeckItem>) {
            self.items.replace(items);
        }
        fn dark(&self, dark: f32) {
            self.dark.set(dark);
        }
        fn stage(&self, stage: f32) {
            self.stage.set(stage);
        }
        fn bands(&self, bands: BandsShown) {
            self.bands.replace(bands);
        }
        fn dimming(&self, dimming: DimmingShown) {
            self.dimming.replace(dimming);
        }
    }

    /// All of it that is drawn. (An image by its size: each is made again for another deck. The faces are in a model.)
    #[derive(Debug, PartialEq)]
    struct Drawn {
        items: Vec<(DeckItem, [(u32, u32); 5])>,
        dark: f32,
        stage: f32,
        bands: Vec<DeckBand>,
        edges: Vec<BandEdge>,
        shade: f32,
        dimming: DimmingShown,
    }

    impl Told {
        fn drawn(&self) -> Drawn {
            let bands = self.bands.borrow();
            let mut dimming = self.dimming.borrow().clone();
            (dimming.mine.art, dimming.theirs.art) = Default::default();
            let dark = self.dark.get();
            Drawn {
                items: self
                    .items
                    .borrow()
                    .iter()
                    .map(|mut i| {
                        let images = [&mut i.picture, &mut i.mixed, &mut i.icon, &mut i.element].map(|image| {
                            let size = std::mem::take(image).size();
                            (size.width, size.height)
                        });
                        let faces = (std::mem::take(&mut i.faces).row_count() as u32, 0);
                        (i, [images[0], images[1], images[2], images[3], faces])
                    })
                    .collect(),
                dark,
                stage: self.stage.get(),
                bands: bands.bands.iter().map(|b| DeckBand { art_mine: Default::default(), art_theirs: Default::default(), ..b }).collect(),
                edges: bands.edges.iter().collect(),
                shade: bands.end_shade,
                dimming,
            }
        }
    }

    /// A deck landed on in a replay, from anywhere, shows what it shows there as the replay is played: every number the
    /// window draws it by. (`cargo test -p nettai --features tour --lib -- --ignored a_deck_landed_on --nocapture`. Not run
    /// unless asked: it loads the games from their ROMs.)
    #[test]
    #[ignore]
    fn a_deck_landed_on_is_as_it_was_played() {
        std::thread::scope(|scope| {
            for id in ["exe4", "exe5", "exe6"] {
                for cuts in [false, true] {
                    scope.spawn(move || landed_on(id, cuts));
                }
            }
        });
    }

    /// `cuts`: in a battle of navi chips alone, which cut in on each other.
    fn landed_on(id: &str, cuts: bool) {
        let style = Style::plain(id);
        let mut loaded = nettai_frontend::game::load(id, &Default::default()).unwrap();
        loaded.enhancements = crate::settings::Settings::default().enhancements();
        loaded.font = loaded.font_in("en");
        let content = &loaded.game.content;
        let replay = if cuts {
            let lines = if id == "exe6" { "cybeast = \"falzar_beast\"\n" } else { "" };
            let side = format!("navi = \"megaman\"\n{lines}regular_chip = 0\nfolder = [{}]\n", r#"{ chip = "protoman", code = "B" }, { chip = "roll", code = "R" },"#.repeat(15));
            let m = nettai_match::parse(content, &format!("game = \"{id}\"\nseed = 7\n[[round]]\n[left]\n{side}[right]\n{side}")).unwrap();
            Replay::read(&crate::tour::record_match(content, &m, 7, 3000).unwrap()).unwrap()
        } else {
            crate::tour::record_set(content, id, 7, 3000).unwrap()
        };
        let mut viewer = Viewer::open(&loaded, &replay, Some(0)).unwrap();
        let ready = Rc::new(Ready::on_thread(loaded));
        let kit = crate::builds::kit_of(id, &ready).unwrap();
        let graphics = ready.graphics(style.lang);
        let room = Room { shape: Shape::Wide, width: ROOM.0, height: ROOM.1, touch: false, seat: Seat::Alone };
        viewer.set_deck(Some(room));
        let follow = |viewer: &mut Viewer, told: &Told, deck: &mut DeckState, party: &mut PartyState| {
            let how = Watched { kit: &kit, graphics: &graphics, lang: style.lang, redrawn: Some(1.0), field: 300.0, motion: true, now: time_of_deck(viewer.time_shown()) };
            show_watched_on(told, deck, party, viewer, 0, room, (0.0, 0.0), &how);
        };
        let (told, mut deck, mut party) = (Told::default(), DeckState::default(), PartyState::default());
        let mut played = Vec::new();
        loop {
            follow(&mut viewer, &told, &mut deck, &mut party);
            played.push(told.drawn());
            if !viewer.step_forward() {
                break;
            }
        }
        let moved = played.iter().filter(|d| d.items.iter().any(|(i, _)| i.moves.lit > 0.0 || i.dx != 0.0)).count();
        let (banners, dimmed) = (played.iter().filter(|d| !d.bands.is_empty()).count(), played.iter().filter(|d| d.dimming.shown).count());
        assert!(moved > 100 && banners > 50, "{id}: {moved} ticks with something moving, {banners} with a banner");
        let waits = played.iter().filter(|d| d.items.iter().any(|(i, _)| i.kind == DeckKind::Telop && i.dim)).count();
        assert!(!cuts || waits > 100, "{id}: {waits} ticks with a chip that waits");
        // (Back through it, then forward, in steps that come to every part of what moves.)
        let ticks = (0..played.len()).step_by(17);
        let (mut took, mut took_seeking) = (Duration::ZERO, Duration::ZERO);
        let mut landings = 0;
        let mut wrong = Vec::new();
        for tick in ticks.clone().rev().chain(ticks.step_by(5)) {
            let began = web_time::Instant::now();
            viewer.seek(tick as u32);
            deck.forget(&told);
            party = PartyState::default();
            took_seeking += began.elapsed();
            let began = web_time::Instant::now();
            viewer.once_more(LEAD, |viewer| follow(viewer, &told, &mut deck, &mut party));
            follow(&mut viewer, &told, &mut deck, &mut party);
            took += began.elapsed();
            landings += 1;
            assert_eq!(viewer.position(), tick as u32);
            let now = told.drawn();
            if now != played[tick] {
                let items: Vec<String> = now.items.iter().zip(&played[tick].items).filter(|(a, b)| a != b).map(|(a, b)| format!("\n  landed {a:?}\n  played {b:?}")).collect();
                let rest = (now.dark != played[tick].dark, now.stage != played[tick].stage, now.bands != played[tick].bands, now.edges != played[tick].edges, now.shade != played[tick].shade, now.dimming != played[tick].dimming);
                wrong.push(format!("tick {tick}: {rest:?}{}", items.join("")));
            }
        }
        eprintln!("{id}: {} ticks, {moved} with something moving, {banners} with a banner, {dimmed} dimmed; {landings} landings, {:.2?} each after the seek's {:.2?}", played.len(), took / landings, took_seeking / landings);
        assert!(wrong.is_empty(), "{id}: {} of {landings} landings differ, the first:\n{}", wrong.len(), wrong[..wrong.len().min(3)].join("\n"));
    }
}
