//! Live-play AI (`driver::Ai`): runs [`crate::search`] off the
//! battle's main thread via `nettai-threads`, with async arriving weights
//! ([`PendingWeights`] / [`WaitingController`]) so practice mode waits cleanly
//! while downloadable weights arrive.

use crate::net::{Network, Scratch};
use crate::observe::{MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons};
use crate::search::{self, FightContext, FightDecision, ProtocolCache, SearchConfig};
use crate::viz::Telemetry;
use crate::observe::AttackHistory;
use crate::protocol::ButtonEffect;
use crate::sim;
use nettai_battle::battle::{fight, mode};
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{Keys, CustomScreenChoice, PlayerTick};
use nettai_battle::setup::SetScore;
use nettai_battle::{Battle, Content};
use nettai_content_api::PanelPos;
use nettai_frontend::driver::Ai;
use nettai_netplay::rng::SplitMix64;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const WORKER_LEAD: u32 = 2;
const INPUT_RING: usize = 64;

/// Difficulty levels for the AI (matching Practice mode's Easy / Normal / Hard).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Difficulty {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Difficulty {
    pub const ALL: [Difficulty; 3] = [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard];

    pub fn name(self) -> &'static str {
        match self {
            Difficulty::Easy => "easy",
            Difficulty::Normal => "normal",
            Difficulty::Hard => "hard",
        }
    }
}

/// Async arriving weights handle (shared across practice sessions).
#[derive(Clone, Default)]
pub struct PendingWeights(Arc<OnceLock<Result<Arc<Network>, String>>>);

impl PendingWeights {
    pub fn arrived(net: Result<Arc<Network>, String>) -> PendingWeights {
        let a = PendingWeights::default();
        a.arrive(net);
        a
    }

    pub fn arrive(&self, net: Result<Arc<Network>, String>) {
        let _ = self.0.set(net);
    }

    pub fn get(&self) -> Option<&Result<Arc<Network>, String>> {
        self.0.get()
    }
}

// ---- Background worker thread (desktop + Wasm + mobile via nettai-threads) ----

struct Worker {
    shared: Arc<Shared>,
    asked: u64,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    answer: Mutex<Option<Answer>>,
    done: Condvar,
    screen_answer: Mutex<Option<ScreenAnswer>>,
    screen_done: Condvar,
}

type Answer = (u64, Result<FightDecision, String>);
type ScreenAnswer = (u64, Result<ScreenOutcome, String>);

#[derive(Clone)]
struct ScreenOutcome {
    choice: Option<CustomScreenChoice>,
    switch_to: Option<u8>,
    button_effects: [ButtonEffect; SLOTS],
}

struct ScreenJob {
    snap: Battle,
    side: u8,
    extra: ObservationExtras,
    probe_buttons: bool,
    knobs: SearchConfig,
    luck: u64,
    telemetry: Option<Telemetry>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
}

enum Job {
    Load(Arc<Content>),
    Decide(u64, Box<FightContext>),
    DecideScreen(u64, Box<ScreenJob>),
}

impl Worker {
    fn start(net: Arc<Network>) -> Result<Worker, String> {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        nettai_threads::spawn("nettai-ai", move || work(&s, net))
            .map_err(|e| format!("failed to spawn AI worker thread: {e}"))?;
        Ok(Worker { shared, asked: 0 })
    }

    fn push(&self, job: Job) {
        nettai_threads::lock(&self.shared.queue).unwrap_or_else(|p| p.into_inner()).jobs.push_back(job);
        self.shared.wake.notify_one();
    }

    fn load(&self, content: Arc<Content>) {
        self.push(Job::Load(content));
    }

    fn ask(&mut self, ctx: FightContext) -> u64 {
        self.asked += 1;
        let id = self.asked;
        self.push(Job::Decide(id, Box::new(ctx)));
        id
    }

    fn ask_screen(&mut self, job: ScreenJob) -> u64 {
        self.asked += 1;
        let id = self.asked;
        self.push(Job::DecideScreen(id, Box::new(job)));
        id
    }

    fn poll_screen_timeout(&self, id: u64, timeout: std::time::Duration) -> Option<Result<ScreenOutcome, String>> {
        let mut ans = nettai_threads::lock(&self.shared.screen_answer).unwrap_or_else(|p| p.into_inner());
        let ready = |a: &Option<ScreenAnswer>| matches!(a, Some((got, _)) if *got == id) || matches!(a, Some((_, Err(_))));
        if ready(&ans) {
            return ans.take().map(|(_, r)| r);
        }
        if timeout.is_zero() {
            return None;
        }
        let (mut guard, _) = self.shared.screen_done.wait_timeout(ans, timeout).unwrap_or_else(|p| p.into_inner());
        if ready(&guard) {
            guard.take().map(|(_, r)| r)
        } else {
            None
        }
    }

