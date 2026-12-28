// Modified by LumaPort: verify bounded wake moves and arrival evidence.
use super::*;
use crate::sim::{SharedSim, SimPhone};

fn cfg_for(sim: &SimPhone, step: u8) -> MotionConfig {
    let pts = |s: &SimPhone| {
        (1..=step)
            .map(|m| (m as f64, s.gain(m as f64)))
            .collect::<Vec<_>>()
    };
    MotionConfig {
        step,
        gain_x: GainCurve::from_points(pts(sim)),
        gain_y: GainCurve::from_points(pts(sim)),
        calibrated: true,
        ..Default::default()
    }
}

#[test]
fn gain_curve_interpolates_and_inverts() {
    let c = GainCurve::from_points(vec![(10.0, 2.0), (2.0, 1.0)]);
    assert_eq!(c.gain(1.0), 1.0);
    assert_eq!(c.gain(6.0), 1.5);
    assert_eq!(c.gain(50.0), 2.0);
    // 23 counts at step 10 = 2·10·2.0 + 3·g(3)=3·1.125
    assert!((c.displacement(23, 10) - (40.0 + 3.375)).abs() < 1e-9);
    assert!((c.displacement(-23, 10) + 43.375).abs() < 1e-9);
    for d in [0.0, 1.0, 7.3, 99.0, -250.5, 431.0] {
        let (n, p) = c.counts_for(d, 10);
        assert!((p - d).abs() <= 1.0, "d={d} counts={n} predicted={p}");
    }
}

#[test]
fn open_loop_is_accurate_with_a_matching_model() {
    let mut sim = SimPhone::new(0.8, 0.05);
    let mut m = Motion::new(cfg_for(&sim, 10));
    for t in [
        Point::new(215.0, 466.0),
        Point::new(120.0, 250.0),
        Point::new(400.0, 900.0),
        Point::new(10.0, 15.0),
    ] {
        let r = m.move_to(&mut sim, t).unwrap();
        assert!(sim.pos.dist(&t) < 1.5, "target {t:?} sim {:?}", sim.pos);
        assert!(r.predicted.dist(&sim.pos) < 1.5);
    }
    // Every move is axis-separated.
    assert!(sim
        .log
        .iter()
        .filter(|l| l.starts_with("move"))
        .all(|l| l.ends_with(" 0") || l.starts_with("move 0 ")));
}

#[test]
fn diagonal_firmware_moves_overshoot_under_acceleration() {
    // Reproduces the field observation: a combined `move dx dy` goes further than the sum of
    // axis moves because diagonal reports are faster.
    let mut a = SimPhone::new(0.8, 0.05);
    a.pos = Point::new(0.0, 0.0);
    a.move_rel(120, 250).unwrap();
    let mut b = SimPhone::new(0.8, 0.05);
    b.pos = Point::new(0.0, 0.0);
    b.move_rel(120, 0).unwrap();
    b.move_rel(0, 250).unwrap();
    assert!(
        a.pos.x > b.pos.x + 5.0,
        "diag {:?} vs axis {:?}",
        a.pos,
        b.pos
    );
}

#[test]
fn closed_loop_converges_with_a_wrong_model() {
    // The real phone is much faster than the default (uncalibrated, gain 1.0) model.
    let sim = SharedSim::new(SimPhone::new(1.3, 0.08));
    let (mut io, mut fb) = (sim.clone(), sim.clone());
    let mut m = Motion::new(MotionConfig::default());
    let t = Point::new(200.0, 400.0);
    let r = m.move_to_closed(&mut io, &mut fb, t).unwrap();
    assert!(r.corrections >= 1, "{r:?}");
    assert!(r.error_pt.unwrap() <= 3.0, "{r:?}");
    assert!(sim.pos().dist(&t) <= 3.0);
}

#[test]
fn vision_calibration_recovers_gains() {
    let shared = SharedSim::new(SimPhone::new(0.9, 0.04));
    let (mut io, mut fb) = (shared.clone(), shared.clone());
    let mut m = Motion::new(MotionConfig::default());
    let samples = m.calibrate(&mut io, &mut fb, &[2, 5, 10], 120).unwrap();
    let sim = shared.0.borrow().clone();
    assert_eq!(samples.len(), 6);
    for mag in [2.0, 5.0, 10.0] {
        let want = sim.gain(mag);
        assert!((m.cfg.gain_x.gain(mag) - want).abs() < 0.01, "mag {mag}");
        assert!((m.cfg.gain_y.gain(mag) - want).abs() < 0.01);
    }
    // And open loop is now accurate.
    let t = Point::new(300.0, 700.0);
    m.move_to(&mut io, t).unwrap();
    assert!(shared.pos().dist(&t) < 2.0, "{:?}", shared.pos());
}

#[test]
fn manual_fit_scales_gains() {
    let mut sim = SimPhone::new(1.25, 0.0);
    let mut m = Motion::new(MotionConfig::default());
    let t = Point::new(200.0, 400.0);
    m.move_to(&mut sim, t).unwrap();
    let seen = sim.pos; // user reads this off the screen
    let (fx, fy) = m.fit_manual(t, seen).unwrap();
    assert!((fx - 1.25).abs() < 0.02 && (fy - 1.25).abs() < 0.02);
    m.move_to(&mut sim, t).unwrap();
    assert!(sim.pos.dist(&t) < 1.5);
    assert!(m.fit_manual(t, Point::new(1.0, 1.0)).is_err());
}

