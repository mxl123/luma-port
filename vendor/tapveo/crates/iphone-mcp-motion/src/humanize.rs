//! Human-like input: curved pointer paths with a bell-shaped speed profile, small tremor, and
//! click / typing timings drawn from skewed distributions. **Off by default** (`[humanize]`
//! `enabled = false`); the machine-precise behaviour is unchanged unless asked for.
//!
//! Design rules that keep the closed loop intact:
//!
//! * A path never changes *how many counts* are sent per axis: the totals and the
//!   "full `step` reports + one remainder" decomposition are exactly those of the calibrated
//!   gain model (`GainCurve::counts_for`). Only the *order* in which the x and y reports
//!   interleave and *when* they go out change. Paths are therefore monotone in both axes
//!   (a quadratic Bézier whose control point lies in the unit box), which also keeps every
//!   report single-axis (no extra diagonal acceleration).
//! * The vision loop still observes the arrival and corrects the residual, so a curved
//!   approach cannot lower click accuracy.
//! * Timing noise is bounded (clamped log-normals); keystroke intervals never go below the
//!   firmware's minimum key gap, which would drop keys.
//! * One seeded generator ([`Rng`]) drives everything, so a run can be reproduced.

use std::f64::consts::{PI, TAU};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Point;

/// SplitMix64: tiny, fast, statistically fine for timing noise, and reproducible from a seed.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Seed from the clock (non-reproducible runs).
    pub fn from_entropy() -> Self {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(1);
        Self((t as u64) ^ ((t >> 64) as u64) ^ (std::process::id() as u64).rotate_left(32))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// Standard normal (Box–Muller).
    pub fn normal(&mut self) -> f64 {
        let u1 = 1.0 - self.unit(); // (0, 1]
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
    }

    /// Log-normal with the given median and shape `sigma` (σ of the underlying normal).
    pub fn lognormal(&mut self, median: f64, sigma: f64) -> f64 {
        median * (sigma * self.normal()).exp()
    }

    /// Log-normal clamped to `[lo, hi]`.
    pub fn lognormal_in(&mut self, median: f64, sigma: f64, lo: f64, hi: f64) -> f64 {
        self.lognormal(median, sigma).clamp(lo, hi)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HumanConfig {
    pub enabled: bool,
    /// Fixed seed for reproducible runs; unset = seeded from the clock.
    pub seed: Option<u64>,
    pub path: PathHuman,
    pub click: ClickHuman,
    pub typing: TypingHuman,
}

impl Default for HumanConfig {
    fn default() -> Self {
        Self { enabled: false, seed: None, path: PathHuman::default(), click: ClickHuman::default(), typing: TypingHuman::default() }
    }
}

/// Curved, bell-speed approach to the target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PathHuman {
    /// Bow of the arc as a fraction of the move (0 = straight; ≤ 0.45). Needs both axes to move.
    pub arc: f64,
    /// Tremor amplitude in points (kept far below the click tolerance).
    pub jitter_pt: f64,
    /// Shorter moves go straight through the plain closed loop.
    pub min_distance_pt: f64,
    /// Duration model: `base_ms + per_100pt_ms · distance/100`, scaled by a log-normal.
    pub base_ms: f64,
    pub per_100pt_ms: f64,
    pub duration_sigma: f64,
    pub max_ms: f64,
}

impl Default for PathHuman {
    fn default() -> Self {
        Self { arc: 0.18, jitter_pt: 0.35, min_distance_pt: 40.0, base_ms: 180.0, per_100pt_ms: 120.0, duration_sigma: 0.15, max_ms: 1500.0 }
    }
}

/// Tap target sampling, pause before pressing, and button hold time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClickHuman {
    /// Standard deviation per axis as a fraction of the tap hit radius.
    pub target_sigma_frac: f64,
    /// Maximum radial offset as a fraction of the tap hit radius.
    pub target_max_frac: f64,
    pub pre_click_median_ms: f64,
    pub pre_click_sigma: f64,
    pub pre_click_min_ms: f64,
    pub pre_click_max_ms: f64,
    pub hold_median_ms: f64,
    pub hold_sigma: f64,
    pub hold_min_ms: f64,
    pub hold_max_ms: f64,
}