    fn wait_timeout(&self, id: u64, timeout: std::time::Duration) -> Option<Result<FightDecision, String>> {
        let answer = nettai_threads::lock(&self.shared.answer).unwrap_or_else(|p| p.into_inner());
        let check = |ans: &Option<Answer>| match ans {
            Some((got, res)) if *got == id => Some(res.clone()),
            Some((_, Err(why))) => Some(Err(why.clone())),
            _ => None,
        };
        if let Some(res) = check(&answer) {
            return Some(res);
        }
        let (guard, _) = self.shared.done.wait_timeout(answer, timeout).unwrap_or_else(|p| p.into_inner());
        check(&guard)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let mut q = nettai_threads::lock(&self.shared.queue).unwrap_or_else(|p| p.into_inner());
        q.closed = true;
        q.jobs.clear();
        drop(q);
        self.shared.wake.notify_one();
    }
}

enum WorkReply {
    None,
    Fight(u64, FightDecision),
    Screen(u64, ScreenOutcome),
}

fn work(s: &Shared, net: Arc<Network>) {
    let mut names: Option<(u64, Names)> = None;
    let mut obs = Observation::new();
    let mut scratch = net.scratch();
    loop {
        let job = {
            let mut q = s.queue.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if q.closed {
                    return;
                }
                if let Some(job) = q.jobs.pop_front() {
                    break job;
                }
                q = s.wake.wait(q).unwrap_or_else(|p| p.into_inner());
            }
        };
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
            Job::Load(content) => {
                let h = content.hash().0;
                if names.as_ref().is_none_or(|(ch, _)| *ch != h) {
                    names = Some((h, Names::of(&content)));
                }
                nettai_battle::behavior::Behaviors::for_content(&content).map(|_| WorkReply::None).map_err(|e| e.to_string())
            }
            Job::Decide(id, ctx) => {
                let h = ctx.snap.content.hash().0;
                if names.as_ref().is_none_or(|(ch, _)| *ch != h) {
                    names = Some((h, Names::of(&ctx.snap.content)));
                }
                let n = &names.as_ref().unwrap().1;
                Ok(WorkReply::Fight(id, search::decide_fight(*ctx, n, &net, &mut obs, &mut scratch)))
            }
            Job::DecideScreen(id, mut sj) => {
                let h = sj.snap.content.hash().0;
                if names.as_ref().is_none_or(|(ch, _)| *ch != h) {
                    names = Some((h, Names::of(&sj.snap.content)));
                }
                if sj.probe_buttons {
                    sj.extra.button_effects = probe_custom_screen_buttons(&sj.snap, sj.side);
                }
                sj.extra.parallel_custom_screen_sim = true;
                let n = &names.as_ref().unwrap().1;
                let dec = search::decide_custom_screen_with_telemetry(
                    &sj.snap,
                    sj.side,
                    &sj.extra,
                    &sj.knobs,
                    sj.knobs.temperature,
                    sj.luck,
                    n,
                    &net,
                    &mut obs,
                    &mut scratch,
                    sj.telemetry.as_ref(),
                );
                let (choice, switch_to) = match dec {
                    Some(d) if d.switch_to.is_some() => (None, d.switch_to),
                    Some(d) => (Some(d.choice), None),
                    None => (None, None),
                };
                Ok(WorkReply::Screen(
                    id,
                    ScreenOutcome { choice, switch_to, button_effects: sj.extra.button_effects },
                ))
            }
        }));
        match done {
            Ok(Ok(WorkReply::None)) => continue,
            Ok(Ok(WorkReply::Fight(id, dec))) => {
                *s.answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((id, Ok(dec)));
                s.done.notify_all();
            }
            Ok(Ok(WorkReply::Screen(id, out))) => {
                *s.screen_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((id, Ok(out)));
                s.screen_done.notify_all();
            }
            Ok(Err(why)) => {
                let msg = format!("AI worker failed: {why}");
                *s.answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((0, Err(msg.clone())));
                *s.screen_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((0, Err(msg)));
                s.done.notify_all();
                s.screen_done.notify_all();
                return;
            }
            Err(_) => {
                let msg = "AI worker panicked".to_string();
                *s.answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((0, Err(msg.clone())));
                *s.screen_answer.lock().unwrap_or_else(|p| p.into_inner()) = Some((0, Err(msg)));
                s.done.notify_all();
                s.screen_done.notify_all();
                return;
            }
        }
    }
}

struct Pending {
    at: u32,
    job_id: u64,
}

struct RoundState {
    key: (u64, SetScore),
    names: Option<Names>,
    t: u32,
    fight_ticks: u32,
    attack_log: AttackHistory,
    memory: MatchMemory,
    ring: search::FightHistory,
    my_inputs: [Keys; INPUT_RING],
    held_first: Keys,
    held_after: Keys,
    held_first_ticks: u8,
    decision_age: u32,
    cmd_queue: Vec<(Keys, u8)>,
    cmd_dimmed_only: bool,
    pending_switch: Option<u8>,
    pending_mic: u8,
    enemy_last_panel: Option<PanelPos>,
    enemy_stationary_ticks: u32,
    own_last_panel: Option<PanelPos>,
    own_stationary_ticks: u32,
    protocol_cache: ProtocolCache,
    in_screen: bool,
    switched_this_screen: bool,
    screen_decisions: u16,
    refused_slots: u16,
    refused_forms: u8,
    button_effects: [ButtonEffect; SLOTS],
    buttons_probed: bool,
    last_screen_sent: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16, Option<u8>)>,
    pending_screen: Option<(u64, u8, Option<nettai_content_api::FormHandle>, bool, u16, Option<u8>)>,
    opener_at: Option<u32>,
}

