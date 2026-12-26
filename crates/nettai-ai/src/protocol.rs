//! Exact deterministic engine-mechanics protocol helpers (zero heuristics):
//! custom-screen legality, 1-tick button effect probing, interactive dimming
//! command discovery (`Battle::dimmed_key_reads`), and held-A command discovery.

use crate::sim::{fight_runs, navi_ref, step_battle, step_ticks};
use nettai_battle::custom::ButtonCell;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, MAX_SELECTIONS, Phase, SLOTS, Screen, SlotKind, SlotState};
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::kinds::player::NaviAction;
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::FormHandle;

/// Keys that interactive dimming chips and command codes (EraseMan, Magnum, ElementMan, BurnSquare,
/// SearchMan, DeltaRayEdge, CircleGun, CrossScope, MetalMan, WoodMan, FireMan, LaserMan,
/// ShadeMan, Colonel, LarkMan, Django, etc.) may read while dimmed.
pub const DIMMED_INTERACTIVE_KEYS: Keys = Keys::from_bits_truncate(
    Keys::A.bits()
        | Keys::B.bits()
        | Keys::UP.bits()
        | Keys::DOWN.bits()
        | Keys::LEFT.bits()
        | Keys::RIGHT.bits()
        | Keys::L.bits()
        | Keys::R.bits(),
);

/// Legal custom-screen slot indices for `CustomScreenChoice::Pick`/`Press`/`Ok` (excluding `refused` bitmask).
pub fn legal_slots(screen: &Screen, refused: u16) -> [bool; SLOTS] {
    let mut out = [false; SLOTS];
    if screen.phase != Phase::Choosing {
        return out;
    }
    for (i, s) in screen.slots.iter().enumerate() {
        let ok = match s.kind {
            SlotKind::Ok => true,
            SlotKind::Chip { .. } | SlotKind::Offered(_) => {
                s.state == SlotState::Selectable && (screen.selected as usize) < MAX_SELECTIONS
            }
            SlotKind::Button { cell, .. } => cell != ButtonCell::Right && s.state == SlotState::Selectable,
            SlotKind::Empty | SlotKind::Hidden => false,
        };
        out[i] = ok && (refused & (1 << i)) == 0;
    }
    out
}

/// Legal form-list entries for `CustomScreenChoice::Form(k)` (excluding `refused_forms` bitmask).
pub fn legal_forms(b: &Battle, side: u8, refused_forms: u8) -> [bool; FORM_LIST_ENTRIES] {
    let mut out = [false; FORM_LIST_ENTRIES];
    let Some(_screen) = b.custom.sides[side as usize].screen.as_ref().filter(|s| s.phase == Phase::Choosing) else {
        return out;
    };
    let Some(list) = b.form_list(side) else {
        return out;
    };
    if list.chosen.is_some() {
        return out;
    }
    for (k, legal) in out.iter_mut().enumerate().take((list.count as usize).min(FORM_LIST_ENTRIES)) {
        *legal = list.forms[k].is_some() && !list.marked[k] && (refused_forms & (1 << k)) == 0;
    }
    out
}

/// Observed effect of pressing a custom-screen rules button slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonEffect {
    None,
    Form(FormHandle),
    Redeal,
    AttachedMark,
    Other,
}

/// Probe pressing a rules button slot on a cloned battle via direct `CustomScreenChoice::Press(slot)`.
pub fn probe_button(b: &Battle, side: u8, slot: u8) -> ButtonEffect {
    let Some(before) = b.custom.sides[side as usize].screen else {
        return ButtonEffect::None;
    };
    let offered_before = b.offer(side).and_then(|o| o.form);
    let mut copy = b.clone();
    let mut both = [PlayerTick::default(); 2];
    both[side as usize] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Press(slot)));
    if !step_ticks(&mut copy, both) {
        return ButtonEffect::None;
    }
    // If pressing the button started a fade/transition (e.g. EXE4/5 Soul Unison ~57t,
    // MeddySoul Capsules ~57t, or EXE6 Beast Out 70-85t), advance up to 120 ticks until
    // it settles so we observe its true effect.
    for _ in 0..120 {
        let Some(cur) = copy.custom.sides[side as usize].screen else { break };
        if cur.form != before.form
            || cur.trade.is_some() != before.trade.is_some()
            || matches!(cur.phase, Phase::Redealing { .. })
            || cur.slots.iter().zip(before.slots.iter()).any(|(a, b)| a.attached != b.attached && a.attached.is_some())
            || (cur.phase == Phase::Choosing && !cur.fade.active())
        {
            break;
        }
        if !step_ticks(&mut copy, [PlayerTick::default(); 2]) {
            break;
        }
    }
    let Some(after) = copy.custom.sides[side as usize].screen else {
        return ButtonEffect::None;
    };
    if let Some(f) = after.form.filter(|&f| before.form != Some(f)) {
        return ButtonEffect::Form(f);
    }
    if after.trade.is_some() && before.trade.is_none() {
        if let Some(f) = copy.offer(side).and_then(|o| o.form).or(offered_before) {
            return ButtonEffect::Form(f);
        }
    }
    if matches!(after.phase, Phase::Redealing { .. }) {
        return ButtonEffect::Redeal;
    }
    if after.slots.iter().zip(before.slots.iter()).any(|(a, b)| a.attached != b.attached && a.attached.is_some()) {
        return ButtonEffect::AttachedMark;
    }
    if after.phase != before.phase || after.selected != before.selected {
        ButtonEffect::Other
    } else {
        ButtonEffect::None
    }
}