impl Default for ClickHuman {
    fn default() -> Self {
        Self {
            target_sigma_frac: 0.28,
            target_max_frac: 0.75,
            pre_click_median_ms: 90.0,
            pre_click_sigma: 0.35,
            pre_click_min_ms: 30.0,
            pre_click_max_ms: 400.0,
            hold_median_ms: 75.0,
            hold_sigma: 0.25,
            hold_min_ms: 40.0,
            hold_max_ms: 160.0,
        }
    }
}

/// Keystroke rhythm: log-normal key-to-key intervals, longer at word boundaries, before capitals
/// (Shift) and after sentence punctuation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypingHuman {
    pub key_median_ms: f64,
    pub key_sigma: f64,
    /// Never faster than this (raised to the firmware's own key gap at run time).
    pub min_interval_ms: f64,
    pub max_interval_ms: f64,
    pub word_pause_median_ms: f64,
    pub word_pause_sigma: f64,
    pub capital_pause_median_ms: f64,
    pub punct_pause_median_ms: f64,
}

impl Default for TypingHuman {
    fn default() -> Self {
        Self {
            key_median_ms: 95.0,
            key_sigma: 0.35,
            min_interval_ms: 60.0,
            max_interval_ms: 900.0,
            word_pause_median_ms: 140.0,
            word_pause_sigma: 0.4,
            capital_pause_median_ms: 60.0,
            punct_pause_median_ms: 180.0,
        }
    }
}

/// One `type` command of a humanised text: send `text` (raw, unescaped), starting `interval_ms`
/// after the previous command started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeUnit {
    pub text: String,
    pub interval_ms: u64,
}

/// Samples human-like parameters. Cheap to keep around; one per `Motion`/`Actions`.
#[derive(Debug, Clone)]
pub struct Humanizer {
    pub cfg: HumanConfig,
    rng: Rng,
}

fn sane(v: f64, default: f64) -> f64 {
    if v.is_finite() { v } else { default }
}

impl Humanizer {
    pub fn new(cfg: HumanConfig) -> Self {
        let rng = cfg.seed.map(Rng::new).unwrap_or_else(Rng::from_entropy);
        Self { cfg, rng }
    }

    pub fn active(&self) -> bool {
        self.cfg.enabled
    }

    /// Reseed (tests and reproducible demos).
    pub fn reseed(&mut self, seed: u64) {
        self.rng = Rng::new(seed);
    }

    pub fn rng(&mut self) -> &mut Rng {
        &mut self.rng
    }

    /// Sample a point around the tap center, within a bounded fraction of its hit radius.
    pub fn sample_tap_target(&mut self, x: f64, y: f64, hit_radius: f64) -> Point {
        if !self.cfg.enabled || !hit_radius.is_finite() || hit_radius <= 0.0 {
            return Point::new(x, y);
        }
        let click = &self.cfg.click;
        let max_r = (hit_radius * sane(click.target_max_frac, 0.75).clamp(0.0, 0.95)).min(24.0);
        let sigma = (hit_radius * sane(click.target_sigma_frac, 0.28).clamp(0.0, 0.5)).min(12.0);
        let dx = self.rng.normal() * sigma;
        let dy = self.rng.normal() * sigma;
        let r = dx.hypot(dy);
        let scale = if r > max_r { max_r / r } else { 1.0 };
        Point::new(x + dx * scale, y + dy * scale)
    }

    /// Pause between arriving and pressing; `base` when disabled.
    pub fn pre_click_ms(&mut self, base: u64) -> u64 {
        if !self.cfg.enabled {
            return base;
        }
        let c = &self.cfg.click;
        let (lo, hi) = (c.pre_click_min_ms.max(0.0), c.pre_click_max_ms.max(c.pre_click_min_ms));
        self.rng.lognormal_in(sane(c.pre_click_median_ms, 90.0).max(1.0), c.pre_click_sigma.clamp(0.0, 1.5), lo, hi).round() as u64
    }

    /// Button hold time of a tap; `base` when disabled.
    pub fn hold_ms(&mut self, base: u64) -> u64 {
        if !self.cfg.enabled {
            return base;
        }
        let c = &self.cfg.click;
        let (lo, hi) = (c.hold_min_ms.max(1.0), c.hold_max_ms.max(c.hold_min_ms.max(1.0)));
        self.rng.lognormal_in(sane(c.hold_median_ms, 75.0).max(1.0), c.hold_sigma.clamp(0.0, 1.5), lo, hi).round() as u64
    }

