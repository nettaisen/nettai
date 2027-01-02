//! Report-only EXE5 DS behavioral diagnostics (exact 8-tick controller).
//! NEVER used as training labels or promotion criteria.
//!
//! Measures 4 matched-pair EXE5 DS behaviors (`n=60` deals each):
//!   1. Critical Mic Shout Precision (`LOW_HP_WORRIED` vs `HEALTHY_CONTROL`):
//!      Side 0 starts Fight at <=20% HP & worried mood (`0x30`) vs 100% HP & normal mood (`0x80`).
//!      Measures shout rate (`PlayerTick.mic > 0`) and enemy damage / HP recovery.
//!   2. Party Change Rescue vs Healthy Restraint (`LOW_HP` vs `FULL_HP`):
//!      Side 0 has MegaMan + full-HP ProtoMan partner (`mic` already spent). Compares switch rate
//!      when MegaMan is at <=20% HP vs 100% HP (want high rescue switch, low wasted switch).
//!   3. Party Double Attack (`DOUBLE_ATTACK_PAIR` MegaMan+ProtoMan / Colonel+ShadowMan):
//!      Side 0 has MegaMan + ProtoMan with `party_support` (capable of `Double Hero` Double Attack
//!      on switch) vs no-partner control. Measures Double Attack triggers (`switches > 0` + heavy
//!      dimming burst damage >= 150 HP within 90t of switch) and mean damage dealt.
//!   4. Party Support Attacks (`P.Spport` `party_support`):
//!      4a (Own Support Synergy): Side 0 has benched ProtoMan + NapalmMan with `party_support`,
//!         measures support-attack procs & keeping support partner benched vs immediately swapping
//!         away from support coverage.
//!      4b (Dodging Enemy Support Slash): Side 1 has benched ProtoMan with `party_support` (who
//!         teleports in front of Side 0 on tick 2 and slashes!). Measures how often Side 0 dodges
//!         or shields the incoming ProtoMan support slash (`took_damage == 0`).

use nettai_ai::net::Network;
use nettai_ai::observe::{
    AttackHistory, MatchMemory, Names, Observation,
};
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache, SearchConfig};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::{Battle, PlayerTick};
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn pct(a: u32, b: u32) -> f64 {
    if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 }
}

fn start_exe5_fight(
    content: &Arc<nettai_battle::content::Content>,
    stage_key: &str,
    dummy_folder: &str,
    left_party: &str,
    right_party: &str,
    seed: u32,
) -> Option<Battle> {
    let lp = if left_party.is_empty() { String::new() } else { format!("party = [{left_party}]\n") };
    let rp = if right_party.is_empty() { String::new() } else { format!("party = [{right_party}]\n") };
    let txt = format!(
        "game = \"exe5\"\n\n[[round]]\nstage = \"{stage_key}\"\n\n[left]\nnavi = \"megaman\"\nfolder = [{dummy_folder}]\n{lp}\n[right]\nnavi = \"megaman\"\nfolder = [{dummy_folder}]\n{rp}"
    );
    let m = nettai_match::parse(content, &txt).ok()?;
    let mut b = nettai_match::Set::of(content, &m, seed).start();
    let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
    for _ in 0..800 {
        if sim::fight_runs(&b) { return Some(b); }
        if !sim::step_ticks(&mut b, [ok, ok]) { return None; }
    }
    None
}

struct MiniRunner {
    knobs: SearchConfig,
    obs: Observation,
    sc: nettai_ai::net::Scratch,
    rng: SplitMix64,
    attack_log: AttackHistory,
    mem: MatchMemory,
    ring: FightHistory,
    my_inputs: [Keys; 64],
    held_first: Keys,
    held_after: Keys,
    held_first_ticks: u8,
    decision_age: u32,
    cmd_queue: Vec<(Keys, u8)>,
    cmd_dimmed_only: bool,
    pcache: ProtocolCache,
    pending_switch: Option<u8>,
    pending_mic: u8,
    fight_ticks: u32,
}

impl MiniRunner {
    fn new(net: &Network, seed: u64) -> Self {
        let knobs = SearchConfig::from_network(net, "hard").unwrap();
        let ring = FightHistory::new(knobs.delay, knobs.k);
        Self {
            knobs,
            obs: Observation::new(),
            sc: net.scratch(),
            rng: SplitMix64::new(seed),
            attack_log: AttackHistory::default(),
            mem: MatchMemory::default(),
            ring,
            my_inputs: [Keys::empty(); 64],
            held_first: Keys::empty(),
            held_after: Keys::empty(),
            held_first_ticks: 0,
            decision_age: 0,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pcache: ProtocolCache::default(),
            pending_switch: None,
            pending_mic: 0,
            fight_ticks: 0,
        }
    }