#[test]
fn rejects_off_screen_and_config_roundtrip() {
    let mut sim = SimPhone::new(1.0, 0.0);
    let mut m = Motion::new(MotionConfig::default());
    assert!(m.move_to(&mut sim, Point::new(431.0, 10.0)).is_err());
    assert!(m.move_to(&mut sim, Point::new(10.0, -1.0)).is_err());
    let s = m.cfg.to_toml().unwrap();
    let back: MotionConfig = toml::from_str(&s).unwrap();
    assert_eq!(back, m.cfg);
}

#[test]
fn drag_is_straight_and_ends_at_target() {
    let mut sim = SimPhone::new(1.0, 0.0);
    let cfg = cfg_for(&sim, 10);
    let mut m = Motion::new(cfg);
    m.move_to(&mut sim, Point::new(215.0, 800.0)).unwrap();
    sim.press().unwrap();
    m.drag_by(&mut sim, Point::new(215.0, 200.0), 8).unwrap();
    sim.release().unwrap();
    assert!(sim.pos.dist(&Point::new(215.0, 200.0)) < 2.0);
}

#[test]
fn fast_loop_starts_from_the_seen_position_without_homing() {
    let sim = SharedSim::new(SimPhone::new(1.3, 0.08));
    let (mut io, mut fb) = (sim.clone(), sim.clone());
    let mut m = Motion::new(MotionConfig::default());
    m.fast = true;
    let t = Point::new(300.0, 700.0);
    let r = m.move_to_closed(&mut io, &mut fb, t).unwrap();
    assert!(r.error_pt.unwrap() <= 3.0, "{r:?}");
    assert_eq!(r.mode, "closed_loop");
    assert!(sim.pos().dist(&t) <= 3.0);
}

#[derive(Clone)]
struct FakeDragClock(std::rc::Rc<std::cell::Cell<std::time::Duration>>);
impl DragClock for FakeDragClock {
    fn elapsed(&self) -> std::time::Duration { self.0.get() }
    fn sleep(&mut self, duration: std::time::Duration) { self.0.set(self.0.get() + duration); }
}
struct TimedMouse {
    sim: SimPhone,
    clock: FakeDragClock,
    gap: std::time::Duration,
    events: Vec<(std::time::Duration, i32, i32)>,
    fail_after: Option<usize>,
}
impl MouseIo for TimedMouse {
    fn set_pace(&mut self, step: u8, interval: Option<u16>) -> Result<()> { self.sim.set_pace(step, interval) }
    fn move_rel(&mut self, dx: i32, dy: i32) -> Result<()> {
        if self.fail_after == Some(self.events.len()) { bail!("simulated drag failure"); }
        self.sim.move_rel(dx, dy)?;
        self.clock.sleep(self.gap);
        self.events.push((self.clock.elapsed(), dx, dy));
        Ok(())
    }
    fn home(&mut self) -> Result<()> { self.sim.home() }
    fn press(&mut self) -> Result<()> { self.sim.press() }
    fn release(&mut self) -> Result<()> { self.sim.release() }
}
fn timed_mouse(gap_ms: u64) -> TimedMouse {
    TimedMouse {
        sim: SimPhone::new(0.8, 0.05),
        clock: FakeDragClock(std::rc::Rc::new(std::cell::Cell::new(std::time::Duration::ZERO))),
        gap: std::time::Duration::from_millis(gap_ms), events: Vec::new(), fail_after: None,
    }
}
#[test]
fn timed_drag_eases_monotonically_and_ends_without_hold() {
    let mut io = timed_mouse(15);
    let mut m = Motion::new(cfg_for(&io.sim, 10));
    m.pos = Some(Point::new(0.0, 0.0));
    io.sim.pos = Point::new(0.0, 0.0);
    let mut clock = io.clock.clone();
    let scheduled = m.drag_timed_with_clock(&mut io, Point::new(0.0, 240.0), std::time::Duration::from_millis(600), 15, &mut clock).unwrap();
    assert_eq!(scheduled, 600);
    assert_eq!(io.events.len(), 20);
    let intervals: Vec<_> = io.events.windows(2).map(|w| w[1].0 - w[0].0).collect();
    assert!(intervals.iter().all(|d| *d >= std::time::Duration::from_millis(15)));
    assert!(intervals[0] > intervals[9] && intervals[18] > intervals[9]);
    assert!(io.events.iter().all(|(_, dx, dy)| *dx == 0 && *dy == 10));
    assert!(io.sim.pos.dist(&Point::new(0.0, 240.0)) < 1e-6);
    assert_eq!(clock.elapsed(), io.events.last().unwrap().0);
    assert!(clock.elapsed().abs_diff(std::time::Duration::from_millis(600)) < std::time::Duration::from_micros(1));
}
#[test]
fn timed_drag_respects_report_floor_and_restores_calibrated_step() {
    let mut io = timed_mouse(30);
    let mut m = Motion::new(cfg_for(&io.sim, 10));
    m.pos = Some(Point::new(0.0, 0.0));
    io.sim.pos = Point::new(0.0, 0.0);
    io.set_pace(40, None).unwrap();
    m.pace_now = Some(40);
    m.pace_set = true;
    let mut clock = io.clock.clone();
    let scheduled = m.drag_timed_with_clock(&mut io, Point::new(240.0, 120.0), std::time::Duration::from_millis(300), 30, &mut clock).unwrap();
    assert_eq!(scheduled, 1350);
    assert_eq!(m.pace_now, Some(10));
    assert!(io.events.iter().all(|(_, dx, dy)| (*dx == 0) != (*dy == 0)));
    assert_eq!(io.events.iter().map(|(_, dx, _)| dx).sum::<i32>(), 200);
    assert_eq!(io.events.iter().map(|(_, _, dy)| dy).sum::<i32>(), 100);
    assert!(io.sim.pos.dist(&Point::new(240.0, 120.0)) < 1e-6);
    assert!(clock.elapsed() >= std::time::Duration::from_millis(scheduled));
}
#[test]
fn timed_drag_handles_transport_overrun_and_invalidates_failed_position() {
    let mut io = timed_mouse(80);
    let mut m = Motion::new(cfg_for(&io.sim, 10));
    m.pos = Some(Point::new(0.0, 0.0));
    io.sim.pos = Point::new(0.0, 0.0);
    let mut clock = io.clock.clone();
    let scheduled = m.drag_timed_with_clock(&mut io, Point::new(120.0, 0.0), std::time::Duration::from_millis(300), 15, &mut clock).unwrap();
    assert!(clock.elapsed() > std::time::Duration::from_millis(scheduled));
    assert_eq!(clock.elapsed(), io.events.last().unwrap().0);
    io.fail_after = Some(io.events.len() + 2);
    assert!(m.drag_timed_with_clock(&mut io, Point::new(240.0, 0.0), std::time::Duration::from_millis(300), 15, &mut clock).is_err());
    assert_eq!(m.position(), None);
}

