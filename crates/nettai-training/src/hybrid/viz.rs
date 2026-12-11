//! Zero-overhead-when-off live neural-network telemetry for the in-game AI visualizer.
//!
//! Captures real activations, 4-head pooled Transformer attention mapped onto the 6×3
//! battle arena, raw policy priors vs. post-search Q-values, opponent movement
//! predictions, and timing directly from [`crate::hybrid::net::HybridNet`] and
//! [`crate::hybrid::search`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Number of playable battle panels (`6` columns × `3` rows).
pub const ARENA_CELLS: usize = 18;
/// Number of pooled activation cells in the live `z` heatmap strip.
pub const ACT_CELLS: usize = 32;
/// Number of top candidate actions exported to the HUD.
pub const TOP_ACTIONS: usize = 5;

/// Which decision phase produced a [`HybridTelemetrySnapshot`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VizPhase {
    #[default]
    Fight,
    Custom,
    Dimming,
}

/// One candidate action bar (raw neural prior vs. simulator-backed search score).
#[derive(Clone, Debug, Default)]
pub struct VizAction {
    pub label: String,
    /// Raw neural policy probability in `[0, 1]`.
    pub prior: f32,
    /// Post-search normalized bar width in `[0, 1]` (or equal to `prior` when pure policy).
    pub search_bar: f32,
    /// Raw search Q-score (or logit when pure policy) for numeric readout.
    pub q_value: f32,
    /// True if this action was chosen to execute.
    pub chosen: bool,
    /// True if simulator rollouts evaluated this candidate.
    pub searched: bool,
}

/// One immutable frame of live Hybrid NN + Search telemetry for the UI.
#[derive(Clone, Debug)]
pub struct HybridTelemetrySnapshot {
    /// Monotonically increasing decision sequence number.
    pub seq: u64,
    pub phase: VizPhase,
    pub level: String,
    /// Decision compute time in microseconds.
    pub think_us: u32,
    /// Root neural network value `V(s)` in `[-1, 1]` (AI's perspective: `+1` = AI winning).
    pub value: f32,
    /// Post-search value estimate in `[-1, 1]` (clamped from `v_search` for display).
    pub search_value: f32,
    /// Visible HP difference in `[-1, 1]` (`ai_hp_frac - player_hp_frac`).
    pub hp_lead: f32,
    /// Optional `FastLeafValue` strategic delta at root (when weights include `fl_*`).
    pub fast_leaf_strat: Option<f32>,
    /// True when exact-simulator search overrode the raw NN argmax action.
    pub search_override: bool,
    /// Short tag describing search mode (`"2-PLY"`, `"EVADE"`, `"CMD"`, `"POLICY"`, `"SCREEN"`).
    pub mode_tag: String,
    /// Real 4-head pooled Transformer attention mapped onto the 6×3 screen-oriented arena
    /// (`y * 6 + x`, `x = 0..6` left-to-right, `y = 0..3` top-to-bottom), normalized to `[0, 1]`.
    pub panel_attn: [f32; ARENA_CELLS],
    /// Panel ownership on the 6×3 arena (`0` = Player/Red, `1` = AI/Blue, `2` = Hole/Broken).
    pub panel_owner: [u8; ARENA_CELLS],
    /// Screen-oriented `(x, y)` of the AI navi (`0..6, 0..3`), if present.
    pub ai_pos: Option<(u8, u8)>,
    /// Screen-oriented `(x, y)` of the opponent navi (`0..6, 0..3`), if visibly observed.
    pub opp_pos: Option<(u8, u8)>,
    /// Opponent next-direction probabilities from the `opp` head (`[UP, DOWN, LEFT, RIGHT]` in screen coords).
    pub opp_dir: [f32; 4],
    /// Top candidate actions sorted by execution preference.
    pub top_actions: Vec<VizAction>,
    /// 32-cell downsampled heatmap of the 320-dim post-Transformer pooled vector `z` in `[0, 1]`.
    pub activations: [f32; ACT_CELLS],
}

impl Default for HybridTelemetrySnapshot {
    fn default() -> Self {
        Self {
            seq: 0,
            phase: VizPhase::Fight,
            level: String::new(),
            think_us: 0,
            value: 0.0,
            search_value: 0.0,
            hp_lead: 0.0,
            fast_leaf_strat: None,
            search_override: false,
            mode_tag: String::new(),
            panel_attn: [0.0; ARENA_CELLS],
            panel_owner: [0; ARENA_CELLS],
            ai_pos: None,
            opp_pos: None,
            opp_dir: [0.0; 4],
            top_actions: Vec::new(),
            activations: [0.0; ACT_CELLS],
        }
    }
}

#[derive(Default)]
struct Inner {
    enabled: AtomicBool,
    seq: AtomicU64,
    latest: Mutex<Option<HybridTelemetrySnapshot>>,
}

/// Cloneable handle shared between [`crate::hybrid::ai::HybridWaitingAi`] and the host UI.
///
/// When disabled (`enabled == false`), [`HybridTelemetry::is_enabled`] is a single relaxed
/// atomic load, so live telemetry adds zero work unless the visualizer is active.
#[derive(Clone, Default)]
pub struct HybridTelemetry(Arc<Inner>);

impl HybridTelemetry {
    pub fn set_enabled(&self, on: bool) {
        self.0.enabled.store(on, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.0.enabled.load(Ordering::Relaxed)
    }

    pub fn publish(&self, mut snap: HybridTelemetrySnapshot) {
        snap.seq = self.0.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut g = self.lock_latest();
        *g = Some(snap);
    }

    pub fn seq(&self) -> u64 {
        self.0.seq.load(Ordering::Relaxed)
    }

    pub fn latest(&self) -> Option<HybridTelemetrySnapshot> {
        self.lock_latest().clone()
    }

    pub fn clear(&self) {
        let mut g = self.lock_latest();
        *g = None;
    }

    fn lock_latest(&self) -> std::sync::MutexGuard<'_, Option<HybridTelemetrySnapshot>> {
        #[cfg(feature = "live")]
        {
            nettai_threads::lock(&self.0.latest).unwrap_or_else(|p| p.into_inner())
        }
        #[cfg(not(feature = "live"))]
        {
            self.0.latest.lock().unwrap_or_else(|p| p.into_inner())
        }
    }
}