/// Discover multi-step dimming command sequences (up to 4 steps) generically by checking which
/// key presses advance an internal script state machine (`Battle::digest` differs after `[K, K, empty]`
/// compared to `[empty, empty, empty]`, since pad state returns to 0 on the neutral tick).
pub fn discover_dimmed_commands(sim: &Battle, side: u8) -> Vec<Vec<(Keys, u8)>> {
    let mut found: Vec<Vec<(Keys, u8)>> = Vec::new();
    let mut frontier: Vec<(Battle, Vec<(Keys, u8)>)> = vec![(sim.clone(), Vec::new())];

    for _depth in 0..4 {
        let mut next_frontier: Vec<(Battle, Vec<(Keys, u8)>)> = Vec::new();
        for (state, seq) in frontier {
            // Probe 1 neutral tick to see which keys the script reads at this step.
            let mut rp = state.clone();
            let r0 = [
                rp.dimmed_key_reads(side, Keys::A),
                rp.dimmed_key_reads(side, Keys::B),
                rp.dimmed_key_reads(side, Keys::UP),
                rp.dimmed_key_reads(side, Keys::DOWN),
                rp.dimmed_key_reads(side, Keys::LEFT),
                rp.dimmed_key_reads(side, Keys::RIGHT),
                rp.dimmed_key_reads(side, Keys::L),
                rp.dimmed_key_reads(side, Keys::R),
            ];
            let mut idle_after = state.clone();
            let mut alive = true;
            for step_i in 0..3 {
                if !step_battle(&mut idle_after, [Keys::empty(); 2]) || !idle_after.is_dimmed() {
                    alive = false;
                    break;
                }
                if step_i == 0 {
                    rp = idle_after.clone();
                }
            }
            if !alive {
                if !seq.is_empty() {
                    found.push(seq);
                }
                continue;
            }
            let idle_digest = idle_after.digest();
            let read_flags = [
                (rp.dimmed_key_reads(side, Keys::A) != r0[0], Keys::A),
                (rp.dimmed_key_reads(side, Keys::B) != r0[1], Keys::B),
                (rp.dimmed_key_reads(side, Keys::UP) != r0[2], Keys::UP),
                (rp.dimmed_key_reads(side, Keys::DOWN) != r0[3], Keys::DOWN),
                (rp.dimmed_key_reads(side, Keys::LEFT) != r0[4], Keys::LEFT),
                (rp.dimmed_key_reads(side, Keys::RIGHT) != r0[5], Keys::RIGHT),
                (rp.dimmed_key_reads(side, Keys::L) != r0[6], Keys::L),
                (rp.dimmed_key_reads(side, Keys::R) != r0[7], Keys::R),
            ];

            let mut step_keys: Vec<Keys> = Vec::with_capacity(12);
            for &(rd, k) in &read_flags {
                if rd && !step_keys.contains(&k) {
                    step_keys.push(k);
                }
            }
            // If `B` is read (e.g. LarkMan `user.held.b` guard before reading directions),
            // also probe `B | dir` so short-circuited B+direction commands are discovered.
            if read_flags[1].0 {
                for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                    let k = Keys::B | dir;
                    if !step_keys.contains(&k) {
                        step_keys.push(k);
                    }
                }
            }

            let mut any_accepted = false;
            let mut seen_digests: Vec<u64> = Vec::new();
            for k in step_keys {
                let mut c = state.clone();
                let mut ok = true;
                for i in 0..3 {
                    let mut held = [Keys::empty(); 2];
                    held[side as usize] = if i < 2 { k } else { Keys::empty() };
                    if !step_battle(&mut c, held) || c.round_end().is_some() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                let d = c.digest();
                if d != idle_digest && !seen_digests.contains(&d) {
                    seen_digests.push(d);
                    any_accepted = true;
                    let mut nseq = seq.clone();
                    nseq.push((k, 2));
                    nseq.push((Keys::empty(), 1));
                    if c.is_dimmed() && next_frontier.len() < 3 {
                        next_frontier.push((c, nseq));
                    } else {
                        found.push(nseq);
                    }
                }
            }
            if !any_accepted && !seq.is_empty() {
                found.push(seq);
            }
        }
        if next_frontier.is_empty() {
            frontier = Vec::new();
            break;
        }
        frontier = next_frontier;
    }

    for (_, seq) in frontier {
        if !seq.is_empty() {
            found.push(seq);
        }
    }
    found
}