/// Live-play AI player.
pub struct AiController {
    net: Arc<Network>,
    knobs: SearchConfig,
    seed: u64,
    open_custom: bool,
    parallel_custom_screen_sim: bool,
    rng: SplitMix64,
    round: Option<RoundState>,
    worker: Option<Worker>,
    pending: Option<Pending>,
    obs: Observation,
    scratch: Scratch,
    error: Option<String>,
    telemetry: Option<Telemetry>,
}

impl AiController {
    pub fn of(net: Arc<Network>, level: Difficulty, seed: u64) -> Result<AiController, String> {
        let knobs = SearchConfig::from_network(&net, level.name())?;
        let worker = Worker::start(net.clone()).ok();
        let scratch = net.scratch();
        Ok(AiController {
            net,
            knobs,
            seed,
            open_custom: true,
            parallel_custom_screen_sim: true,
            rng: SplitMix64::new(seed ^ 0x4B7B_21DA),
            round: None,
            worker,
            pending: None,
            obs: Observation::new(),
            scratch,
            error: None,
            telemetry: None,
        })
    }

    pub fn inline(net: Arc<Network>, level: Difficulty, seed: u64) -> Result<AiController, String> {
        let knobs = SearchConfig::from_network(&net, level.name())?;
        let scratch = net.scratch();
        Ok(AiController {
            net,
            knobs,
            seed,
            open_custom: true,
            parallel_custom_screen_sim: false,
            rng: SplitMix64::new(seed ^ 0x4B7B_21DA),
            round: None,
            worker: None,
            pending: None,
            obs: Observation::new(),
            scratch,
            error: None,
            telemetry: None,
        })
    }

    pub fn with_open_custom(mut self, open: bool) -> AiController {
        self.open_custom = open;
        self
    }

    pub fn with_knobs(mut self, knobs: SearchConfig) -> AiController {
        self.knobs = knobs;
        self
    }

    pub fn with_telemetry(mut self, telemetry: Telemetry) -> AiController {
        self.telemetry = Some(telemetry);
        self
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn start_round(&mut self, b: &Battle, key: (u64, SetScore)) -> RoundState {
        self.pending = None;
        let names = if let Some(w) = &self.worker {
            // Warm chip profiles and Luau behaviors strictly off the main thread!
            w.load(b.content.clone());
            None
        } else {
            Some(Names::of(&b.content))
        };
        RoundState {
            key,
            names,
            t: 0,
            fight_ticks: 0,
            attack_log: AttackHistory::default(),
            memory: MatchMemory::default(),
            ring: search::FightHistory::new(self.knobs.delay, self.knobs.k),
            my_inputs: [Keys::empty(); INPUT_RING],
            held_first: Keys::empty(),
            held_after: Keys::empty(),
            held_first_ticks: 0,
            decision_age: 0,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pending_switch: None,
            pending_mic: 0,
            enemy_last_panel: None,
            enemy_stationary_ticks: 0,
            own_last_panel: None,
            own_stationary_ticks: 0,
            protocol_cache: ProtocolCache::default(),
            in_screen: false,
            switched_this_screen: false,
            screen_decisions: 0,
            refused_slots: 0,
            refused_forms: 0,
            button_effects: [ButtonEffect::None; SLOTS],
            buttons_probed: false,
            last_screen_sent: None,
            pending_screen: None,
            opener_at: None,
        }
    }

    fn clear_fight(r: &mut RoundState) {
        r.ring.clear();
        r.my_inputs = [Keys::empty(); INPUT_RING];
        r.fight_ticks = 0;
        r.held_first = Keys::empty();
        r.held_after = Keys::empty();
        r.held_first_ticks = 0;
        r.decision_age = 0;
        r.cmd_queue.clear();
        r.cmd_dimmed_only = false;
        r.pending_switch = None;
        r.pending_mic = 0;
        r.opener_at = None;
        r.enemy_last_panel = None;
        r.enemy_stationary_ticks = 0;
        r.own_last_panel = None;
        r.own_stationary_ticks = 0;
        r.memory.clear_turn_temporal();
    }

    fn ensure_round(&mut self, b: &Battle) -> RoundState {
        let key = (b.content.hash().0, b.setup.score);
        if self.round.as_ref().is_none_or(|r| r.key != key) {
            self.start_round(b, key)
        } else {
            self.round.take().unwrap()
        }
    }

    fn step_screen_tick(&mut self, b: &Battle, side: u8, r: &mut RoundState) -> PlayerTick {
        if r.t > 0 {
            r.attack_log.push(b);
        }
        if !r.in_screen {
            Self::clear_fight(r);
            self.pending = None;
            r.in_screen = true;
            r.switched_this_screen = false;
            r.screen_decisions = 0;
            r.refused_slots = 0;
            r.refused_forms = 0;
            r.button_effects = [ButtonEffect::None; SLOTS];
            r.buttons_probed = false;
            r.last_screen_sent = None;
            r.pending_screen = None;
        }
        let s = &b.custom.sides[side as usize];
        let Some(screen) = s.screen.as_ref().filter(|_| s.in_custom) else {
            return PlayerTick::default();
        };
        if screen.phase != Phase::Choosing {
            r.last_screen_sent = None;
            r.pending_screen = None;
            return PlayerTick::default();
        }

        let cur_att = screen
            .slots
            .iter()
            .enumerate()
            .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });

