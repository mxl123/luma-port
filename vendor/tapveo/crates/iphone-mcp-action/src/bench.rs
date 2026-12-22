//! Pointer-move benchmark that only visits **safe positions and never presses the button**.
//!
//! It is the measuring tool for the performance work: run it on the device before and after a
//! change (`probe`, `reuse_pointer_ms`, `[vision.stability]`, `wifi ps`, …) and compare the
//! per-stage percentiles. Every move goes through [`Actions::move_to`] — the same closed loop a
//! tap uses — and nothing else is sent: no `click`, no `press`, no `type`, no `key`.
//!
//! Safe positions: a grid inside a margin of the screen (default 12 % — away from the status bar,
//! the edge gestures and the home indicator). A move only hovers the pointer over whatever is
//! there; nothing is activated.

use std::time::Instant;

use anyhow::{bail, Result};
use iphone_mcp_motion::timing::{ms, percentile};
use iphone_mcp_motion::Point;
use serde::Serialize;

use crate::Actions;

/// Hard cap on the number of moves of one run.
pub const MAX_BENCH_MOVES: usize = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchOrder {
    /// Row by row, alternating direction: mostly short hops between neighbours.
    Serpentine,
    /// Alternate between far-apart cells: long hops (worst case for the loop).
    Far,
}

