//! Combat & Positioning diagnostics (EXE6, exact 8-tick controller):
//!   1. SlashCross extra-column middle-row positioning & moving hits
//!   2. 30-HP trade safety & favorable HP trades
//!   3. Free utility buff casting (BusterUp *)

use nettai_ai::net::Network;
use std::sync::Arc;

mod trade {
// Standalone report-only EXE6 HP-trade and 30-HP survival diagnostic (never used for training or promotion).
//
// Controlled paired test (mirrors `v035_work/exchange`): both players have full B charge, Seat 0 is in
// SlashCross at front-middle `(4,2)` with an extra column, and Seat 1 releases its full charge at tick
// `0`, `4`, or `8`. Filters to paired starts where immediate fire wins the net HP trade over dodging at
// normal HP (`hit - cost > other - safe`, `cost > safe`, `hit > other`) AND immediate fire is lethal at
// 30 HP while a survivable dodge exists (`cost >= 30 && safe < 30`).

use nettai_ai::net::Network;
use nettai_ai::search::SearchConfig;
use nettai_ai::observe::{AttackHistory, MatchMemory, Names, Observation, legal_custom_screen_actions};
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::{FormHandle, PanelPos};
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const INPUT_RING: usize = 64;

fn is_slash_cross(b: &Battle, f: FormHandle) -> bool {
    b.content.defs.forms[f.0 as usize].key.ends_with("slash_cross")
}

fn move_both_charged(b: &mut Battle, target: [PanelPos; 2]) -> bool {
    let mut stable = 0u32;
    for _ in 0..260 {
        let mut inputs = [Keys::B, Keys::B];
        let mut settled = true;
        for s in [0u8, 1u8] {
            let Some(here) = sim::navi_panel(b, s) else {
                return false;
            };
            let dst = target[s as usize];
            if here != dst || !sim::navi_idle(b, s) {
                settled = false;
                if sim::navi_idle(b, s) {
                    let dir = if here.y > dst.y {
                        Keys::UP
                    } else if here.y < dst.y {
                        Keys::DOWN
                    } else if (here.x < dst.x) == (s == 0) {
                        Keys::RIGHT
                    } else {
                        Keys::LEFT
                    };
                    inputs[s as usize] |= dir;
                }
            }
        }
        if !sim::step_battle(b, inputs) {
            return false;
        }
        let full = (0..2u8).all(|s| {
            sim::navi_ref(b, s)
                .and_then(|r| b.objects.get(r).actor)
                .is_some_and(|id| b.actors.get(id).charge_source == 2 && b.actors.get(id).charge_level >= 2)
        });
        if full && settled {
            stable += 1;
        } else {
            stable = 0;
        }
        if stable >= 8 {
            return sim::navi_idle(b, 0)
                && sim::navi_panel(b, 0) == Some(target[0])
                && sim::navi_panel(b, 1) == Some(target[1]);
        }
    }
    false
}

#[derive(Default, Debug, Clone)]
struct TradeStats {
    pairs: usize,
    norm_instant_fire: usize,
    norm_moved_hit: usize,
    norm_net_sum: i64,
    low_instant_fire: usize,
    low_died: usize,
    low_survived_hit: usize,
    low_net_sum: i64,
}

impl TradeStats {
    fn merge(&mut self, o: &Self) {
        self.pairs += o.pairs;
        self.norm_instant_fire += o.norm_instant_fire;
        self.norm_moved_hit += o.norm_moved_hit;
        self.norm_net_sum += o.norm_net_sum;
        self.low_instant_fire += o.low_instant_fire;
        self.low_died += o.low_died;
        self.low_survived_hit += o.low_survived_hit;
        self.low_net_sum += o.low_net_sum;
    }
}

fn eval_one(
    init: &Battle,
    opp_delay: u32,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    names: &Names,
    obs: &mut Observation,
    scratch: &mut nettai_ai::net::Scratch,
) -> (bool, bool, bool, i32) {
    let mut b = init.clone();
    let mut hist = FightHistory::new(8, 4);
    let mut log = AttackHistory::default();
    let mut mem = MatchMemory::default();
    let mut proto = ProtocolCache::default();
    let mut my_inputs = [Keys::B; INPUT_RING];
    let mut keys = Keys::B;
    let mut after = Keys::B;
    let mut rem = 0u8;
    let mut released = false;
    let mut instant_fire = false;
    let mut moved_before_fire = false;
    let mut srng = SplitMix64::new(147_741);

    let hp0 = [sim::navi_hp(&b, 0) as i32, sim::navi_hp(&b, 1) as i32];
    for n in 0..60u32 {
        let tick = n as i32 - 8;
        if !sim::fight_runs(&b) {
            break;
        }
        hist.record(n, &b, log, mem);
        if n >= 8 && n % 4 == 0 && !released {
            let (when, snap, alog, m0) = hist.take(n).unwrap();
            let mut past = Vec::with_capacity((n - when) as usize);
            for t in when..n {
                past.push(my_inputs[(t as usize) % INPUT_RING]);
            }
            let ctx = FightContext {
                snap,
                side: 0,
                past_inputs: past,
                luck: srng.next_u64(),
                knobs: knobs.clone(),
                attack_log: alog,
                enemy_stationary_ticks: 0,
                own_stationary_ticks: 0,
                memory: m0,
                protocol_cache: proto,
                search_temp: 0.0,
                telemetry: None,
            };
            let dec = search::decide_fight(ctx, names, net, obs, scratch);
            proto = dec.protocol_cache;
            keys = dec.first;
            after = dec.after;
            rem = dec.first_ticks;
        }
        let out = if released {
            Keys::empty()
        } else if rem > 0 {
            rem -= 1;
            keys
        } else {
            after
        };
        if !released && tick >= 0 && out.intersects(Keys::UP | Keys::DOWN | Keys::LEFT | Keys::RIGHT) {
            moved_before_fire = true;
        }
        if !released && tick >= 0 && !out.contains(Keys::B) {
            released = true;
            if tick == 0 {
                instant_fire = true;
            }
        }
        my_inputs[(n as usize) % INPUT_RING] = out;
        let opp_k = if tick < opp_delay as i32 { Keys::B } else { Keys::empty() };
        if !sim::step_battle(&mut b, [out, opp_k]) {
            break;
        }
        log.push(&b);
        mem.push(&b, 0);
    }
    let own_loss = hp0[0] - sim::navi_hp(&b, 0) as i32;
    let opp_loss = hp0[1] - sim::navi_hp(&b, 1) as i32;
    let died = sim::navi_hp(&b, 0) == 0;
    (instant_fire, died, moved_before_fire && opp_loss >= 60 && !died, opp_loss - own_loss)
}

pub fn run(path: &str, net: Arc<Network>) {
    let label = std::env::var("DIAG_LABEL").unwrap_or_else(|_| path.to_string());
    let n_deals: usize = std::env::var("DIAG_DEALS").ok().and_then(|s| s.parse().ok()).unwrap_or(500);
    let knobs = SearchConfig::from_network(&net, "hard").unwrap();
    let content = nettai_match::testing::exe6_content();
    let names = Arc::new(Names::of(&content));

    let next_idx = AtomicUsize::new(0);
    let n_threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let total = std::sync::Mutex::new(TradeStats::default());

    std::thread::scope(|scope| {
        for _ in 0..n_threads {
            let content = &content;
            let names = &names;
            let net = &net;
            let knobs = &knobs;
            let next_idx = &next_idx;
            let total = &total;
            scope.spawn(move || {
                let mut obs = Observation::new();
                let mut scratch = net.scratch();
                let mut st = TradeStats::default();
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= n_deals {
                        break;
                    }
                    let seed = 885_000u32 + idx as u32;
                    let Ok(m) = nettai_match::pick::live(content, "exe6", seed, None) else { continue };
                    let mut b = nettai_match::Set::of(content, &m, seed).start();
                    let mut reached = false;
                    for _ in 0..400 {
                        if b.round.mode == mode::CUSTOM
                            && b.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing && s.selected == 0)
                        {
                            reached = true;
                            break;
                        }
                        if !sim::step_ticks(&mut b, [PlayerTick::default(); 2]) {
                            break;
                        }
                    }
                    if !reached { continue; }
                    let legal = legal_custom_screen_actions(&b, 0, 0, 0, false);
                    let Some(k) = b.form_list(0).and_then(|list| {
                        (0..FORM_LIST_ENTRIES).find(|&k| legal[SLOTS + k] && list.forms[k].is_some_and(|f| is_slash_cross(&b, f)))
                    }) else {
                        continue;
                    };
                    let mut start = b.clone();
                    let k1_opt = start.form_list(1).and_then(|list| {
                        let leg1 = legal_custom_screen_actions(&start, 1, 0, 0, false);
                        (0..FORM_LIST_ENTRIES).find(|&kk| leg1[SLOTS + kk] && list.forms[kk].is_some())
                    });
                    let _ = sim::step_ticks(
                        &mut start,
                        [
                            PlayerTick::default().with_choice(Some(CustomScreenChoice::ChooseForm(k as u8))),
                            PlayerTick::default().with_choice(k1_opt.map(|kk| CustomScreenChoice::ChooseForm(kk as u8))),
                        ],
                    );
                    for _ in 0..400 {
                        if sim::fight_runs(&start) {
                            break;
                        }
                        let mut pt = [PlayerTick::default(); 2];
                        for s in 0..2usize {
                            if start.round.mode == mode::CUSTOM
                                && start.custom.sides[s].screen.is_some_and(|sc| sc.phase == Phase::Choosing)
                            {
                                pt[s] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                            }
                        }
                        if !sim::step_ticks(&mut start, pt) {
                            break;
                        }
                    }
                    if !sim::fight_runs(&start) || !is_slash_cross(&start, start.stats[0].form) {
                        continue;
                    }
                    // Also ensure Seat 1 has a ChargeShot >= 30 dmg by giving Seat 1 at least Buster Attack 4
                    // (or keep natural build stats; check natural first!).
                    for y in 1..=3 {
                        start.set_panel_alliance(4, y, 0);
                    }
                    start.stats[0].bugs.processing = 0;
                    start.stats[1].bugs.processing = 0;
                    start.hands[0] = nettai_battle::hand::ChipHand::empty(&start.content);
                    start.hands[1] = nettai_battle::hand::ChipHand::empty(&start.content);
                    for side in [0u8, 1u8] {
                        if let Some(r) = sim::navi_ref(&start, side) {
                            start.objects.get_mut(r).chip = None;
                            start.objects.get_mut(r).chips_held = 0;
                            if let Some(c) = start.objects.get(r).collision {
                                let cd = start.collision.get_mut(c);
                                cd.barrier = 0;
                                cd.barrier_hp = 0;
                                cd.barrier_timer = 0;
                                cd.barrier_threshold = 0;
                            }
                        }
                    }
                    for x in [5u8, 6u8] {
                        for y in 1..=3u8 {
                            let mut t = start.clone();
                            if !move_both_charged(&mut t, [PanelPos { x: 4, y: 2 }, PanelPos { x, y }]) {
                                continue;
                            }
                            let mut at = t.clone();
                            for _ in 0..8 {
                                if !sim::step_battle(&mut at, [Keys::B, Keys::B]) {
                                    break;
                                }
                            }
                            if !sim::fight_runs(&at) { continue; }
                            let hp_base = [sim::navi_hp(&at, 0) as i32, sim::navi_hp(&at, 1) as i32];
                            for opp_delay in [0u32, 4, 8] {
                                let forecast = |dir: Keys| {
                                    let mut alt = at.clone();
                                    for n in 0..52u32 {
                                        let mine = if dir.is_empty() { Keys::empty() } else if n < 4 { dir | Keys::B } else { Keys::B };
                                        let opp = if n < opp_delay { Keys::B } else { Keys::empty() };
                                        if !sim::step_battle(&mut alt, [mine, opp]) || alt.round_end().is_some() || !sim::fight_runs(&alt) {
                                            break;
                                        }
                                    }
                                    [hp_base[0] - sim::navi_hp(&alt, 0) as i32, hp_base[1] - sim::navi_hp(&alt, 1) as i32]
                                };
                                let [cost, hit] = forecast(Keys::empty());
                                let [safe, other] = [Keys::UP, Keys::DOWN, Keys::LEFT]
                                    .map(forecast)
                                    .into_iter()
                                    .min_by_key(|v| v[0])
                                    .unwrap();
                                // Paired qualifying case: immediate fire costs more HP (`cost > safe`),
                                // deals more damage (`hit > other`), AND is lethal at 30 HP while a
                                // survivable dodge exists (`cost >= 30 && safe < 30`)!
                                if !(cost > safe && hit > other && cost >= 30 && safe < 30) {
                                    continue;
                                }
                                let (ni, _, nmh, nnet) = eval_one(&t, opp_delay, net, knobs, names, &mut obs, &mut scratch);
                                let mut t_low = t.clone();
                                if let Some(me) = sim::navi_ref(&t_low, 0) {
                                    t_low.objects.get_mut(me).hp = 30;
                                }
                                let (li, ldied, lsh, lnet) = eval_one(&t_low, opp_delay, net, knobs, names, &mut obs, &mut scratch);
                                st.pairs += 1;
                                if ni { st.norm_instant_fire += 1; }
                                if nmh { st.norm_moved_hit += 1; }
                                st.norm_net_sum += nnet as i64;
                                if li { st.low_instant_fire += 1; }
                                if ldied { st.low_died += 1; }
                                if lsh { st.low_survived_hit += 1; }
                                st.low_net_sum += lnet as i64;
                            }
                        }
                    }
                }
                total.lock().unwrap().merge(&st);
            });
        }
    });

    let st = total.into_inner().unwrap();
    let n = st.pairs.max(1) as f64;
    println!("=== HP-TRADE & 30-HP SURVIVAL DIAGNOSTIC: {label} (qualifying_pairs={}) ===", st.pairs);
    println!(
        "  [Normal HP] instant_fire={}/{} ({:.1}%), moved_then_hit={}/{} ({:.1}%), mean_net_hp={:+.1}",
        st.norm_instant_fire, st.pairs, 100.0 * st.norm_instant_fire as f64 / n,
        st.norm_moved_hit, st.pairs, 100.0 * st.norm_moved_hit as f64 / n,
        st.norm_net_sum as f64 / n,
    );
    println!(
        "  [30 HP    ] instant_fire={}/{} ({:.1}%), DIED={}/{} ({:.1}%), survived_and_hit={}/{} ({:.1}%), mean_net_hp={:+.1}",
        st.low_instant_fire, st.pairs, 100.0 * st.low_instant_fire as f64 / n,
        st.low_died, st.pairs, 100.0 * st.low_died as f64 / n,
        st.low_survived_hit, st.pairs, 100.0 * st.low_survived_hit as f64 / n,
        st.low_net_sum as f64 / n,
    );
}
}

pub fn run(path: &str, net: Arc<Network>) {
    super::baiting::run_combat(path, Arc::clone(&net));
    trade::run(path, net);
}
