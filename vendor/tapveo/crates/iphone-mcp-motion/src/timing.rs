//! Per-stage timing of closed-loop actions, and the tuning knobs that shorten them.
//!
//! Every closed-loop move records what it spent its time on, so the next on-device round can
//! tell where the milliseconds go (see `docs/performance.md`):
//!
//! * `locate`: the first observation of the pointer (waiting for a frame + stability window);
//! * `move`: sending the calibrated reports (the firmware replies after the last report's gap),
//!   then `wait_frame_ms` until a frame captured after the move arrives and `stable_ms` until
//!   the stability window agrees;
//! * `probe`: the pre-click refresh excursion (departure move + its observation);
//! * `home` / `settle`: the slow home-based fallback.

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e5).round() / 100.0 // 0.01 ms resolution
}

/// What one `locate_stable` call spent its time on, reported by the feedback implementation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct LocateTiming {
    /// Until the first frame that may count as evidence (captured after `since`) was seen.
    pub wait_frame_ms: f64,
    /// From that frame until the stability window / idle rule accepted the position.
    pub stable_ms: f64,
    /// Distinct frames examined.
    pub frames: u32,
}

/// How much the last stable observation can be trusted (used by [`ProbePolicy::OnDoubt`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Evidence {
    /// Detector score of the newest detection (ring circularity, 0–1).
    pub confidence: Option<f64>,
    /// Sticky within an observation operation; score/freshness never clears this requirement.
    pub requires_motion_verification: bool,
    /// Age of the newest frame when the observation was accepted: a live stream keeps this small.
    pub frame_age_ms: Option<f64>,
    /// Accepted through agreeing fresh frames across the stability window (the stream is
    /// demonstrably live), not through the "no new frame for a while" rule.
    pub live_agreement: bool,
}

/// One timed step of an action.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stage {
    /// `locate`, `wake`, `move`, `probe`, `home` or `settle`.
    pub kind: &'static str,
    pub step: Option<u8>,
    /// Counts sent (x, y), when the stage sent a move.
    pub counts: Option<[i32; 2]>,
    /// Time spent in `move_rel`/`home` (the firmware acks after its report gap).
    pub send_ms: f64,
    /// Plain sleeps (waiting for queued reports to go out).
    pub sleep_ms: f64,
    pub wait_frame_ms: f64,
    pub stable_ms: f64,
    pub frames: u32,
    /// Detector score, frame age and acceptance path of the observation that ended this stage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

impl Stage {
    pub fn new(kind: &'static str) -> Self {
        Self { kind, ..Self::default() }
    }

    pub fn with_locate(mut self, t: LocateTiming) -> Self {
        self.wait_frame_ms = t.wait_frame_ms;
        self.stable_ms = t.stable_ms;
        self.frames = t.frames;
        self
    }
}

/// Totals per kind of work, derived from the stages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct TimingTotals {
    pub locate_ms: f64,
    pub move_ms: f64,
    pub wait_frame_ms: f64,
    pub stable_ms: f64,
    pub probe_ms: f64,
    pub sleep_ms: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MoveTiming {
    /// Closed-loop part only (locate, moves, waits, probe). Excludes `route_ms` and `prepare_ms`.
    pub total_ms: f64,
    /// Action layer: the `status` round trip that checks the output route (before every move).
    pub route_ms: f64,
    /// Action layer: waking the frame stream and (rarely) auto-calibration.
    pub prepare_ms: f64,
    /// The previous observation was reused instead of locating the pointer first.
    pub reused_pointer: bool,
    /// `none` (not needed), `run` (excursion performed), `skipped_confident` (policy on_doubt).
    pub probe: &'static str,
    pub stages: Vec<Stage>,
    pub totals: TimingTotals,
}

impl MoveTiming {
    pub fn new() -> Self {
        Self { probe: "none", ..Self::default() }
    }

    pub fn push(&mut self, s: Stage) {
        self.stages.push(s);
    }

    /// Fill `totals` (and `total_ms`) once the move is over.
    pub fn finish(&mut self, total: Duration) {
        let mut t = TimingTotals::default();
        for s in &self.stages {
            match s.kind {
                "locate" | "wake" => t.locate_ms += s.send_ms + s.sleep_ms + s.wait_frame_ms + s.stable_ms,
                "probe" => t.probe_ms += s.send_ms + s.sleep_ms + s.wait_frame_ms + s.stable_ms,
                _ => {
                    t.move_ms += s.send_ms;
                    t.sleep_ms += s.sleep_ms;
                    t.wait_frame_ms += s.wait_frame_ms;
                    t.stable_ms += s.stable_ms;
                }
            }
        }
        self.totals = t;
        self.total_ms = ms(total);
    }

