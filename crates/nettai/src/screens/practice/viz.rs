//! Live Neural Network + Search visualizer state for Practice mode (`PracticeAiViz`, `practice.slint`).
//!
//! Reads [`HybridTelemetry`] snapshots produced by the Hybrid AI worker thread, keeps an 80-point
//! rolling history of `V(s)` for the SVG sparkline, and projects everything into Slint's [`AiVizData`].

use std::collections::VecDeque;

use nettai_training::hybrid::viz::{HybridTelemetry, HybridTelemetrySnapshot, VizPhase};
use nettai_ui::{AiVizAction, AiVizCell, AiVizData, PracticeView};
use slint::{ComponentHandle, ModelRc, VecModel};

/// Number of recent decisions plotted in the `V(s)` sparkline.
const KEPT: usize = 80;

/// Per-plugged-AI visualizer history and change-tracking state.
#[derive(Default)]
pub(crate) struct AiVizState {
    last_seq: u64,
    last_open: bool,
    shown: bool,
    /// Recent `V(s)` values in `[-1, 1]` (newest last).
    history: VecDeque<f32>,
}

impl AiVizState {
    /// Sync telemetry from `telemetry` into `PracticeView`, enabling telemetry collection
    /// whenever the Hybrid AI is plugged in (corner badge shows live win %; full panel updates
    /// only when new decisions arrive).
    pub(crate) fn sync(&mut self, view: &PracticeView<'_>, telemetry: &HybridTelemetry) {
        let open = view.get_ai_viz_open();
        telemetry.set_enabled(true);
        let seq = telemetry.seq();
        if self.shown && seq == self.last_seq && open == self.last_open {
            return;
        }
        self.last_open = open;
        if let Some(snap) = telemetry.latest() {
            if snap.seq != self.last_seq {
                self.last_seq = snap.seq;
                if self.history.len() == KEPT {
                    self.history.pop_front();
                }
                self.history.push_back(snap.value.clamp(-1.0, 1.0));
            }
            self.shown = true;
            view.set_ai_viz(self.build_data(&snap, open));
        } else if !self.shown {
            self.shown = true;
            view.set_ai_viz(AiVizData {
                shown: true,
                phase: "IDLE".into(),
                mode: "READY".into(),
                latency: "—".into(),
                win_pct: 50,
                eval_pos: 0.5,
                eval_text: "+0.00".into(),
                ..AiVizData::default()
            });
        }
    }

    fn build_data(&self, snap: &HybridTelemetrySnapshot, detailed: bool) -> AiVizData {
        let eval_pos = (0.5 * (snap.value + 1.0)).clamp(0.0, 1.0);
        let win_pct = (eval_pos * 100.0).round() as i32;
        if !detailed {
            return AiVizData {
                shown: true,
                win_pct,
                eval_pos,
                ..AiVizData::default()
            };
        }
        let phase = match snap.phase {
            VizPhase::Fight => "FIGHT",
            VizPhase::Custom => "CUSTOM",
            VizPhase::Dimming => "DIM",
        };
        let latency = if snap.think_us == 0 {
            "  —  ".to_string()
        } else if snap.think_us < 1000 {
            format!("{:3} µs", snap.think_us)
        } else {
            format!("{:4.1} ms", snap.think_us as f32 / 1000.0)
        };
        let eval_text = format!("{:+.2}", snap.value);
        let strat_text = snap
            .fast_leaf_strat
            .map(|s| format!("FL {:+.2}", s))
            .unwrap_or_default();
        let (graph, graph_area) = self.sparkline();

        let cells: Vec<AiVizCell> = (0..18)
            .map(|idx| {
                let x = (idx % 6) as u8;
                let y = (idx / 6) as u8;
                let marker = if snap.ai_pos == Some((x, y)) {
                    2
                } else if snap.opp_pos == Some((x, y)) {
                    1
                } else {
                    0
                };
                AiVizCell {
                    owner: snap.panel_owner[idx] as i32,
                    attn: snap.panel_attn[idx],
                    marker,
                }
            })
            .collect();

        let actions: Vec<AiVizAction> = snap
            .top_actions
            .iter()
            .map(|a| AiVizAction {
                label: a.label.as_str().into(),
                prior: a.prior,
                search: a.search_bar,
                q_text: format!("{:+.2}", a.q_value).into(),
                chosen: a.chosen,
                searched: a.searched,
            })
            .collect();

        let activations: Vec<f32> = snap.activations.to_vec();

        let chosen_label = snap
            .top_actions
            .iter()
            .find(|a| a.chosen)
            .map(|a| a.label.as_str())
            .unwrap_or("");

        AiVizData {
            shown: true,
            phase: phase.into(),
            mode: snap.mode_tag.as_str().into(),
            latency: latency.into(),
            chosen_label: chosen_label.into(),
            win_pct,
            eval_pos,
            eval_text: eval_text.into(),
            strat_text: strat_text.into(),
            search_override: snap.search_override,
            graph: graph.into(),
            graph_area: graph_area.into(),
            cells: ModelRc::new(VecModel::from(cells)),
            opp_up: snap.opp_dir[0],
            opp_down: snap.opp_dir[1],
            opp_left: snap.opp_dir[2],
            opp_right: snap.opp_dir[3],
            actions: ModelRc::new(VecModel::from(actions)),
            activations: ModelRc::new(VecModel::from(activations)),
        }
    }

    /// Build SVG `Path` line and filled area in `99 × 100` viewbox (newest at right edge, `V=0` at `y=50`).
    fn sparkline(&self) -> (String, String) {
        if self.history.is_empty() {
            return (String::new(), String::new());
        }
        let skip = KEPT - self.history.len();
        let scale_x = 99.0 / (KEPT - 1) as f64;
        let mut line = String::new();
        let mut area = String::new();
        let mut first_x = 0.0f64;
        let mut last_x = 0.0f64;
        for (i, &v) in self.history.iter().enumerate() {
            let x = (skip + i) as f64 * scale_x;
            let y = 50.0 - v.clamp(-1.0, 1.0) as f64 * 46.0;
            if i == 0 {
                first_x = x;
                line.push_str(&format!("M {x:.1} {y:.1} "));
                area.push_str(&format!("M {x:.1} 50.0 L {x:.1} {y:.1} "));
            } else {
                line.push_str(&format!("L {x:.1} {y:.1} "));
                area.push_str(&format!("L {x:.1} {y:.1} "));
            }
            last_x = x;
        }
        area.push_str(&format!("L {last_x:.1} 50.0 Z"));
        let _ = first_x;
        (line.trim_end().to_string(), area.trim_end().to_string())
    }
}

/// Hide the AI visualizer when no AI is plugged in or the session ends.
pub(crate) fn hide(ui: &nettai_ui::AppWindow) {
    let view = ui.global::<PracticeView>();
    if view.get_ai_viz().shown {
        view.set_ai_viz(AiVizData::default());
    }
}