#[test]
fn correction_budget_is_bounded_even_with_unlimited_configuration() {
    struct StuckFeedback(usize);
    impl CursorFeedback for StuckFeedback {
        fn locate(&mut self, _: Option<Point>) -> Result<Option<Point>> {
            self.0 += 1;
            Ok(Some(Point::new(100.0, 100.0)))
        }
    }
    let mut sim = SimPhone::new(1.0, 0.0);
    let mut cfg = cfg_for(&sim, 10);
    cfg.max_corrections = u32::MAX;
    let mut motion = Motion::new(cfg);
    motion.fast = true;
    let mut feedback = StuckFeedback(0);
    let report = motion.move_to_closed(&mut sim, &mut feedback, Point::new(300.0, 700.0)).unwrap();
    assert!(report.error_pt.unwrap() > 12.0);
    assert!(sim.log.iter().filter(|line| line.starts_with("move")).count() <= 24);
    assert!(feedback.0 <= 13); // initial + 7 fast rounds + initial slow observation + 4 corrections
}

#[test]
fn probe_at_screen_edge_stays_inside_and_never_presses() {
    let mut phone = SimPhone::new(1.0, 0.0);
    phone.pos = Point::new(430.0, 500.0);
    let mut motion = Motion::new(cfg_for(&phone, 10));
    let shared = SharedSim::new(phone);
    let (mut io, mut feedback) = (shared.clone(), shared.clone());
    let seen = motion.probe_departure(&mut io, &mut feedback, Point::new(430.0, 500.0)).unwrap();
    assert_eq!(seen, Point::new(418.0, 500.0));
    motion.check_on_screen(seen).unwrap();
    assert_eq!(motion.position(), Some(seen));
    assert!(!shared.0.borrow().log.iter().any(|line| line.starts_with("press")));
}

#[test]
fn initial_live_observation_error_does_not_wake_or_fallback() {
    struct FailedFrames;
    impl CursorFeedback for FailedFrames {
        fn requires_fresh(&self) -> bool { true }
        fn locate(&mut self, _: Option<Point>) -> Result<Option<Point>> { bail!("frame source disconnected") }
    }
    let mut phone = SimPhone::new(1.0, 0.0);
    let mut motion = Motion::new(cfg_for(&phone, 10));
    motion.fast = true;
    let error = motion.move_to_closed(&mut phone, &mut FailedFrames, Point::new(215.0, 466.0)).unwrap_err();
    assert!(error.to_string().contains("frame source disconnected"));
    assert!(phone.log.is_empty());
    assert_eq!(motion.position(), None);
}

// ---- stage timing and efficiency tuning --------------------------------------------------

/// A live-looking feedback over a simulated phone: counts its calls and lets a test decide whether
/// the first observation counts as captured during the operation (`live_initial`).
struct LiveSim {
    sim: SharedSim,
    initial_calls: usize,
    since_calls: usize,
    live_initial: bool,
    observed: bool,
    evidence: Evidence,
    lose_after_next_move: bool,
}

impl LiveSim {
    fn new(sim: SharedSim) -> Self {
        Self {
            sim,
            initial_calls: 0,
            since_calls: 0,
            live_initial: false,
            observed: false,
            evidence: Evidence { requires_motion_verification: false, confidence: Some(0.95), frame_age_ms: Some(300.0), live_agreement: false },
            lose_after_next_move: false,
        }
    }
}

impl CursorFeedback for LiveSim {
    fn requires_fresh(&self) -> bool { true }
    fn observed_since(&self, _: std::time::SystemTime) -> bool { self.observed }
    fn locate(&mut self, hint: Option<Point>) -> Result<Option<Point>> { self.sim.locate(hint) }
    fn locate_stable(&mut self, _hint: Option<Point>, since: Option<std::time::SystemTime>) -> Result<Option<Point>> {
        if since.is_none() {
            self.initial_calls += 1;
            self.observed = self.live_initial;
        } else {
            self.since_calls += 1;
            self.observed = true;
            if self.lose_after_next_move {
                self.lose_after_next_move = false;
                return Ok(None);
            }
        }
        Ok(Some(self.sim.pos()))
    }
    fn evidence(&self) -> Evidence { self.evidence }
    fn take_timing(&mut self) -> LocateTiming { LocateTiming { wait_frame_ms: 1.0, stable_ms: 2.0, frames: 3 } }
}

