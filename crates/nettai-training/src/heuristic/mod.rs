//! Headless heuristic AI benchmark opponent (`Heuristic Easy / Normal / Hard`).
//!
//! Kept strictly inside `nettai-training` for evaluation benchmarking and
//! Stage 0 bootstrap experiments; never compiled into `nettai-ai` or the
//! `nettai` app binary.

mod fight;
mod screen;

use self::fight::{AttackLog, FightContext, FightDecision, LevelConfig, ReachTable};
use self::screen::ScreenPlanner;
use nettai_ai::sim::{self, fight_runs, may_open, navi_panel, presses_l};
use nettai_battle::battle::mode;
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::setup::SetScore;
use nettai_battle::Battle;
use nettai_content_api::PanelPos;
use nettai_netplay::rng::SplitMix64;

/// Heuristic benchmark difficulty level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Level {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Level {
    pub(crate) fn config(self) -> LevelConfig {
        match self {
            Level::Easy => LevelConfig {
                delay: 22,
                k: 8,
                horizon: 24,
                cap: 180,
                probe_reach: false,
                dodge_chance: 0.62,
                cut_in_chance: 0.15,
                use_back_special: false,
                noise: 0.045,
                max_screen_picks: 3,
                form_chance: 0.35,
                use_redeal: false,
                opener_empty: (40, 110),
                opener_holding: (150, 320),
            },
            Level::Normal => LevelConfig {
                delay: 14,
                k: 6,
                horizon: 36,
                cap: 300,
                probe_reach: true,
                dodge_chance: 0.90,
                cut_in_chance: 0.55,
                use_back_special: true,
                noise: 0.014,
                max_screen_picks: 5,
                form_chance: 0.78,
                use_redeal: true,
                opener_empty: (16, 48),
                opener_holding: (95, 210),
            },
            Level::Hard => LevelConfig {
                delay: 8,
                k: 4,
                horizon: 44,
                cap: 420,
                probe_reach: true,
                dodge_chance: 1.0,
                cut_in_chance: 0.92,
                use_back_special: true,
                noise: 0.0,
                max_screen_picks: 5,
                form_chance: 1.0,
                use_redeal: true,
                opener_empty: (4, 16),
                opener_holding: (75, 160),
            },
        }
    }
}

/// Ring buffer size for our own past inputs (must exceed max delay).
const INPUT_RING: usize = 64;

struct RoundState {
    key: (u64, SetScore),
    t: u32,
    fight_ticks: u32,
    attack_log: AttackLog,
    ring: Vec<(Option<u32>, Option<Box<Battle>>, AttackLog)>,
    my_inputs: [Keys; INPUT_RING],
    held_first: Keys,
    held_after: Keys,
    held_first_ticks: u8,
    decision_age: u32,
    cmd_queue: Vec<(Keys, u8)>,
    cmd_dimmed_only: bool,
    cur_panel: Option<PanelPos>,
    prev_panel: Option<PanelPos>,
    ticks_since_move: u32,
    strafe_timer: u32,
    enemy_last_panel: Option<PanelPos>,
    enemy_stationary_ticks: u32,
    reach: ReachTable,
    in_screen: bool,
    planner: ScreenPlanner,
    opener_at: Option<u32>,
    last_cursor: u8,
    ticks_same_chip: u32,
}

/// Headless synchronous heuristic benchmark opponent.
pub struct Fighter {
    cfg: LevelConfig,
    open_custom: bool,
    rng: SplitMix64,
    round: Option<RoundState>,
}

impl Fighter {
    /// Create a synchronous headless heuristic fighter at `level`, seeded by `seed`.
    pub fn inline(level: Level, seed: u64) -> Fighter {
        Fighter {
            cfg: level.config(),
            open_custom: true,
            rng: SplitMix64::new(seed ^ 0xA1_F164_7E57),
            round: None,
        }
    }

    /// Control whether the fighter may press `L` to open the custom screen when full.
    pub fn with_open_custom(mut self, open: bool) -> Fighter {
        self.open_custom = open;
        self
    }

