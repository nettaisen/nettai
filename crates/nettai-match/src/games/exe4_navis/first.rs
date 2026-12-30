//! The same for Roll, GutsMan, WindMan, SearchMan, FireMan and ThunderMan.

use super::*;

/// Her arrow flies the row; her barrier takes 10 HP of a hit for her.
#[test]
fn roll_charges_an_arrow_and_a_barrier() {
    for side in 0..2 {
        for (at, reached) in [((5, 2), true), ((4, 2), true), ((5, 1), false)] {
            let mut b = against("roll", side, (2, 2), at);
            let d = damage(&b, side, 10, 10);
            let expected: &[i32] = if reached { &[d] } else { &[] };
            assert_eq!(charged(&mut b, side, 0, 120), expected, "side {side}'s arrow at {at:?}");
        }
        let mut b = against("roll", side, (2, 2), (5, 2));
        assert_eq!(charged(&mut b, side, 1, 200), [0; 0], "side {side}'s barrier");
        let full = hp(&b, side);
        let mut shoot = [PlayerTick::default(); 2];
        shoot[1 - side] = PlayerTick::buttons(Keys::B);
        b.tick(&shoot, Default::default());
        run(&mut b, 40);
        assert_eq!(hp(&b, side), full, "side {side}'s barrier takes a shot");
    }
}

/// His hammer's quake drops a rock on the other navi wherever they stand; his fist flies the row and pushes back.
#[test]
fn gutsman_charges_a_hammer_and_a_fist() {
    for side in 0..2 {
        for at in [(5, 2), (5, 1)] {
            let mut b = against("gutsman", side, (2, 2), at);
            let d = damage(&b, side, 60, 10);
            assert_eq!(charged(&mut b, side, 0, 160), [d], "side {side}'s rock at {at:?}");
        }
        let mut b = against("gutsman", side, (2, 2), (4, 2));
        let d = damage(&b, side, 40, 20);
        assert_eq!(charged(&mut b, side, 1, 90), [d], "side {side}'s fist");
        let pushed = b.objects.get(b.player(1 - side as u8).unwrap()).panel.x;
        // (A panel, and on ice another.)
        assert!(if side == 0 { pushed > 4 } else { pushed < 3 }, "side {side}'s fist pushes back, to {pushed}");
        let mut b = against("gutsman", side, (2, 2), (5, 1));
        assert_eq!(charged(&mut b, side, 1, 90), [0; 0], "side {side}'s fist down another row");
    }
}

/// Six quick presses of B fire five shots, once; five don't.
#[test]
fn gutsman_fires_his_machine_gun() {
    for side in 0..2 {
        for (presses, shots) in [(6, 5), (5, 0)] {
            let mut b = against("gutsman", side, (3, 2), (4, 2));
            let d = damage(&b, side, 2, 2);
            let mut taken = Vec::new();
            for t in 0..presses * 4 {
                let mut held = [PlayerTick::default(); 2];
                held[side] = PlayerTick::buttons(if t % 4 < 2 { Keys::B } else { Keys::empty() });
                let before = hp(&b, 1 - side);
                b.tick(&held, Default::default());
                taken.push(before - hp(&b, 1 - side));
            }
            taken.extend(hits(&mut b, side, 200));
            assert_eq!(taken.iter().filter(|&&n| n == d).count(), shots, "side {side}, {presses} presses: {taken:?}");
        }
    }
}

/// Three tornados come up the row ahead of the other side's, or two bombs around the field; neither starts his wind.
#[test]
fn windman_charges_tornados_and_bombs() {
    let wind = exe4_content().defs.kind_by_key("wind").unwrap();
    let still = |b: &Battle| !b.objects.in_order().any(|r| b.objects.get(r).kind == wind);
    for side in 0..2 {
        let mut b = against("windman", side, (3, 2), (4, 3));
        let d = damage(&b, side, 20, 10);
        assert_eq!(charged(&mut b, side, 0, 260).first(), Some(&d), "side {side}'s tornados");
        assert!(still(&b), "side {side}'s tornados bring no wind");
        let mut b = against("windman", side, (2, 2), (5, 2));
        let d = damage(&b, side, 40, 20);
        assert_eq!(charged(&mut b, side, 1, 260).first(), Some(&d), "side {side}'s bombs");
        assert!(still(&b), "side {side}'s bombs bring no wind");
    }
}