fn live_motion(sim: &SimPhone) -> Motion {
    let mut m = Motion::new(cfg_for(sim, 10));
    m.fast = true;
    m
}

fn moves(sim: &SharedSim) -> usize {
    sim.0.borrow().log.iter().filter(|l| l.starts_with("move")).count()
}

#[test]
fn closed_loop_reports_stage_timing() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    let rep = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    let t = &rep.timing;
    assert_eq!(t.stages[0].kind, "locate");
    assert!(t.stages.iter().any(|s| s.kind == "move" && s.counts.is_some() && s.step.is_some()));
    // The fake reports 1 ms to the first frame and 2 ms of stability window per observation.
    let observations = t.stages.iter().filter(|s| s.frames == 3).count() as f64;
    assert!((t.totals.wait_frame_ms + t.totals.stable_ms + t.totals.locate_ms - observations * 3.0).abs() < 1e-6, "{t:?}");
    assert!(t.totals.move_ms >= 0.0 && t.total_ms >= t.totals.move_ms);
    assert!(t.stages.iter().any(|s| s.evidence.is_some_and(|e| e.confidence == Some(0.95))), "stages keep the observation evidence");
    assert_eq!(t.probe, "none");
    assert!(!t.reused_pointer);
    assert!(t.render().contains("move total"));
    // And it is part of the serialised result (flattened into tap/MCP output by the action layer).
    assert!(serde_json::to_string(&rep).unwrap().contains("\"stages\""));
}

#[test]
fn pre_click_probe_policy_always_probes_a_static_target() {
    for fresh_initial in [false, true] {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = live_motion(&shared.0.borrow());
        let mut fb = LiveSim::new(shared.clone());
        fb.live_initial = fresh_initial;
        let mut io = shared.clone();
        let here = shared.pos();
        let rep = m.move_to_closed(&mut io, &mut fb, here).unwrap();
        assert_eq!(rep.timing.probe, "run");
        assert!(rep.timing.stages.iter().any(|s| s.kind == "probe"));
        assert!(moves(&shared) >= 2); // away and back
        assert!(rep.error_pt.unwrap() <= m.cfg.eps_pt);
    }
}

#[test]
fn on_doubt_policy_skips_the_probe_only_for_confident_live_evidence() {
    let tuned = LoopTuning { probe: ProbePolicy::OnDoubt, ..LoopTuning::default() };
    let cases = [
        (Some(0.95), Some(300.0), true),  // confident, stream alive
        (Some(0.60), Some(300.0), false), // low confidence
        (Some(0.95), Some(5000.0), false), // newest frame is old: the stream may be frozen
        (None, Some(100.0), false),       // no score at all
        (Some(0.95), None, false),        // no frame age
    ];
    for (confidence, age, skipped) in cases {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = live_motion(&shared.0.borrow());
        m.tuning = tuned;
        let mut fb = LiveSim::new(shared.clone());
        fb.evidence = Evidence { requires_motion_verification: false, confidence, frame_age_ms: age, live_agreement: false };
        let mut io = shared.clone();
        let here = shared.pos();
        let rep = m.move_to_closed(&mut io, &mut fb, here).unwrap();
        assert_eq!(rep.timing.probe == "skipped_confident", skipped, "{confidence:?} {age:?}");
        assert_eq!(moves(&shared) == 0, skipped);
        assert!(!shared.0.borrow().log.iter().any(|l| l.starts_with("press")));
    }
    // The default tuning never skips.
    assert_eq!(LoopTuning::default().probe, ProbePolicy::Always);
}

#[test]
fn hidden_pointer_can_wake_with_a_short_move_but_must_be_seen_afterwards() {
    struct Hidden(SharedSim, usize);
    impl CursorFeedback for Hidden {
        fn requires_fresh(&self) -> bool { true }
        fn idle_pointer_hidden(&self) -> bool { true }
        fn locate(&mut self, _: Option<Point>) -> Result<Option<Point>> { Ok(None) }
        fn locate_after_move(&mut self, _: Point, _: Point, _: std::time::SystemTime) -> Result<Option<Point>> {
            self.1 += 1;
            Ok(Some(self.0.pos()))
        }
    }
    let mut phone = SharedSim::new(SimPhone::new(1.0, 0.02));
    let mut motion = Motion::new(cfg_for(&phone.0.borrow(), 40));
    motion.fast = true;
    motion.desktop_vectors = true;
    motion.tuning.reuse_pointer_ms = 3000;
    let from = phone.pos();
    let to = Point::new(from.x + 60., from.y);
    motion.pos = Some(from);
    motion.last_observed = Some((from, Instant::now() - Duration::from_secs(10)));
    assert_eq!(motion.idle_wake_origin(to), Some(from));
    assert!(motion.idle_wake_origin(from).is_none());
    assert!(motion.idle_wake_origin(Point::new(30., 30.)).is_none());
    motion.last_observed = Some((from, Instant::now() - Duration::from_secs(31)));
    assert!(motion.idle_wake_origin(to).is_none());
    motion.last_observed = Some((from, Instant::now() - Duration::from_secs(10)));
    let mut fb = Hidden(phone.clone(), 0);
    let report = motion.move_to_closed(&mut phone, &mut fb, to).unwrap();
    assert_eq!(moves(&phone), 1);
    assert_eq!(fb.1, 1);
    assert!(report.timing.reused_pointer);
    assert_eq!(report.observed, Some(phone.pos()));
    assert!(report.error_pt.unwrap() <= 1.5);
    assert!(!motion.take_dirty());
    motion.forget();
    assert!(motion.idle_wake_origin(to).is_none());
}