        // Non-blocking worker path: custom screen search & chip profiling never stall the UI/game thread!
        if let Some((job_id, sel0, form0, trade0, att0, mem0)) = r.pending_screen {
            if screen.selected != sel0
                || screen.form != form0
                || screen.trade.is_some() != trade0
                || cur_att != att0
                || screen.member != mem0
            {
                // Screen changed while worker was computing; discard stale request and re-evaluate.
                r.pending_screen = None;
            } else if let Some(w) = &self.worker {
                match w.poll_screen_timeout(job_id, std::time::Duration::from_millis(2)) {
                    Some(Ok(out)) => {
                        r.pending_screen = None;
                        r.button_effects = out.button_effects;
                        r.buttons_probed = true;
                        if let Some(m) = out.switch_to {
                            r.switched_this_screen = true;
                            r.buttons_probed = false;
                            r.last_screen_sent = None;
                            return PlayerTick { switch_to: Some(m), ..PlayerTick::default() };
                        }
                        let Some(choice) = out.choice else {
                            return PlayerTick::default();
                        };
                        r.screen_decisions = r.screen_decisions.saturating_add(1);
                        r.last_screen_sent = Some((choice, screen.selected, screen.form, screen.trade.is_some(), cur_att, screen.member));
                        return PlayerTick::default().with_choice(Some(choice));
                    }
                    Some(Err(why)) => {
                        r.pending_screen = None;
                        self.error = Some(why);
                        self.worker = None;
                        return PlayerTick::default();
                    }
                    None => return PlayerTick::default(),
                }
            } else {
                r.pending_screen = None;
            }
        }

        if let Some((prev, sel0, form0, trade0, att0, mem0)) = r.last_screen_sent.take()
            && screen.selected == sel0
            && screen.form == form0
            && screen.trade.is_some() == trade0
            && cur_att == att0
            && screen.member == mem0
        {
            match prev {
                CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => r.refused_slots |= 1 << sl,
                CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => r.refused_forms |= 1 << k,
                _ => {}
            }
        } else {
            // Re-probe buttons whenever the screen changed (e.g. FormOffer button lit up or party member switched).
            r.buttons_probed = false;
        }

        let only_ok = r.screen_decisions >= SearchConfig::screen_decisions_of(&self.net);
        let extra = ObservationExtras {
            delay: self.knobs.delay,
            log: r.attack_log,
            refused_slots: r.refused_slots,
            refused_forms: r.refused_forms,
            screen_decisions: r.screen_decisions,
            only_ok,
            button_effects: r.button_effects,
            enemy_stationary_ticks: r.enemy_stationary_ticks,
            own_stationary_ticks: r.own_stationary_ticks,
            memory: r.memory,
            parallel_custom_screen_sim: true,
            switched_this_screen: r.switched_this_screen,
        };

        if let Some(w) = &mut self.worker {
            let job_id = w.ask_screen(ScreenJob {
                snap: b.clone(),
                side,
                extra,
                probe_buttons: !r.buttons_probed,
                knobs: self.knobs.clone(),
                luck: self.rng.next_u64(),
                telemetry: self.telemetry.clone(),
            });
            r.pending_screen = Some((job_id, screen.selected, screen.form, screen.trade.is_some(), cur_att, screen.member));
            return PlayerTick::default();
        }