    fn start_round(&mut self, key: (u64, SetScore)) -> RoundState {
        let ring_len = (self.cfg.delay / self.cfg.k) as usize + 3;
        RoundState {
            key,
            t: 0,
            fight_ticks: 0,
            attack_log: AttackLog::default(),
            ring: (0..ring_len).map(|_| (None, None, AttackLog::default())).collect(),
            my_inputs: [Keys::empty(); INPUT_RING],
            held_first: Keys::empty(),
            held_after: Keys::empty(),
            held_first_ticks: 0,
            decision_age: 0,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            cur_panel: None,
            prev_panel: None,
            ticks_since_move: 100,
            strafe_timer: 0,
            enemy_last_panel: None,
            enemy_stationary_ticks: 100,
            reach: ReachTable::default(),
            in_screen: false,
            planner: ScreenPlanner::default(),
            opener_at: None,
            last_cursor: 0,
            ticks_same_chip: 0,
        }
    }

    fn clear_fight_ring(r: &mut RoundState) {
        for slot in &mut r.ring {
            slot.0 = None;
            slot.1 = None;
        }
        r.my_inputs = [Keys::empty(); INPUT_RING];
        r.fight_ticks = 0;
        r.held_first = Keys::empty();
        r.held_after = Keys::empty();
        r.held_first_ticks = 0;
        r.decision_age = 0;
        r.cmd_queue.clear();
        r.cmd_dimmed_only = false;
        r.opener_at = None;
        r.last_cursor = 0;
        r.ticks_same_chip = 0;
        r.enemy_last_panel = None;
        r.enemy_stationary_ticks = 100;
    }

    fn ensure_round(&mut self, b: &Battle) -> RoundState {
        let key = (b.content.hash().0, b.setup.score);
        let new_round = self.round.as_ref().is_none_or(|r| r.key != key);
        if new_round {
            self.start_round(key)
        } else {
            self.round.take().expect("round state")
        }
    }

    fn step_screen(&mut self, b: &Battle, side: u8, r: &mut RoundState) -> Option<CustomScreenChoice> {
        if r.t > 0 {
            r.attack_log.push(b);
        }
        if !r.in_screen {
            Self::clear_fight_ring(r);
            r.planner.reset();
            r.in_screen = true;
        }
        r.planner.decide(b, side, self.cfg, &mut self.rng)
    }