#[test]
fn consecutive_moves_reuse_the_last_observed_pointer() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    m.tuning.reuse_pointer_ms = 10_000;
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    let first = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    assert!(!first.timing.reused_pointer);
    assert_eq!(fb.initial_calls, 1);
    let second = m.move_to_closed(&mut io, &mut fb, Point::new(100.0, 200.0)).unwrap();
    assert!(second.timing.reused_pointer);
    assert_eq!(fb.initial_calls, 1, "the second move must not look for the pointer first");
    assert!(second.error_pt.unwrap() <= m.cfg.eps_pt);
    // Already on target: a remembered position is not evidence, so it observes (and probes) afresh.
    let here = shared.pos();
    let third = m.move_to_closed(&mut io, &mut fb, here).unwrap();
    assert!(!third.timing.reused_pointer);
    assert_eq!(fb.initial_calls, 2);
}

#[test]
fn park_sends_only_axis_moves_and_replaces_the_observed_position() {
    let mut io = SimPhone::new(1.25, 0.0);
    let mut motion = Motion::new(cfg_for(&io, 10));
    let from = io.pos;
    motion.pos = Some(from);
    motion.last_observed = Some((from, Instant::now()));
    motion.pace_set = true;
    motion.pace_now = Some(20); // Stale dynamic pace after a fixed-pace move.
    let to = Point::new(from.x + 30.4, from.y - 4.6);
    let parked = motion.park_from(&mut io, from, to).unwrap();
    assert_eq!(io.log, ["pace 20 auto", "move 24 0", "pace 5 auto", "move 0 -4"]);
    assert_eq!(parked, Point::new(from.x + 30.0, from.y - 5.0));
    assert_eq!(io.pos, parked);
    assert_eq!(motion.pos, Some(parked));
    assert!(motion.last_observed.is_none());
    assert!(!motion.pace_set);
}

#[test]
fn park_validates_target_and_skips_subpoint_deltas() {
    let mut io = SimPhone::new(1.0, 0.0);
    let mut motion = Motion::new(cfg_for(&io, 10));
    let from = io.pos;
    motion.pos = Some(from);
    motion.last_observed = Some((from, Instant::now()));
    for to in [Point::new(-1.0, from.y), Point::new(from.x, f64::NAN)] {
        assert!(motion.park_from(&mut io, from, to).is_err());
        assert_eq!(motion.pos, Some(from));
        assert!(motion.last_observed.is_some());
    }
    let to = Point::new(from.x - 0.5, from.y + 0.99);
    assert_eq!(motion.park_from(&mut io, from, to).unwrap(), from);
    assert!(io.log.is_empty());
    assert_eq!(motion.pos, Some(from));
    assert!(motion.last_observed.is_none());
}

#[test]
fn failed_park_invalidates_position_after_a_partial_move() {
    let mut io = timed_mouse(0);
    io.fail_after = Some(1);
    let mut motion = Motion::new(cfg_for(&io.sim, 10));
    let from = io.sim.pos;
    motion.pos = Some(from);
    motion.last_observed = Some((from, Instant::now()));
    let to = Point::new(from.x + 10.0, from.y - 10.0);
    assert!(motion.park_from(&mut io, from, to).is_err());
    assert_ne!(io.sim.pos.x, from.x);
    assert_eq!(io.sim.pos.y, from.y);
    assert!(motion.pos.is_none());
    assert!(motion.last_observed.is_none());
}

#[test]
fn reuse_is_off_by_default_and_expires() {
    for (window, wait_ms) in [(0u64, 0u64), (30, 80)] {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = live_motion(&shared.0.borrow());
        m.tuning.reuse_pointer_ms = window;
        let mut fb = LiveSim::new(shared.clone());
        let mut io = shared.clone();
        m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
        let second = m.move_to_closed(&mut io, &mut fb, Point::new(100.0, 200.0)).unwrap();
        assert!(!second.timing.reused_pointer, "window {window} ms");
        assert_eq!(fb.initial_calls, 2);
    }
}

#[test]
fn reuse_is_dropped_when_something_else_moved_the_pointer() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    m.tuning.reuse_pointer_ms = 10_000;
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    m.forget(); // e.g. a raw command or another action moved the pointer
    let second = m.move_to_closed(&mut io, &mut fb, Point::new(100.0, 200.0)).unwrap();
    assert!(!second.timing.reused_pointer);
    assert_eq!(fb.initial_calls, 2);
}

#[test]
fn a_wrong_reused_position_falls_back_to_a_real_observation() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    m.tuning.reuse_pointer_ms = 10_000;
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    fb.lose_after_next_move = true; // the pointer is not where we remembered it
    let second = m.move_to_closed(&mut io, &mut fb, Point::new(100.0, 200.0)).unwrap();
    assert_eq!(second.mode, "closed_loop");
    assert_eq!(fb.initial_calls, 2, "it located the pointer afresh");
    assert!(second.error_pt.unwrap() <= m.cfg.eps_pt);
}

