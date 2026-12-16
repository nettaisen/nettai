//! The test content of the three games (`nettai_match::testing`: content/'s
//! definitions, every sprite timed alike), for this crate's tests and the
//! bridge's.

use nettai_battle::Content;
use std::sync::Arc;

/// Game `game`'s test content (exe4, exe5 or exe6).
pub fn content(game: &str) -> Arc<Content> {
    match game {
        "exe4" => nettai_match::testing::exe4_content(),
        "exe5" => nettai_match::testing::exe5_content(),
        "exe6" => nettai_match::testing::exe6_content(),
        other => panic!("no test content of {other}"),
    }
}

/// The three games of the test content.
pub const GAMES: [&str; 3] = ["exe6", "exe5", "exe4"];

#[cfg(test)]
mod tests {
    use super::{GAMES, content};
    use crate::bots::{Bot, BotKind};
    use crate::builds::{Combos, Holdout, Maker};
    use nettai_ai::sim;
    use nettai_battle::battle::mode;
    use nettai_battle::custom::builder::Marks;
    use nettai_battle::input::CustomScreenChoice;
    use nettai_battle::object::ObjectRef;
    use nettai_battle::{Battle, PlayerTick, Rng};
    use nettai_content_api::{ChipHandle, FieldType, PanelPos};
    use nettai_match::{Picks, Set};
    use nettai_netplay::rng::SplitMix64;
    use nettai_ai::names;
    use nettai_ai::observe::{
        MatchMemory, Names, Observation, ObservationExtras, encode, probe_custom_screen_buttons, sees_object,
    };
    use nettai_ai::spec;

    fn scramble(b: &mut Battle, viewer: u8, rng: &mut SplitMix64) {
        let them = (viewer ^ 1) as usize;
        let chips = b.content.defs.chips.len() as u64;
        let chip = |rng: &mut SplitMix64| ChipHandle(rng.below(chips) as u16);
        let h = &mut b.hands[them];
        for i in 0..6 {
            h.ids[i] = Some(chip(rng));
            h.damage[i] = rng.below(400) as u16;
            h.attack_bonus[i] = rng.below(50) as u16;
            h.modifiers[i] = Marks::from_bits_retain(rng.below(8) as u8);
        }
        h.cursor = rng.below(5) as u8;
        let side = &mut b.custom.sides[them];
        side.folder.chips.rotate_left(1 + rng.below(28) as usize);
        for c in side.folder.chips.iter_mut().take(5) {
            *c = Some(nettai_battle::custom::FolderChip::new(
                chip(rng),
                nettai_battle::content::ChipCode(rng.below(26) as u8),
            ));
        }
        side.folder.regular_pending ^= true;
        side.program_advances.0 ^= rng.next_u64();
        side.class_uses.standard = side.class_uses.standard.wrapping_add(3);
        if let Some(screen) = &mut side.screen {
            screen.form = None;
        }
        let setup = &mut b.setup.players[them];
        setup.folder.chips.rotate_left(3);
        setup.console.rng ^= rng.next_u64() as u32;
        b.rng = Rng { state: rng.next_u64() as u32 };
        for c in &mut b.consoles {
            c.rng = Rng { state: rng.next_u64() as u32 };
        }
        if let Some(r) = b.content.defs.rules() {
            let schema = b.content.defs.schema(r.state).clone();
            if let Some(block) = b.rules[them].state.as_mut() {
                for i in 0..schema.fields().len() {
                    let v = match schema.field(i).ty {
                        FieldType::Bool => nettai_content_api::Value::Bool(rng.chance(1, 2)),
                        FieldType::U8 | FieldType::U16 => {
                            nettai_content_api::Value::Int(rng.below(200) as i64)
                        }
                        _ => continue,
                    };
                    let _ = block.set(&schema, i, v);
                }
            }
        }
        let own = b.player(viewer);
        let hidden: Vec<ObjectRef> = b
            .objects
            .in_order()
            .filter(|&r| Some(r) != own && !sees_object(b, viewer, r))
            .collect();
        for r in hidden {
            let o = b.objects.get_mut(r);
            o.hp = rng.below(1000) as u16;
            o.damage = rng.below(300) as u16;
            o.panel = PanelPos { x: 1 + rng.below(6) as u8, y: 1 + rng.below(3) as u8 };
        }
    }