/// Generically discover non-dimming held-A command sequences (e.g. VarSwrd's 5 commands & NeoVari's 3
/// commands across EXE4/EXE5/EXE6) by holding `A` and running a tiny digest-diff search over exact
/// `A + direction/B` joypad words. Returns empty for normal chips in ~5 cheap ticks (cached per chip).
pub fn probe_held_a_commands(b: &Battle, side: u8) -> Vec<Vec<Keys>> {
    let mut start = b.clone();
    let cur0 = start.hands[side as usize].cursor;
    // Ensure a crisp rising edge on `A` without `B` held, then hold `A` to enter the command wait state.
    for i in 0..3 {
        let mut held = [Keys::empty(); 2];
        held[side as usize] = if i == 0 { Keys::empty() } else { Keys::A };
        if !step_battle(&mut start, held) || !fight_runs(&start) || start.is_dimmed() {
            return Vec::new();
        }
    }
    if start.hands[side as usize].cursor <= cur0 {
        return Vec::new();
    }
    let action_of = |bt: &Battle| -> Option<NaviAction> {
        navi_ref(bt, side)
            .and_then(|r| bt.objects.get(r).actor)
            .map(|a| bt.actors.get(a).navi_action)
    };
    let Some(cmd_action @ NaviAction::Content(_)) = action_of(&start) else {
        return Vec::new();
    };

    const STEP_KEYS: [Keys; 9] = [
        Keys::from_bits_truncate(Keys::A.bits() | Keys::DOWN.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::UP.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::LEFT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::RIGHT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::DOWN.bits() | Keys::LEFT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::DOWN.bits() | Keys::RIGHT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::UP.bits() | Keys::LEFT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::UP.bits() | Keys::RIGHT.bits()),
        Keys::from_bits_truncate(Keys::A.bits() | Keys::B.bits()),
    ];

    let mut discovered: Vec<Vec<Keys>> = Vec::new();
    let mut frontier: Vec<(Battle, Vec<Keys>)> = vec![(start, Vec::new())];

    for depth in 0..6usize {
        let mut next_frontier: Vec<(Battle, Vec<Keys>)> = Vec::new();
        for (state, seq) in frontier {
            // Compute idle baseline digest after `[A, A]` (so pad == Keys::A matches `[K, A]`).
            let mut idle = state.clone();
            let mut idle_ok = true;
            for _ in 0..2 {
                let mut held = [Keys::empty(); 2];
                held[side as usize] = Keys::A;
                if !step_battle(&mut idle, held) || !fight_runs(&idle) {
                    idle_ok = false;
                    break;
                }
            }
            if !idle_ok || action_of(&idle) != Some(cmd_action) {
                continue;
            }
            let idle_digest = idle.digest();

            // At depth 0, only check the 4 cardinal `A | dir` keys first so normal chips bail out fast.
            let keys_to_try = if depth == 0 { &STEP_KEYS[..4] } else { &STEP_KEYS[..] };
            let mut seen_digests: Vec<u64> = Vec::new();
            for &k in keys_to_try {
                let mut c = state.clone();
                let mut h1 = [Keys::empty(); 2];
                h1[side as usize] = k;
                if !step_battle(&mut c, h1) || !fight_runs(&c) {
                    continue;
                }
                let mut h2 = [Keys::empty(); 2];
                h2[side as usize] = Keys::A;
                if !step_battle(&mut c, h2) || !fight_runs(&c) {
                    continue;
                }
                if action_of(&c) != Some(cmd_action) {
                    let mut done_seq = seq.clone();
                    done_seq.push(k);
                    if !discovered.contains(&done_seq) && discovered.len() < 8 {
                        discovered.push(done_seq);
                    }
                    continue;
                }
                let d = c.digest();
                if d != idle_digest && !seen_digests.contains(&d) && next_frontier.len() < 8 {
                    seen_digests.push(d);
                    let mut nseq = seq.clone();
                    nseq.push(k);
                    next_frontier.push((c, nseq));
                }
            }
        }
        if next_frontier.is_empty() {
            break;
        }
        frontier = next_frontier;
    }

    discovered
}