#[test]
fn percentile_uses_nearest_rank() {
    let v: Vec<f64> = (1..=100).map(f64::from).collect();
    assert_eq!(timing::percentile(&v, 50.0), Some(50.0));
    assert_eq!(timing::percentile(&v, 99.0), Some(99.0));
    assert_eq!(timing::percentile(&v, 100.0), Some(100.0));
    assert_eq!(timing::percentile(&[], 50.0), None);
}

// ---- human-like paths ---------------------------------------------------------------------

fn human_on(seed: u64) -> humanize::Humanizer {
    let mut cfg = humanize::HumanConfig { enabled: true, seed: Some(seed), ..Default::default() };
    cfg.path.base_ms = 50.0;
    cfg.path.per_100pt_ms = 0.0;
    humanize::Humanizer::new(cfg)
}

#[test]
fn a_humanized_drag_lands_exactly_where_the_plain_drag_lands() {
    let target = Point::new(240.0, 120.0);
    let run = |human: Option<humanize::Humanizer>| {
        let mut io = timed_mouse(15);
        let mut m = Motion::new(cfg_for(&io.sim, 10));
        m.human = human;
        m.pos = Some(Point::new(0.0, 0.0));
        io.sim.pos = Point::new(0.0, 0.0);
        let mut clock = io.clock.clone();
        let scheduled = m.drag_timed_with_clock(&mut io, target, std::time::Duration::from_millis(600), 15, &mut clock).unwrap();
        (io.sim.pos, io.events.clone(), scheduled, m.position())
    };
    let (plain_pos, plain_events, _, _) = run(None);
    let (pos, events, scheduled, believed) = run(Some(human_on(3)));
    assert!(pos.dist(&plain_pos) < 1e-6, "{pos:?} vs {plain_pos:?}");
    assert!(pos.dist(&target) < 1e-6);
    assert_eq!(believed, Some(pos));
    assert!(events.iter().all(|(_, dx, dy)| (*dx == 0) != (*dy == 0)));
    assert_eq!(events.iter().map(|(_, dx, _)| dx).sum::<i32>(), 200);
    assert_eq!(events.iter().map(|(_, _, dy)| dy).sum::<i32>(), 100);
    // Same reports, different order: the plain drag sends all x then all y... interleaved by progress;
    // the curved one must differ somewhere, and it keeps the firmware gap and the swipe duration.
    let axes = |e: &Vec<(std::time::Duration, i32, i32)>| e.iter().map(|(_, dx, _)| *dx != 0).collect::<Vec<_>>();
    assert_ne!(axes(&events), axes(&plain_events));
    assert!(events.windows(2).all(|w| w[1].0 - w[0].0 >= std::time::Duration::from_millis(15)));
    assert!(scheduled >= 600);
    // Reproducible.
    let (_, again, _, _) = run(Some(human_on(3)));
    assert_eq!(events, again);
}

#[test]
fn the_closed_loop_still_lands_on_target_with_a_humanized_approach() {
    let target = Point::new(300.0, 700.0);
    let run = |human: Option<humanize::Humanizer>| {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = live_motion(&shared.0.borrow());
        m.report_ms = 1;
        m.human = human;
        let mut fb = LiveSim::new(shared.clone());
        let mut io = shared.clone();
        let rep = m.move_to_closed(&mut io, &mut fb, target).unwrap();
        let log = shared.0.borrow().log.clone();
        (rep, shared.pos(), log)
    };
    let (plain, _, plain_log) = run(None);
    assert!(!plain.timing.stages.iter().any(|s| s.kind == "arc"));
    let (rep, pos, log) = run(Some(human_on(7)));
    assert!(rep.timing.stages.iter().any(|s| s.kind == "arc"), "{:?}", rep.timing.stages.iter().map(|s| s.kind).collect::<Vec<_>>());
    assert!(rep.error_pt.unwrap() <= 3.0 && pos.dist(&target) <= 3.0, "{rep:?}");
    let moves_of = |l: &Vec<String>| l.iter().filter(|e| e.starts_with("move")).count();
    assert!(moves_of(&log) > moves_of(&plain_log), "an arc is made of many small reports");
    // Every report is single-axis.
    assert!(log.iter().filter(|l| l.starts_with("move")).all(|l| l.ends_with(" 0") || l.starts_with("move 0 ")));
    // x and y reports interleave (a curve, not an L): some y report comes before the last x report.
    let kinds: Vec<bool> = log.iter().filter(|l| l.starts_with("move")).map(|l| !l.starts_with("move 0 ")).collect();
    let last_x = kinds.iter().rposition(|k| *k).unwrap();
    assert!(kinds[..last_x].iter().any(|k| !*k));
}

#[test]
fn humanize_disabled_or_short_moves_take_the_plain_path() {
    let mut off = humanize::Humanizer::new(humanize::HumanConfig { seed: Some(1), ..Default::default() });
    off.cfg.path.base_ms = 50.0;
    for (human, target) in [(Some(off), Point::new(300.0, 700.0)), (Some(human_on(1)), Point::new(225.0, 476.0))] {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = live_motion(&shared.0.borrow());
        m.report_ms = 1;
        m.human = human;
        let mut fb = LiveSim::new(shared.clone());
        let mut io = shared.clone();
        let rep = m.move_to_closed(&mut io, &mut fb, target).unwrap();
        assert!(!rep.timing.stages.iter().any(|s| s.kind == "arc"));
    }
}