    /// Multi-line human summary for `--timing`.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if self.route_ms > 0.0 || self.prepare_ms > 0.0 {
            out.push_str(&format!("pre-move: route-check {:.1} ms, prepare {:.1} ms\n", self.route_ms, self.prepare_ms));
        }
        out.push_str(&format!(
            "move total {:.1} ms  [locate {:.1} | move {:.1} | wait-frame {:.1} | stable {:.1} | probe {:.1} | sleep {:.1}]  probe={} reused_pointer={}\n",
            self.total_ms, self.totals.locate_ms, self.totals.move_ms, self.totals.wait_frame_ms, self.totals.stable_ms,
            self.totals.probe_ms, self.totals.sleep_ms, self.probe, self.reused_pointer
        ));
        for (i, s) in self.stages.iter().enumerate() {
            let counts = s.counts.map(|c| format!(" counts=({},{})", c[0], c[1])).unwrap_or_default();
            let step = s.step.map(|v| format!(" step={v}")).unwrap_or_default();
            out.push_str(&format!(
                "  #{i} {:<6} send {:>7.1}  sleep {:>6.1}  wait-frame {:>7.1}  stable {:>7.1}  frames {}{step}{counts}\n",
                s.kind, s.send_ms, s.sleep_ms, s.wait_frame_ms, s.stable_ms, s.frames
            ));
        }
        out
    }
}

/// When the pre-click excursion (`Motion::probe_departure`) runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbePolicy {
    /// Whenever the pointer is already on target but no live post-move evidence exists (today's
    /// behaviour, the safe default).
    #[default]
    Always,
    /// Skip it when the observation is confident (detector score) and the stream is demonstrably
    /// alive (the newest frame is recent); probe otherwise.
    OnDoubt,
    /// The desktop can skip the excursion for an immediately repeated
    /// action with a confirmed position and live multi-frame agreement.
    ConfirmedRepeat,
}

/// What the loop does when the pointer cannot be seen after a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryPolicy {
    /// Legacy: fall back to the home-based loop (slam to the corner, ~20+ s). The default until the
    /// local recovery has been validated on a real phone.
    #[default]
    Home,
    /// Never `home`: look again near the predicted position with relaxed limits, wiggle once, and
    /// otherwise fail with a structured `pointer_lost` error (or, via `Motion::move_to_via`,
    /// approach a visible anchor and finish with a bounded open-loop nudge).
    Local,
}

/// Efficiency knobs of the fast loop. Defaults reproduce the pre-tuning behaviour exactly.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopTuning {
    pub probe: ProbePolicy,
    /// `on_doubt`: minimum detector score to skip the probe.
    pub probe_min_confidence: f64,
    /// `on_doubt`: the newest frame must be at most this old (ms) when the observation is accepted.
    pub probe_max_frame_age_ms: f64,
    /// Reuse the last observed pointer position for consecutive taps if it is at most this many
    /// ms old (0 = off). Only valid while this process is the sole driver of the pointer.
    pub reuse_pointer_ms: u64,
    /// What to do when the pointer is lost (default: legacy home fallback).
    pub recovery: RecoveryPolicy,
    /// Wall-clock budget of one positioning (0 = unlimited). Exceeding it fails with
    /// `move_budget_exceeded` instead of spiralling into slow fallbacks.
    pub move_budget_ms: u64,
}

impl Default for LoopTuning {
    fn default() -> Self {
        Self {
            probe: ProbePolicy::Always,
            probe_min_confidence: 0.85,
            probe_max_frame_age_ms: 600.0,
            reuse_pointer_ms: 0,
            recovery: RecoveryPolicy::Home,
            move_budget_ms: 0,
        }
    }
}

impl LoopTuning {
    /// May the pre-click excursion be skipped given this evidence?
    pub fn probe_can_be_skipped(&self, e: &Evidence) -> bool {
        !e.requires_motion_verification && self.probe == ProbePolicy::OnDoubt
            && e.confidence.map_or(false, |c| c >= self.probe_min_confidence)
            && e.frame_age_ms.map_or(false, |a| a <= self.probe_max_frame_age_ms)
    }
}

/// Percentile (nearest-rank, 0–100) of a sample; `None` if empty.
pub fn percentile(values: &[f64], p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    Some(v[rank.min(v.len()) - 1])
}