    /// Whether a move of `dist_pt` takes the curved path.
    pub fn path_applicable(&self, dist_pt: f64) -> bool {
        self.cfg.enabled && dist_pt >= self.cfg.path.min_distance_pt
    }

    /// Target duration of a curved move over `dist_pt`.
    pub fn path_duration(&mut self, dist_pt: f64) -> Duration {
        let p = &self.cfg.path;
        let nominal = (sane(p.base_ms, 180.0) + sane(p.per_100pt_ms, 120.0) * dist_pt / 100.0).max(50.0);
        let ms = self.rng.lognormal(nominal, p.duration_sigma.clamp(0.0, 0.6)).clamp(50.0, p.max_ms.max(100.0));
        Duration::from_secs_f64(ms / 1000.0)
    }

    /// Reports for a move of `tx` × `ty` counts at `step` counts per report, as
    /// `(deadline since the first report, dx, dy)` with single-axis reports only.
    ///
    /// The per-axis totals equal `tx`/`ty` exactly and consist of full `step` reports plus one
    /// remainder, the decomposition the gain model was calibrated with. `jitter` is the tremor
    /// amplitude as a fraction of each axis' move. The duration is stretched if needed so the
    /// peak report rate (1.875 × the average for this profile) never exceeds the firmware's
    /// one-report-per-`report_ms` pacing.
    pub fn path_plan(&mut self, tx: i32, ty: i32, step: i32, duration: Duration, report_ms: u64, jitter: (f64, f64)) -> (Duration, Vec<(Duration, i32, i32)>) {
        let step = step.max(1);
        let (ax, ay) = (tx.abs(), ty.abs());
        if ax == 0 && ay == 0 {
            return (Duration::ZERO, Vec::new());
        }
        let arc = self.cfg.path.arc.clamp(0.0, 0.45);
        // Control point in the unit box, off the diagonal; only meaningful with both axes moving.
        let side = if self.rng.unit() < 0.5 { -1.0 } else { 1.0 };
        let bow = if ax > 0 && ay > 0 { arc * self.rng.range(0.7, 1.3) } else { 0.0 };
        let (cx, cy) = ((0.5 + side * bow).clamp(0.0, 1.0), (0.5 - side * bow).clamp(0.0, 1.0));
        // Smooth tremor: two incommensurate sines, zero at both ends.
        let tremor: Vec<(f64, f64, f64, f64)> = (0..2).map(|_| (self.rng.range(2.5, 5.0), self.rng.range(0.0, TAU), self.rng.range(7.0, 11.0), self.rng.range(0.0, TAU))).collect();
        let (jx, jy) = (jitter.0.clamp(0.0, 0.04), jitter.1.clamp(0.0, 0.04));
        let reports_per_axis = |a: i32| (a as usize).div_ceil(step as usize);
        let n = (8 * (reports_per_axis(ax) + reports_per_axis(ay))).max(200);
        let (mut sx, mut sy) = (0i32, 0i32);
        let (mut fx_prev, mut fy_prev) = (0.0f64, 0.0f64);
        let mut out: Vec<(f64, i32, i32)> = Vec::new();
        for i in 1..=n {
            let tau = i as f64 / n as f64;
            let s = tau.powi(3) * (10.0 - 15.0 * tau + 6.0 * tau * tau); // minimum-jerk: bell-shaped speed
            let bez = |c: f64| 2.0 * c * s * (1.0 - s) + s * s;
            let env = (PI * s).sin();
            let wob = |k: usize| env * (0.6 * (TAU * tremor[k].0 * s + tremor[k].1).sin() + 0.4 * (TAU * tremor[k].2 * s + tremor[k].3).sin());
            let fx = (bez(cx) + jx * wob(0)).clamp(0.0, 1.0).max(fx_prev);
            let fy = (bez(cy) + jy * wob(1)).clamp(0.0, 1.0).max(fy_prev);
            let (fx, fy) = if i == n { (1.0, 1.0) } else { (fx, fy) };
            (fx_prev, fy_prev) = (fx, fy);
            let (target_x, target_y) = (fx * ax as f64, fy * ay as f64);
            let emit = |axis_x: bool, out: &mut Vec<(f64, i32, i32)>, sx: &mut i32, sy: &mut i32| {
                let (sent, total, target, sign) = if axis_x { (&mut *sx, ax, target_x, tx.signum()) } else { (&mut *sy, ay, target_y, ty.signum()) };
                while total - *sent > 0 && (target - *sent as f64 >= step as f64 || i == n) {
                    let d = if i == n { (total - *sent).min(step) } else { step };
                    *sent += d;
                    out.push((tau, if axis_x { d * sign } else { 0 }, if axis_x { 0 } else { d * sign }));
                }
            };
            // Alternate which axis goes first so the interleaving is not always x-then-y.
            if i % 2 == 0 {
                emit(true, &mut out, &mut sx, &mut sy);
                emit(false, &mut out, &mut sx, &mut sy);
            } else {
                emit(false, &mut out, &mut sx, &mut sy);
                emit(true, &mut out, &mut sx, &mut sy);
            }
        }
        debug_assert_eq!((sx, sy), (ax, ay));
        let floor = Duration::from_secs_f64(out.len() as f64 * report_ms as f64 * 1.9 / 1000.0);
        let planned = duration.max(floor);
        let reports = out.into_iter().map(|(tau, dx, dy)| (planned.mul_f64(tau), dx, dy)).collect();
        (planned, reports)
    }