#[test]
fn a_stale_but_visible_reused_position_is_dropped_and_not_learned_from() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    m.tuning.reuse_pointer_ms = 10_000;
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    assert_eq!(fb.initial_calls, 1);
    // Another process moves the pointer far away; it is still visible, so nothing is "lost".
    shared.0.borrow_mut().pos = Point::new(60.0, 120.0);
    let streak_before = m.bad_streak;
    let second = m.move_to_closed(&mut io, &mut fb, Point::new(100.0, 800.0)).unwrap();
    assert_eq!(second.mode, "closed_loop");
    assert!(second.error_pt.unwrap() <= m.cfg.eps_pt, "{:?}", second.error_pt);
    assert_eq!(fb.initial_calls, 2, "it located the pointer afresh after the mismatch");
    assert!(!second.timing.reused_pointer, "the final loop ran from a real observation");
    assert_eq!(m.bad_streak, streak_before, "the bogus move must not count against the gain model");
    // The next move may reuse again: the memory was refreshed by the successful move.
    let third = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 300.0)).unwrap();
    assert!(third.timing.reused_pointer);
}

#[test]
fn a_correct_reused_position_is_not_mistaken_for_stale() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    m.tuning.reuse_pointer_ms = 10_000;
    let mut fb = LiveSim::new(shared.clone());
    let mut io = shared.clone();
    let mut calls = 0;
    for target in [(300.0, 700.0), (80.0, 150.0), (350.0, 400.0), (40.0, 880.0)] {
        let r = m.move_to_closed(&mut io, &mut fb, Point::new(target.0, target.1)).unwrap();
        assert!(r.error_pt.unwrap() <= m.cfg.eps_pt);
        calls = fb.initial_calls;
    }
    assert_eq!(calls, 1, "only the first move looked for the pointer");
}

// ---- pointer-loss recovery without `home`, budget, anchor + blind nudge --------------------

/// Live-looking feedback that loses the pointer after moves, with switches for what brings it back.
struct LossySim {
    sim: SharedSim,
    /// Strict detection never sees the pointer after a move...
    lose_strict: bool,
    /// ...unless the pointer was wiggled (`move -5 0` appears in the log).
    wiggle_fixes: bool,
    /// The relaxed local detector finds it.
    near_finds: bool,
    near_calls: usize,
    delay_ms: u64,
}

impl LossySim {
    fn new(sim: SharedSim) -> Self {
        Self { sim, lose_strict: true, wiggle_fixes: false, near_finds: false, near_calls: 0, delay_ms: 0 }
    }
    fn wiggled(&self) -> bool {
        self.sim.0.borrow().log.iter().any(|l| l == "move -5 0")
    }
}

impl CursorFeedback for LossySim {
    fn requires_fresh(&self) -> bool { true }
    fn observed_since(&self, _: std::time::SystemTime) -> bool { true }
    fn locate(&mut self, hint: Option<Point>) -> Result<Option<Point>> { self.sim.locate(hint) }
    fn locate_stable(&mut self, _hint: Option<Point>, since: Option<std::time::SystemTime>) -> Result<Option<Point>> {
        if self.delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.delay_ms));
        }
        if since.is_some() && self.lose_strict && !(self.wiggle_fixes && self.wiggled()) {
            return Ok(None);
        }
        Ok(Some(self.sim.pos()))
    }
    fn locate_near(&mut self, _hint: Point, _r: f64, _since: std::time::SystemTime) -> Result<Option<Point>> {
        self.near_calls += 1;
        Ok(if self.near_finds { Some(self.sim.pos()) } else { None })
    }
    fn miss_reason(&self) -> Option<String> { Some("rejected:test".into()) }
}

fn did_home(sim: &SharedSim) -> bool {
    sim.0.borrow().log.iter().any(|l| l == "home")
}

fn local_motion(sim: &SimPhone) -> Motion {
    let mut m = live_motion(sim);
    m.tuning.recovery = RecoveryPolicy::Local;
    m
}

#[test]
fn local_recovery_finds_the_pointer_with_the_relaxed_detector_and_never_homes() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    fb.near_finds = true;
    let mut io = shared.clone();
    let t = Point::new(300.0, 700.0);
    let r = m.move_to_closed(&mut io, &mut fb, t).unwrap();
    assert_eq!(r.mode, "closed_loop", "{r:?}");
    assert!(r.error_pt.unwrap() <= 12.0, "{r:?}");
    assert!(fb.near_calls >= 1);
    assert!(!did_home(&shared));
    assert!(r.timing.stages.iter().any(|s| s.kind == "recover"));
}

#[test]
fn local_recovery_wiggles_when_the_relaxed_detector_also_misses() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    fb.wiggle_fixes = true;
    let mut io = shared.clone();
    let r = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    assert_eq!(r.mode, "closed_loop", "{r:?}");
    assert!(!did_home(&shared));
    assert!(r.timing.stages.iter().any(|s| s.kind == "wiggle"));
}

#[test]
fn local_recovery_gives_up_with_a_lost_report_and_still_never_homes() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    let mut io = shared.clone();
    let r = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap();
    assert_eq!(r.mode, "closed_loop_lost");
    assert!(r.observed.is_none() && r.error_pt.is_none());
    assert!(!did_home(&shared));
    assert_eq!(m.position(), None, "a lost pointer must be forgotten");
}