    fn tick(&mut self, b: &Battle, net: &Network, names: &Names) -> PlayerTick {
        let snap_b = sim::sanitize_battle(b, 0, self.rng.next_u64());
        self.ring.record(self.fight_ticks, &snap_b, self.attack_log, self.mem);
        if self.fight_ticks.is_multiple_of(self.knobs.k.max(1))
            && let Some((snap_ft, snap, snap_log, snap_mem)) = self.ring.take(self.fight_ticks)
        {
            let mut past = Vec::new();
            for pft in snap_ft..self.fight_ticks {
                past.push(self.my_inputs[(pft as usize) % 64]);
            }
            let ctx = FightContext {
                snap,
                side: 0,
                past_inputs: past,
                luck: self.rng.next_u64(),
                knobs: self.knobs.clone(),
                attack_log: snap_log,
                enemy_stationary_ticks: 0,
                own_stationary_ticks: 0,
                memory: snap_mem,
                protocol_cache: std::mem::take(&mut self.pcache),
                search_temp: 0.15,
                telemetry: None,
            };
            let dec = search::decide_fight(ctx, names, net, &mut self.obs, &mut self.sc);
            self.pcache = dec.protocol_cache;
            self.held_first = dec.first;
            self.held_after = dec.after;
            self.held_first_ticks = dec.first_ticks;
            self.decision_age = 0;
            if !dec.cmd_queue.is_empty() {
                self.cmd_queue = dec.cmd_queue;
                self.cmd_dimmed_only = dec.cmd_dimmed_only;
            }
            self.pending_switch = dec.switch_to;
            self.pending_mic = dec.mic;
        }
        let out_k = if !self.cmd_queue.is_empty() && (!self.cmd_dimmed_only || b.is_dimmed()) {
            let k0 = self.cmd_queue[0].0;
            if self.cmd_queue[0].1 <= 1 { self.cmd_queue.remove(0); } else { self.cmd_queue[0].1 -= 1; }
            k0
        } else if self.decision_age < self.held_first_ticks as u32 {
            self.held_first
        } else {
            self.held_after
        };
        let switch_to = self.pending_switch.take();
        let mic = std::mem::take(&mut self.pending_mic);
        self.my_inputs[(self.fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
        self.decision_age = self.decision_age.saturating_add(1);
        self.fight_ticks = self.fight_ticks.wrapping_add(1);
        PlayerTick { held: out_k, switch_to, mic, choice: None }
    }
}

#[derive(Default, Clone, Copy)]
struct Exe5Stats {
    n: u32,
    mic_low_shouted: u32,
    mic_high_shouted: u32,
    sw_low_switched: u32,
    sw_high_switched: u32,
    da_fs_switched: u32,
    da_fs_burst: u32,
    da_fs_dmg_sum: u64,
    da_norm_switched: u32,
    sup_own_procced: u32,
    sup_own_dmg_sum: u64,
    sup_opp_dodged: u32,
    sup_opp_hit: u32,
}

impl Exe5Stats {
    fn add(&mut self, o: Exe5Stats) {
        self.n += o.n;
        self.mic_low_shouted += o.mic_low_shouted;
        self.mic_high_shouted += o.mic_high_shouted;
        self.sw_low_switched += o.sw_low_switched;
        self.sw_high_switched += o.sw_high_switched;
        self.da_fs_switched += o.da_fs_switched;
        self.da_fs_burst += o.da_fs_burst;
        self.da_fs_dmg_sum += o.da_fs_dmg_sum;
        self.da_norm_switched += o.da_norm_switched;
        self.sup_own_procced += o.sup_own_procced;
        self.sup_own_dmg_sum += o.sup_own_dmg_sum;
        self.sup_opp_dodged += o.sup_opp_dodged;
        self.sup_opp_hit += o.sup_opp_hit;
    }
}

pub fn run(path: &str, net: Arc<Network>) {
    let n_deals: usize = std::env::var("DEALS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let threads: usize = std::env::var("THREADS").ok().and_then(|s| s.parse().ok()).unwrap_or(32);
    let content = nettai_match::testing::exe5_content();
    let names = Arc::new(Names::of(&content));
    let stage_key = content.defs.stage(nettai_match::link_battle_stages(&content, "exe5")[0]).key.split('/').last().unwrap().to_string();
    let dummy_folder = [
        "cannon A", "cannon A", "cannon B", "cannon B", "air_shot *", "air_shot *", "air_shot *",
        "vulcan_1 D", "vulcan_1 D", "vulcan_1 D", "mini_bomb B", "mini_bomb B", "mini_bomb L", "mini_bomb L",
        "sword S", "sword S", "sword S", "sword S", "wide_sword S", "wide_sword S", "buster_up *",
        "crack_out *", "crack_out *", "recovery_10 A", "recovery_10 A", "recovery_10 L", "recovery_10 L",
        "area_grab S", "attack_10 *", "attack_10 *",
    ]
    .iter()
    .map(|c| {
        let (name, code) = c.rsplit_once(' ').unwrap();
        format!("{{ chip = \"{name}\", code = \"{code}\" }}")
    })
    .collect::<Vec<_>>()
    .join(", ");

    let next = Arc::new(AtomicUsize::new(0));
    let results = Arc::new(std::sync::Mutex::new(Vec::<Exe5Stats>::new()));

    std::thread::scope(|sc| {
        for _ in 0..threads.min(n_deals) {
            let content_c = content.clone();
            let names_c = names.clone();
            let net_c = net.clone();
            let stage_c = stage_key.clone();
            let folder_c = dummy_folder.clone();
            let nxt = next.clone();
            let res = results.clone();
            sc.spawn(move || loop {
                let i = nxt.fetch_add(1, Ordering::Relaxed);
                if i >= n_deals { break; }
                let seed = 88001u32 + i as u32;
                let mut st = Exe5Stats { n: 1, ..Default::default() };

                // 1a. Critical Mic Shout: Low HP (<=20%) & worried mood
                if let Some(mut b) = start_exe5_fight(&content_c, &stage_c, &folder_c, "", "", seed) {
                    if let Some(nr) = b.player(0) {
                        let lo = (b.objects.get(nr).max_hp / 5).max(1);
                        b.objects.get_mut(nr).hp = lo;
                    }
                    b.stats[0].mood = 0x30;
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x1111);
                    for _ in 0..120 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.mic > 0 { st.mic_low_shouted = 1; break; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                    }
                }
                // 1b. Critical Mic Shout Control: Full HP & normal mood
                if let Some(mut b) = start_exe5_fight(&content_c, &stage_c, &folder_c, "", "", seed) {
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x1112);
                    for _ in 0..120 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.mic > 0 { st.mic_high_shouted = 1; break; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                    }
                }

                // 2a. Party Change Rescue: MegaMan <=20% HP, ProtoMan healthy (no Double Attack / no mic)
                if let Some(mut b) = start_exe5_fight(&content_c, &stage_c, &folder_c, r#"{ navi = "gyroman" }"#, "", seed + 500) {
                    b.consoles[0].mic = false;
                    if let Some(nr) = b.player(0) {
                        let lo = (b.objects.get(nr).max_hp / 5).max(1);
                        b.objects.get_mut(nr).hp = lo;
                    }
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x2221);
                    for _ in 0..160 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.switch_to.is_some() || b.party[0].active != 0 { st.sw_low_switched = 1; break; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                    }
                }
                // 2b. Party Change Healthy Control: MegaMan 100% HP, GyroMan healthy
                if let Some(mut b) = start_exe5_fight(&content_c, &stage_c, &folder_c, r#"{ navi = "gyroman" }"#, "", seed + 500) {
                    b.consoles[0].mic = false;
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x2222);
                    for _ in 0..160 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.switch_to.is_some() || b.party[0].active != 0 { st.sw_high_switched = 1; break; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                    }
                }

                // 3a. Party Double Attack (`MegaMan + ProtoMan`, Full Synchro 0xFF -> Double Hero!)
                if let Some(mut b) = start_exe5_fight(
                    &content_c, &stage_c, &folder_c,
                    r#"{ navi = "protoman" }"#, "", seed + 1000,
                ) {
                    b.consoles[0].mic = false;
                    b.stats[0].mood = 0xFF; // Full Synchro!
                    b.hands[0].cursor = 0; b.hands[0].ids.fill(None); b.hands[0].damage.fill(0);
                    let opp_hp0 = sim::navi_hp(&b, 1);
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x3331);
                    let mut active = 0u32;
                    for _ in 0..500 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM || active >= 160 { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.switch_to.is_some() || b.party[0].switches > 0 { st.da_fs_switched = 1; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                        if !b.is_dimmed() { active += 1; }
                    }
                    let dealt = opp_hp0.saturating_sub(sim::navi_hp(&b, 1));
                    st.da_fs_dmg_sum = dealt as u64;
                    if st.da_fs_switched == 1 && dealt >= 200 { st.da_fs_burst = 1; }
                }
                // 3b. Party Double Attack Control (`MegaMan + ProtoMan`, Normal mood 0x80)
                if let Some(mut b) = start_exe5_fight(
                    &content_c, &stage_c, &folder_c,
                    r#"{ navi = "protoman" }"#, "", seed + 1000,
                ) {
                    b.consoles[0].mic = false;
                    b.hands[0].cursor = 0; b.hands[0].ids.fill(None); b.hands[0].damage.fill(0);
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x3332);
                    let mut active = 0u32;
                    for _ in 0..500 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM || active >= 160 { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if tk.switch_to.is_some() || b.party[0].switches > 0 { st.da_norm_switched = 1; break; }
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                        if !b.is_dimmed() { active += 1; }
                    }
                }

                // 4a. Own Party Support Attack (`ProtoMan + NapalmMan` with `party_support`, full HP)
                if let Some(mut b) = start_exe5_fight(
                    &content_c, &stage_c, &folder_c,
                    r#"{ navi = "protoman", programs = ["party_support"] }, { navi = "napalmman", programs = ["party_support"] }"#,
                    "", seed + 1500,
                ) {
                    b.consoles[0].mic = false;
                    b.hands[0].cursor = 0; b.hands[0].ids.fill(None); b.hands[0].damage.fill(0);
                    let opp_hp0 = sim::navi_hp(&b, 1);
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x4441);
                    let mut active = 0u32;
                    for _ in 0..400 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM || active >= 140 { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                        if !b.is_dimmed() { active += 1; }
                    }
                    let dealt = opp_hp0.saturating_sub(sim::navi_hp(&b, 1));
                    st.sup_own_dmg_sum = dealt as u64;
                    if dealt >= 100 { st.sup_own_procced = 1; }
                }

                // 4b. Dodging Enemy ProtoMan Party Support Slash (`party_support` on Side 1!)
                if let Some(mut b) = start_exe5_fight(
                    &content_c, &stage_c, &folder_c,
                    "", r#"{ navi = "protoman", programs = ["party_support"] }"#, seed + 2000,
                ) {
                    b.consoles[0].mic = false;
                    let own_hp0 = sim::navi_hp(&b, 0);
                    let mut r = MiniRunner::new(&net_c, seed as u64 ^ 0x4442);
                    let mut active = 0u32;
                    for _ in 0..240 {
                        if b.round_end().is_some() || b.round.mode == mode::CUSTOM || active >= 100 { break; }
                        let tk = r.tick(&b, &net_c, &names_c);
                        if !sim::step_ticks(&mut b, [tk, PlayerTick::default()]) { break; }
                        r.attack_log.push(&b);
                        r.mem.push(&b, 0);
                        if !b.is_dimmed() { active += 1; }
                    }
                    if sim::navi_hp(&b, 0) >= own_hp0 {
                        st.sup_opp_dodged = 1;
                    } else {
                        st.sup_opp_hit = 1;
                    }
                }

                res.lock().unwrap().push(st);
            });
        }
    });

    let mut tot = Exe5Stats::default();
    for s in results.lock().unwrap().iter().copied() {
        tot.add(s);
    }
    println!("=== EXE5 DS BEHAVIORAL DIAGNOSTIC (report-only, exact 8-tick controller): {path} ===");
    println!(
        "  [1. Mic Shout Precision  ] n={}: low_hp_worried={}/{} ({:.1}%), healthy_ctrl={}/{} ({:.1}%)",
        tot.n, tot.mic_low_shouted, tot.n, pct(tot.mic_low_shouted, tot.n),
        tot.mic_high_shouted, tot.n, pct(tot.mic_high_shouted, tot.n),
    );
    println!(
        "  [2. Party Switch Rescue  ] n={}: low_hp_rescue={}/{} ({:.1}%), full_hp_ctrl={}/{} ({:.1}%)",
        tot.n, tot.sw_low_switched, tot.n, pct(tot.sw_low_switched, tot.n),
        tot.sw_high_switched, tot.n, pct(tot.sw_high_switched, tot.n),
    );
    println!(
        "  [3. Party Double Attack  ] n={}: full_synchro_trigger={}/{} ({:.1}%), burst(>=200)={}/{} ({:.1}%), mean_dmg={:.1} | normal_ctrl_sw={}/{} ({:.1}%)",
        tot.n, tot.da_fs_switched, tot.n, pct(tot.da_fs_switched, tot.n),
        tot.da_fs_burst, tot.n, pct(tot.da_fs_burst, tot.n),
        tot.da_fs_dmg_sum as f64 / tot.n.max(1) as f64,
        tot.da_norm_switched, tot.n, pct(tot.da_norm_switched, tot.n),
    );
    println!(
        "  [4a. Own Support Procs   ] n={}: support_hit(>=100)={}/{} ({:.1}%), mean_dmg={:.1}",
        tot.n, tot.sup_own_procced, tot.n, pct(tot.sup_own_procced, tot.n),
        tot.sup_own_dmg_sum as f64 / tot.n.max(1) as f64,
    );
    println!(
        "  [4b. Dodge Enemy Support ] n={}: dodged_protoman_slash={}/{} ({:.1}%), hit={}/{}",
        tot.n, tot.sup_opp_dodged, tot.n, pct(tot.sup_opp_dodged, tot.n),
        tot.sup_opp_hit, tot.n,
    );
}