    #[test]
    fn observation_is_fair_and_well_formed() {
        let mut rng = SplitMix64::new(0x5EED_FA12);
        for game in GAMES {
            let content = content(game);
            let maker = Maker::new(&content).unwrap();
            let hnames = Names::of(&content);
            for (seed, ticks) in [(1u64, 0u32), (2, 180), (3, 600), (4, 1400)] {
                let mut picks = Picks::new(seed as u32);
                let b0 = maker.random_with(&mut picks, &Holdout::default(), 0.75, 0.5, Combos::NONE).unwrap();
                let b1 = maker.random_with(&mut picks, &Holdout::default(), 0.75, 0.5, Combos::NONE).unwrap();
                let m = maker.round_with([b0.side, b1.side], None, picks.next() as u32).unwrap();
                let mut battle = Set::of(&content, &m, seed as u32).start();
                let mut bots = [Bot::new(BotKind::Masher, seed ^ 1), Bot::new(BotKind::Shooter, seed ^ 2)];
                for _ in 0..ticks {
                    if battle.round_end().is_some() {
                        break;
                    }
                    let t0 = if battle.round.mode == mode::CUSTOM {
                        PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok))
                    } else {
                        PlayerTick::buttons(bots[0].fight(&battle, 0))
                    };
                    let t1 = if battle.round.mode == mode::CUSTOM {
                        PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok))
                    } else {
                        PlayerTick::buttons(bots[1].fight(&battle, 1))
                    };
                    if !sim::step_ticks(&mut battle, [t0, t1]) {
                        break;
                    }
                }
                for viewer in 0..2u8 {
                    let b = &battle;
                    let mut mem_clean = MatchMemory::default();
                    mem_clean.push(b, viewer);
                    let extra = ObservationExtras {
                        delay: 10,
                        button_effects: probe_custom_screen_buttons(b, viewer),
                        memory: mem_clean,
                        ..ObservationExtras::default()
                    };
                    let mut clean = Observation::new();
                    encode(b, viewer, &hnames, &extra, &mut clean);
                    for (s, buf) in spec::SETS.iter().zip(&clean.sets) {
                        assert!(buf.x.iter().all(|v| v.is_finite()), "{game} {} non-finite", s.name);
                        assert!(buf.ids.iter().all(|&id| (0..names::BUCKETS as i32).contains(&id)));
                    }
                    let mut scrambled = b.clone();
                    scramble(&mut scrambled, viewer, &mut rng);
                    let mut mem_after = MatchMemory::default();
                    mem_after.push(&scrambled, viewer);
                    let extra_after = ObservationExtras {
                        delay: 10,
                        button_effects: probe_custom_screen_buttons(&scrambled, viewer),
                        memory: mem_after,
                        ..ObservationExtras::default()
                    };
                    let mut after = Observation::new();
                    encode(&scrambled, viewer, &hnames, &extra_after, &mut after);
                    assert_eq!(clean, after, "{game} seed {seed} ticks {ticks} viewer {viewer}: hidden state leaked!");
                }
            }
        }
    }

    #[test]
    fn probe_chip_profiles_capture_real_physics() {
        for game in ["exe6", "exe5", "exe4"] {
            let Some(content) = crate::collector::load_game(None, game).ok() else {
                continue;
            };
            let t0 = std::time::Instant::now();
            let profiles = nettai_ai::probe::chip_profiles(&content);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(profiles.len(), content.defs.chips.len());
            let mut dmg_chips = 0usize;
            let dispels = |key: &str| {
                let i = content.defs.chips.iter().position(|c| &*c.key == key).unwrap();
                profiles[i][nettai_ai::probe::PROBE_WIDTH - 1]
            };
            let wind = if game == "exe6" { "wind_racket" } else { "north_wind" };
            assert_eq!(dispels(wind), 1.0, "{game}: missed wind removal");
            assert_eq!(dispels("life_sword"), 0.0, "{game}: raw damage counted as wind");
            let mut stole_chips = 0usize;
            let mut invis_chips = 0usize;
            let mut bar_chips = 0usize;
            let mut heal_chips = 0usize;
            let mut obs_chips = 0usize;
            let mut gauge_chips = 0usize;
            for (i, p) in profiles.iter().enumerate() {
                assert!(p.iter().all(|v| v.is_finite()), "{game} chip {i} non-finite");
                if p[0] > 0.0 || p[1] > 0.0 || p[2] > 0.0 { dmg_chips += 1; }
                if p[7] > 0.0 { stole_chips += 1; }
                if p[10] > 0.5 { invis_chips += 1; }
                if p[11] > 0.0 { bar_chips += 1; }
                if p[12] > 0.0 { heal_chips += 1; }
                if p[15] > 0.5 { obs_chips += 1; }
                if p[16].abs() > 0.1 { gauge_chips += 1; }
            }
            eprintln!(
                "[{game}] probed {} chips in {ms:.0}ms | dmg={dmg_chips} stole={stole_chips} invis={invis_chips} bar={bar_chips} heal={heal_chips} obs={obs_chips} gauge={gauge_chips}",
                profiles.len()
            );
            for key_sub in ["area", "invis", "aura", "wide", "recov", "cube", "fast", "uninst", "anti", "ground"] {
                if let Some((i, c)) = content.defs.chips.iter().enumerate().find(|(_, c)| c.key.to_ascii_lowercase().contains(key_sub)) {
                    let p = profiles[i];
                    eprintln!(
                        "  {:<22} close={:.2} far={:.2} off={:.2} hits={:.2} area={:.2} stole={:.2} crk={:.2} pchg={:.2} inv={:.0} bar={:.2} heal={:.2} stun={:.0} obs={:.0} gge={:+.2} trap={:.0} strip={:.0}",
                        c.key, p[0], p[1], p[2], p[3], p[6], p[7], p[8], p[9], p[10], p[11], p[12], p[13], p[15], p[16], p[21], p[23]
                    );
                }
            }
            assert!(dmg_chips >= 50, "{game}: expected >=50 damaging chips probed, got {dmg_chips}");
            assert!(stole_chips >= 1, "{game}: expected >=1 panel-stealing chip probed");
            assert!(invis_chips >= 1, "{game}: expected >=1 invis chip probed");
            assert!(bar_chips >= 1, "{game}: expected >=1 barrier/aura chip probed");
            assert!(heal_chips >= 1, "{game}: expected >=1 healing chip probed");
        }
    }
}
