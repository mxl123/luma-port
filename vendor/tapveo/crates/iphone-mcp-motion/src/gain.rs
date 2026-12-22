//! Gain curve: points per HID count as a function of the per-report magnitude.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GainCurve {
    /// `(report magnitude in counts, pt per count)`, sorted by magnitude. Linear interpolation
    /// between points, flat outside. Empty = 1.0.
    pub points: Vec<(f64, f64)>,
}

impl Default for GainCurve {
    fn default() -> Self {
        Self::flat(1.0)
    }
}

impl GainCurve {
    pub fn flat(g: f64) -> Self {
        Self {
            points: vec![(1.0, g)],
        }
    }

    pub fn from_points(mut pts: Vec<(f64, f64)>) -> Self {
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        pts.dedup_by(|a, b| a.0 == b.0);
        Self { points: pts }
    }

    pub fn gain(&self, magnitude: f64) -> f64 {
        let p = &self.points;
        match p.len() {
            0 => 1.0,
            1 => p[0].1,
            _ => {
                if magnitude <= p[0].0 {
                    return p[0].1;
                }
                for w in p.windows(2) {
                    let ((m0, g0), (m1, g1)) = (w[0], w[1]);
                    if magnitude <= m1 {
                        return g0 + (g1 - g0) * (magnitude - m0) / (m1 - m0);
                    }
                }
                p[p.len() - 1].1
            }
        }
    }

    /// Online adaptation: move the calibration point at `magnitude` towards `ratio` (observed /
    /// predicted displacement) by `alpha` (EMA), never further than `[lo, hi]` times the `base`
    /// curve's value there. Returns false when there is no point at that magnitude.
    pub fn nudge(&mut self, magnitude: f64, ratio: f64, alpha: f64, base: &GainCurve, lo: f64, hi: f64) -> bool {
        let Some(i) = self.points.iter().position(|p| (p.0 - magnitude).abs() < 0.5) else { return false };
        let b = base.gain(magnitude);
        let g = self.points[i].1 * (1.0 + alpha * (ratio - 1.0));
        self.points[i].1 = g.clamp(b * lo, b * hi);
        true
    }

    pub fn scale(&mut self, f: f64) {
        for p in &mut self.points {
            p.1 *= f;
        }
    }

    /// Predicted displacement (pt, signed) for `counts` sent with reports of at most `step`.
    pub fn displacement(&self, counts: i32, step: u8) -> f64 {
        let step = step.max(1) as i32;
        let a = counts.abs();
        let (n, r) = (a / step, a % step);
        let d = n as f64 * step as f64 * self.gain(step as f64) + r as f64 * self.gain(r as f64);
        d * counts.signum() as f64
    }

    /// Counts whose predicted displacement is closest to `d_pt`; returns (counts, predicted pt).
    pub fn counts_for(&self, d_pt: f64, step: u8) -> (i32, f64) {
        if d_pt.abs() < 1e-9 {
            return (0, 0.0);
        }
        let step_i = step.max(1) as i32;
        let per_full = step_i as f64 * self.gain(step_i as f64);
        let target = d_pt.abs();
        let n0 = (target / per_full).floor() as i32;
        let mut best = (0i32, f64::INFINITY);
        for n in [n0 - 1, n0, n0 + 1] {
            if n < 0 {
                continue;
            }
            for r in 0..step_i {
                let c = n * step_i + r;
                let err = (self.displacement(c, step) - target).abs();
                if err < best.1 {
                    best = (c, err);
                }
            }
        }
        let c = best.0 * d_pt.signum() as i32;
        (c, self.displacement(c, step))
    }
}