#[test]
fn the_default_policy_still_falls_back_to_home() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = live_motion(&shared.0.borrow());
    assert_eq!(m.tuning.recovery, RecoveryPolicy::Home);
    let mut fb = LossySim::new(shared.clone());
    let mut io = shared.clone();
    let _ = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0));
    assert!(did_home(&shared), "legacy behaviour must be unchanged by default");
}

#[test]
fn the_move_budget_stops_a_slow_positioning() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    m.tuning.move_budget_ms = 20;
    let mut fb = LossySim::new(shared.clone());
    fb.lose_strict = false;
    fb.delay_ms = 40; // every look takes longer than the whole budget
    let mut io = shared.clone();
    let e = m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).unwrap_err();
    assert!(e.to_string().contains("move_budget_exceeded"), "{e}");
    assert!(!did_home(&shared));
    // Budget 0 = unlimited.
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    fb.lose_strict = false;
    fb.delay_ms = 5;
    let mut io = shared.clone();
    assert!(m.move_to_closed(&mut io, &mut fb, Point::new(300.0, 700.0)).is_ok());
}

#[test]
fn anchor_then_blind_nudge_lands_within_its_stated_bound() {
    for (via, target) in [
        (Point::new(300.0, 700.0), Point::new(318.0, 712.0)),
        (Point::new(300.0, 700.0), Point::new(282.0, 690.0)),
        (Point::new(120.0, 200.0), Point::new(120.0, 240.0)),
    ] {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut m = local_motion(&shared.0.borrow());
        let mut fb = LossySim::new(shared.clone());
        fb.lose_strict = false;
        let mut io = shared.clone();
        let r = m.move_to_via(&mut io, &mut fb, via, target, 60.0).unwrap();
        assert_eq!(r.mode, "blind_nudge");
        assert!(r.error_pt.is_none() && r.observed.is_none());
        let bound = m.last_blind_bound().unwrap();
        let actual = shared.pos().dist(&target);
        assert!(bound >= BLIND_ABS_ERR_PT && bound < 8.0, "bound {bound}");
        assert!(actual <= bound, "actual {actual} bound {bound} for {via:?} → {target:?}");
        assert!(!did_home(&shared));
        assert_eq!(m.position().map(|p| p.dist(&target) < 1.5), Some(true));
    }
}

#[test]
fn a_blind_nudge_longer_than_the_limit_sends_nothing() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    fb.lose_strict = false;
    let mut io = shared.clone();
    let e = m.move_to_via(&mut io, &mut fb, Point::new(100.0, 100.0), Point::new(100.0, 300.0), 60.0).unwrap_err();
    assert!(e.to_string().contains("blind_nudge_too_long"), "{e}");
    assert!(shared.0.borrow().log.is_empty());
    let e = m.move_to_via(&mut io, &mut fb, Point::new(100.0, 100.0), Point::new(500.0, 100.0), 600.0).unwrap_err();
    assert!(e.to_string().contains("outside") || e.to_string().to_lowercase().contains("screen"), "{e}");
}

#[test]
fn a_lost_anchor_is_reported_not_nudged() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut m = local_motion(&shared.0.borrow());
    let mut fb = LossySim::new(shared.clone());
    let mut io = shared.clone();
    let r = m.move_to_via(&mut io, &mut fb, Point::new(300.0, 700.0), Point::new(310.0, 700.0), 60.0).unwrap();
    assert_eq!(r.mode, "closed_loop_lost");
    assert_eq!(m.last_blind_bound(), None);
}

#[test]
fn weak_observations_do_not_learn_or_enter_pointer_memory_on_fast_or_home_paths() {
    for fast in [false, true] {
        let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
        let mut motion = live_motion(&shared.0.borrow());
        motion.fast = fast;
        motion.adapt_online = true;
        motion.cfg.gain_x.scale(0.9);
        motion.cfg.gain_y.scale(0.9);
        motion.tuning.reuse_pointer_ms = 3000;
        let original = toml::to_string(&motion.cfg).unwrap();
        let mut feedback = LiveSim::new(shared.clone());
        feedback.evidence.requires_motion_verification = true;
        let report = motion.move_to_closed(&mut shared.clone(), &mut feedback, Point::new(330.0, 600.0)).unwrap();
        assert!(report.requires_motion_verification);
        assert!(motion.last_observed.is_none());
        assert!(motion.position().is_none());
        assert_eq!(toml::to_string(&motion.cfg).unwrap(), original);
        assert!(!motion.take_dirty());
    }
}

#[test]
fn weak_identity_gate_requires_feedback_proof_even_with_fresh_matching_coordinates() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut motion = live_motion(&shared.0.borrow());
    let mut feedback = LiveSim::new(shared.clone());
    feedback.evidence.requires_motion_verification = true;
    let target = shared.pos();
    assert!(motion.verify_pointer_identity(&mut shared.clone(), &mut feedback, target).is_err());
    assert!(shared.0.borrow().log.is_empty());
    assert!(motion.position().is_none());
}

#[test]
fn actual_post_move_confirmation_does_not_add_a_same_target_probe() {
    let shared = SharedSim::new(SimPhone::new(1.0, 0.0));
    let mut motion = live_motion(&shared.0.borrow());
    let mut feedback = LiveSim::new(shared.clone());
    feedback.live_initial = true;
    let report = motion.move_to_closed(&mut shared.clone(), &mut feedback, Point::new(235.0, 466.0)).unwrap();
    assert_eq!(report.timing.probe, "none");
    assert_eq!(moves(&shared), 1);
    assert!(report.error_pt.unwrap() <= motion.cfg.eps_pt);
}