/// B+Left turns his wind on, which pulls the other navi forward, and off; it ends by itself after 300 ticks.
#[test]
fn windman_turns_his_wind_on_and_off() {
    let content = exe4_content();
    let wind = content.defs.kind_by_key("wind").unwrap();
    let winds = |b: &Battle| b.objects.in_order().filter(|&r| b.objects.get(r).kind == wind).count();
    let turn = |b: &mut Battle, side: usize| {
        let mut held = [PlayerTick::default(); 2];
        held[side] = PlayerTick::buttons(Keys::LEFT | Keys::B);
        b.tick(&held, Default::default());
        run(b, 40);
    };
    for side in 0..2 {
        let mut b = against("windman", side, (1, 2), (6, 2));
        turn(&mut b, side);
        assert_eq!(winds(&b), 1, "side {side}'s wind is on");
        let panel = |b: &Battle| b.objects.get(b.player(1 - side as u8).unwrap()).panel.x;
        run(&mut b, 120);
        assert_ne!(panel(&b), if side == 0 { 6 } else { 1 }, "side {side}'s wind pulls");
        turn(&mut b, side);
        assert_eq!(winds(&b), 0, "side {side}'s wind is off, which has him wait for nothing");
        turn(&mut b, side);
        assert_eq!(winds(&b), 1);
        run(&mut b, 300);
        assert_eq!(winds(&b), 0, "side {side}'s wind ends");
    }
}

/// His other switch chooses which wind B+Left starts, whenever, and leaves the one that blows: B+Left then starts the
/// other in its place, a new one, no sooner than 113 ticks after the last. The attack that is on stays.
#[test]
fn windman_chooses_his_wind() {
    let content = exe4_content();
    let kind = content.defs.kind_by_key("wind").unwrap();
    for side in 0..2 {
        let ask = |b: &mut Battle| {
            let mut asked = [PlayerTick::default(); 2];
            asked[side].switch_to = Some(2);
            b.tick(&asked, Default::default());
        };
        let turn_on = |b: &mut Battle| {
            let mut held = [PlayerTick::default(); 2];
            held[side] = PlayerTick::buttons(Keys::LEFT | Keys::B);
            b.tick(&held, Default::default());
            run(b, 5);
        };
        // (How far the other navi stands from his far edge, 1 the edge.)
        let from_edge = |b: &Battle| {
            let x = b.objects.get(b.player(1 - side as u8).unwrap()).panel.x;
            if side == 0 { 7 - x } else { x }
        };
        let special = |b: &Battle| b.stats[side].weapons.back_special;
        let wait = |b: &Battle| b.actors.get(b.objects.get(b.player(side as u8).unwrap()).actor.unwrap()).back_special_cooldown;
        let winds = |b: &Battle| b.objects.in_order().filter(|&r| b.objects.get(r).kind == kind).count();
        let mut b = against("windman", side, (1, 2), (6, 2));
        let on = b.stats[side].weapons.charge_shot;
        let (fan, wind) = (b.navi(side).weapons.back_special, b.navi(side).weapons.second_back_special);
        assert!(special(&b) == fan && fan != wind);
        turn_on(&mut b);
        assert!((100..=113).contains(&wait(&b)), "{}", wait(&b));
        // Chosen while he waits, the other doesn't blow yet, nor for B+Left.
        ask(&mut b);
        assert_eq!((b.stats[side].weapons.charge_shot, special(&b)), (on, wind));
        turn_on(&mut b);
        run(&mut b, 110);
        assert_eq!((from_edge(&b) > 1, wait(&b), winds(&b)), (true, 0, 1), "side {side}'s fan still pulls");
        // It does now, in the fan's place, for 300 ticks of its own.
        turn_on(&mut b);
        assert!(wait(&b) > 100, "a new wind is a use");
        assert_eq!(winds(&b), 1);
        run(&mut b, 200);
        assert_eq!((from_edge(&b), winds(&b)), (1, 1), "side {side}'s wind pushes");
        // The same again ends it, which is none.
        turn_on(&mut b);
        assert_eq!((winds(&b), wait(&b)), (0, 0), "side {side}'s wind is off");
        // Chosen with none on, the first pushes.
        let mut b = against("windman", side, (1, 2), (4, 2));
        assert_eq!(from_edge(&b), 3);
        ask(&mut b);
        assert_eq!(wait(&b), 0);
        turn_on(&mut b);
        run(&mut b, 200);
        assert_eq!(from_edge(&b), 1, "side {side}'s first wind pushes");
    }
}

