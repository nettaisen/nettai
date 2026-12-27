//! Time the same search used by the practice worker, without queue or frame waits.
//! The fixed openings are for latency measurements only.
use nettai_ai::ai::{AiController, Difficulty};
use nettai_ai::net::Network;
use nettai_ai::sim;
use nettai_ai::viz::{Telemetry, VizPhase};
use nettai_battle::PlayerTick;
use nettai_battle::battle::mode;
use nettai_battle::input::Keys;
use nettai_frontend::driver::Ai;
use std::sync::Arc;

fn report(name: &str, times: &mut [u32]) {
    if times.is_empty() {
        return;
    }
    times.sort_unstable();
    let ms = |p: usize| times[(times.len() - 1) * p / 100] as f64 / 1000.;
    let slow = times.iter().filter(|&&t| t > 10_000).count();
    println!(
        "{name} n={} median={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms over10ms={slow}",
        times.len(),
        ms(50),
        ms(95),
        ms(99),
        ms(100)
    );
}

fn main() {
    let path = std::env::var_os("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let net = Arc::new(Network::from_safetensors(&std::fs::read(path).unwrap()).unwrap());
    let level = nettai_ai::search::SearchConfig::from_network(&net, "hard").unwrap();
    println!(
        "Hard, delay={} ticks, cadence={} ticks",
        level.delay, level.k
    );
    for (game, content) in [
        ("exe6", nettai_match::testing::exe6_content()),
        ("exe5", nettai_match::testing::exe5_content()),
        ("exe4", nettai_match::testing::exe4_content()),
    ] {
        let mut fight = Vec::new();
        let mut screen = Vec::new();
        let mut dimming = Vec::new();
        for seed in [11, 73, 107] {
            let m = nettai_match::pick::live(&content, game, seed, None).unwrap();
            let mut b = nettai_match::Set::of(&content, &m, seed).start();
            let viz = [Telemetry::default(), Telemetry::default()];
            let mut players = [0, 1].map(|side| {
                viz[side].set_enabled(true);
                AiController::inline(net.clone(), Difficulty::Hard, seed as u64 + side as u64)
                    .unwrap()
                    .with_telemetry(viz[side].clone())
            });
            let mut ticks = 0;
            for _ in 0..3600 {
                if b.round_end().is_some() || ticks >= 300 {
                    break;
                }
                if sim::fight_runs(&b) && !b.is_dimmed() {
                    ticks += 1;
                }
                let input = [0, 1].map(|side| {
                    let before = viz[side].seq();
                    let ai = &mut players[side];
                    let tick = if b.round.mode == mode::CUSTOM {
                        PlayerTick::default().with_choice(ai.custom_screen(&b, side as u8))
                    } else {
                        PlayerTick::buttons(ai.fight(&b, side as u8, Keys::empty()))
                    };
                    if viz[side].seq() != before {
                        let snap = viz[side].latest().unwrap();
                        match snap.phase {
                            VizPhase::Fight => fight.push(snap.think_us),
                            VizPhase::Custom => screen.push(snap.think_us),
                            VizPhase::Dimming => dimming.push(snap.think_us),
                        }
                    }
                    tick
                });
                assert!(sim::step_ticks(&mut b, input));
            }
            assert!(
                ticks == 300 || b.round_end().is_some(),
                "{game} seed {seed} stalled"
            );
        }
        assert!(!fight.is_empty());
        println!("{game}");
        report("fight", &mut fight);
        report("screen", &mut screen);
        report("dimming", &mut dimming);
    }
}