    fn step_fight(&mut self, b: &Battle, side: u8, r: &mut RoundState) -> Keys {
        if r.t > 0 {
            r.attack_log.push(b);
        }
        let custom = b.round.mode == mode::CUSTOM;
        if custom && !r.in_screen {
            Self::clear_fight_ring(r);
            r.planner.reset();
        }
        r.in_screen = custom;
        if custom {
            return Keys::empty();
        }

        let runs = fight_runs(b) && b.player(side).is_some();
        if !runs {
            return Keys::empty();
        }

        let ft = r.fight_ticks;
        let k = self.cfg.k;
        let d = self.cfg.delay;

        if let Some(p) = navi_panel(b, side) {
            if let Some(cur) = r.cur_panel {
                if cur != p {
                    r.prev_panel = Some(cur);
                    r.cur_panel = Some(p);
                    r.ticks_since_move = 0;
                } else {
                    r.ticks_since_move = r.ticks_since_move.saturating_add(1);
                }
            } else {
                r.cur_panel = Some(p);
            }
        }

        if (ft + d).is_multiple_of(k) {
            let slot_idx = (((ft + d) / k) as usize) % r.ring.len();
            r.ring[slot_idx] = (Some(ft), Some(Box::new(b.clone())), r.attack_log);
        }

        if !r.cmd_queue.is_empty() {
            let flinched = sim::navi_ref(b, side)
                .and_then(|nr| b.objects.get(nr).actor)
                .is_some_and(|a| b.actors.get(a).navi_action == nettai_battle::kinds::player::NaviAction::Flinch);
            if (r.cmd_dimmed_only && !b.is_dimmed()) || (!r.cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                r.cmd_queue.clear();
            }
        }

        if r.cmd_queue.is_empty() && ft.is_multiple_of(k) {
            let ctx = self.build_fight_context(b, side, r, ft);
            let dec = fight::decide(ctx);
            apply_decision(r, dec);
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

        let cur_cursor = b.hands[side as usize].cursor;
        if cur_cursor != r.last_cursor {
            r.last_cursor = cur_cursor;
            r.ticks_same_chip = 0;
        } else {
            r.ticks_same_chip = r.ticks_same_chip.saturating_add(1);
        }

        if self.open_custom && may_open(b) {
            let empty_hand = b.hands[side as usize].remaining() == 0;
            let stalled_hand = r.ticks_same_chip > 110;
            let low_hp = b.player(side).is_some_and(|p| {
                let o = b.objects.get(p);
                o.max_hp > 0 && (o.hp as u32) * 10 < (o.max_hp as u32) * 3
            });
            let urgent = empty_hand || stalled_hand || low_hp;
            let (lo, hi) = if urgent { self.cfg.opener_empty } else { self.cfg.opener_holding };
            let at = *r.opener_at.get_or_insert_with(|| {
                let span = hi.saturating_sub(lo).max(1) as u64;
                let u = (self.rng.next_u64() % span) as u32;
                ft + lo + u
            });
            let at = if urgent && at > ft + self.cfg.opener_empty.1 {
                let shorter = ft + self.cfg.opener_empty.0;
                r.opener_at = Some(shorter);
                shorter
            } else {
                at
            };
            if presses_l(ft, at) {
                out.insert(Keys::L);
            }
        } else {
            r.opener_at = None;
        }

        r.my_inputs[(ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
        r.decision_age = r.decision_age.saturating_add(1);
        r.fight_ticks = r.fight_ticks.wrapping_add(1);
        out
    }

    /// Override the most recently recorded fight input in the delayed replay ring
    /// (used for shadow on-policy DAgger labeling where another controller executes the keys).
    pub fn override_last_fight_input(&mut self, keys: Keys) {
        if let Some(r) = &mut self.round
            && r.fight_ticks > 0
        {
            let clean = keys & !(Keys::L | Keys::R);
            let prev = r.fight_ticks.wrapping_sub(1);
            if r.my_inputs[(prev as usize) % INPUT_RING] != clean {
                r.cmd_queue.clear();
            }
            r.my_inputs[(prev as usize) % INPUT_RING] = clean;
        }
    }

    fn build_fight_context(&mut self, b: &Battle, side: u8, r: &RoundState, ft: u32) -> FightContext {
        let k = self.cfg.k;
        let d = self.cfg.delay;
        let want = ft.checked_sub(d);
        let slot_idx = ((ft / k) as usize) % r.ring.len();

        let (snap_tick, snap, attack_log) = match (&r.ring[slot_idx], want) {
            ((Some(st), Some(saved), log), Some(w)) if *st == w => (*st, (**saved).clone(), *log),
            _ => (ft, b.clone(), r.attack_log),
        };

        let mut past_inputs = Vec::with_capacity((ft.saturating_sub(snap_tick)) as usize);
        for t in snap_tick..ft {
            past_inputs.push(r.my_inputs[(t as usize) % INPUT_RING]);
        }

        FightContext {
            snap,
            side,
            past_inputs,
            luck: self.rng.next_u64(),
            cfg: self.cfg,
            attack_log,
            prev_panel: r.prev_panel,
            ticks_since_move: r.ticks_since_move,
            strafe_timer: r.strafe_timer,
            enemy_last_panel: r.enemy_last_panel,
            enemy_stationary_ticks: r.enemy_stationary_ticks,
            reach: r.reach.clone(),
        }
    }

    /// Headless fight tick.
    pub fn fight_tick(&mut self, b: &Battle, side: u8) -> Keys {
        let mut r = self.ensure_round(b);
        let keys = self.step_fight(b, side, &mut r);
        r.t = r.t.wrapping_add(1);
        self.round = Some(r);
        keys
    }

    /// Headless custom-screen tick.
    pub fn screen_tick(&mut self, b: &Battle, side: u8) -> Option<CustomScreenChoice> {
        let mut r = self.ensure_round(b);
        let choice = self.step_screen(b, side, &mut r);
        r.t = r.t.wrapping_add(1);
        self.round = Some(r);
        choice
    }

    /// Notify a screen-only override fighter that the battle has returned to fight mode
    /// so its next custom-screen visit resets the planner cleanly.
    pub fn notify_fight(&mut self) {
        if let Some(r) = &mut self.round {
            r.in_screen = false;
        }
    }

    /// Notify a fight-only override fighter that the battle entered custom screen
    /// so its delayed fight ring resets cleanly before the next turn.
    pub fn notify_screen(&mut self) {
        if let Some(r) = &mut self.round
            && !r.in_screen
        {
            Self::clear_fight_ring(r);
            r.in_screen = true;
        }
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
    r.reach = dec.reach;
    r.strafe_timer = dec.strafe_timer;
    r.enemy_last_panel = dec.enemy_last_panel;
    r.enemy_stationary_ticks = dec.enemy_stationary_ticks;
}