        if !r.buttons_probed {
            r.button_effects = probe_custom_screen_buttons(b, side);
            r.buttons_probed = true;
        }
        let mut extra = extra;
        extra.button_effects = r.button_effects;
        extra.parallel_custom_screen_sim = self.parallel_custom_screen_sim;
        let names = r.names.get_or_insert_with(|| Names::of(&b.content));
        let Some(dec) = search::decide_custom_screen_with_telemetry(
            b,
            side,
            &extra,
            &self.knobs,
            self.knobs.temperature,
            self.rng.next_u64(),
            names,
            &self.net,
            &mut self.obs,
            &mut self.scratch,
            self.telemetry.as_ref(),
        ) else {
            return PlayerTick::default();
        };
        if let Some(m) = dec.switch_to {
            r.switched_this_screen = true;
            r.buttons_probed = false;
            r.last_screen_sent = None;
            return PlayerTick { switch_to: Some(m), ..PlayerTick::default() };
        }
        r.screen_decisions = r.screen_decisions.saturating_add(1);
        r.last_screen_sent = Some((dec.choice, screen.selected, screen.form, screen.trade.is_some(), cur_att, screen.member));
        PlayerTick::default().with_choice(Some(dec.choice))
    }

    fn step_fight_tick(&mut self, b: &Battle, side: u8, r: &mut RoundState) -> PlayerTick {
        if r.t > 0 {
            r.attack_log.push(b);
            r.memory.push(b, side);
        }
        let custom = b.round.mode == mode::CUSTOM;
        if custom && !r.in_screen {
            Self::clear_fight(r);
            self.pending = None;
        }
        r.in_screen = custom;
        let ft = r.fight_ticks;
        let k = self.knobs.k;
        let d = self.knobs.delay as u32;
        let lead = if self.worker.is_some() { WORKER_LEAD.min(k.saturating_sub(1)).min(d) } else { 0 };
        if b.round.mode == mode::FIGHTING && b.fight.state == fight::START_BANNER {
            r.ring.banner(b, side, &self.rng, r.attack_log, r.memory);
            // The regular worker loop asks for ft + lead, so tick zero must
            // be requested during the banner. Never send a button early.
            if lead > 0 && ft == 0 && self.pending.is_none() {
                r.ring.prime_opening(lead);
                if let Some(ctx) = self.build_ctx(side, r, 0, 0, 0)
                    && let Some(worker) = &mut self.worker
                {
                    self.pending = Some(Pending { at: 0, job_id: worker.ask(ctx) });
                }
            }
            return PlayerTick::default();
        }
        if custom || !sim::fight_runs(b) || b.player(side).is_none() {
            self.pending = None;
            return PlayerTick::default();
        }

        if let Some(p) = self.pending.take_if(|p| p.at <= ft) {
            if let Some(w) = &self.worker {
                match w.wait_timeout(p.job_id, std::time::Duration::from_millis(6)) {
                    Some(Ok(dec)) => apply_decision(r, dec),
                    Some(Err(why)) => {
                        self.error = Some(why);
                        self.worker = None;
                    }
                    None => self.pending = Some(p),
                }
            }
        }

        r.ring.record(ft, b, r.attack_log, r.memory);

        if !r.cmd_queue.is_empty() {
            let flinched = sim::navi_ref(b, side)
                .and_then(|nr| b.objects.get(nr).actor)
                .is_some_and(|a| b.actors.get(a).navi_action == nettai_battle::kinds::player::NaviAction::Flinch);
            if (r.cmd_dimmed_only && !b.is_dimmed()) || (!r.cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                r.cmd_queue.clear();
            }
        }

        let due = ft + lead;
        if r.cmd_queue.is_empty() && due.is_multiple_of(k) && (lead == 0 || self.pending.is_none())
            && let Some(ctx) = self.build_ctx(side, r, ft, due, lead)
        {
            if lead > 0 {
                if let Some(w) = &mut self.worker {
                    let job_id = w.ask(ctx);
                    self.pending = Some(Pending { at: due, job_id });
                }
            } else {
                let names = r.names.get_or_insert_with(|| Names::of(&b.content));
                let dec = search::decide_fight(ctx, names, &self.net, &mut self.obs, &mut self.scratch);
                apply_decision(r, dec);
            }
        }

        let mut out = if !r.cmd_queue.is_empty() {
            let keys = r.cmd_queue[0].0;
            if r.cmd_queue[0].1 <= 1 {
                r.cmd_queue.remove(0);
            } else {
                r.cmd_queue[0].1 -= 1;
            }
            keys
        } else if r.decision_age < r.held_first_ticks as u32 {
            r.held_first
        } else {
            r.held_after
        };

        if self.open_custom && sim::may_open(b) {
            let rem = b.hands[side as usize].remaining();
            if rem == 0 && r.opener_at.is_some_and(|at| at > ft + 40) {
                r.opener_at = None;
            }
            let at = *r.opener_at.get_or_insert_with(|| ft + crate::search::opener_wait_for(self.rng.next_u64(), rem));
            if sim::presses_l(ft, at) {
                out.insert(Keys::L);
            }
        } else {
            r.opener_at = None;
        }

        if !b.is_dimmed() {
            let op = sim::navi_panel(b, side);
            match (op, r.own_last_panel) {
                (Some(cur), Some(prev)) if cur == prev => r.own_stationary_ticks = r.own_stationary_ticks.saturating_add(1),
                (Some(cur), _) => {
                    r.own_last_panel = Some(cur);
                    r.own_stationary_ticks = 0;
                }
                (None, _) => {}
            }
        }
        let switch_to = r.pending_switch.take();
        let mic = std::mem::take(&mut r.pending_mic);
        r.my_inputs[(ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
        r.decision_age = r.decision_age.saturating_add(1);
        r.fight_ticks = r.fight_ticks.wrapping_add(1);
        PlayerTick { held: out, switch_to, mic, choice: None }
    }

    fn build_ctx(&mut self, side: u8, r: &mut RoundState, ft: u32, due: u32, lead: u32) -> Option<FightContext> {
        let k = self.knobs.k;
        let (snap_tick, snap, attack_log, memory) = r.ring.take(due)?;
        // Fair delayed enemy movement tracking.
        let ep = if snap.sees(side, side ^ 1) { sim::enemy_seen_panel(&snap, side) } else { None };
        match (ep, r.enemy_last_panel) {
            (Some(cur), Some(prev)) if cur == prev => r.enemy_stationary_ticks = r.enemy_stationary_ticks.saturating_add(k),
            (Some(cur), _) => {
                r.enemy_last_panel = Some(cur);
                r.enemy_stationary_ticks = 0;
            }
            (None, _) => r.enemy_stationary_ticks = r.enemy_stationary_ticks.saturating_add(k),
        }

        let mut past_inputs = Vec::with_capacity(due.saturating_sub(snap_tick) as usize);
        for t in snap_tick..ft {
            past_inputs.push(r.my_inputs[(t as usize) % INPUT_RING]);
        }
        for step in 0..lead {
            let age = r.decision_age + step;
            past_inputs.push(if age < r.held_first_ticks as u32 { r.held_first } else { r.held_after });
        }

        Some(FightContext {
            snap,
            side,
            past_inputs,
            luck: self.rng.next_u64(),
            knobs: self.knobs.clone(),
            attack_log,
            enemy_stationary_ticks: r.enemy_stationary_ticks,
            own_stationary_ticks: r.own_stationary_ticks,
            memory,
            protocol_cache: r.protocol_cache.clone(),
            search_temp: self.knobs.temperature,
            telemetry: self.telemetry.clone(),
        })
    }
}

fn apply_decision(r: &mut RoundState, dec: FightDecision) {
    r.held_first = dec.first;
    r.held_after = dec.after;
    r.held_first_ticks = dec.first_ticks;
    r.decision_age = 0;
    if !dec.cmd_queue.is_empty() {
        r.cmd_queue = dec.cmd_queue;
        r.cmd_dimmed_only = dec.cmd_dimmed_only;
    }
    r.pending_switch = dec.switch_to;
    r.pending_mic = dec.mic;
    r.protocol_cache = dec.protocol_cache;
}

impl Ai for AiController {
    fn fight(&mut self, b: &Battle, side: u8, theirs: Keys) -> Keys {
        self.fight_tick(b, side, theirs).held
    }

    fn custom_screen(&mut self, b: &Battle, side: u8) -> Option<CustomScreenChoice> {
        self.custom_screen_tick(b, side).choice
    }

    fn fight_tick(&mut self, b: &Battle, side: u8, _theirs: Keys) -> PlayerTick {
        let mut r = self.ensure_round(b);
        let tick = self.step_fight_tick(b, side, &mut r);
        r.t = r.t.wrapping_add(1);
        self.round = Some(r);
        tick
    }

    fn custom_screen_tick(&mut self, b: &Battle, side: u8) -> PlayerTick {
        let mut r = self.ensure_round(b);
        let tick = self.step_screen_tick(b, side, &mut r);
        r.t = r.t.wrapping_add(1);
        self.round = Some(r);
        tick
    }

    fn reset(&mut self) {
        self.round = None;
        self.pending = None;
        self.rng = SplitMix64::new(self.seed ^ 0x4B7B_21DA);
    }
}

/// Shared error reporter for [`WaitingController`] so the host app can log download/load failures.
#[derive(Clone, Default)]
pub struct AiFailure(Arc<Mutex<Option<String>>>);

impl AiFailure {
    pub fn why(&self) -> Option<String> {
        nettai_threads::lock(&self.0).unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set(&self, msg: String) {
        let mut g = nettai_threads::lock(&self.0).unwrap_or_else(|p| p.into_inner());
        if g.is_none() {
            *g = Some(msg);
        }
    }
}

/// Wrapper plugged into `LivePlayer` while downloadable weights are arriving.
/// Stands still and waits on the custom screen until weights finish loading,
/// then seamlessly hands off to [`AiController`].
pub struct WaitingController {
    arriving: PendingWeights,
    level: Difficulty,
    seed: u64,
    open_custom: bool,
    live: Option<AiController>,
    error: Option<String>,
    stopped: AiFailure,
}

impl WaitingController {
    pub fn new(arriving: PendingWeights, level: Difficulty, seed: u64) -> WaitingController {
        WaitingController {
            arriving,
            level,
            seed,
            open_custom: true,
            live: None,
            error: None,
            stopped: AiFailure::default(),
        }
    }

    pub fn with_open_custom(mut self, open: bool) -> WaitingController {
        self.open_custom = open;
        self
    }

    pub fn stopped(&self) -> AiFailure {
        self.stopped.clone()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().or_else(|| self.live.as_ref().and_then(|ai| ai.error()))
    }

    fn ready(&mut self) -> Option<&mut AiController> {
        if self.live.is_none() && self.error.is_none() {
            if let Some(res) = self.arriving.get() {
                match res {
                    Ok(net) => match AiController::of(net.clone(), self.level, self.seed) {
                        Ok(ai) => self.live = Some(ai.with_open_custom(self.open_custom)),
                        Err(e) => {
                            self.stopped.set(e.clone());
                            self.error = Some(e);
                        }
                    },
                    Err(e) => {
                        self.stopped.set(e.clone());
                        self.error = Some(e.clone());
                    }
                }
            }
        }
        if let Some(ai) = &self.live
            && let Some(e) = ai.error()
        {
            self.stopped.set(e.to_string());
            return None;
        }
        self.live.as_mut()
    }
}

impl Ai for WaitingController {
    fn fight(&mut self, b: &Battle, side: u8, theirs: Keys) -> Keys {
        match self.ready() {
            Some(ai) => ai.fight(b, side, theirs),
            None => Keys::empty(),
        }
    }

    fn custom_screen(&mut self, b: &Battle, side: u8) -> Option<CustomScreenChoice> {
        match self.ready() {
            Some(ai) => ai.custom_screen(b, side),
            None => None,
        }
    }

    fn fight_tick(&mut self, b: &Battle, side: u8, theirs: Keys) -> PlayerTick {
        match self.ready() {
            Some(ai) => ai.fight_tick(b, side, theirs),
            None => PlayerTick::default(),
        }
    }

    fn custom_screen_tick(&mut self, b: &Battle, side: u8) -> PlayerTick {
        match self.ready() {
            Some(ai) => ai.custom_screen_tick(b, side),
            None => PlayerTick::default(),
        }
    }

    fn reset(&mut self) {
        if let Some(ai) = &mut self.live {
            ai.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires NETTAI_CONTENT and NETTAI_AI_WEIGHTS"]
    fn worker_prepares_the_same_opening_as_inline_play() {
        let path = std::env::var("NETTAI_AI_WEIGHTS").unwrap();
        let net = Arc::new(Network::from_safetensors(&std::fs::read(path).unwrap()).unwrap());
        for (game, content) in [
            ("exe6", nettai_match::testing::exe6_content()),
            ("exe5", nettai_match::testing::exe5_content()),
            ("exe4", nettai_match::testing::exe4_content()),
        ] {
            let m = nettai_match::pick::live(&content, game, 11, None).unwrap();
            let mut b = nettai_match::Set::of(&content, &m, 11).start();
            let mut live = AiController::of(net.clone(), Difficulty::Hard, 17).unwrap();
            let mut inline = AiController::inline(net.clone(), Difficulty::Hard, 17).unwrap();
            let ok = nettai_battle::PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            let mut seen = 0;
            for _ in 0..1200 {
                if sim::fight_runs(&b) {
                    break;
                }
                if b.round.mode == mode::FIGHTING && b.fight.state == fight::START_BANNER {
                    seen += 1;
                }
                assert_eq!(live.fight(&b, 0, Keys::empty()), Keys::empty());
                assert_eq!(inline.fight(&b, 0, Keys::empty()), Keys::empty());
                if seen < live.knobs.delay as u32 {
                    assert!(live.pending.is_none());
                }
                assert!(sim::step_ticks(&mut b, [ok, ok]));
            }
            assert!(sim::fight_runs(&b));
            let pending = live.pending.as_ref().expect("opening requested before the fight starts");
            assert_eq!(pending.at, 0);
            let worker = live.worker.as_ref().unwrap();
            assert_eq!(worker.asked, 1);
            // Simulated ticks run faster than real time. Let the worker finish
            // before comparing the first input and subsequent held buttons.
            worker.wait_timeout(pending.job_id, std::time::Duration::from_secs(10)).unwrap().unwrap();
            assert_eq!(live.fight(&b, 0, Keys::empty()), inline.fight(&b, 0, Keys::empty()), "{game}");
            assert!(live.pending.is_none());
            let (r, s) = (live.round.as_ref().unwrap(), inline.round.as_ref().unwrap());
            assert_eq!(r.held_after, s.held_after);
            assert_eq!(r.held_first_ticks, s.held_first_ticks);
            assert_eq!(r.cmd_queue, s.cmd_queue);
        }
    }

    #[test]
    #[ignore = "requires NETTAI_CONTENT and NETTAI_AI_WEIGHTS"]
    fn exe5_uses_critical_mic_shout_and_party_switch() {
        let path = std::env::var("NETTAI_AI_WEIGHTS").unwrap();
        let net = Arc::new(Network::from_safetensors(&std::fs::read(path).unwrap()).unwrap());
        let content = nettai_match::testing::exe5_content();
        let folder_chips = [
            "cannon A", "cannon A", "cannon B", "cannon B", "air_shot *", "air_shot *", "air_shot *",
            "vulcan_1 D", "vulcan_1 D", "vulcan_1 D", "mini_bomb B", "mini_bomb B", "mini_bomb L", "mini_bomb L",
            "sword S", "sword S", "sword S", "sword S", "wide_sword S", "wide_sword S", "buster_up *",
            "crack_out *", "crack_out *", "recovery_10 A", "recovery_10 A", "recovery_10 L", "recovery_10 L",
            "area_grab S", "attack_10 *", "attack_10 *",
        ];
        let folder: Vec<String> = folder_chips
            .iter()
            .map(|c| {
                let (name, code) = c.rsplit_once(' ').unwrap();
                format!("{{ chip = \"{name}\", code = \"{code}\" }}")
            })
            .collect();
        let stage = content.defs.stage(nettai_match::link_battle_stages(&content, "exe5")[0]).key.split('/').last().unwrap().to_string();
        let text = format!(
            "game = \"exe5\"\n\n[[round]]\nstage = \"{stage}\"\n\n[left]\nnavi = \"megaman\"\nfolder = [{f}]\nparty = [{{ navi = \"protoman\" }}]\n\n[right]\nnavi = \"megaman\"\nfolder = [{f}]\n",
            f = folder.join(", "),
        );
        let m = nettai_match::parse(&content, &text).unwrap_or_else(|p| panic!("{p:?}"));

        // 1) Critical microphone shout in-battle at <= 25% HP:
        {
            let mut b = nettai_match::Set::of(&content, &m, 42).start();
            let mut ai = AiController::inline(net.clone(), Difficulty::Hard, 101).unwrap();
            let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            for _ in 0..1200 {
                if sim::fight_runs(&b) {
                    break;
                }
                assert!(sim::step_ticks(&mut b, [ok, ok]));
            }
            assert!(sim::fight_runs(&b));
            assert!(b.party[0].has_partners(), "EXE5 party should have ProtoMan partner");
            assert!(b.consoles[0].mic, "EXE5 battle starts with mic shout available");
            // Drop side 0 to <= 25% HP and worried mood so the critical shout gate opens.
            let nr = b.player(0).unwrap();
            let low_hp = (b.objects.get(nr).max_hp / 5).max(1);
            b.objects.get_mut(nr).hp = low_hp;
            b.stats[0].mood = 0x30;
            let mut shouted = false;
            for _ in 0..80 {
                let tick = ai.fight_tick(&b, 0, Keys::empty());
                if tick.mic == PlayerTick::LOUDEST {
                    shouted = true;
                }
                assert!(sim::step_ticks(&mut b, [tick, PlayerTick::default()]));
                if !b.consoles[0].mic {
                    break;
                }
            }
            assert!(shouted, "AI should trigger PlayerTick::LOUDEST mic shout at low HP in EXE5");
            assert!(!b.consoles[0].mic, "EXE5 shout rule should have accepted and consumed the mic shout");
        }

        // 2) In-battle party switch at low HP (once mic shout is already spent):
        {
            let mut b = nettai_match::Set::of(&content, &m, 43).start();
            let mut ai = AiController::inline(net.clone(), Difficulty::Hard, 102).unwrap();
            let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            for _ in 0..1200 {
                if sim::fight_runs(&b) {
                    break;
                }
                assert!(sim::step_ticks(&mut b, [ok, ok]));
            }
            assert!(sim::fight_runs(&b));
            b.consoles[0].mic = false;
            let nr = b.player(0).unwrap();
            let low_hp = (b.objects.get(nr).max_hp / 5).max(1);
            b.objects.get_mut(nr).hp = low_hp;
            let mut switched_req = false;
            for _ in 0..80 {
                let tick = ai.fight_tick(&b, 0, Keys::empty());
                if tick.switch_to == Some(1) {
                    switched_req = true;
                }
                assert!(sim::step_ticks(&mut b, [tick, PlayerTick::default()]));
                if b.party[0].active == 1 {
                    break;
                }
            }
            assert!(switched_req, "AI should request in-battle party switch to healthy partner at low HP");
            assert_eq!(b.party[0].active, 1, "ProtoMan should have switched onto the field");
        }

        // 3) Custom screen party switch at low HP (opening turn 2 screen):
        {
            let mut b = nettai_match::Set::of(&content, &m, 44).start();
            let mut ai = AiController::inline(net.clone(), Difficulty::Hard, 103).unwrap();
            let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            for _ in 0..1200 {
                if sim::fight_runs(&b) {
                    break;
                }
                assert!(sim::step_ticks(&mut b, [ok, ok]));
            }
            // Drop HP low and open the Turn 2 custom screen.
            let nr = b.player(0).unwrap();
            let low_hp = (b.objects.get(nr).max_hp / 5).max(1);
            b.objects.get_mut(nr).hp = low_hp;
            b.gauge.value = nettai_battle::hud::CustomGauge::FULL;
            for t in 0..80u32 {
                if b.round.mode == mode::CUSTOM {
                    break;
                }
                let k = if t % 2 == 0 { Keys::L } else { Keys::empty() };
                assert!(sim::step_ticks(&mut b, [PlayerTick::buttons(k), PlayerTick::default()]));
            }
            assert_eq!(b.round.mode, mode::CUSTOM);
            let mut scr_switched = false;
            for _ in 0..240 {
                if b.round.mode != mode::CUSTOM {
                    break;
                }
                let tick = ai.custom_screen_tick(&b, 0);
                if tick.switch_to == Some(1) {
                    scr_switched = true;
                }
                assert!(sim::step_ticks(&mut b, [tick, ok]));
            }
            assert!(scr_switched, "AI should request custom-screen party switch to healthy partner at low HP");
            for _ in 0..80 {
                if b.party[0].active == 1 {
                    break;
                }
                assert!(sim::step_ticks(&mut b, [PlayerTick::default(), PlayerTick::default()]));
            }
            assert_eq!(b.party[0].active, 1, "Custom screen switch should tag ProtoMan in for the next turn");
        }
    }
}