impl std::str::FromStr for BenchOrder {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "serpentine" => Ok(Self::Serpentine),
            "far" => Ok(Self::Far),
            other => bail!("unknown order {other:?} (serpentine|far)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BenchSpec {
    pub cols: usize,
    pub rows: usize,
    /// Fraction of the screen kept free on every side (0.05–0.45).
    pub margin: f64,
    /// Passes over the grid.
    pub rounds: usize,
    pub order: BenchOrder,
    /// Keep the per-move records in the report (otherwise only the summary).
    pub detail: bool,
}

impl Default for BenchSpec {
    fn default() -> Self {
        Self { cols: 3, rows: 4, margin: 0.12, rounds: 1, order: BenchOrder::Serpentine, detail: false }
    }
}

/// Safe grid points in visiting order for one round.
pub fn bench_points(w: f64, h: f64, spec: &BenchSpec) -> Result<Vec<Point>> {
    if spec.cols == 0 || spec.rows == 0 {
        bail!("grid needs at least 1x1");
    }
    let margin = spec.margin.clamp(0.05, 0.45);
    let at = |i: usize, n: usize| if n == 1 { 0.5 } else { margin + (1.0 - 2.0 * margin) * i as f64 / (n - 1) as f64 };
    let mut cells: Vec<(usize, usize)> = (0..spec.rows).flat_map(|j| (0..spec.cols).map(move |i| (i, j))).collect();
    if spec.order == BenchOrder::Serpentine {
        cells = (0..spec.rows)
            .flat_map(|j| {
                let row: Vec<usize> = if j % 2 == 0 { (0..spec.cols).collect() } else { (0..spec.cols).rev().collect() };
                row.into_iter().map(move |i| (i, j))
            })
            .collect();
    } else {
        // Alternate from both ends of the row-major order: 0, n-1, 1, n-2, …
        let n = cells.len();
        cells = (0..n).map(|k| if k % 2 == 0 { cells[k / 2] } else { cells[n - 1 - k / 2] }).collect();
    }
    Ok(cells.into_iter().map(|(i, j)| Point::new((w * at(i, spec.cols)).round(), (h * at(j, spec.rows)).round())).collect())
}

/// Percentiles of a sample (nearest rank).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    pub n: usize,
    pub min: f64,
    pub mean: f64,
    pub p50: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

pub fn stats(v: &[f64]) -> Stats {
    let v: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let (Some(p50), Some(max), Some(min)) = (percentile(&v, 50.0), percentile(&v, 100.0), percentile(&v, 0.0)) else {
        return Stats::default();
    };
    Stats {
        n: v.len(),
        min,
        mean: v.iter().sum::<f64>() / v.len() as f64,
        p50,
        p90: percentile(&v, 90.0).unwrap_or(p50),
        p95: percentile(&v, 95.0).unwrap_or(p50),
        p99: percentile(&v, 99.0).unwrap_or(p50),
        max,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchMove {
    pub index: usize,
    pub target: Point,
    pub ok: bool,
    pub error: Option<String>,
    pub wall_ms: f64,
    pub error_pt: Option<f64>,
    pub corrections: u32,
    pub timing: Option<iphone_mcp_motion::MoveTiming>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchSettings {
    pub probe: String,
    pub reuse_pointer_ms: u64,
    pub humanize: bool,
    pub stability_window_ms: u64,
    pub stability_idle_ms: u64,
    pub stability_min_samples: usize,
    pub stability_agree_pt: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    /// Always `false`: the benchmark never sends a click.
    pub clicked: bool,
    pub mode: &'static str,
    pub settings: BenchSettings,
    pub grid: String,
    pub rounds: usize,
    pub attempted: usize,
    pub ok: usize,
    pub failed: usize,
    pub aborted: Option<String>,
    pub wall_ms: Stats,
    pub error_pt: Stats,
    pub corrections: Stats,
    /// Per-stage totals per move (positioning loop only).
    pub loop_ms: Stats,
    pub route_ms: Stats,
    pub prepare_ms: Stats,
    pub locate_ms: Stats,
    pub move_ms: Stats,
    pub wait_frame_ms: Stats,
    pub stable_ms: Stats,
    pub probe_ms: Stats,
    /// Age of the newest frame when the final observation was accepted (tunes `probe_max_frame_age_ms`).
    pub frame_age_ms: Stats,
    /// Detector score of those observations (tunes `probe_min_confidence`).
    pub confidence: Stats,
    pub probes_run: usize,
    pub probes_skipped_confident: usize,
    pub reused_pointer: usize,
    pub live_agreement: usize,
    pub moves: Vec<BenchMove>,
}

fn t(m: &BenchMove) -> Option<&iphone_mcp_motion::MoveTiming> {
    m.timing.as_ref()
}

impl BenchReport {
    pub fn from_moves(mode: &'static str, settings: BenchSettings, grid: String, rounds: usize, moves: Vec<BenchMove>, aborted: Option<String>, detail: bool) -> Self {
        let okm: Vec<&BenchMove> = moves.iter().filter(|m| m.ok).collect();
        let col = |f: &dyn Fn(&BenchMove) -> Option<f64>| -> Vec<f64> { okm.iter().filter_map(|m| f(m)).collect() };
        let ev: Vec<iphone_mcp_motion::Evidence> = okm
            .iter()
            .filter_map(|m| t(m))
            // The last observation of the loop is the one a click would rely on.
            .filter_map(|tm| tm.stages.iter().rev().find_map(|s| s.evidence))
            .collect();
        Self {
            clicked: false,
            mode,
            settings,
            grid,
            rounds,
            attempted: moves.len(),
            ok: okm.len(),
            failed: moves.len() - okm.len(),
            aborted,
            wall_ms: stats(&col(&|m| Some(m.wall_ms))),
            error_pt: stats(&col(&|m| m.error_pt)),
            corrections: stats(&col(&|m| Some(m.corrections as f64))),
            loop_ms: stats(&col(&|m| t(m).map(|t| t.total_ms))),
            route_ms: stats(&col(&|m| t(m).map(|t| t.route_ms))),
            prepare_ms: stats(&col(&|m| t(m).map(|t| t.prepare_ms))),
            locate_ms: stats(&col(&|m| t(m).map(|t| t.totals.locate_ms))),
            move_ms: stats(&col(&|m| t(m).map(|t| t.totals.move_ms))),
            wait_frame_ms: stats(&col(&|m| t(m).map(|t| t.totals.wait_frame_ms))),
            stable_ms: stats(&col(&|m| t(m).map(|t| t.totals.stable_ms))),
            probe_ms: stats(&col(&|m| t(m).map(|t| t.totals.probe_ms))),
            frame_age_ms: stats(&ev.iter().filter_map(|e| e.frame_age_ms).collect::<Vec<_>>()),
            confidence: stats(&ev.iter().filter_map(|e| e.confidence).collect::<Vec<_>>()),
            probes_run: okm.iter().filter(|m| t(m).is_some_and(|t| t.probe == "run")).count(),
            probes_skipped_confident: okm.iter().filter(|m| t(m).is_some_and(|t| t.probe == "skipped_confident")).count(),
            reused_pointer: okm.iter().filter(|m| t(m).is_some_and(|t| t.reused_pointer)).count(),
            live_agreement: ev.iter().filter(|e| e.live_agreement).count(),
            moves: if detail { moves } else { Vec::new() },
        }
    }

    /// A short table for the terminal.
    pub fn render(&self) -> String {
        let row = |name: &str, s: &Stats| format!("  {name:<14} n={:<4} p50 {:>8.1}  p90 {:>8.1}  p95 {:>8.1}  p99 {:>8.1}  max {:>8.1}\n", s.n, s.p50, s.p90, s.p95, s.p99, s.max);
        let mut out = format!(
            "bench-move ({}) grid {} x{} rounds: {} ok / {} failed{}\n",
            self.mode,
            self.grid,
            self.rounds,
            self.ok,
            self.failed,
            self.aborted.as_ref().map(|a| format!(", ABORTED: {a}")).unwrap_or_default()
        );
        for (n, s) in [
            ("wall ms", &self.wall_ms),
            ("loop ms", &self.loop_ms),
            ("route ms", &self.route_ms),
            ("prepare ms", &self.prepare_ms),
            ("locate ms", &self.locate_ms),
            ("move ms", &self.move_ms),
            ("wait-frame ms", &self.wait_frame_ms),
            ("stable ms", &self.stable_ms),
            ("probe ms", &self.probe_ms),
            ("error pt", &self.error_pt),
            ("corrections", &self.corrections),
            ("frame age ms", &self.frame_age_ms),
            ("confidence", &self.confidence),
        ] {
            out.push_str(&row(n, s));
        }
        out.push_str(&format!(
            "  probes run {} / skipped {} ; reused pointer {} ; live-agreement observations {}\n",
            self.probes_run, self.probes_skipped_confident, self.reused_pointer, self.live_agreement
        ));
        out
    }
}

impl Actions {
    /// Move through a grid of safe positions and report per-stage timing. Never clicks.
    pub fn bench_moves(&mut self, spec: &BenchSpec) -> Result<BenchReport> {
        let s = self.motion.cfg.screen;
        let one = bench_points(s.w, s.h, spec)?;
        let rounds = spec.rounds.clamp(1, MAX_BENCH_MOVES);
        let total = (one.len() * rounds).min(MAX_BENCH_MOVES);
        let mode = if self.closed_loop_enabled() { "closed_loop" } else { "open_loop" };
        let mut moves = Vec::with_capacity(total);
        let mut aborted = None;
        let mut consecutive_failures = 0;
        for index in 0..total {
            let target = one[index % one.len()];
            let t0 = Instant::now();
            let r = self.move_to(target.x, target.y);
            let wall_ms = ms(t0.elapsed());
            match r {
                Ok(rep) => {
                    consecutive_failures = 0;
                    moves.push(BenchMove { index, target, ok: true, error: None, wall_ms, error_pt: rep.error_pt, corrections: rep.corrections, timing: Some(rep.timing) });
                }
                Err(e) => {
                    consecutive_failures += 1;
                    moves.push(BenchMove { index, target, ok: false, error: Some(format!("{e:#}")), wall_ms, error_pt: None, corrections: 0, timing: None });
                    if consecutive_failures >= 3 {
                        aborted = Some(format!("3 failed moves in a row: {e:#}"));
                        break;
                    }
                }
            }
        }
        let st = self.cfg.vision.stability.sanitized();
        let tuning = self.motion.tuning;
        let settings = BenchSettings {
            probe: format!("{:?}", tuning.probe).to_lowercase(),
            reuse_pointer_ms: tuning.reuse_pointer_ms,
            humanize: self.cfg.humanize.enabled,
            stability_window_ms: st.window_ms,
            stability_idle_ms: st.idle_ms,
            stability_min_samples: st.min_samples,
            stability_agree_pt: st.agree_pt,
        };
        Ok(BenchReport::from_moves(mode, settings, format!("{}x{}", spec.cols, spec.rows), rounds, moves, aborted, spec.detail))
    }
}
