//! The battle style (docs/design/app-ui.md §6), asked once, before the menu, until the player has chosen: Original,
//! Enhanced or Modern (`crate::settings::Style`), each card a small view of the window with the game's own custom
//! screen in it, drawn as the style draws it.

use crate::battle::deck::{self, DeckState, Made};
use crate::input::{Buttons, TouchPad};
use crate::screens::{Screen, ScreenId, menu};
use crate::settings::Style as BattleStyle;
use crate::shell::Shell;
use crate::stage::{self, Fit, Surface};
use nettai_battle::battle::mode;
use nettai_frontend::deck::Shape;
use nettai_frontend::driver::{InFight, LivePlayer, OnCustomScreen, Opponent};
use nettai_frontend::game::Enhancements;
use nettai_frontend::player::Player;
use nettai_ui::{Control, DeckView, StylePicture, StyleView, Theme};
use slint::{ComponentHandle, ModelRc, VecModel};
use web_time::Instant;

/// The seed of the battle shown: its hand and its field are the same each time.
const SEED: u32 = 7;

/// The most ticks until its custom screen is open, and those its pieces then take to be in their places.
const OPENING: u32 = 600;
const SETTLING: u32 = 60;

/// The display's pixels a unit of the view is taken to have: a dense display's, so that the frame fits it as closely as
/// it does a real window (how many the card has is `Fit::density`'s).
const DENSE: f32 = 4.0;

