// Modified by LumaPort: local recovery, calibrated report planning, interruptible drag waits, live repeat checks and ACK-based calibration.
//! Motion: turn "put the pointer at (x, y) iPhone points" into relative HID mouse moves.
//!
//! iOS has no absolute pointer for HID mice and applies **pointer acceleration**: the distance
//! the pointer travels per HID count depends on how fast the counts arrive. Apple offers no
//! switch to turn it off on iPhone (only *Tracking Speed* in Settings > General > Trackpad &
//! Mouse, and *Tracking Sensitivity* in AssistiveTouch). So we make the input as boring as
//! possible and calibrate what is left:
//!
//! 1. **Fixed step, fixed interval.** Every report carries the same magnitude (`step` counts)
//!    at a fixed rate (the firmware aligns the report interval to the BLE connection interval,
//!    one report per connection event, so iOS sees a constant velocity, not bursts).
//! 2. **One axis at a time.** The firmware's `move dx dy` sends `(±step, ±step)` reports while
//!    both axes have counts left, i.e. diagonal reports with magnitude √2·step — those are
//!    faster and get *more* acceleration than the axis-aligned reports of the same move. That is
//!    why `move 120 250` after a square overshot. We send `move dx 0` then `move 0 dy`, so every
//!    report is `(±step, 0)` or `(0, ±step)` plus one short remainder report.
//! 3. **Per-magnitude gain.** The remaining non-linearity is captured by a small gain curve:
//!    points (pt) per count as a function of report magnitude ([`GainCurve`]). A move of
//!    `n·step + r` counts travels `n·step·g(step) + r·g(r)`. Calibrate `g` at `step` and at a
//!    couple of small magnitudes (the remainder).
//! 4. **Re-home often.** Each open-loop move starts from the top-left corner (`home` pushes the
//!    pointer into it), so errors never accumulate.
//! 5. **Close the loop when frames exist.** With a [`CursorFeedback`] (vision), the measured
//!    position replaces the prediction and a correction move is sent (≤ `max_iter` rounds).

pub mod config;
mod diagonal;
pub mod gain;
pub mod humanize;
pub mod sim;
pub mod timing;

use anyhow::{anyhow, bail, Result};

pub use config::{MotionConfig, Screen};
pub use gain::GainCurve;
pub use timing::{Evidence, LocateTiming, LoopTuning, MoveTiming, ProbePolicy, RecoveryPolicy, Stage, TimingTotals};

use std::time::{Duration, Instant};

/// A position in the configured screen coordinate map.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn dist(&self, o: &Point) -> f64 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2)).sqrt()
    }
}

/// What motion needs from the device. Implemented on top of the link client by `iphone-mcp-action`.
pub trait MouseIo {
    /// `pace <step> <interval|auto>`; `interval_ms = None` lets the firmware align to BLE.
    fn set_pace(&mut self, step: u8, interval_ms: Option<u16>) -> Result<()>;
    /// Relative move in HID counts (firmware splits it into `step`-sized reports).
    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()>;
    /// Push the pointer into the top-left corner.
    fn home(&mut self) -> Result<()>;
    fn press(&mut self) -> Result<()>;
    fn release(&mut self) -> Result<()>;
    /// Called during long waits between drag reports. Never transmits input.
    fn check_active(&self) -> Result<()> { Ok(()) }
}

/// Reserved closed-loop input: where the pointer actually is (from vision), in points.
/// `hint` is the predicted position, so a detector can search near it first.
pub trait CursorFeedback {
    /// Live feedback must reject pre-move observations; offline simulations may use snapshots.
    fn requires_fresh(&self) -> bool { false }
    /// A bound desktop source scanned for the ring without seeing any pointer.
    fn idle_pointer_hidden(&self) -> bool { false }
    /// Whether the last stable observation was captured during this operation.
    fn observed_since(&self, _since: std::time::SystemTime) -> bool { false }
    fn locate(&mut self, hint: Option<Point>) -> Result<Option<Point>>;
    /// Like `locate`, but wait until the pointer has stopped moving (frames since `since` agree
    /// within ~2 pt, or the picture stopped changing), with a timeout. Default: plain `locate`.
    fn locate_stable(&mut self, hint: Option<Point>, since: Option<std::time::SystemTime>) -> Result<Option<Point>> {
        let _ = since;
        self.locate(hint)
    }
    /// The origin lets live sources distinguish a late mirror from a genuine
    /// undershoot. A plain feedback implementation keeps its existing policy.
    fn locate_after_move(&mut self, _from: Point, expected: Point, since: std::time::SystemTime) -> Result<Option<Point>> {
        self.locate_stable(Some(expected), Some(since))
    }
    /// How trustworthy the last stable observation is (feeds [`ProbePolicy::OnDoubt`]).
    fn evidence(&self) -> Evidence { Evidence::default() }
    /// A live desktop source can require stronger identity evidence than
    /// a single shape score before skipping the repeated-target excursion.
    fn repeat_confirmed(&self) -> bool {
        self.evidence().confidence.is_some_and(|c| c >= 0.91)
    }
    /// Time breakdown of the last `locate_stable` call (cleared by reading it).
    fn take_timing(&mut self) -> LocateTiming { LocateTiming::default() }
    /// Local re-detect after the strict detector lost the pointer: relaxed limits, only rings within
    /// `radius_pt` of `hint`, on a frame captured at or after `since`. Default: not supported.
    fn locate_near(&mut self, hint: Point, radius_pt: f64, since: std::time::SystemTime) -> Result<Option<Point>> {
        let _ = (hint, radius_pt, since);
        Ok(None)
    }
    /// Start active identity verification from a fresh, unique observation. Unsupported
    /// feedback fails closed; coordinate agreement by itself is not motion evidence.
    fn begin_motion_verification(&mut self, _at: Point, _since: std::time::SystemTime) -> Result<bool> { Ok(false) }
    fn verify_motion_transition(&mut self, _from: Point, _to: Point, _since: std::time::SystemTime) -> Result<bool> { Ok(false) }
    /// One-word reason the last detection found nothing (for error messages and the trace).
    fn miss_reason(&self) -> Option<String> { None }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MoveReport {
    pub target: Point,
    pub requires_motion_verification: bool,
    /// Open-loop prediction of the final position.
    pub predicted: Point,
    /// Last measured position (closed loop only).
    pub observed: Option<Point>,
    /// |observed − target| if observed, in points.
    pub error_pt: Option<f64>,
    /// Correction rounds actually sent.
    pub corrections: u32,
    pub mode: &'static str,
    /// Where the time went (closed-loop moves; open-loop moves only carry an empty record).
    pub timing: MoveTiming,
}

/// A move from a reused (remembered) pointer position that lands farther than
/// `max(REUSE_MISMATCH_MIN_PT, REUSE_MISMATCH_FRAC × travel)` from the gain model's prediction means the
/// memory was stale; the remembered position is dropped and the pointer is located afresh.
/// Normal first-move errors are a few percent of the travel (measured ≈1.5 %), so this is generous.
pub const REUSE_MISMATCH_MIN_PT: f64 = 15.0;
pub const REUSE_MISMATCH_FRAC: f64 = 0.3;

/// Error above which the fast loop is not trusted and the slow home-based loop takes over.
const FAST_FALLBACK_ERR_PT: f64 = 12.0;
// Hard per-operation bounds, including configurations with an excessive correction count.
const MAX_CLOSED_CORRECTIONS: u32 = 4;

/// Estimated error of an open-loop nudge: relative to its length plus quantisation. These are
/// *estimates* (measured fast-loop first-move error is ≈1.5–3 %); experiment E3 replaces them.
pub const BLIND_REL_ERR: f64 = 0.05;
pub const BLIND_ABS_ERR_PT: f64 = 2.0;
/// Local recovery search radius: `max(RECOVER_MIN_RADIUS_PT, RECOVER_FRAC × travel)`, capped.
const RECOVER_MIN_RADIUS_PT: f64 = 15.0;
const RECOVER_FRAC: f64 = 0.15;
const RECOVER_MAX_RADIUS_PT: f64 = 40.0;

pub struct Motion {
    pub cfg: MotionConfig,
    pos: Option<Point>,
    pace_set: bool,
    /// Session gain correction learnt by the closed loop (multiplies the curves), per axis.
    adapt: (f64, f64),
    /// Start point and model-predicted displacement of the last axis moves (for adaptation).
    last_move: Option<(Point, f64, f64)>,
    /// Calibrate from a raw-count bootstrap instead of `move_to(start)` (real phones: the model is
    /// far off before the first calibration). Set for live frame sources.
    pub bootstrap: bool,
    /// Milliseconds the firmware needs per queued HID report (BLE connection event, 15-30 ms). When
    /// non-zero, the closed loop waits for the queued reports to be sent before it looks at the
    /// picture (a 1800-count move is ~180 reports = several seconds); 0 for simulations.
    pub report_ms: u64,
    pending_reports: u64,
    /// Fast closed loop (live frames with a reliable detector): start from the *seen* pointer
    /// position instead of re-homing, move coarse (big reports, high gain) then fine, and look only
    /// after the pointer has stopped. Falls back to the home-based loop when the pointer is not seen.
    pub fast: bool,
    /// Opt-in to conservative combined mouse reports for the desktop only.
    pub desktop_vectors: bool,
    pace_now: Option<u8>,
    /// Online gain adaptation in the fast loop (EMA of observed/predicted displacement).
    pub adapt_online: bool,
    /// Gains changed since the last `take_dirty` (the caller persists them).
    dirty: bool,
    /// Consecutive big model misses; 3 in a row ask for a recalibration.
    bad_streak: u32,
    pub needs_recalibration: bool,
    /// Efficiency knobs of the fast loop (defaults = original behaviour).
    pub tuning: LoopTuning,
    /// Last pointer position confirmed by a fresh observation, and when.
    last_observed: Option<(Point, Instant)>,
    timing: MoveTiming,
    /// Start of the current positioning (for `move_budget_ms`).
    move_started: Option<Instant>,
    /// Error bound of the last `move_to_via` open-loop nudge, in points.
    blind_bound: Option<f64>,
    /// Human-like paths (`[humanize]`); None = machine-precise behaviour.
    pub human: Option<humanize::Humanizer>,
}

/// A stage that ended with an observation: its timing and how trustworthy the observation was.
fn observed_stage(kind: &'static str, fb: &mut dyn CursorFeedback) -> Stage {
    let mut stage = Stage::new(kind).with_locate(fb.take_timing());
    if stage.frames > 0 {
        stage.evidence = Some(fb.evidence());
    }
    stage
}

enum HumanLeg {
    Skipped,
    Arrived(Point),
    Lost,
}

// Clock injection keeps the timing contract deterministic in simulation.
trait DragClock {
    fn elapsed(&self) -> std::time::Duration;
    fn sleep(&mut self, duration: std::time::Duration);
}

struct RealDragClock(std::time::Instant);
impl DragClock for RealDragClock {
    fn elapsed(&self) -> std::time::Duration { self.0.elapsed() }
    fn sleep(&mut self, duration: std::time::Duration) { std::thread::sleep(duration); }
}

/// Invert smoothstep (3t² - 2t³): equal spatial steps accelerate then decelerate in time.
fn eased_time(progress: f64) -> f64 {
    if progress <= 0.0 { return 0.0; }
    if progress >= 1.0 { return 1.0; }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let t = (lo + hi) / 2.0;
        if t * t * (3.0 - 2.0 * t) < progress { lo = t; } else { hi = t; }
    }
    (lo + hi) / 2.0
}