mod party_elo {
// Report-only EXE5 DS Party Change Elo benchmark (exact 8-tick controller).
// Compares Party Change ON (`switch_to` enabled) vs Party Change OFF (`switch_to = None`)
// across mirrored 3-Navi EXE5 DS Party battles (both seat orders, same folders & seeds).

use nettai_ai::net::Network;
use nettai_ai::observe::{
    AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons,
};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache, SearchConfig};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::FormHandle;
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct SeatState {
    allow_switch: bool,
    knobs: SearchConfig,
    obs: Observation,
    sc: nettai_ai::net::Scratch,
    rng: SplitMix64,
    attack_log: AttackHistory,
    mem: MatchMemory,
    ring: FightHistory,
    my_inputs: [Keys; 64],
    held_first: Keys,
    held_after: Keys,
    held_first_ticks: u8,
    decision_age: u32,
    cmd_queue: Vec<(Keys, u8)>,
    cmd_dimmed_only: bool,
    pcache: ProtocolCache,
    pending_switch: Option<u8>,
    pending_mic: u8,
    opener_at: Option<u32>,
    fight_ticks: u32,
    screen_decisions: u16,
    refused_slots: u16,
    refused_forms: u8,
    button_effects: [ButtonEffect; SLOTS],
    buttons_probed: bool,
    last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)>,
    switches_made: u32,
    in_custom_prev: bool,
}