/// What the pictures were drawn for: the game, the language, the view's size and how wide it is shown.
type DrawnFor = (String, &'static str, [u32; 3]);

/// The three styles' cards' pictures (`StyleView`), on the screen that shows them: the first start's, or Settings.
#[derive(Default)]
pub struct Cards {
    drawn: Option<DrawnFor>,
    deck: DeckState,
}

#[derive(Default)]
pub struct Style {
    cards: Cards,
}

impl Screen for Style {
    fn main(&self) -> Control {
        Control::StyleCard
    }

    fn show(&mut self, shell: &mut Shell) {
        shell.lock_game(true);
        self.cards.forget();
        // (Modern, the first of them.)
        shell.nav.focus(Control::StyleCard, BattleStyle::Modern as i32);
    }

    fn hide(&mut self, shell: &mut Shell) {
        self.cards.hide(shell);
    }

    fn activate(&mut self, shell: &mut Shell, id: Control, index: i32) {
        if id == Control::StyleCard
            && let Some(&style) = BattleStyle::ALL.get(index.max(0) as usize)
        {
            shell.set_style(style);
            shell.go(ScreenId::Menu);
        }
    }

    fn frame(&mut self, shell: &mut Shell, _now: Instant, shown: bool) {
        if shown {
            self.cards.frame(shell);
        }
    }
}

impl Cards {
    /// They are drawn anew at the next frame.
    pub fn forget(&mut self) {
        self.drawn = None;
    }

    /// The screen that shows them goes.
    pub fn hide(&mut self, shell: &Shell) {
        self.deck.hide(&shell.ui().global::<DeckView>(), &mut TouchPad::default());
    }

    /// A battle has the deck: they are put away, if they were drawn, and drawn anew after it.
    pub fn give_up(&mut self, shell: &Shell) {
        if self.drawn.take().is_some() {
            self.hide(shell);
        }
    }

    /// A frame of the screen that shows them: drawn where the game, the language or their size is another.
    pub fn frame(&mut self, shell: &Shell) {
        if shell.battle.is_some() || shell.loading_battle() {
            return;
        }
        let Some((game, _)) = shell.ready() else { return };
        let ui = shell.ui();
        let view = ui.global::<StyleView>();
        let shown = view.get_shown_width() * ui.window().scale_factor();
        if shown < 1.0 {
            return;
        }
        let size = [view.get_view_width(), view.get_view_height(), shown].map(|v| v.round() as u32);
        let of = (game, shell.i18n.code, size);
        if self.drawn.as_ref() != Some(&of) {
            self.draw(shell, &of);
            self.drawn = Some(of);
        }
    }

    /// Draw the three pictures, and tell the window the deck Modern's has round it.
    fn draw(&mut self, shell: &Shell, (game, lang, [width, height, shown]): &DrawnFor) {
        let Some((_, ready)) = shell.ready() else { return };
        let Some(kit) = crate::builds::kit_of(game, &ready) else { return };
        let content = ready.content();
        let set = match menu::starter_match(content, game, SEED) {
            Ok(m) => nettai_match::Set::of(content, &m, SEED),
            Err(why) => return crate::errors::log("drawing the battle styles", &why),
        };
        let ui = shell.ui();
        let theme = ui.global::<Theme>();
        let graphics = ready.graphics(lang);
        let font = ready.loaded.font_in(lang);
        let driver = LivePlayer::against(set, Opponent { in_fight: InFight::StandsStill, on_custom_screen: OnCustomScreen::PicksNothing }, SEED as u64);
        let mut player = Player::with(graphics.renderer(BattleStyle::Original.enhancements(), None), None, None, Box::new(driver));
        open_custom_screen(&mut player);
        let (width, height) = (*width as f32, *height as f32);
        let mut pictures = Vec::new();
        for style in BattleStyle::ALL {
            // (Upright a battle is always flat.)
            let enhancements = style.enhancements();
            let enhancements = Enhancements { perspective: enhancements.perspective && !shell.scale.phone, ..enhancements };
            player.set_enhancements(enhancements, font.clone());
            let room = style.deck().then(|| deck::room(width, height, shell.scale.phone, shell.scale.sideways, theme.get_phone_app()));
            player.set_deck(room);
            // (The part of the view the picture has: upright, over the deck or the pad.)
            let upright = shell.scale.phone;
            let (fit, high) = match room {
                Some(room) => {
                    let (top, foot) = room.foot();
                    let high = if room.shape == Shape::Upright { top } else { height };
                    (stage::deck_fit(width * DENSE, high * DENSE, foot * DENSE, room.head() * DENSE, 0, DENSE, false, enhancements), high)
                }
                None => {
                    let high = if upright { width * 2.0 / 3.0 } else { height };
                    (stage::fit(width * DENSE, high * DENSE, DENSE, false, enhancements), high)
                }
            };
            let (w, h) = ((fit.columns * fit.scale) as f32 / DENSE, (fit.rows * fit.scale) as f32 / DENSE);
            // (At the pixels the card shows it in, or just over.)
            let across = *shown as f32 * w / width;
            let fit = Fit { density: (across / fit.columns as f32).ceil().max(1.0) as u32, ..fit };
            let image = Surface::new().picture(fit, |size, buffer, w, h| {
                player.renderer().size = size;
                player.present(buffer, w, h)
            });
            pictures.push(StylePicture { image: image.unwrap_or_default(), x: (width - w) / 2.0, y: (high - h) / 2.0, width: w, height: h });
            if let Some(room) = room {
                let made = Made {
                    kit: &kit,
                    graphics: &graphics,
                    lang,
                    bindings: Some(&shell.bindings),
                    party: Default::default(),
                    result_follows: false,
                    held: Buttons::empty(),
                    now: crate::battle::time_of_deck(Default::default()),
                    motion: false,
                    field: 0.0,
                    redrawn: enhancements.chips.then_some(*shown as f32 / width),
                };
                player.hide_deck_focus(true);
                self.deck.show(&ui.global::<DeckView>(), &mut player, room, &mut TouchPad::default(), (0.0, 0.0), made);
            }
        }
        ui.global::<StyleView>().set_pictures(ModelRc::new(VecModel::from(pictures)));
    }
}

/// Play `player`'s battle until its first custom screen is open.
fn open_custom_screen(player: &mut Player) {
    let nothing = nettai_battle::input::Keys::empty();
    for _ in 0..OPENING {
        if player.battle().round.mode == mode::CUSTOM || !player.tick(nothing) {
            break;
        }
    }
    for _ in 0..SETTLING {
        player.tick(nothing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_frontend::deck::Decked;

    /// The battle the cards show has its custom screen open, with a hand to choose from, in each game.
    #[test]
    fn the_battle_shown_is_at_its_custom_screen() {
        use nettai_match::testing::{exe4_content, exe5_content, exe6_content};
        for (game, content) in [("exe6", exe6_content()), ("exe5", exe5_content()), ("exe4", exe4_content())] {
            let set = nettai_match::Set::of(&content, &menu::starter_match(&content, game, SEED).unwrap(), SEED);
            let driver = LivePlayer::against(set, Opponent { in_fight: InFight::StandsStill, on_custom_screen: OnCustomScreen::PicksNothing }, SEED as u64);
            let graphics = nettai_frontend::testing::graphics(&content, 0x7FFF);
            let mut player = Player::with(graphics.renderer(BattleStyle::Original.enhancements(), None), None, None, Box::new(driver));
            open_custom_screen(&mut player);
            assert_eq!(player.battle().round.mode, mode::CUSTOM, "{game}");
            player.set_deck(Some(deck::room(1280.0, 800.0, false, false, false)));
            assert!(player.deck_items().iter().any(|i| i.chip.is_some()), "{game}: a hand is dealt");
        }
    }
}
