//! The battle deck over a video's pictures (a replay's export in the Modern style): the window's own components, drawn
//! off the screen by the thread that makes the video. That thread has a Slint of its own (its platform is a thread's), whose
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
use nettai_frontend::player::time_of;
use nettai_frontend::video::{Drawing, Over, Picture, Sides};
use nettai_frontend::viewer::Viewer;
use nettai_ui::{DeckPicture, DeckView, Look, OtherDeck, Theme};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// The room a deck is laid out in, in the UI's units: a wide window's.
const ROOM: (f32, f32) = (1280.0, 720.0);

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
struct Offscreen {
    clock: Rc<Cell<Duration>>,
    made: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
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
    started: Instant,
    ticks: u32,
    drawn: Vec<Drawn>,
    /// With both consoles on one screen, the right one's hand.
    other: (DeckState, PartyState),
}

impl DeckPictures {
    /// The decks of a video of `sides` whose pictures are `width` by `height` each, of the replay `viewer` plays, which
    /// draws its frames for them from now on. `game`: the game as this thread has it. Once a thread.
    pub fn start(style: Style, game: Loaded, viewer: &mut Viewer, sides: Sides, (width, height): (u32, u32)) -> Result<DeckPictures, String> {
        let said = |e: &dyn std::fmt::Display| format!("the battle deck can't be drawn: {e}");
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let made = Rc::new(RefCell::new(None));
        slint::fontique_012::set_shared_collection(style.fonts.clone()).map_err(|e| said(&e))?;
        slint::platform::set_platform(Box::new(Offscreen { clock: clock.clone(), made: made.clone() })).map_err(|e| said(&e))?;
        let enhancements = game.enhancements;
        let ready = Rc::new(Ready::on_thread(game));
        let kit = crate::builds::kit_of(&style.game, &ready).ok_or_else(|| said(&"its builds' data can't be read"))?;
        let graphics = ready.graphics(style.lang);
        let factor = height as f32 / ROOM.1;
        let seat = if sides == Sides::Both { Seat::Left } else { Seat::Alone };
        let room = Room { shape: Shape::Wide, width: width as f32 / factor, height: ROOM.1, touch: false, seat };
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
            let past = |frame: u32, shown: u32| -((frame * fit.scale - shown).div_ceil(2) as f32) / factor;
            ui.set_frame_x(past(fit.columns, width));
            ui.set_frame_y(past(fit.rows, height));
            ui.set_unit(fit.scale as f32 / factor);
            ui.set_beside(sides == Sides::Both);
            let deck = ui.global::<DeckView>();
            deck.set_width(room.width);
            deck.set_height(room.height);
            ui.show().map_err(|e| said(&e))?;
            let pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            drawn.push(Drawn { ui, window, given: Arc::new(vec![[0; 4]; pixels.len()]), pixels, deck: Default::default(), party: Default::default() });
        }
        Ok(DeckPictures { kit, graphics, style, sides, room, size: (width, height), fit, factor, redrawn: enhancements.chips, clock, started: Instant::now(), ticks: 0, drawn, other: Default::default() })
    }
}

impl Over for DeckPictures {
    fn picture(&self) -> Picture {
        Picture { width: self.size.0, height: self.size.1, frame: self.fit.size(), scale: self.fit.scale }
    }

    fn draw(&mut self, viewer: &mut Viewer) -> Vec<Drawing> {
        // (From a second in: what a deck was before its first tick is long over.)
        self.ticks += 1;
        let at = Duration::from_secs(1) + time_of(self.ticks as u64);
        self.clock.set(at);
        slint::platform::update_timers_and_animations();
        let how = Watched {
            kit: &self.kit,
            graphics: &self.graphics,
            lang: self.style.lang,
            redrawn: self.redrawn.then_some(self.factor),
            field: self.room.foot().1 - stage::FIELD_PANELS * self.fit.scale as f32 / self.factor,
            motion: self.style.motion,
            now: self.started + at,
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