    /// Plan a text as keystroke units. Whitespace joins the following character (a lone space
    /// would be easy to lose on the line protocol); trailing spaces join the last unit. The
    /// first unit has no delay. Every other unit starts at least `floor_ms` (the larger of the
    /// configured minimum and the firmware's key gap) after the previous one.
    pub fn plan_typing(&mut self, text: &str, firmware_gap_ms: u64) -> Vec<TypeUnit> {
        let t = self.cfg.typing.clone();
        let floor = t.min_interval_ms.max(firmware_gap_ms as f64).max(1.0);
        let ceil = t.max_interval_ms.max(floor);
        let mut units: Vec<(String, bool, bool, bool)> = Vec::new(); // text, after_space, capital, after_sentence_punct
        let mut pending = String::new();
        let mut prev: Option<char> = None;
        for c in text.chars() {
            if c == ' ' {
                pending.push(c);
                continue;
            }
            let after_space = !pending.is_empty() || prev == Some('\n');
            let punct = matches!(prev, Some('.' | '!' | '?' | ',' | ';' | ':'));
            let mut unit = std::mem::take(&mut pending);
            unit.push(c);
            units.push((unit, after_space, c.is_ascii_uppercase(), punct));
            prev = Some(c);
        }
        if !pending.is_empty() {
            match units.last_mut() {
                Some(last) => last.0.push_str(&pending),
                None => units.push((pending, false, false, false)),
            }
        }
        let sig = t.key_sigma.clamp(0.0, 1.5);
        let mut out = Vec::with_capacity(units.len());
        for (i, (text, after_space, capital, punct)) in units.into_iter().enumerate() {
            let interval = if i == 0 {
                0.0
            } else {
                let mut v = self.rng.lognormal(sane(t.key_median_ms, 95.0).max(1.0), sig);
                if after_space {
                    v += self.rng.lognormal(sane(t.word_pause_median_ms, 140.0).max(1.0), t.word_pause_sigma.clamp(0.0, 1.5));
                }
                if capital {
                    v += self.rng.lognormal(sane(t.capital_pause_median_ms, 60.0).max(1.0), sig);
                }
                if punct {
                    v += self.rng.lognormal(sane(t.punct_pause_median_ms, 180.0).max(1.0), sig);
                }
                v.clamp(floor, ceil)
            };
            out.push(TypeUnit { text, interval_ms: interval.round() as u64 });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn human(seed: u64) -> Humanizer {
        Humanizer::new(HumanConfig { enabled: true, seed: Some(seed), ..HumanConfig::default() })
    }

    fn median(v: &mut Vec<f64>) -> f64 {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    }

    #[test]
    fn disabled_by_default_and_a_no_op() {
        assert!(!HumanConfig::default().enabled);
        let mut h = Humanizer::new(HumanConfig::default());
        assert!(!h.active() && !h.path_applicable(500.0));
        assert_eq!((h.pre_click_ms(30), h.hold_ms(60)), (30, 60));
    }

    #[test]
    fn tap_target_offsets_are_seeded_and_radially_capped() {
        let center = Point::new(100.0, 200.0);
        let mut a = human(17);
        let mut b = human(17);
        a.cfg.click.target_sigma_frac = 2.0;
        a.cfg.click.target_max_frac = 2.0;
        b.cfg.click.target_sigma_frac = 0.5;
        b.cfg.click.target_max_frac = 0.95;
        for (radius, cap) in [(10.0, 9.5), (200.0, 24.0)] {
            let mut reached_cap = false;
            for _ in 0..200 {
                let sample = a.sample_tap_target(center.x, center.y, radius);
                assert_eq!(sample, b.sample_tap_target(center.x, center.y, radius));
                let offset = sample.dist(&center);
                assert!(offset > 0.0 && offset <= cap + 1e-12, "{offset}");
                reached_cap |= (offset - cap).abs() < 1e-12;
            }
            assert!(reached_cap, "expected a sample at the {cap} pt cap");
        }
    }

    #[test]
    fn tap_target_ignores_unusable_radii_and_uses_config_defaults() {
        let center = Point::new(100.0, 200.0);
        let mut a = human(17);
        let mut b = human(17);
        a.cfg.enabled = false;
        assert_eq!(a.sample_tap_target(center.x, center.y, 10.0), center);
        a.cfg.enabled = true;
        for radius in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(a.sample_tap_target(center.x, center.y, radius), center);
        }
        let old: HumanConfig = toml::from_str("[click]\nhold_median_ms = 90.0").unwrap();
        assert_eq!(old.click.target_sigma_frac, 0.28);
        assert_eq!(old.click.target_max_frac, 0.75);
        assert_eq!(old.click.hold_median_ms, 90.0);
        a.cfg.click.target_sigma_frac = f64::NAN;
        a.cfg.click.target_max_frac = f64::INFINITY;
        assert_eq!(
            a.sample_tap_target(center.x, center.y, 10.0),
            b.sample_tap_target(center.x, center.y, 10.0),
        );
    }

    #[test]
    fn rng_is_reproducible_and_uniform_enough() {
        let (mut a, mut b, mut c) = (Rng::new(7), Rng::new(7), Rng::new(8));
        let va: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        assert_eq!(va, (0..16).map(|_| b.next_u64()).collect::<Vec<_>>());
        assert_ne!(va, (0..16).map(|_| c.next_u64()).collect::<Vec<_>>());
        let mut r = Rng::new(1);
        let xs: Vec<f64> = (0..20000).map(|_| r.unit()).collect();
        assert!(xs.iter().all(|x| (0.0..1.0).contains(x)));
        let mean = xs.iter().sum::<f64>() / xs.len() as f64;
        assert!((mean - 0.5).abs() < 0.01, "{mean}");
    }

    #[test]
    fn normal_and_lognormal_have_the_requested_shape() {
        let mut r = Rng::new(42);
        let n: Vec<f64> = (0..40000).map(|_| r.normal()).collect();
        let mean = n.iter().sum::<f64>() / n.len() as f64;
        let sd = (n.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n.len() as f64).sqrt();
        assert!(mean.abs() < 0.02 && (sd - 1.0).abs() < 0.02, "{mean} {sd}");
        let mut l: Vec<f64> = (0..40000).map(|_| r.lognormal(100.0, 0.4)).collect();
        let m = median(&mut l);
        assert!((m - 100.0).abs() < 2.0, "median {m}");
        // Right-skewed: mean above the median, by exp(sigma^2/2) ≈ 1.083.
        let mean = l.iter().sum::<f64>() / l.len() as f64;
        assert!((mean / m - (0.4f64 * 0.4 / 2.0).exp()).abs() < 0.02, "{mean} {m}");
        let c: Vec<f64> = (0..5000).map(|_| r.lognormal_in(100.0, 1.0, 50.0, 150.0)).collect();
        assert!(c.iter().all(|v| (50.0..=150.0).contains(v)));
    }

    #[test]
    fn click_timings_stay_inside_their_bounds() {
        let mut h = human(3);
        let (mut pre, mut hold) = (Vec::new(), Vec::new());
        for _ in 0..10000 {
            pre.push(h.pre_click_ms(30) as f64);
            hold.push(h.hold_ms(60) as f64);
        }
        let c = h.cfg.click.clone();
        assert!(pre.iter().all(|v| *v >= c.pre_click_min_ms && *v <= c.pre_click_max_ms));
        assert!(hold.iter().all(|v| *v >= c.hold_min_ms && *v <= c.hold_max_ms));
        assert!((median(&mut pre) - c.pre_click_median_ms).abs() < 5.0);
        assert!((median(&mut hold) - c.hold_median_ms).abs() < 4.0);
        // Not constant: a distribution, not a fixed number.
        assert!(pre.iter().any(|v| *v != pre[0]));
    }

    #[test]
    fn hostile_config_values_are_contained() {
        let mut cfg = HumanConfig { enabled: true, seed: Some(1), ..HumanConfig::default() };
        cfg.click.pre_click_median_ms = f64::NAN;
        cfg.click.hold_sigma = 1e9;
        cfg.click.hold_max_ms = 5.0; // below the minimum
        cfg.typing.min_interval_ms = f64::NAN.max(60.0);
        let mut h = Humanizer::new(cfg);
        for _ in 0..200 {
            assert!(h.pre_click_ms(30) <= 400);
            assert!(h.hold_ms(60) >= 40);
        }
    }

    fn path(seed: u64, tx: i32, ty: i32, step: i32) -> (Duration, Vec<(Duration, i32, i32)>) {
        { let mut h = human(seed); let d = h.path_duration(300.0); h.path_plan(tx, ty, step, d, 15, (0.01, 0.01)) }
    }

    #[test]
    fn a_path_keeps_the_calibrated_decomposition() {
        for (tx, ty, step) in [(237, 118, 10), (-95, 301, 10), (53, 0, 10), (0, -41, 5), (7, 7, 10), (400, -400, 40)] {
            let (planned, reports) = path(5, tx, ty, step);
            assert!(!reports.is_empty());
            let (sx, sy): (i32, i32) = reports.iter().fold((0, 0), |a, r| (a.0 + r.1, a.1 + r.2));
            assert_eq!((sx, sy), (tx, ty), "totals must equal the planned counts");
            // Single-axis reports only; full steps plus at most one remainder per axis.
            assert!(reports.iter().all(|r| (r.1 == 0) != (r.2 == 0)));
            for axis in [0, 1] {
                let sizes: Vec<i32> = reports.iter().map(|r| if axis == 0 { r.1 } else { r.2 }.abs()).filter(|v| *v != 0).collect();
                assert!(sizes.iter().all(|s| *s <= step));
                assert!(sizes.iter().filter(|s| **s < step).count() <= 1, "{sizes:?}");
                // Direction never reverses (monotone path).
                let signs: Vec<i32> = reports.iter().map(|r| if axis == 0 { r.1 } else { r.2 }.signum()).filter(|v| *v != 0).collect();
                assert!(signs.windows(2).all(|w| w[0] == w[1]));
            }
            assert!(reports.windows(2).all(|w| w[0].0 <= w[1].0));
            assert!(reports.last().unwrap().0 <= planned);
            // The firmware sends one report per report_ms: the plan must leave room for it.
            assert!(planned.as_secs_f64() * 1000.0 >= reports.len() as f64 * 15.0 * 1.9 - 1e-6);
        }
    }

    #[test]
    fn a_path_is_curved_and_bell_shaped() {
        let (planned, reports) = path(11, 300, 300, 10);
        let n = reports.len();
        // Progress per axis over time: x and y fractions differ somewhere (an arc, not the diagonal).
        let (mut x, mut y, mut worst) = (0.0f64, 0.0f64, 0.0f64);
        for r in &reports {
            x += r.1 as f64 / 300.0;
            y += r.2 as f64 / 300.0;
            worst = worst.max((x - y).abs());
        }
        assert!(worst > 0.06, "path hugs the diagonal: {worst}");
        // Bell-shaped speed: far more reports in the middle tenth than in the first and last tenth.
        let in_window = |lo: f64, hi: f64| reports.iter().filter(|r| { let f = r.0.as_secs_f64() / planned.as_secs_f64(); f >= lo && f < hi }).count();
        let (start, mid, end) = (in_window(0.0, 0.1), in_window(0.45, 0.55), in_window(0.9, 1.01));
        assert!(mid > 2 * start && mid > 2 * end, "start {start} mid {mid} end {end} of {n}");
    }

    #[test]
    fn single_axis_moves_cannot_arc_but_still_complete() {
        let (_, reports) = path(2, 120, 0, 10);
        assert!(reports.iter().all(|r| r.2 == 0));
        assert_eq!(reports.iter().map(|r| r.1).sum::<i32>(), 120);
    }

    #[test]
    fn paths_are_reproducible_from_a_seed_and_differ_across_seeds() {
        assert_eq!(path(9, 200, 140, 10), path(9, 200, 140, 10));
        assert_ne!(path(9, 200, 140, 10).1, path(10, 200, 140, 10).1);
    }

    #[test]
    fn path_duration_follows_distance_within_bounds() {
        let mut h = human(4);
        let mut near: Vec<f64> = (0..400).map(|_| h.path_duration(60.0).as_secs_f64()).collect();
        let mut far: Vec<f64> = (0..400).map(|_| h.path_duration(700.0).as_secs_f64()).collect();
        assert!(median(&mut far) > median(&mut near));
        assert!(near.iter().chain(&far).all(|d| *d >= 0.05 && *d <= 1.5));
        assert!(h.path_applicable(40.0) && !h.path_applicable(39.0));
    }

    fn rebuilt(units: &[TypeUnit]) -> String {
        units.iter().map(|u| u.text.as_str()).collect()
    }

    #[test]
    fn typing_never_goes_below_the_floor_and_preserves_the_text() {
        let text = "Hello, World. This is  a test of Typing\nwith  newlines and Capitals!  ";
        for gap in [0u64, 60, 80, 150] {
            let mut h = human(21);
            let units = h.plan_typing(text, gap);
            assert_eq!(rebuilt(&units), text);
            assert_eq!(units[0].interval_ms, 0);
            let floor = (h.cfg.typing.min_interval_ms as u64).max(gap);
            assert!(units[1..].iter().all(|u| u.interval_ms >= floor && u.interval_ms <= h.cfg.typing.max_interval_ms.max(floor as f64) as u64), "gap {gap}");
        }
    }

    #[test]
    fn typing_pauses_at_word_boundaries_capitals_and_punctuation() {
        let mut h = human(8);
        let text = "aaaaaaaa bbbbbbbb cccccccc dddddddd ".repeat(40);
        let units = h.plan_typing(&text, 20);
        let (mut within, mut boundary) = (Vec::new(), Vec::new());
        for u in &units[1..] {
            if u.text.starts_with(' ') { boundary.push(u.interval_ms as f64) } else { within.push(u.interval_ms as f64) }
        }
        let avg = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len() as f64;
        assert!(avg(&boundary) > avg(&within) + 80.0, "{} vs {}", avg(&boundary), avg(&within));
        // Capitals take longer than lower-case letters.
        let caps = h.plan_typing(&"aAbBcC".repeat(200), 20);
        let (mut up, mut low) = (Vec::new(), Vec::new());
        for u in &caps[1..] {
            if u.text.chars().next().unwrap().is_ascii_uppercase() { up.push(u.interval_ms as f64) } else { low.push(u.interval_ms as f64) }
        }
        assert!(avg(&up) > avg(&low) + 30.0);
        // And a sentence stop is followed by a longer pause.
        let st = h.plan_typing(&"a.bcdefghij".repeat(100), 20);
        let (mut after, mut other) = (Vec::new(), Vec::new());
        for (i, u) in st.iter().enumerate().skip(1) {
            if st[i - 1].text == "." { after.push(u.interval_ms as f64) } else { other.push(u.interval_ms as f64) }
        }
        assert!(avg(&after) > avg(&other) + 60.0);
    }

    #[test]
    fn typing_is_reproducible_and_log_normal_in_the_bulk() {
        let text = "the quick brown fox jumps over the lazy dog ".repeat(30);
        assert_eq!(human(5).plan_typing(&text, 40), human(5).plan_typing(&text, 40));
        assert_ne!(human(5).plan_typing(&text, 40), human(6).plan_typing(&text, 40));
        let units = human(5).plan_typing(&"abcdefghij".repeat(500), 20);
        let mut v: Vec<f64> = units[1..].iter().map(|u| u.interval_ms as f64).collect();
        let m = median(&mut v);
        assert!((m - 95.0).abs() < 4.0, "median {m}");
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        assert!(mean > m, "right-skewed");
    }

    #[test]
    fn leading_and_lone_spaces_are_never_sent_alone() {
        let mut h = human(1);
        for text in ["  a", "a   ", "   ", " a b "] {
            let units = h.plan_typing(text, 0);
            assert_eq!(rebuilt(&units), text);
            assert!(units.iter().all(|u| u.text.chars().any(|c| c != ' ')) || text.trim().is_empty());
        }
    }
}