impl Motion {
    pub fn new(cfg: MotionConfig) -> Self {
        Self {
            cfg,
            pos: None,
            pace_set: false,
            adapt: (1.0, 1.0),
            last_move: None,
            bootstrap: false,
            report_ms: 0,
            pending_reports: 0,
            fast: false,
            desktop_vectors: false,
            pace_now: None,
            adapt_online: false,
            dirty: false,
            bad_streak: 0,
            needs_recalibration: false,
            tuning: LoopTuning::default(),
            last_observed: None,
            timing: MoveTiming::new(),
            move_started: None,
            blind_bound: None,
            human: None,
        }
    }

    /// Error bound (pt) of the open-loop nudge at the end of the last [`move_to_via`](Self::move_to_via).
    pub fn last_blind_bound(&self) -> Option<f64> {
        self.blind_bound
    }

    fn check_budget(&self, what: &str) -> Result<()> {
        let b = self.tuning.move_budget_ms;
        if b == 0 {
            return Ok(());
        }
        if let Some(t) = self.move_started {
            let spent = t.elapsed().as_millis() as u64;
            if spent > b {
                bail!("move_budget_exceeded: {spent} ms spent (budget {b} ms) {what}");
            }
        }
        Ok(())
    }

    /// Local pointer recovery (never `home`): look again near `expect` with relaxed detection; if the
    /// pointer is still not visible, wiggle it once (a moving pointer is drawn differently from an
    /// idle one) and look again. `None` = give up.
    fn recover_local(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, expect: Point, travel_pt: f64, moved_at: std::time::SystemTime) -> Result<Option<Point>> {
        self.check_budget("before pointer recovery")?;
        let radius = (RECOVER_FRAC * travel_pt).max(RECOVER_MIN_RADIUS_PT).min(RECOVER_MAX_RADIUS_PT);
        log::info!("pointer lost: local recovery near ({:.1},{:.1}) radius {:.0} pt", expect.x, expect.y, radius);
        let t = Instant::now();
        let mut found = fb.locate_near(expect, radius, moved_at)?;
        let mut stage = Stage::new("recover");
        stage.wait_frame_ms = timing::ms(t.elapsed());
        self.timing.push(stage);
        if found.is_none() && fb.requires_fresh() {
            self.check_budget("before the recovery wiggle")?;
            let t_send = Instant::now();
            self.pace_to(io, 5)?;
            io.move_rel(5, 0)?;
            io.move_rel(-5, 0)?;
            let send = t_send.elapsed();
            let completed = std::time::SystemTime::now();
            found = fb.locate_stable(Some(expect), Some(completed))?;
            if found.is_none() {
                found = fb.locate_near(expect, radius + 10.0, completed)?;
            }
            let mut stage = observed_stage("wiggle", fb);
            stage.send_ms = timing::ms(send);
            self.timing.push(stage);
        }
        match found {
            Some(p) if p.dist(&expect) <= radius + 10.0 => {
                log::info!("pointer recovered at ({:.1},{:.1})", p.x, p.y);
                Ok(Some(p))
            }
            Some(p) => {
                log::warn!("recovery found a ring {:.0} pt from the prediction; ignoring it", p.dist(&expect));
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Anchor + open-loop nudge: bring the pointer to the visible anchor `via` with the closed loop,
    /// then cover the (short) remaining distance to `target` blind. Nothing is seen at `target`, so
    /// the report carries `mode = "blind_nudge"`, `error_pt = None` and the estimated error bound
    /// ([`last_blind_bound`](Self::last_blind_bound)); the caller must accept that bound.
    /// A lost anchor approach is returned as the closed loop reports it (`closed_loop_lost`).
    pub fn move_to_via(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, via: Point, target: Point, max_blind_pt: f64) -> Result<MoveReport> {
        self.check_on_screen(target)?;
        let d = via.dist(&target);
        if d > max_blind_pt {
            bail!("blind_nudge_too_long: anchor ({:.0},{:.0}) is {d:.0} pt from the target ({:.0},{:.0}), limit {max_blind_pt:.0} pt", via.x, via.y, target.x, target.y);
        }
        self.blind_bound = None;
        let mut rep = self.move_to_closed(io, fb, via)?;
        if rep.mode != "closed_loop" {
            return Ok(rep);
        }
        let Some(seen) = rep.observed else { return Ok(rep) };
        let (gx, gy) = (self.cfg.gain_x.clone(), self.cfg.gain_y.clone());
        let mut expect = seen;
        let mut sent = false;
        for (axis, gain) in [(Axis::X, &gx), (Axis::Y, &gy)] {
            let dd = match axis {
                Axis::X => target.x - seen.x,
                Axis::Y => target.y - seen.y,
            };
            if dd.abs() < 1.0 {
                continue;
            }
            let step = Self::step_for(dd);
            let (counts, predicted) = gain.counts_for(dd, step);
            if counts == 0 {
                continue;
            }
            self.pace_to(io, step)?;
            match axis {
                Axis::X => {
                    io.move_rel(counts, 0)?;
                    expect.x += predicted;
                }
                Axis::Y => {
                    io.move_rel(0, counts)?;
                    expect.y += predicted;
                }
            }
            sent = true;
        }
        let nudge = seen.dist(&target);
        let bound = BLIND_ABS_ERR_PT + BLIND_REL_ERR * nudge + expect.dist(&target);
        self.blind_bound = Some(bound);
        self.pos = Some(expect);
        self.last_observed = None; // nothing was seen at the new position
        rep.target = target;
        rep.predicted = expect;
        rep.observed = None;
        rep.error_pt = None;
        rep.mode = "blind_nudge";
        if rep.requires_motion_verification { self.forget(); }
        if sent {
            rep.corrections += 1;
        }
        Ok(rep)
    }

    /// Believed pointer position (None = unknown, next move re-homes).
    pub fn position(&self) -> Option<Point> {
        self.pos
    }

    /// True once if the online adaptation changed the gains (so they should be saved).
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Learn from one fast-loop move: `moves` = (axis, step, from-coordinate, predicted pt).
    fn learn_fast(&mut self, moves: &[(Axis, u8, f64, f64)], new: Point) {
        for &(axis, step, from, pred) in moves {
            if pred.abs() < 30.0 {
                continue; // too short to measure a ratio
            }
            let now = if axis == Axis::X { new.x } else { new.y };
            let ratio = (now - from) / pred;
            if !(0.75..=1.33).contains(&ratio) {
                self.bad_streak += 1;
                if self.bad_streak >= 3 {
                    self.needs_recalibration = true;
                }
            } else {
                self.bad_streak = 0;
            }
            if !self.adapt_online || step < 10 || !(0.6..=1.6).contains(&ratio) {
                continue; // outlier (edge clamp, lost frame) or the noisy small-step regime
            }
            let (bx, by) = (
                self.cfg.base_gain_x.get_or_insert_with(|| self.cfg.gain_x.clone()).clone(),
                self.cfg.base_gain_y.get_or_insert_with(|| self.cfg.gain_y.clone()).clone(),
            );
            let ok = if axis == Axis::X {
                self.cfg.gain_x.nudge(step as f64, ratio, 0.2, &bx, 0.7, 1.4)
            } else {
                self.cfg.gain_y.nudge(step as f64, ratio, 0.2, &by, 0.7, 1.4)
            };
            self.dirty |= ok;
        }
    }

    /// Forget the position (e.g. after something else moved the pointer).
    pub fn forget(&mut self) {
        self.pos = None;
        self.last_observed = None;
        self.pace_set = false;
        self.pace_now = None;
    }

    fn ensure_pace(&mut self, io: &mut dyn MouseIo) -> Result<()> {
        if !self.pace_set {
            io.set_pace(self.cfg.step, self.cfg.interval_ms)?;
            self.pace_set = true;
        }
        Ok(())
    }

    pub fn check_on_screen(&self, p: Point) -> Result<()> {
        let s = self.cfg.screen;
        if !(0.0..=s.w).contains(&p.x)
            || !(0.0..=s.h).contains(&p.y)
            || !p.x.is_finite()
            || !p.y.is_finite()
        {
            bail!(
                "point ({}, {}) is outside the screen 0..={} × 0..={} pt",
                p.x,
                p.y,
                s.w,
                s.h
            );
        }
        Ok(())
    }

    /// Move from a known pointer position to a parking point without observing the arrival.
    /// Returns the position predicted by the gain model.
    pub fn park_from(&mut self, io: &mut dyn MouseIo, from: Point, to: Point) -> Result<Point> {
        self.unobserved_from(io, from, to, false)
    }

    /// Position an explicitly opted-in estimated tap. Parking and streamed
    /// drag segments must not inherit the tap-specific shortcuts.
    pub fn estimate_from(&mut self, io: &mut dyn MouseIo, from: Point, to: Point) -> Result<Point> {
        self.unobserved_from(io, from, to, true)
    }

    fn unobserved_from(&mut self, io: &mut dyn MouseIo, from: Point, to: Point, estimate: bool) -> Result<Point> {
        self.check_on_screen(to)?;
        self.last_observed = None;
        self.pos = None;
        let short = if estimate {
            self.fast_single_report(from, to).or_else(|| self.paired_reports(from, to))
        } else { None };
        if let Some(plan) = short.or_else(|| self.diagonal(from, to)) {
            if self.pace_set {
                self.pace_set = false;
                self.pace_now = None;
            }
            self.pace_to(io, plan.step)?;
            io.move_rel(plan.counts.0, plan.counts.1)?;
            self.pos = Some(plan.predicted);
            return Ok(plan.predicted);
        }
        let mut expected = from;
        for (axis, delta) in [(Axis::X, to.x - from.x), (Axis::Y, to.y - from.y)] {
            if delta.abs() < 1.0 {
                continue;
            }
            let step = Self::step_for(delta);
            let gain = match axis {
                Axis::X => &self.cfg.gain_x,
                Axis::Y => &self.cfg.gain_y,
            };
            let (counts, predicted) = gain.counts_for(delta, step);
            if counts == 0 {
                continue;
            }
            // A fixed-pace operation may have overwritten the last dynamic pace.
            if self.pace_set {
                self.pace_set = false;
                self.pace_now = None;
            }
            if let Err(err) = self.pace_to(io, step) {
                self.pace_now = None;
                return Err(err);
            }
            match axis {
                Axis::X => {
                    io.move_rel(counts, 0)?;
                    expected.x += predicted;
                }
                Axis::Y => {
                    io.move_rel(0, counts)?;
                    expected.y += predicted;
                }
            }
        }
        self.pos = Some(expected);
        Ok(expected)
    }

    pub fn home(&mut self, io: &mut dyn MouseIo) -> Result<Point> {
        self.ensure_pace(io)?;
        io.home()?;
        self.last_observed = None;
        self.pending_reports += 40; // the firmware sends 40 (-127,-127) reports
        self.pos = Some(self.cfg.home_origin);
        Ok(self.cfg.home_origin)
    }

    /// Counts for an axis displacement, and the displacement the model predicts for them.
    pub fn plan_axis(&self, d_pt: f64, curve: &GainCurve) -> (i32, f64) {
        curve.counts_for(d_pt, self.cfg.step)
    }

    /// Session gain correction factors learnt by the closed loop.
    pub fn adaptation(&self) -> (f64, f64) {
        self.adapt
    }

    fn curves(&self) -> (GainCurve, GainCurve) {
        let (mut gx, mut gy) = (self.cfg.gain_x.clone(), self.cfg.gain_y.clone());
        gx.scale(self.adapt.0);
        gy.scale(self.adapt.1);
        (gx, gy)
    }

    /// Relative move by (dx, dy) points from the current position, axis by axis.
    fn move_by(&mut self, io: &mut dyn MouseIo, from: Point, dx: f64, dy: f64) -> Result<Point> {
        let (gx, gy) = self.curves();
        let (cx, px) = self.plan_axis(dx, &gx);
        let (cy, py) = self.plan_axis(dy, &gy);
        self.last_move = Some((from, px, py));
        self.last_observed = None;
        let step = self.cfg.step.max(1) as u64;
        if cx != 0 {
            io.move_rel(cx, 0)?;
            self.pending_reports += (cx.unsigned_abs() as u64).div_ceil(step);
        }
        if cy != 0 {
            io.move_rel(0, cy)?;
            self.pending_reports += (cy.unsigned_abs() as u64).div_ceil(step);
        }
        let s = self.cfg.screen;
        let p = Point::new((from.x + px).clamp(0.0, s.w), (from.y + py).clamp(0.0, s.h));
        self.pos = Some(p);
        Ok(p)
    }

    /// Open loop: (re-home if configured or position unknown) then move to `target`.
    pub fn move_to(&mut self, io: &mut dyn MouseIo, target: Point) -> Result<MoveReport> {
        self.check_on_screen(target)?;
        self.ensure_pace(io)?;
        let from = match (self.cfg.rehome_every_move, self.pos) {
            (false, Some(p)) => p,
            _ => self.home(io)?,
        };
        let predicted = self.move_by(io, from, target.x - from.x, target.y - from.y)?;
        Ok(MoveReport {
            target,
            requires_motion_verification: false,
            predicted,
            observed: None,
            error_pt: None,
            corrections: 0,
            mode: "open_loop",
            timing: MoveTiming::new(),
        })
    }

    /// Report magnitude for a remaining distance: big reports (high gain, few reports) far away,
    /// small ones (fine, low gain) near the target.
    fn step_for(d: f64) -> u8 {
        let d = d.abs();
        if d > 80.0 {
            40
        } else if d > 25.0 {
            20
        } else if d > 8.0 {
            10
        } else {
            5
        }
    }

    fn pace_to(&mut self, io: &mut dyn MouseIo, step: u8) -> Result<()> {
        if self.pace_now != Some(step) {
            io.set_pace(step, self.cfg.interval_ms)?;
            self.pace_now = Some(step);
        }
        Ok(())
    }

    /// Refresh a static same-point target at most once. No button command is issued. The
    /// excursion is one axis, <= 12 configured points and <= 20 counts at step 5 (four reports).
    /// Both departure and return require live post-command observations; a frozen stream fails.
    fn probe_departure(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, from: Point) -> Result<Point> {
        let screen = self.cfg.screen;
        let (dx, dy) = if from.x + 12.0 <= screen.w { (12.0, 0.0) }
            else if from.x >= 12.0 { (-12.0, 0.0) }
            else if from.y + 12.0 <= screen.h { (0.0, 12.0) }
            else if from.y >= 12.0 { (0.0, -12.0) }
            else { bail!("no on-screen room for cursor refresh; not clicking"); };
        let (gx, gy) = self.curves();
        let curve = if dx != 0.0 { &gx } else { &gy };
        let (counts, _) = curve.counts_for(dx + dy, 5);
        let mut counts = counts.clamp(-20, 20);
        let mut predicted = curve.displacement(counts, 5);
        while predicted.abs() > 12.0 && counts != 0 {
            counts -= counts.signum();
            predicted = curve.displacement(counts, 5);
        }
        if predicted.abs() < 4.0 {
            bail!("cursor refresh cannot cover four points within its four-report budget; not clicking");
        }
        let away = Point::new(from.x + if dx != 0.0 { predicted } else { 0.0 }, from.y + if dy != 0.0 { predicted } else { 0.0 });
        self.check_on_screen(away)?;
        let t_send = Instant::now();
        self.pace_to(io, 5)?;
        let (cdx, cdy) = (if dx != 0.0 { counts } else { 0 }, if dy != 0.0 { counts } else { 0 });
        io.move_rel(cdx, cdy)?;
        let send = t_send.elapsed();
        let since = std::time::SystemTime::now();
        let located = fb.locate_stable(Some(away), Some(since))?;
        let mut stage = observed_stage("probe", fb);
        stage.send_ms = timing::ms(send);
        stage.step = Some(5);
        stage.counts = Some([cdx, cdy]);
        self.timing.push(stage);
        self.timing.probe = "run";
        let Some(seen) = located else {
            bail!("no fresh cursor observation after refresh departure; not clicking");
        };
        self.check_on_screen(seen)?;
        if seen.dist(&from) < 4.0 || seen.dist(&away) > 6.0 {
            bail!("cursor refresh departure was not verified: from ({:.1},{:.1}), expected ({:.1},{:.1}), observed ({:.1},{:.1}); not clicking", from.x, from.y, away.x, away.y, seen.x, seen.y);
        }
        self.pos = Some(seen);
        Ok(seen)
    }

    /// Mandatory identity check for a background-recovered ring before any pointer press.
    /// Exactly one departure and inverse return; no buttons, calibration, gain learning, or
    /// pointer-memory reuse. Every stage needs fresh *differential* evidence from feedback.
    pub fn verify_pointer_identity(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, target: Point) -> Result<Point> {
        let result = (|| {
            if !fb.requires_fresh() { bail!("weak pointer requires live motion verification; not pressing"); }
            let since = std::time::SystemTime::now();
            let from = fb.locate_stable(Some(target), Some(since))?.ok_or_else(|| anyhow!("weak pointer not found before verification"))?;
            if from.dist(&target) > self.cfg.eps_pt.min(3.0) || !fb.begin_motion_verification(from, since)? {
                bail!("weak pointer has no fresh unique starting evidence; not pressing");
            }
            let direction = if from.x + 12.0 <= self.cfg.screen.w { 12.0 } else { -12.0 };
            let (gx, _) = self.curves();
            let (counts, _) = gx.counts_for(direction, 5);
            let mut counts = counts.clamp(-20, 20);
            while gx.displacement(counts, 5).abs() > 12.0 && counts != 0 { counts -= counts.signum(); }
            let displacement = gx.displacement(counts, 5);
            if !(4.0..=12.0).contains(&displacement.abs()) { bail!("weak pointer verification displacement outside budget"); }
            let expected = Point::new(from.x + displacement, from.y);
            self.check_on_screen(expected)?;
            self.pace_to(io, 5)?;
            io.move_rel(counts, 0)?;
            let departed = std::time::SystemTime::now();
            let away = fb.locate_stable(Some(expected), Some(departed))?.ok_or_else(|| anyhow!("weak pointer lost on verification departure"))?;
            if away.dist(&from) < 4.0 || away.dist(&expected) > 6.0
                || (away.x - from.x) * displacement <= 0.0
                || !fb.verify_motion_transition(from, away, departed)? {
                bail!("weak pointer departure lacks unique moving-arc evidence; not pressing");
            }
            io.move_rel(-counts, 0)?;
            let returned = std::time::SystemTime::now();
            let back = fb.locate_stable(Some(from), Some(returned))?.ok_or_else(|| anyhow!("weak pointer lost on verification return"))?;
            if back.dist(&from) > self.cfg.eps_pt.min(3.0) || back.dist(&target) > self.cfg.eps_pt.min(3.0)
                || !fb.verify_motion_transition(away, back, returned)? {
                bail!("weak pointer return lacks unique moving-arc evidence; not pressing");
            }
            Ok(back)
        })();
        // A verified action can use the returned observation once. It is never persisted as
        // reusable pointer identity; every later weak action must provide its own evidence.
        self.last_observed = None;
        match result {
            Ok(p) => { self.pos = Some(p); Ok(p) }
            Err(e) => { self.forget(); Err(e) }
        }
    }

    /// The last confirmed pointer position, when it may stand in for a fresh observation
    /// ([`LoopTuning::reuse_pointer_ms`]). Never when the pointer is already on target: that case
    /// needs live evidence, not a remembered one.
    fn reusable_pointer(&self, fb: &dyn CursorFeedback, target: Point) -> Option<Point> {
        let window = self.tuning.reuse_pointer_ms;
        if window == 0 || !fb.requires_fresh() {
            return None;
        }
        let (p, at) = self.last_observed?;
        if self.pos != Some(p) || at.elapsed() > Duration::from_millis(window) || p.dist(&target) <= self.cfg.eps_pt {
            return None;
        }
        Some(p)
    }

    /// If the cursor just faded, a bounded interior move can also wake it.
    /// The old point only directs one no-button report. It cannot prove arrival.
    fn idle_wake_origin(&self, target: Point) -> Option<Point> {
        let (from, when) = self.last_observed?;
        if self.tuning.reuse_pointer_ms == 0 || self.pos != Some(from)
            || when.elapsed() > Duration::from_secs(30)
            || !self.interior(from) || self.cfg.eps_pt >= from.dist(&target)
            || self.human.is_some()
        {
            return None;
        }
        self.single_report(from, target).map(|_| from)
    }

    /// Fast closed loop, see [`Motion::fast`]. `None` = pointer not found at the start.
    fn move_to_fast(
        &mut self,
        io: &mut dyn MouseIo,
        fb: &mut dyn CursorFeedback,
        target: Point,
    ) -> Result<Option<MoveReport>> {
        let reuse = self.reusable_pointer(&*fb, target);
        self.move_to_fast_from(io, fb, target, reuse)
    }

    fn move_to_fast_from(
        &mut self,
        io: &mut dyn MouseIo,
        fb: &mut dyn CursorFeedback,
        target: Point,
        reuse: Option<Point>,
    ) -> Result<Option<MoveReport>> {
        let started = std::time::SystemTime::now();
        let mut reused = reuse.is_some();
        // A fresh initial image alone is not a response to an HID command. The net-zero
        // wake below only restores visibility; it does not prove pointer identity either.
        let mut post_move_confirmed = false;
        let mut initial = match reuse {
            Some(p) => {
                log::info!("fast loop: reusing the last observed pointer position ({:.1},{:.1})", p.x, p.y);
                self.timing.reused_pointer = true;
                self.timing.push(Stage::new("locate"));
                Some(p)
            }
            None => {
                let seen = fb.locate_stable(None, None)?;
                self.timing.push(observed_stage("locate", fb));
                seen
            }
        };
        if initial.is_none() && fb.requires_fresh() && fb.idle_pointer_hidden() {
            if let Some(from) = self.idle_wake_origin(target) {
                initial = Some(from);
                reused = true;
                self.timing.reused_pointer = true;
            }
        }
        if initial.is_none() && fb.requires_fresh() {
            log::info!("cursor not seen; trying one bounded no-button wake");
            // iOS can hide an idle pointer. Wake it once before the expensive home fallback.
            // Opposite one-report moves tolerate edge clamp, but do not imply a return to origin.
            self.pos = None;
            let t_send = Instant::now();
            // Two tiny opposing reports in adjacent BLE events can leave the
            // idle iOS cursor hidden. Separate them by at least one display
            // refresh, and use a measured 4–10 pt excursion where available.
            let measured = self.desktop_vectors && self.cfg.calibrated && !self.needs_recalibration
                && self.cfg.gain_x.points.iter().any(|&(m, g)| m == 10. && (4.0..=10.0).contains(&(10. * g)));
            let step = if measured { 10 } else { 5 };
            self.pace_to(io, step)?;
            io.move_rel(i32::from(step), 0)?;
            if self.desktop_vectors {
                std::thread::sleep(Duration::from_millis(24));
            }
            io.move_rel(-i32::from(step), 0)?;
            let send = t_send.elapsed();
            let completed = std::time::SystemTime::now();
            initial = fb.locate_stable(None, Some(completed))?;
            let mut stage = observed_stage("wake", fb);
            stage.send_ms = timing::ms(send);
            self.timing.push(stage);
            match initial {
                Some(p) => log::info!("cursor recovered after bounded wake at ({:.1},{:.1})", p.x, p.y),
                None => log::info!("cursor still not seen after bounded wake; using the bounded home fallback"),
            }
        }
        let Some(mut pos) = initial else { return Ok(None) };
        let (gx, gy) = (self.cfg.gain_x.clone(), self.cfg.gain_y.clone());
        let mut rep = MoveReport { target, requires_motion_verification: false, predicted: pos, observed: Some(pos), error_pt: Some(pos.dist(&target)), corrections: 0, mode: "closed_loop", timing: MoveTiming::new() };
        let max_rounds = self.cfg.max_corrections.min(MAX_CLOSED_CORRECTIONS).max(1) + 3;
        let mut probe_used = false;
        let leg = self.human_leg(io, fb, pos, target, &mut rep)?;
        let leg = match leg {
            HumanLeg::Lost if !reused && self.tuning.recovery == RecoveryPolicy::Local => {
                let travel = pos.dist(&rep.predicted);
                match self.recover_local(io, fb, rep.predicted, travel, started)? {
                    Some(p) => HumanLeg::Arrived(p),
                    None => HumanLeg::Lost,
                }
            }
            other => other,
        };
        match leg {
            HumanLeg::Skipped => {}
            HumanLeg::Arrived(p) => {
                pos = p;
                post_move_confirmed = true;
            }
            HumanLeg::Lost if reused => {
                log::warn!("fast loop: reused pointer position did not hold; locating afresh");
                self.pos = None;
                self.last_observed = None;
                return self.move_to_fast_from(io, fb, target, None);
            }
            HumanLeg::Lost => {
                rep.mode = "closed_loop_lost";
                rep.observed = None;
                rep.error_pt = None;
                self.pos = None;
                self.last_observed = None;
                return Ok(Some(rep));
            }
        }
        for _ in 0..max_rounds {
            self.check_budget(&format!("after {} corrections (pointer {:.0} pt from the target)", rep.corrections, pos.dist(&target)))?;
            let err = pos.dist(&target);
            rep.observed = Some(pos);
            rep.error_pt = Some(err);
            self.pos = Some(pos);
            log::info!("fast loop: pointer ({:.1},{:.1}) target ({:.1},{:.1}) error {:.1} pt", pos.x, pos.y, target.x, target.y, err);
            if err <= self.cfg.eps_pt {
                if post_move_confirmed {
                    break; // The preceding move already supplied fresh stable evidence.
                }
                if fb.requires_fresh() {
                    if probe_used { bail!("cursor refresh budget exhausted; not clicking"); }
                    let evidence = fb.evidence();
                    let repeated = self.tuning.probe == ProbePolicy::ConfirmedRepeat
                        && self.last_observed.is_some_and(|(last, when)| {
                            when.elapsed() <= Duration::from_millis(900)
                                && pos.dist(&last) <= 2.0 && target.dist(&last) <= 3.0
                        })
                        && evidence.live_agreement && !evidence.requires_motion_verification
                        && fb.repeat_confirmed()
                        && evidence.frame_age_ms.is_some_and(|age| age <= 55.0);
                    if repeated || self.tuning.probe_can_be_skipped(&evidence) {
                        // Confident detection on a demonstrably live stream: no excursion needed.
                        log::info!("fast loop: pre-click probe skipped (confident observation, live stream)");
                        self.timing.probe = "skipped_confident";
                        post_move_confirmed = true;
                        break;
                    }
                    probe_used = true;
                    pos = self.probe_departure(io, fb, pos)?;
                    // The regular bounded correction loop now returns from the observed departure.
                    continue;
                }
                // Offline snapshots and deterministic simulators retain their original behavior.
                let Some(seen) = fb.locate_stable(Some(pos), None)? else {
                    bail!("cursor stability could not be confirmed; not clicking");
                };
                self.timing.push(observed_stage("locate", fb));
                pos = seen;
                rep.observed = Some(seen);
                rep.error_pt = Some(seen.dist(&target));
                break;
            }
            let mut sent = false;
            let mut expect = pos;
            let mut moved: Vec<(Axis, u8, f64, f64)> = Vec::new();
            let t_send = Instant::now();
            let (mut sent_x, mut sent_y, mut stage_step) = (0i32, 0i32, 0u8);
            let first = rep.corrections == 0 && !probe_used;
            let straight = if first {
                self.single_report(pos, target).or_else(|| self.paired_reports(pos, target))
            } else { None };
            if let Some(plan) = straight.or_else(|| self.diagonal(pos, target)) {
                // Neither an interpolated move nor a mixed-axis observation
                // can train one of the measured one-axis calibration points.
                self.pace_to(io, plan.step)?;
                (sent_x, sent_y) = plan.counts;
                io.move_rel(sent_x, sent_y)?;
                stage_step = plan.step;
                expect = plan.predicted;
                sent = true;
            } else if let Some(legs) = first.then(|| self.split_reports(pos, target)).flatten() {
                // Keep the two axes separate on devices with vector acceleration.
                // Only the joint landing is observed, so neither leg trains gains.
                for leg in legs {
                    self.pace_to(io, leg.step)?;
                    io.move_rel(leg.counts.0, leg.counts.1)?;
                    sent_x += leg.counts.0;
                    sent_y += leg.counts.1;
                    stage_step = stage_step.max(leg.step);
                    expect = leg.predicted;
                }
                sent = true;
            } else {
                for (axis, gain) in [(Axis::X, &gx), (Axis::Y, &gy)] {
                    let d = match axis {
                        Axis::X => target.x - pos.x,
                        Axis::Y => target.y - pos.y,
                    };
                    if d.abs() < 1.0 {
                        continue;
                    }
                    let step = Self::step_for(d);
                    let (counts, predicted) = gain.counts_for(d, step);
                    if counts == 0 {
                        continue;
                    }
                    self.pace_to(io, step)?;
                    stage_step = stage_step.max(step);
                    match axis {
                        Axis::X => {
                            io.move_rel(counts, 0)?;
                            sent_x = counts;
                            expect.x += predicted;
                            moved.push((Axis::X, step, pos.x, predicted));
                        }
                        Axis::Y => {
                            io.move_rel(0, counts)?;
                            sent_y = counts;
                            expect.y += predicted;
                            moved.push((Axis::Y, step, pos.y, predicted));
                        }
                    }
                    sent = true;
                }
            }
            if !sent {
                if fb.requires_fresh() && !post_move_confirmed {
                    bail!("movement was below report resolution without fresh target confirmation; not clicking");
                }
                break;
            }
            let send = t_send.elapsed();
            rep.corrections += 1;
            rep.predicted = expect;
            // Firmware replies only after submitting every report and waiting its report gap.
            // Require evidence captured after the reply, not an agreeing mid-motion frame.
            let completed = std::time::SystemTime::now();
            let mut located = fb.locate_after_move(pos, expect, completed)?;
            let mut stage = observed_stage("move", fb);
            stage.send_ms = timing::ms(send);
            stage.step = Some(stage_step);
            stage.counts = Some([sent_x, sent_y]);
            self.timing.push(stage);
            let mut recovered = false;
            if located.is_none() && !reused && self.tuning.recovery == RecoveryPolicy::Local {
                located = self.recover_local(io, fb, expect, pos.dist(&expect), started)?;
                recovered = located.is_some();
            }
            match located {
                Some(p) if recovered => {
                    // Found again by the relaxed detector: trust the position, do not learn gains from it.
                    pos = p;
                    post_move_confirmed = true;
                }
                Some(p) if reused && rep.corrections == 1 && p.dist(&expect) > REUSE_MISMATCH_MIN_PT.max(REUSE_MISMATCH_FRAC * pos.dist(&expect)) => {
                    // The first move from a remembered position landed far from where the gain model
                    // predicts: something else moved the pointer (another process, a raw command, the
                    // user). Drop the memory, do not learn gains from this move, and start over from a
                    // fresh observation.
                    log::warn!(
                        "fast loop: reused pointer position was stale (landed {:.1} pt from the prediction); locating afresh",
                        p.dist(&expect)
                    );
                    self.pos = None;
                    self.last_observed = None;
                    rep.corrections = 0;
                    self.timing.reused_pointer = false;
                    return self.move_to_fast_from(io, fb, target, None);
                }
                Some(p) => {
                    if !fb.evidence().requires_motion_verification { self.learn_fast(&moved, p); }
                    pos = p;
                    post_move_confirmed = true;
                }
                None if reused => {
                    // The remembered position was wrong (something else moved the pointer).
                    // Start over from a real observation.
                    log::warn!("fast loop: reused pointer position did not hold; locating afresh");
                    self.pos = None;
                    self.last_observed = None;
                    rep.corrections = 0;
                    return self.move_to_fast_from(io, fb, target, None);
                }
                None => {
                    rep.mode = "closed_loop_lost";
                    rep.observed = None;
                    rep.error_pt = None;
                    self.pos = None;
                    self.last_observed = None;
                    return Ok(Some(rep));
                }
            }
        }
        if fb.requires_fresh() && !post_move_confirmed {
            bail!("fresh target confirmation was not obtained within the movement budget; not clicking");
        }
        if rep.corrections > 0 || rep.error_pt.is_some() {
            rep.corrections = rep.corrections.saturating_sub(1); // the first move is not a "correction"
        }
        self.pos = Some(pos);
        if fb.requires_fresh() && !fb.evidence().requires_motion_verification {
            self.last_observed = Some((pos, Instant::now()));
        }
        rep.observed = Some(pos);
        rep.error_pt = Some(pos.dist(&target));
        Ok(Some(rep))
    }

    /// Human-like first leg of a long fast-loop move: a curved, bell-speed approach built from the
    /// same calibrated reports a plain move would use (`[humanize]`, off by default). The normal
    /// observe-and-correct loop follows and removes any residual, so accuracy is unchanged.
    fn human_leg(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, pos: Point, target: Point, rep: &mut MoveReport) -> Result<HumanLeg> {
        let dist = pos.dist(&target);
        let report_ms = self.report_ms;
        let Some(h) = self.human.as_mut() else { return Ok(HumanLeg::Skipped) };
        if report_ms == 0 || !h.path_applicable(dist) || dist <= self.cfg.eps_pt {
            return Ok(HumanLeg::Skipped);
        }
        let (gx, gy) = (self.cfg.gain_x.clone(), self.cfg.gain_y.clone());
        let (dx, dy) = (target.x - pos.x, target.y - pos.y);
        let step = Self::step_for(dx.abs().max(dy.abs()));
        let (cx, px) = if dx.abs() >= 1.0 { gx.counts_for(dx, step) } else { (0, 0.0) };
        let (cy, py) = if dy.abs() >= 1.0 { gy.counts_for(dy, step) } else { (0, 0.0) };
        if cx == 0 && cy == 0 {
            return Ok(HumanLeg::Skipped);
        }
        let jit = h.cfg.path.jitter_pt;
        let frac = |d: f64| if d.abs() > 1.0 { jit / d.abs() } else { 0.0 };
        let duration = h.path_duration(dist);
        let (planned, schedule) = h.path_plan(cx, cy, step as i32, duration, report_ms, (frac(px), frac(py)));
        self.pace_to(io, step)?;
        let t_send = Instant::now();
        self.last_observed = None;
        self.play_schedule(io, &mut RealDragClock(Instant::now()), &schedule, report_ms)?;
        let send = t_send.elapsed();
        let expect = Point::new(pos.x + px, pos.y + py);
        rep.corrections += 1;
        rep.predicted = expect;
        let completed = std::time::SystemTime::now();
        let located = fb.locate_stable(Some(expect), Some(completed))?;
        let mut stage = observed_stage("arc", fb);
        stage.send_ms = timing::ms(send);
        stage.step = Some(step);
        stage.counts = Some([cx, cy]);
        self.timing.push(stage);
        log::info!("human leg: {} reports over {} ms (planned), step {}", schedule.len(), planned.as_millis(), step);
        let mut moved = Vec::new();
        if cx != 0 { moved.push((Axis::X, step, pos.x, px)); }
        if cy != 0 { moved.push((Axis::Y, step, pos.y, py)); }
        Ok(match located {
            Some(p) => {
                if !fb.evidence().requires_motion_verification { self.learn_fast(&moved, p); }
                HumanLeg::Arrived(p)
            }
            None => HumanLeg::Lost,
        })
    }

    /// Closed loop: open-loop move, then measure and correct until within `eps_pt`.
    pub fn move_to_closed(
        &mut self,
        io: &mut dyn MouseIo,
        fb: &mut dyn CursorFeedback,
        target: Point,
    ) -> Result<MoveReport> {
        let t0 = Instant::now();
        self.timing = MoveTiming::new();
        self.move_started = Some(t0);
        let result = self.move_to_closed_inner(io, fb, target);
        self.move_started = None;
        if result.is_err() { self.forget(); }
        let mut timing = std::mem::replace(&mut self.timing, MoveTiming::new());
        timing.finish(t0.elapsed());
        result.map(|mut r| {
            r.timing = timing;
            r.requires_motion_verification |= fb.evidence().requires_motion_verification;
            if r.requires_motion_verification { self.forget(); }
            r
        })
    }

    fn move_to_closed_inner(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, target: Point) -> Result<MoveReport> {
        self.check_on_screen(target)?;
        if self.fast {
            if let Some(r) = self.move_to_fast(io, fb, target)? {
                if r.mode == "closed_loop" && r.error_pt.map_or(false, |e| e <= FAST_FALLBACK_ERR_PT) {
                    return Ok(r);
                }
                if self.tuning.recovery == RecoveryPolicy::Local {
                    // No `home`: hand the result to the caller (a lost pointer is a structured
                    // error there; a poor convergence is rejected by the click error limit).
                    log::warn!("fast loop ended at {:?} pt error ({}); local recovery policy: not falling back to home", r.error_pt, r.mode);
                    return Ok(r);
                }
                log::warn!("fast loop ended at {:?} pt error ({}); falling back to the home-based loop", r.error_pt, r.mode);
            } else if self.tuning.recovery == RecoveryPolicy::Local {
                bail!("pointer_lost: enable AssistiveTouch and check the coloured pointer ring");
            } else {
                log::warn!("pointer not seen; falling back to the home-based closed loop");
            }
            self.pace_now = None;
            self.pace_set = false;
        }
        let t_send = Instant::now();
        let mut rep = self.move_to(io, target)?;
        let mut stage = Stage::new("move");
        stage.send_ms = timing::ms(t_send.elapsed());
        self.timing.push(stage);
        let mut completed = std::time::SystemTime::now();
        rep.mode = "closed_loop";
        let max_corrections = self.cfg.max_corrections.min(MAX_CLOSED_CORRECTIONS);
        for round in 0..=max_corrections {
            // Let the queued reports go out before looking: the pointer is still travelling otherwise.
            let wait = self.pending_reports * self.report_ms;
            self.pending_reports = 0;
            if wait > 0 {
                std::thread::sleep(std::time::Duration::from_millis(wait));
                let mut stage = Stage::new("settle");
                stage.sleep_ms = wait as f64;
                self.timing.push(stage);
            }
            // Live slow-path fallback uses the same freshness/stability contract as the fast
            // path. Offline feedback keeps its single-frame compatibility through the default.
            let located = fb.locate_stable(self.pos, Some(completed))?;
            self.timing.push(observed_stage("observe", fb));
            let Some(seen) = located else {
                rep.mode = "closed_loop_lost";
                rep.observed = None;
                rep.error_pt = None;
                self.forget();
                return Ok(rep);
            };
            if !fb.evidence().requires_motion_verification { self.learn(seen); }
            self.pos = Some(seen);
            let err = seen.dist(&target);
            rep.observed = Some(seen);
            rep.error_pt = Some(err);
            if err <= self.cfg.eps_pt || round == max_corrections {
                break;
            }
            let t_send = Instant::now();
            rep.predicted = self.move_by(io, seen, target.x - seen.x, target.y - seen.y)?;
            let mut stage = Stage::new("move");
            stage.send_ms = timing::ms(t_send.elapsed());
            self.timing.push(stage);
            completed = std::time::SystemTime::now();
            rep.corrections += 1;
        }
        Ok(rep)
    }

    /// Compare the measured position with what the model predicted for the last move and
    /// update the session correction (only for moves long enough to measure reliably).
    fn learn(&mut self, seen: Point) {
        let Some((from, px, py)) = self.last_move.take() else {
            return;
        };
        // `saturated`: the pointer is at a screen edge, so `real` is only a lower bound of what
        // the move would have done; it still tells us the gain is at least that large.
        let upd = |a: &mut f64, pred: f64, real: f64, saturated: bool| {
            if pred.abs() < 15.0 || real.signum() != pred.signum() {
                return;
            }
            let ratio = real / pred;
            if saturated && ratio < 1.0 {
                return;
            }
            *a = (*a * ratio).clamp(0.2, 5.0);
        };
        let s = self.cfg.screen;
        let edge = |v: f64, max: f64| v <= 0.5 || v >= max - 0.5;
        upd(&mut self.adapt.0, px, seen.x - from.x, edge(seen.x, s.w));
        upd(&mut self.adapt.1, py, seen.y - from.y, edge(seen.y, s.h));
    }

    /// Move while the button is held (swipe / drag). No re-homing; straight diagonal moves
    /// (one firmware `move` per segment) so the finger path is a line, at the cost of accuracy.
    pub fn drag_by(&mut self, io: &mut dyn MouseIo, to: Point, segments: u32) -> Result<Point> {
        self.check_on_screen(to)?;
        let from = self.pos.unwrap_or(self.cfg.home_origin);
        let segs = segments.max(1);
        let (mut sent_x, mut sent_y) = (0i32, 0i32);
        let (gx, gy) = self.curves();
        let (tx, _) = self.plan_axis(to.x - from.x, &gx);
        let (ty, _) = self.plan_axis(to.y - from.y, &gy);
        for i in 1..=segs {
            let wx = (tx as f64 * i as f64 / segs as f64).round() as i32;
            let wy = (ty as f64 * i as f64 / segs as f64).round() as i32;
            if wx != sent_x || wy != sent_y {
                io.move_rel(wx - sent_x, wy - sent_y)?;
            }
            sent_x = wx;
            sent_y = wy;
        }
        self.pos = Some(to);
        Ok(to)
    }

    /// A paced, eased drag using single-axis reports of the calibrated magnitude. Diagonal
    /// paths interleave axis reports to avoid iOS's extra diagonal acceleration. Returns the
    /// planned duration in ms; blocking transport overhead can make the actual drag longer.
    pub fn drag_timed(
        &mut self,
        io: &mut dyn MouseIo,
        to: Point,
        duration: std::time::Duration,
        report_ms: u64,
    ) -> Result<u64> {
        self.drag_timed_with_clock(io, to, duration, report_ms, &mut RealDragClock(std::time::Instant::now()))
    }

    /// Number of mouse counts a timed drag to `to` would send (0 = below motion resolution).
    /// Lets a caller refuse a gesture before pressing the button.
    pub fn drag_counts(&self, to: Point) -> Result<u32> {
        let from = self.pos.ok_or_else(|| anyhow::anyhow!("drag requires a known starting position"))?;
        let (gx, gy) = self.curves();
        let (tx, _) = self.plan_axis(to.x - from.x, &gx);
        let (ty, _) = self.plan_axis(to.y - from.y, &gy);
        Ok(tx.unsigned_abs() + ty.unsigned_abs())
    }

    fn drag_timed_with_clock(
        &mut self,
        io: &mut dyn MouseIo,
        to: Point,
        duration: std::time::Duration,
        report_ms: u64,
        clock: &mut dyn DragClock,
    ) -> Result<u64> {
        self.check_on_screen(to)?;
        let from = self.pos.ok_or_else(|| anyhow::anyhow!("drag requires a known starting position"))?;
        self.last_observed = None;
        let (gx, gy) = self.curves();
        let (tx, px) = self.plan_axis(to.x - from.x, &gx);
        let (ty, py) = self.plan_axis(to.y - from.y, &gy);
        let step = self.cfg.step.max(1) as i32;
        let mut reports = Vec::new();
        // Keep full calibrated reports and a single remainder per axis. Splitting into arbitrary
        // command segments changes remainder magnitudes and invalidates the gain calculation.
        for (counts, x_axis) in [(tx, true), (ty, false)] {
            let mut sent = 0;
            while sent < counts.abs() {
                let delta = step.min(counts.abs() - sent) * counts.signum();
                sent += delta.abs();
                reports.push((sent as f64 / counts.abs() as f64, if x_axis { delta } else { 0 }, if x_axis { 0 } else { delta }));
            }
        }
        reports.sort_by(|a, b| a.0.total_cmp(&b.0));
        if reports.is_empty() { return Ok(0); }
        // d(smoothstep)/dt <= 1.5. This duration guarantees at least one firmware gap between
        // reports, including at peak speed, rather than promising an impossible short swipe.
        let mut planned = duration.max(std::time::Duration::from_secs_f64(reports.len() as f64 * report_ms as f64 * 1.5 / 1000.0));
        // Optional human-like swipe: same counts, curved interleaving, bell-shaped speed.
        let mut human_schedule = None;
        if let Some(h) = self.human.as_mut().filter(|h| h.active()) {
            let dist = Point::new(from.x, from.y).dist(&Point::new(from.x + px, from.y + py));
            let jit = h.cfg.path.jitter_pt;
            let frac = |d: f64| if d.abs() > 1.0 { jit / d.abs() } else { 0.0 };
            let (plan_d, sched) = h.path_plan(tx, ty, step, duration, report_ms, (frac(px), frac(py)));
            if !sched.is_empty() && dist > 0.0 {
                planned = plan_d;
                human_schedule = Some(sched);
            }
        }
        // Fast positioning may have left a different step active. Explicitly restore the step
        // used by counts_for before the first drag report, even when pace_set is already true.
        io.set_pace(self.cfg.step.max(1), self.cfg.interval_ms)?;
        self.pace_now = Some(self.cfg.step.max(1));
        self.pace_set = true;
        let n = reports.len();
        let schedule: Vec<(std::time::Duration, i32, i32)> = reports
            .into_iter()
            .enumerate()
            .map(|(i, (_, dx, dy))| (planned.mul_f64(eased_time((i + 1) as f64 / n as f64)), dx, dy))
            .collect();
        let schedule = human_schedule.unwrap_or(schedule);
        self.play_schedule(io, clock, &schedule, report_ms)?;
        self.pos = Some(Point::new(from.x + px, from.y + py));
        Ok(planned.as_millis() as u64)
    }

    /// Send single-axis reports at their deadlines (since the first report). The first goes out at
    /// once: holding the button still before any motion would read as a long press. `move_rel`
    /// itself waits a firmware report gap before acknowledging, so extra waiting goes *before* a
    /// report and there is no artificial hold at the final position.
    fn play_schedule(&mut self, io: &mut dyn MouseIo, clock: &mut dyn DragClock, schedule: &[(std::time::Duration, i32, i32)], report_ms: u64) -> Result<()> {
        let origin = clock.elapsed();
        let gap = std::time::Duration::from_millis(report_ms);
        for (i, (deadline, dx, dy)) in schedule.iter().enumerate() {
            let send_at = if i == 0 { std::time::Duration::ZERO } else { deadline.saturating_sub(gap) };
            loop {
                let elapsed = clock.elapsed().saturating_sub(origin);
                if send_at <= elapsed { break; }
                io.check_active()?;
                clock.sleep((send_at - elapsed).min(Duration::from_millis(20)));
            }
            if let Err(e) = io.move_rel(*dx, *dy) {
                self.forget();
                return Err(e);
            }
        }
        Ok(())
    }

    /// Manual calibration: after an open-loop move to `commanded` (from home), the user saw the
    /// pointer at `observed`. Scales both gain curves so the next move lands where commanded.
    pub fn fit_manual(&mut self, commanded: Point, observed: Point) -> Result<(f64, f64)> {
        let o = self.cfg.home_origin;
        let (cdx, cdy) = (commanded.x - o.x, commanded.y - o.y);
        let (odx, ody) = (observed.x - o.x, observed.y - o.y);
        let fx = if cdx.abs() >= 20.0 { odx / cdx } else { 1.0 };
        let fy = if cdy.abs() >= 20.0 { ody / cdy } else { 1.0 };
        if !(0.2..=5.0).contains(&fx) || !(0.2..=5.0).contains(&fy) {
            bail!("implausible correction factors {fx:.3}/{fy:.3}; check the numbers");
        }
        self.cfg.gain_x.scale(fx);
        self.cfg.gain_y.scale(fy);
        self.cfg.calibrated = true;
        Ok((fx, fy))
    }

    /// Vision calibration: measure pt-per-count for each report magnitude in `magnitudes`, on
    /// both axes, by moving `counts` (rounded to a multiple of the magnitude) and measuring.
    pub fn calibrate(
        &mut self,
        io: &mut dyn MouseIo,
        fb: &mut dyn CursorFeedback,
        magnitudes: &[u8],
        counts: i32,
    ) -> Result<Vec<CalibSample>> {
        if self.bootstrap {
            return self.calibrate_live(io, fb, magnitudes);
        }
        let mut samples = Vec::new();
        let scr = self.cfg.screen;
        let start = Point::new(scr.w * 0.15, scr.h * 0.15);
        for &m in magnitudes {
            if m == 0 {
                continue;
            }
            let mi = m as i32;
            for axis in [Axis::X, Axis::Y] {
                let span = match axis {
                    Axis::X => scr.w,
                    Axis::Y => scr.h,
                };
                // Start away from the edges so the pointer is fully visible and can move freely.
                io.set_pace(self.cfg.step, self.cfg.interval_ms)?;
                self.pace_set = true;
                if self.bootstrap {
                    // The model is uncalibrated here (real gains are often 0.2-0.5 of the default), so a
                    // move_to(start) can leave the pointer half-hidden in the corner. Bootstrap in raw
                    // counts instead: home, push 300 counts on both axes, then find it blindly (the
                    // motion prior of the previous frame narrows the search).
                    io.home()?;
                    self.pos = None;
                    // `home` is 40 reports paced one per BLE connection event (15-30 ms): ~1.2 s to finish.
                    std::thread::sleep(std::time::Duration::from_millis(1800));
                    io.set_pace(self.cfg.step, self.cfg.interval_ms)?;
                    io.move_rel(200, 0)?;
                    io.move_rel(0, 200)?;
                    // Reports go out one per BLE connection event (15-30 ms); wait until they are done.
                    std::thread::sleep(std::time::Duration::from_millis(
                        (400 / self.cfg.step.max(1) as u64) * 32 + 300,
                    ));
                    io.set_pace(m, self.cfg.interval_ms)?;
                } else {
                    self.move_to(io, start)?;
                }
                let Some(p0) = fb.locate(if self.bootstrap { None } else { self.pos })? else {
                    bail!("calibration: cursor not found at start (≈{start:?})")
                };
                io.set_pace(m, self.cfg.interval_ms)?;
                // Probe a short move to estimate the gain, then size the main move to ~60 % of
                // the screen so it never hits an edge (where the pointer is only half visible).
                let probe = (30 / mi).max(3) * mi;
                let send = |io: &mut dyn MouseIo, n: i32| match axis {
                    Axis::X => io.move_rel(n, 0),
                    Axis::Y => io.move_rel(0, n),
                };
                let comp = |p: Point| match axis {
                    Axis::X => p.x,
                    Axis::Y => p.y,
                };
                send(io, probe)?;
                let settle = |counts: i32| {
                    std::thread::sleep(std::time::Duration::from_millis(
                        (counts.abs() / mi).max(1) as u64 * 32 + 150,
                    ))
                };
                settle(probe);
                let hint1 = match axis {
                    Axis::X => Point::new(p0.x + probe as f64, p0.y),
                    Axis::Y => Point::new(p0.x, p0.y + probe as f64),
                };
                let Some(p1) = fb.locate(Some(hint1))? else {
                    bail!("calibration: cursor not found after probe move")
                };
                let g_probe = (comp(p1) - comp(p0)) / probe as f64;
                if g_probe <= 0.0 {
                    bail!(
                        "calibration: pointer did not move on {axis:?} (moved {:.1} pt)",
                        comp(p1) - comp(p0)
                    );
                }
                let room = (0.6 * span).min(span - comp(p1) - 40.0).max(20.0);
                let n = (((room / g_probe) as i32).min(counts.max(mi)) / mi).max(1) * mi;
                send(io, n)?;
                settle(n);
                let hint2 = match axis {
                    Axis::X => Point::new(p1.x + g_probe * n as f64, p1.y),
                    Axis::Y => Point::new(p1.x, p1.y + g_probe * n as f64),
                };
                let Some(p2) = fb.locate(Some(hint2))? else {
                    bail!("calibration: cursor not found after move")
                };
                let d = comp(p2) - comp(p1);
                let gain = d / n as f64;
                log::info!("calib {axis:?} mag {m}: {n} counts -> {d:.1} pt (gain {gain:.4})");
                samples.push(CalibSample {
                    axis,
                    magnitude: m,
                    counts: n,
                    moved_pt: d,
                    gain,
                });
            }
        }
        io.set_pace(self.cfg.step, self.cfg.interval_ms)?;
        self.pace_set = true;
        self.pos = None;
        let pick = |a: Axis| -> Vec<(f64, f64)> {
            samples
                .iter()
                .filter(|s| s.axis == a && s.gain > 0.0)
                .map(|s| (s.magnitude as f64, s.gain))
                .collect()
        };
        let (px, py) = (pick(Axis::X), pick(Axis::Y));
        if px.is_empty() || py.is_empty() {
            bail!("calibration produced no usable samples");
        }
        if fb.evidence().requires_motion_verification { bail!("weak pointer observations cannot calibrate gains"); }
        self.cfg.gain_x = GainCurve::from_points(px);
        self.cfg.gain_y = GainCurve::from_points(py);
        self.cfg.calibrated = true;
        Ok(samples)
    }
}

impl Motion {
    /// Live calibration without homing: for every magnitude and axis, find the pointer (stable),
    /// send ~100 pt worth of reports towards the screen centre, find it again, and take
    /// |moved| / |counts|. Two repetitions per axis, averaged.
    fn calibrate_live(&mut self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback, magnitudes: &[u8]) -> Result<Vec<CalibSample>> {
        let scr = self.cfg.screen;
        let locate_or_wake = |this: &mut Self, io: &mut dyn MouseIo, fb: &mut dyn CursorFeedback| -> Result<Option<Point>> {
            if let Some(p) = fb.locate_stable(None, None)? {
                return Ok(Some(p));
            }
            // iOS hides an idle pointer after a few seconds; send a tiny no-button wiggle to wake it.
            this.pace_to(io, 5)?;
            io.move_rel(5, 0)?;
            io.move_rel(-5, 0)?;
            fb.locate_stable(None, Some(std::time::SystemTime::now()))
        };
        // If the pointer starts near the top (Dynamic Island / status bar, e.g. right after
        // pointer_home), nudge it down into open screen area before probing X.
        if let Some(start) = locate_or_wake(self, io, fb)? {
            if start.y < 120.0 {
                self.pace_to(io, 10)?;
                for _ in 0..4 {
                    io.move_rel(0, 80)?;
                    if let Some(p) = fb.locate_stable(None, Some(std::time::SystemTime::now()))? {
                        if p.y >= 140.0 {
                            break;
                        }
                    }
                }
            }
        }
        let mut samples = Vec::new();
        let mut g_est = 0.3f64;
        for &m in magnitudes {
            if m == 0 {
                continue;
            }
            let mi = m as i32;
            self.pace_to(io, m)?;
            for axis in [Axis::X, Axis::Y] {
                let span = if axis == Axis::X { scr.w } else { scr.h };
                let comp = |p: Point| if axis == Axis::X { p.x } else { p.y };
                let mut gains = Vec::new();
                let mut last = (0i32, 0f64);
                for _rep in 0..2 {
                    let Some(p0) = locate_or_wake(self, io, fb)? else { bail!("calibration: pointer not found (mag {m}, {axis:?})") };
                    self.pace_to(io, m)?;
                    let dir = if comp(p0) < span / 2.0 { 1.0 } else { -1.0 };
                    let room = if dir > 0.0 { span - 40.0 - comp(p0) } else { comp(p0) - 40.0 };
                    let travel = 110.0f64.min(room).max(25.0);
                    let send = |io: &mut dyn MouseIo, n: i32| match axis {
                        Axis::X => io.move_rel(n, 0),
                        Axis::Y => io.move_rel(0, n),
                    };
                    // Leg 1: a short move (~25 % of the travel by the current estimate) re-estimates the
                    // gain. It can rise several-fold between magnitudes (measured 0.22 -> 0.64 from
                    // mag 2 to 5 on an iPhone 14 Pro); sizing the whole move from the previous
                    // magnitude's gain overshot the screen and lost the pointer.
                    let r1 = (((0.25 * travel) / (m as f64 * g_est)).round() as i32).clamp(1, 20);
                    let n1 = r1 * mi * dir as i32;
                    send(io, n1)?;
                    let hint1 = match axis {
                        Axis::X => Point::new(p0.x + n1 as f64 * g_est, p0.y),
                        Axis::Y => Point::new(p0.x, p0.y + n1 as f64 * g_est),
                    };
                    let Some(p1) = fb.locate_stable(Some(hint1), Some(std::time::SystemTime::now()))? else { bail!("calibration: pointer lost after the probe move (mag {m}, {axis:?})") };
                    let g1 = (comp(p1) - comp(p0)) / n1 as f64;
                    let g_leg = if g1 > 0.0 { g1 } else { g_est };
                    // Leg 2: the rest of the travel, sized from the measured gain.
                    let rest = (travel - (comp(p1) - comp(p0)).abs()).max(0.0);
                    let r2 = ((rest / (m as f64 * g_leg)).round() as i32).clamp(0, 80);
                    let n2 = r2 * mi * dir as i32;
                    let p2 = if r2 > 0 {
                        send(io, n2)?;
                        let hint2 = match axis {
                            Axis::X => Point::new(p1.x + n2 as f64 * g_leg, p1.y),
                            Axis::Y => Point::new(p1.x, p1.y + n2 as f64 * g_leg),
                        };
                        let Some(p2) = fb.locate_stable(Some(hint2), Some(std::time::SystemTime::now()))? else { bail!("calibration: pointer lost after the move (mag {m}, {axis:?})") };
                        p2
                    } else {
                        p1
                    };
                    let n = n1 + n2;
                    let d = comp(p2) - comp(p0);
                    let g = d / n as f64;
                    log::info!("calib {axis:?} mag {m}: {n} counts -> {d:.1} pt (gain {g:.4})");
                    if g > 0.0 {
                        gains.push(g);
                        last = (n, d);
                    }
                }
                if gains.is_empty() {
                    bail!("calibration: pointer did not move on {axis:?} at magnitude {m}");
                }
                let g = gains.iter().sum::<f64>() / gains.len() as f64;
                g_est = g;
                samples.push(CalibSample { axis, magnitude: m, counts: last.0, moved_pt: last.1, gain: g });
            }
        }
        let pick = |a: Axis| -> Vec<(f64, f64)> {
            samples.iter().filter(|s| s.axis == a && s.gain > 0.0).map(|s| (s.magnitude as f64, s.gain)).collect()
        };
        if fb.evidence().requires_motion_verification { bail!("weak pointer observations cannot calibrate gains"); }
        self.cfg.gain_x = GainCurve::from_points(pick(Axis::X));
        self.cfg.gain_y = GainCurve::from_points(pick(Axis::Y));
        self.cfg.calibrated = true;
        self.cfg.base_gain_x = Some(self.cfg.gain_x.clone());
        self.cfg.base_gain_y = Some(self.cfg.gain_y.clone());
        self.bad_streak = 0;
        self.needs_recalibration = false;
        self.pos = None;
        Ok(samples)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Axis {
    X,
    Y,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CalibSample {
    pub axis: Axis,
    pub magnitude: u8,
    pub counts: i32,
    pub moved_pt: f64,
    pub gain: f64,
}

#[cfg(test)]
mod tests;