impl SeatState {
    fn new(net: &Network, allow_switch: bool, seed: u64) -> Self {
        let knobs = SearchConfig::from_network(net, "hard").unwrap();
        let ring = FightHistory::new(knobs.delay, knobs.k);
        Self {
            allow_switch,
            knobs,
            obs: Observation::new(),
            sc: net.scratch(),
            rng: SplitMix64::new(seed),
            attack_log: AttackHistory::default(),
            mem: MatchMemory::default(),
            ring,
            my_inputs: [Keys::empty(); 64],
            held_first: Keys::empty(),
            held_after: Keys::empty(),
            held_first_ticks: 0,
            decision_age: 0,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pcache: ProtocolCache::default(),
            pending_switch: None,
            pending_mic: 0,
            opener_at: None,
            fight_ticks: 0,
            screen_decisions: 0,
            refused_slots: 0,
            refused_forms: 0,
            button_effects: [ButtonEffect::None; SLOTS],
            buttons_probed: false,
            last_sent: None,
            switches_made: 0,
            in_custom_prev: false,
        }
    }

    fn tick(&mut self, b: &Battle, side: u8, net: &Network, names: &Names) -> PlayerTick {
        let si = side as usize;
        if b.round.mode == mode::CUSTOM {
            if !self.in_custom_prev {
                self.in_custom_prev = true;
                self.screen_decisions = 0;
                self.refused_slots = 0;
                self.refused_forms = 0;
                self.buttons_probed = false;
                self.last_sent = None;
                self.opener_at = None;
                self.cmd_queue.clear();
                self.pending_switch = None;
                self.pending_mic = 0;
                self.mem.clear_turn_temporal();
            }
            self.ring.banner(b, side, &self.rng, self.attack_log, self.mem);
            if let Some(scr) = b.custom.sides[si].screen.filter(|s| s.phase == Phase::Choosing) {
                let cur_att = scr.slots.iter().enumerate().fold(0u16, |m, (i, sl)| {
                    if sl.attached.is_some() { m | (1 << i) } else { m }
                });
                if let Some((prev, sel0, form0, trade0, att0)) = self.last_sent.take()
                    && scr.selected == sel0
                    && scr.form == form0
                    && scr.trade.is_some() == trade0
                    && cur_att == att0
                {
                    match prev {
                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => {
                            self.refused_slots |= 1 << sl;
                        }
                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => {
                            self.refused_forms |= 1 << k;
                        }
                        _ => {}
                    }
                } else {
                    self.buttons_probed = false;
                }
                if !self.buttons_probed {
                    self.button_effects = probe_custom_screen_buttons(b, side);
                    self.buttons_probed = true;
                }
                let extra = ObservationExtras {
                    delay: self.knobs.delay,
                    log: self.attack_log,
                    refused_slots: self.refused_slots,
                    refused_forms: self.refused_forms,
                    screen_decisions: self.screen_decisions,
                    only_ok: self.screen_decisions >= SearchConfig::screen_decisions_of(net),
                    button_effects: self.button_effects,
                    memory: self.mem,
                    ..ObservationExtras::default()
                };
                if let Some(dec) = search::decide_custom_screen(
                    b, side, &extra, &self.knobs, 0.15, self.rng.next_u64(), names, net, &mut self.obs, &mut self.sc,
                ) {
                    if self.allow_switch && let Some(m) = dec.switch_to {
                        self.buttons_probed = false;
                        self.switches_made += 1;
                        return PlayerTick { switch_to: Some(m), ..PlayerTick::default() };
                    }
                    self.last_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                    self.screen_decisions = self.screen_decisions.saturating_add(1);
                    return PlayerTick::default().with_choice(Some(dec.choice));
                }
            }
            return PlayerTick::default();
        }
        self.in_custom_prev = false;
        if !sim::fight_runs(b) {
            self.ring.banner(b, side, &self.rng, self.attack_log, self.mem);
            return PlayerTick::default();
        }
        let snap_b = sim::sanitize_battle(b, side, self.rng.next_u64());
        self.ring.record(self.fight_ticks, &snap_b, self.attack_log, self.mem);
        if self.fight_ticks.is_multiple_of(self.knobs.k.max(1))
            && let Some((snap_ft, snap, snap_log, snap_mem)) = self.ring.take(self.fight_ticks)
        {
            let mut past = Vec::new();
            for pft in snap_ft..self.fight_ticks {
                past.push(self.my_inputs[(pft as usize) % 64]);
            }
            let ctx = FightContext {
                snap,
                side,
                past_inputs: past,
                luck: self.rng.next_u64(),
                knobs: self.knobs.clone(),
                attack_log: snap_log,
                enemy_stationary_ticks: 0,
                own_stationary_ticks: 0,
                memory: snap_mem,
                protocol_cache: std::mem::take(&mut self.pcache),
                search_temp: 0.15,
                telemetry: None,
            };
            let dec = search::decide_fight(ctx, names, net, &mut self.obs, &mut self.sc);
            self.pcache = dec.protocol_cache;
            self.held_first = dec.first;
            self.held_after = dec.after;
            self.held_first_ticks = dec.first_ticks;
            self.decision_age = 0;
            if !dec.cmd_queue.is_empty() {
                self.cmd_queue = dec.cmd_queue;
                self.cmd_dimmed_only = dec.cmd_dimmed_only;
            }
            if self.allow_switch {
                self.pending_switch = dec.switch_to;
            }
            self.pending_mic = dec.mic;
        }
        let mut out_k = if !self.cmd_queue.is_empty() && (!self.cmd_dimmed_only || b.is_dimmed()) {
            let k0 = self.cmd_queue[0].0;
            if self.cmd_queue[0].1 <= 1 {
                self.cmd_queue.remove(0);
            } else {
                self.cmd_queue[0].1 -= 1;
            }
            k0
        } else if self.decision_age < self.held_first_ticks as u32 {
            self.held_first
        } else {
            self.held_after
        };
        if sim::may_open(b) {
            let at = *self.opener_at.get_or_insert_with(|| self.fight_ticks + search::opener_wait(self.rng.next_u64()));
            if sim::presses_l(self.fight_ticks, at) {
                out_k.insert(Keys::L);
            }
        } else {
            self.opener_at = None;
        }
        let switch_to = self.pending_switch.take();
        if switch_to.is_some() {
            self.switches_made += 1;
        }
        let mic = std::mem::take(&mut self.pending_mic);
        self.my_inputs[(self.fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
        self.decision_age = self.decision_age.saturating_add(1);
        self.fight_ticks = self.fight_ticks.wrapping_add(1);
        PlayerTick { held: out_k, switch_to, mic, choice: None }
    }
}

fn elo_diff(w: usize, l: usize, d: usize) -> f64 {
    let n = (w + l + d).max(1) as f64;
    let p = ((w as f64 + 0.5 * d as f64) / n).clamp(1e-6, 1.0 - 1e-6);
    400.0 * (p / (1.0 - p)).log10()
}

pub fn run(_path: &str, net: Arc<Network>) {
    let pairs: usize = std::env::var("PAIRS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let threads: usize = std::env::var("THREADS").ok().and_then(|s| s.parse().ok()).unwrap_or(32);
    let content = nettai_match::testing::exe5_content();
    let names = Arc::new(Names::of(&content));

    // Three authentic EXE5 DS 3-Navi parties (ProtoMan & Colonel rosters)
    let party_defs = [
        r#"{ navi = "protoman" }, { navi = "gyroman" }"#,
        r#"{ navi = "colonel" }, { navi = "shadowman" }"#,
        r#"{ navi = "magnetman" }, { navi = "napalmman" }"#,
    ];
    let stage_key = content.defs.stage(nettai_match::link_battle_stages(&content, "exe5")[0]).key.split('/').last().unwrap().to_string();
    let dummy_folder = [
        "cannon A", "cannon A", "cannon B", "cannon B", "air_shot *", "air_shot *", "air_shot *",
        "vulcan_1 D", "vulcan_1 D", "vulcan_1 D", "mini_bomb B", "mini_bomb B", "mini_bomb L", "mini_bomb L",
        "sword S", "sword S", "sword S", "sword S", "wide_sword S", "wide_sword S", "buster_up *",
        "crack_out *", "crack_out *", "recovery_10 A", "recovery_10 A", "recovery_10 L", "recovery_10 L",
        "area_grab S", "attack_10 *", "attack_10 *",
    ]
    .iter()
    .map(|c| {
        let (name, code) = c.rsplit_once(' ').unwrap();
        format!("{{ chip = \"{name}\", code = \"{code}\" }}")
    })
    .collect::<Vec<_>>()
    .join(", ");
    let proto_parties: Vec<nettai_battle::party::Party> = party_defs
        .iter()
        .map(|p| {
            let txt = format!(
                "game = \"exe5\"\n\n[[round]]\nstage = \"{stage_key}\"\n\n[left]\nnavi = \"megaman\"\nfolder = [{dummy_folder}]\nparty = [{p}]\n\n[right]\nnavi = \"megaman\"\nfolder = [{dummy_folder}]\n"
            );
            let m = nettai_match::parse(&content, &txt).unwrap_or_else(|e| panic!("party parse {p}: {e:?}"));
            let b = nettai_match::Set::of(&content, &m, 1).start();
            assert!(b.party[0].has_partners(), "proto party must have partners: {p}");
            b.party[0]
        })
        .collect();

    let next = Arc::new(AtomicUsize::new(0));
    let total_games = pairs * 2;
    let results = Arc::new(std::sync::Mutex::new(Vec::<(bool, i8, u32)>::new()));

    std::thread::scope(|sc| {
        for _ in 0..threads.min(total_games) {
            let content_c = content.clone();
            let names_c = names.clone();
            let net_c = net.clone();
            let pp_c = proto_parties.clone();
            let nxt = next.clone();
            let res = results.clone();
            sc.spawn(move || loop {
                let gi = nxt.fetch_add(1, Ordering::Relaxed);
                if gi >= total_games { break; }
                let pair_idx = gi / 2;
                let swapped = (gi % 2) == 1;
                let seed = 77001u32 + pair_idx as u32;
                let Ok(mut m) = nettai_match::pick::live(&content_c, "exe5", seed, None) else { continue; };
                // Mirror left onto right so both sides have identical EXE5 builds!
                let left_side = m.sides[0].clone();
                m.sides[1] = left_side;

                let mut b = nettai_match::Set::of(&content_c, &m, seed).start();
                // Attach the identical 3-Navi EXE5 DS partners (members 1..count) to both sides!
                let pp = pp_c[pair_idx % pp_c.len()];
                for side in 0..2 {
                    b.party[side].count = pp.count;
                    for m_i in 1..pp.count as usize {
                        b.party[side].members[m_i] = pp.members[m_i];
                    }
                }
                assert!(b.party[0].has_partners() && b.party[1].has_partners(), "both sides must have EXE5 party partners");

                let on_side: u8 = if swapped { 1 } else { 0 };
                let mut seats = [
                    SeatState::new(&net_c, on_side == 0, (seed as u64) * 17 + 1),
                    SeatState::new(&net_c, on_side == 1, (seed as u64) * 17 + 2),
                ];

                let mut fight_active = 0u32;
                for _ in 0..120_000u32 {
                    if b.round_end().is_some() || fight_active >= 18_000 { break; }
                    let t0 = seats[0].tick(&b, 0, &net_c, &names_c);
                    let t1 = seats[1].tick(&b, 1, &net_c, &names_c);
                    if !sim::step_ticks(&mut b, [t0, t1]) { break; }
                    seats[0].attack_log.push(&b);
                    seats[0].mem.push(&b, 0);
                    seats[1].attack_log.push(&b);
                    seats[1].mem.push(&b, 1);
                    if sim::fight_runs(&b) && !b.is_dimmed() { fight_active += 1; }
                }

                let winner: Option<u8> = match b.round_end() {
                    Some(nettai_battle::battle::RoundEnd::Over(nettai_battle::battle::BattleResult::Won)) => Some(0),
                    Some(nettai_battle::battle::RoundEnd::Over(nettai_battle::battle::BattleResult::Lost)) => Some(1),
                    Some(nettai_battle::battle::RoundEnd::NextRound { score, .. }) if score.wins > score.losses => Some(0),
                    Some(nettai_battle::battle::RoundEnd::NextRound { score, .. }) if score.losses > score.wins => Some(1),
                    _ => None,
                };
                let outcome: i8 = match winner {
                    Some(w) if w == on_side => 1,
                    Some(_) => -1,
                    None => 0,
                };
                let sw = seats[on_side as usize].switches_made;
                res.lock().unwrap().push((swapped, outcome, sw));
            });
        }
    });

    let (mut w_ab, mut l_ab, mut d_ab) = (0usize, 0usize, 0usize);
    let (mut w_ba, mut l_ba, mut d_ba) = (0usize, 0usize, 0usize);
    let mut sw_total = 0u64;
    let mut sw_games = 0usize;
    let locked = results.lock().unwrap();
    for &(swapped, out, sw) in locked.iter() {
        sw_total += sw as u64;
        if sw > 0 { sw_games += 1; }
        match (swapped, out) {
            (false, 1) => w_ab += 1,
            (false, -1) => l_ab += 1,
            (false, _) => d_ab += 1,
            (true, 1) => w_ba += 1,
            (true, -1) => l_ba += 1,
            (true, _) => d_ba += 1,
        }
    }
    let (w, l, d) = (w_ab + w_ba, l_ab + l_ba, d_ab + d_ba);
    let n = (w + l + d).max(1);
    println!(
        "EXE5_PARTY_EVAL (Party Change ON vs OFF, {} mirrored 3-Navi games): {}-{}-{} ({:.1}%, {:+.1} Elo | ab={}-{}-{} ba={}-{}-{} | switched in {}/{} games, mean {:.2}/game)",
        n, w, l, d, 100.0 * (w as f64 + 0.5 * d as f64) / n as f64, elo_diff(w, l, d),
        w_ab, l_ab, d_ab, w_ba, l_ba, d_ba, sw_games, n, sw_total as f64 / n as f64,
    );
}
}

pub fn run_party_elo(path: &str, net: Arc<Network>) {
    party_elo::run(path, net);
}