/// His five shots hit wherever the navi stands; out of sight, he can't be hit, and his bombs find it.
#[test]
fn searchman_charges_shots_and_seek_bombs() {
    for side in 0..2 {
        let mut b = against("searchman", side, (1, 2), (5, 3));
        let d = damage(&b, side, 5, 5);
        assert_eq!(charged(&mut b, side, 0, 160), [d; 5], "side {side}'s shots");
        let mut b = against("searchman", side, (2, 2), (5, 2));
        let d = damage(&b, side, 40, 20);
        let hit = charged(&mut b, side, 1, 260);
        assert!(!hit.is_empty() && hit.iter().all(|&h| h == d), "side {side}'s bombs: {hit:?}");
        let mut b = against("searchman", side, (2, 2), (5, 2));
        charged(&mut b, side, 1, 60);
        let before = hp(&b, side);
        let mut held = [PlayerTick::default(); 2];
        held[1 - side] = PlayerTick::buttons(Keys::B);
        b.tick(&held, Default::default());
        run(&mut b, 20);
        assert_eq!(hp(&b, side), before, "side {side} hides from the buster");
    }
}

/// His flames reach along the row and go out as he is hit; his tower goes around the panel two ahead of him.
#[test]
fn fireman_charges_his_flamethrower_and_a_tower() {
    for side in 0..2 {
        let mut b = against("fireman", side, (2, 2), (5, 2));
        let d = damage(&b, side, 30, 30);
        assert_eq!(charged(&mut b, side, 0, 160), [d], "side {side}'s flamethrower");
        let mut b = against("fireman", side, (3, 2), (5, 1));
        let d = damage(&b, side, 40, 20);
        assert_eq!(charged(&mut b, side, 1, 160).first(), Some(&d), "side {side}'s tower");
        let mut b = against("fireman", side, (3, 2), (5, 2));
        assert!(charged(&mut b, side, 1, 60).is_empty(), "side {side}'s tower leaves its middle");
    }
}

/// Every panel a normal one (elec hits twice as hard on ice, which the stage has).
fn plain_field(b: &mut Battle) {
    let normal = b.content.rules().panels.roles.normal;
    for (x, y) in (1..=6).flat_map(|x| (1..=3).map(move |y| (x, y))) {
        b.set_panel_type(x, y, normal);
    }
}

/// His lightning finds the other navi on any row; his bolt goes down his own to the field's end.
#[test]
fn thunderman_charges_lightning_and_a_bolt() {
    for side in 0..2 {
        let mut b = against("thunderman", side, (1, 2), (5, 3));
        let d = damage(&b, side, 40, 10);
        plain_field(&mut b);
        assert_eq!(charged(&mut b, side, 0, 160).first(), Some(&d), "side {side}'s lightning");
        let mut b = against("thunderman", side, (1, 2), (5, 2));
        let d = damage(&b, side, 20, 10);
        plain_field(&mut b);
        assert_eq!(charged(&mut b, side, 1, 80), [d], "side {side}'s bolt");
    }
}

/// ProtoMan guards again no sooner than 113 ticks after.
#[test]
fn protomans_guard_waits() {
    for side in 0..2 {
        let mut b = against("protoman", side, (2, 2), (5, 2));
        let guards = |b: &mut Battle| {
            let mut held = [PlayerTick::default(); 2];
            held[side] = PlayerTick::buttons(Keys::LEFT | Keys::B);
            let wait = |b: &Battle| b.actors.get(b.objects.get(b.player(side as u8).unwrap()).actor.unwrap()).back_special_cooldown;
            let before = wait(b);
            b.tick(&held, Default::default());
            run(b, 5);
            wait(b) > before
        };
        assert!(guards(&mut b), "side {side}");
        run(&mut b, 80);
        assert!(!guards(&mut b), "side {side}'s guard is over, and he waits");
        run(&mut b, 40);
        assert!(guards(&mut b), "side {side}");
    }
}
