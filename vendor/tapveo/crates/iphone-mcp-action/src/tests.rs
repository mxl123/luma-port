// Modified by LumaPort: share frame pixels and pass the detected screen map to live tracking tests.
//! End-to-end tests against a fake firmware (line protocol) driving a simulated pointer, and a
//! frame source that renders that pointer — exercises link + motion + vision + action together.

use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use iphone_mcp_link::mock::MockTransport;
use iphone_mcp_link::{Client, LineTransport};
use iphone_mcp_motion::sim::SimPhone;
use iphone_mcp_motion::{GainCurve, MotionConfig, MouseIo, Point};
use iphone_mcp_vision::{synth, Frame, FrameSource};

use super::*;

#[test]
fn burst_frames_must_span_the_full_arrival_window_without_contradictions() {
    let start = SystemTime::now();
    let at = Point::new(100., 300.);
    let mut arrival = Arrival::default();
    let mut sample = |ms, offset, strong| arrival.observe(Some(at),
        Some((Point::new(at.x + offset, at.y), 0.91)), start + Duration::from_millis(ms), strong);
    assert!(sample(0, 0., true).is_none());
    assert!(sample(8, 0.2, true).is_none());
    assert!(sample(16, 0., true).is_some());
    assert!(sample(24, 0., false).is_none());
    assert!(sample(32, 0., true).is_none());
    assert!(sample(40, 1.8, true).is_none());
    assert!(sample(48, 0., true).is_none());
    assert!(sample(56, 0., true).is_none());
    assert!(sample(64, 0., true).is_some());
    assert!(sample(145, 0., true).is_none());
}

#[derive(Clone)]
pub(crate) struct Rig {
    pub(crate) sim: Arc<Mutex<SimPhone>>,
    lines: Arc<Mutex<Vec<String>>>,
    times: Arc<Mutex<Vec<std::time::Instant>>>,
    fail_drag: Arc<Mutex<bool>>,
    fail_release: Arc<Mutex<bool>>,
    route: Arc<Mutex<&'static str>>,
    fail_press: Arc<Mutex<bool>>,
    fail_move: Arc<Mutex<bool>>,
    last_move: Arc<Mutex<SystemTime>>,
}

impl Rig {
    pub(crate) fn new(base: f64, accel: f64) -> Self {
        Self {
            sim: Arc::new(Mutex::new(SimPhone::new(base, accel))),
            lines: Arc::default(),
            times: Arc::default(),
            fail_drag: Arc::default(),
            fail_release: Arc::default(),
            route: Arc::new(Mutex::new("ble")),
            fail_press: Arc::default(),
            fail_move: Arc::default(),
            last_move: Arc::new(Mutex::new(SystemTime::now())),
        }
    }
    pub(crate) fn client(&self) -> Client {
        let rig = self.clone();
        Client::new(move || {
            let r = rig.clone();
            Ok(Box::new(MockTransport::new(move |l: &str| r.handle(l))) as Box<dyn LineTransport>)
        })
    }
    fn handle(&self, l: &str) -> Vec<String> {
        self.lines.lock().unwrap().push(l.to_string());
        self.times.lock().unwrap().push(std::time::Instant::now());
        let mut sim = self.sim.lock().unwrap();
        let w: Vec<&str> = l.split_whitespace().collect();
        let num = |i: usize| w.get(i).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
        match w.first().copied().unwrap_or("") {
            "status" => {
                let r = *self.route.lock().unwrap();
                let ble = if r == "ble" { "secured" } else { "advertising" };
                return vec![format!("ok route={r} target=auto ble={ble} usb=mounted cdc=open pc_seen=1 usb_out=blocked_pc ble_interval_ms=15.00 kpace=auto(60ms)")];
            }
            "pace" => {
                let step = num(1).clamp(1, 127) as u8;
                sim.set_pace(step, None).unwrap();
            }
            "move" => {
                *self.last_move.lock().unwrap() = SystemTime::now();
                if *self.fail_move.lock().unwrap() { return vec!["err send_failed".into()]; }
                if sim.pressed && *self.fail_drag.lock().unwrap() {
                    return vec!["err injected_failure".into()];
                }
                sim.move_rel(num(1), num(2)).unwrap();
            },
            "home" => sim.home().unwrap(),
            "press" => {
                sim.press().unwrap();
                if *self.fail_press.lock().unwrap() { return vec!["err send_failed".into()]; }
            },
            "release" if *self.fail_release.lock().unwrap() => return vec!["err release_failure".into()],
            "release" => sim.release().unwrap(),
            _ => {}
        }
        vec!["ok".into()]
    }
    pub(crate) fn sent(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
    pub(crate) fn pos(&self) -> Point {
        self.sim.lock().unwrap().pos
    }
}

/// Renders the simulated pointer on a synthetic UI at 2 px/pt.
struct SimFrames {
    rig: Rig,
    bg: iphone_mcp_vision::image::RgbImage,
    seq: u64,
}

impl FrameSource for SimFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let p = self.rig.pos();
        let mut img = self.bg.clone();
        synth::draw_pointer(&mut img, p.x * 2.0, p.y * 2.0, 22.0);
        self.seq += 1;
        Ok(Frame { image: img.into(), captured: SystemTime::now(), seq: self.seq })
    }
    fn describe(&self) -> String {
        "sim".into()
    }
}

pub(crate) fn scratch() -> PathBuf {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").join(format!("cfg-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

pub(crate) fn actions(rig: &Rig, frames: bool, motion: MotionConfig) -> Actions {
    actions_cfg(rig, frames, motion, |_| {})
}

pub(crate) fn actions_cfg(rig: &Rig, frames: bool, motion: MotionConfig, tweak: impl FnOnce(&mut Config)) -> Actions {
    let _ = env_logger::builder().is_test(true).try_init();
    let mut cfg = Config::default();
    tweak(&mut cfg);
    cfg.vision.settle_ms = 0;
    cfg.vision.detector.diameter_pt = 22.0; // the synthetic pointer is 22 pt (the real one is ~17)
    let f: Option<Box<dyn FrameSource>> = if frames {
        Some(Box::new(SimFrames { rig: rig.clone(), bg: synth::background(860, 1864, 5), seq: 0 }))
    } else {
        None
    };
    Actions::new(cfg, motion, rig.client(), f, scratch())
}

pub(crate) fn matched_motion(rig: &Rig) -> MotionConfig {
    let sim = rig.sim.lock().unwrap();
    let pts: Vec<_> = (1..=10).map(|m| (m as f64, sim.gain(m as f64))).collect();
    MotionConfig { gain_x: GainCurve::from_points(pts.clone()), gain_y: GainCurve::from_points(pts), calibrated: true, ..Default::default() }
}

#[test]
fn open_loop_tap_command_sequence() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let r = a.tap(120.0, 250.0).unwrap();
    assert_eq!(r.motion.mode, "open_loop");
    let sent: Vec<String> = rig.sent().into_iter().filter(|l| l != "status").collect();
    assert_eq!(sent, vec!["pace 10 auto", "home", "move 120 0", "move 0 250", "click left 60"]);
    assert!(rig.pos().dist(&Point::new(120.0, 250.0)) < 1.0);
    assert_eq!(r.action.park_ms, 0.0);
    assert!(serde_json::to_value(r).unwrap().get("parked_at").is_none());
}

#[test]
fn tap_with_parks_using_only_moves_after_the_click() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let target = Point::new(120.0, 250.0);
    let park = Point::new(215.0, 160.0);
    let report = a.tap_with(target.x, target.y, TapOptions { park: Some(park), ..Default::default() }).unwrap();
    let sent: Vec<_> = rig.sent().into_iter().filter(|l| l != "status" && !l.starts_with("pace ")).collect();
    assert_eq!(sent, vec!["home", "move 120 0", "move 0 250", "click left 60", "move 95 0", "move 0 -90"]);
    assert_eq!(report.motion.target, target);
    assert_eq!(report.motion.predicted, target);
    assert_eq!(report.parked_at, Some(park));
    assert_eq!(rig.pos(), park);
    assert!(report.action.park_ms > 0.0 && report.action.total_ms >= report.action.park_ms);
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["parked_at"], serde_json::to_value(park).unwrap());
    assert!(json["action"]["park_ms"].as_f64().unwrap() > 0.0);
    assert!(report.render_timing().contains("cursor parking"));
}

#[test]
fn tap_with_rejects_invalid_options_before_moving_or_clicking() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let sent = rig.sent();
    for radius in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let options = TapOptions { hit_radius: Some(radius), ..Default::default() };
        let err = a.tap_with(120.0, 250.0, options).unwrap_err();
        assert!(err.to_string().contains("hit radius"), "{err:#}");
    }
    for park in [Point::new(-1.0, 300.0), Point::new(100.0, 933.0), Point::new(f64::NAN, 300.0)] {
        let options = TapOptions { park: Some(park), ..Default::default() };
        let err = a.tap_with(120.0, 250.0, options).unwrap_err();
        assert!(err.to_string().contains("outside the screen"), "{err:#}");
    }
    assert_eq!(rig.sent(), sent);
}

#[test]
fn closed_loop_tap_corrects_uncalibrated_model() {
    // Real pointer is ~1.25-1.5x faster than the (uncalibrated, gain 1.0) model.
    let rig = Rig::new(0.9, 0.04);
    let mut a = actions(&rig, true, MotionConfig::default());
    let r = a.tap(215.0, 466.0).unwrap();
    assert_eq!(r.motion.mode, "closed_loop");
    assert!(r.motion.corrections >= 1, "{:?}", r.motion);
    assert!(rig.pos().dist(&Point::new(215.0, 466.0)) <= 3.5, "pos {:?} report {:?}", rig.pos(), r.motion);
    assert_eq!(rig.sent().last().unwrap(), "click left 60");
}

#[test]
fn vision_calibration_then_open_loop() {
    let rig = Rig::new(0.9, 0.04);
    let mut a = actions(&rig, true, MotionConfig::default());
    let (samples, path) = a.calibrate_vision(&[3, 10], 300).unwrap();
    assert_eq!(samples.len(), 4);
    assert!(path.exists());
    let want = rig.sim.lock().unwrap().gain(10.0);
    assert!((a.motion().cfg.gain_x.gain(10.0) - want).abs() < 0.03, "{:?}", samples);
    // Reload from disk in a frame-less session: open loop is now accurate.
    let m = config::load_motion(&a.config_dir).unwrap();
    assert!(m.calibrated);
    let mut b = actions(&rig, false, m);
    b.move_to(300.0, 700.0).unwrap();
    assert!(rig.pos().dist(&Point::new(300.0, 700.0)) < 4.0, "{:?}", rig.pos());
}

#[test]
fn closed_loop_refuses_to_click_when_pointer_is_lost() {
    // Model 2.3x too slow: the first move slams into the corner where the pointer is only
    // partly visible. We must not click blindly.
    let rig = Rig::new(1.3, 0.08);
    let mut a = actions(&rig, true, MotionConfig::default());
    match a.tap(215.0, 466.0) {
        Err(e) => {
            assert!(e.to_string().contains("not clicking"), "{e}");
            assert!(!rig.sent().iter().any(|l| l.starts_with("click")));
        }
        // Acceptable only if it really converged.
        Ok(r) => assert!(rig.pos().dist(&Point::new(215.0, 466.0)) <= 3.5, "{:?}", r.motion),
    }
}

#[test]
fn swipe_refuses_inaccurate_closed_loop_start() {
    let rig = Rig::new(1.3, 0.08);
    let mut a = actions(&rig, true, MotionConfig::default());
    match a.swipe(215.0, 466.0, 215.0, 200.0, 0) {
        Err(e) => {
            assert!(e.to_string().contains("not pressing"), "{e}");
            assert!(!rig.sent().iter().any(|l| l == "press left"));
        }
        Ok(r) => assert!(r.motion.error_pt.map_or(true, |e| e <= MAX_CLICK_ERROR_PT)),
    }
}

#[test]
fn swipe_always_releases() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.swipe(215.0, 800.0, 215.0, 200.0, 0).unwrap();
    let sent = rig.sent();
    let p = sent.iter().position(|l| l == "press left").unwrap();
    let r = sent.iter().position(|l| l == "release left").unwrap();
    assert!(p < r);
    assert!(!rig.sim.lock().unwrap().pressed);
    assert!(rig.pos().dist(&Point::new(215.0, 200.0)) < 2.0);
}

#[test]
fn swipe_releases_after_drag_error() {
    let rig = Rig::new(1.0, 0.0);
    *rig.fail_drag.lock().unwrap() = true;
    let mut a = actions(&rig, false, matched_motion(&rig));
    assert!(a.swipe(215.0, 800.0, 215.0, 200.0, 0).is_err());
    assert!(rig.sent().iter().any(|l| l == "release left"));
    assert!(!rig.sim.lock().unwrap().pressed);
    assert!(a.motion().position().is_none());
}

#[test]
fn swipe_reports_drag_and_release_failure() {
    let rig = Rig::new(1.0, 0.0);
    *rig.fail_drag.lock().unwrap() = true;
    *rig.fail_release.lock().unwrap() = true;
    let mut a = actions(&rig, false, matched_motion(&rig));
    let e = a.swipe(215.0, 800.0, 215.0, 200.0, 0).unwrap_err().to_string();
    assert!(e.contains("injected_failure") && e.contains("release_failure") && e.contains("button state unknown"), "{e}");
    assert!(a.motion().position().is_none());
}

#[test]
fn swipe_rejects_zero_displacement_without_pressing() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    assert!(a.swipe(215.0, 400.0, 215.0, 400.0, 300).is_err());
    assert!(!rig.sent().iter().any(|l| l == "press left"));
}

#[test]
fn swipe_rejects_sub_count_displacement_without_pressing() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let e = a.swipe(215.0, 400.0, 215.0, 400.00001, 300).unwrap_err().to_string();
    assert!(e.contains("below motion resolution"), "{e}");
    assert!(!rig.sent().iter().any(|l| l == "press left"));
}

#[test]
fn single_segment_swipe_starts_immediately() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.swipe(215.0, 400.0, 215.0, 399.0, 300).unwrap();
    let lines = rig.sent();
    let times = rig.times.lock().unwrap();
    let press = lines.iter().position(|l| l == "press left").unwrap();
    let release = lines.iter().position(|l| l == "release left").unwrap();
    assert!(times[release].duration_since(times[press]) < std::time::Duration::from_millis(100));
}

#[test]
fn swipe_spreads_motion_over_duration() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let report = a.swipe(215.0, 800.0, 215.0, 200.0, 300).unwrap();
    let lines = rig.sent();
    let times = rig.times.lock().unwrap();
    let press = lines.iter().position(|l| l == "press left").unwrap();
    let release = lines.iter().position(|l| l == "release left").unwrap();
    let moves: Vec<_> = (press + 1..release).filter(|&i| lines[i].starts_with("move ")).collect();
    assert!(moves.len() >= 4);
    // The planner never promises less than one firmware report gap per report, so the
    // scheduled time can exceed the requested 300 ms; it is reported, not hidden.
    assert_eq!(report.requested_ms, 300);
    assert!(report.scheduled_ms >= 300, "{report:?}");
    let scheduled = std::time::Duration::from_millis(report.scheduled_ms);
    let first = times[moves[0]].duration_since(times[press]);
    let last = times[*moves.last().unwrap()].duration_since(times[press]);
    assert!(first < std::time::Duration::from_millis(50), "first: {first:?}");
    assert!(last >= scheduled.mul_f64(0.6), "last: {last:?} scheduled: {scheduled:?}");
    assert!(last < scheduled + std::time::Duration::from_millis(50), "last: {last:?} scheduled: {scheduled:?}");
    assert!(times[release].duration_since(times[*moves.last().unwrap()]) < std::time::Duration::from_millis(100));
}

#[test]
fn errors_are_clear() {
    let rig = Rig::new(1.0, 0.0);
    *rig.route.lock().unwrap() = "none";
    let mut a = actions(&rig, false, MotionConfig::default());
    let e = a.tap(10.0, 10.0).unwrap_err().to_string();
    assert!(e.contains("no output route"), "{e}");
    assert!(a.tap(500.0, 10.0).unwrap_err().to_string().contains("outside the screen"));
    assert!(a.type_text("你好").is_err());
    let e = a.screenshot(None, None).unwrap_err().to_string();
    assert!(e.contains("no frame source configured"), "{e}");
    let info = a.screen_info();
    assert!(info.frame_error.is_some() && !info.closed_loop);
    // Nothing that moves or types reached the "device".
    assert!(rig.sent().iter().all(|l| l == "status"));
}

#[test]
fn type_and_keys() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, MotionConfig::default());
    a.cfg.typing.before_type = vec!["ctrl+space".into()];
    let r = a.type_text("Hi!\nok").unwrap();
    assert_eq!(r.chars, 6);
    a.key("cmd+space").unwrap();
    assert!(a.key("cmd space").is_err());
    a.home_screen().unwrap();
    let sent: Vec<String> = rig.sent().into_iter().filter(|l| l != "status").collect();
    assert_eq!(sent, vec!["key ctrl+space", "type Hi!\\nok", "key cmd+space", "consumer home"]);
}

#[test]
fn screenshot_downscales() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, MotionConfig::default());
    let s = a.screenshot(Some(932), None).unwrap();
    assert_eq!((s.width, s.height, s.frame_width), (430, 932, 860));
    assert_eq!(s.mime, "image/png");
    let info = a.screen_info();
    assert!((info.frame.unwrap().px_per_pt - 2.0).abs() < 0.01);
}

#[test]
fn stability_uses_a_real_window_at_30fps() {
    let mut w = StabilityWindow::default();
    for (seq, ms) in [0, 33, 67, 100].into_iter().enumerate() {
        w.observe(Duration::from_millis(ms), seq as u64, true, Some(Point::new(20.0, 30.0)));
        assert_eq!(w.stable(Duration::from_millis(ms)), None);
    }
    w.observe(Duration::from_millis(133), 4, true, Some(Point::new(20.0, 30.0)));
    assert_eq!(w.stable(Duration::from_millis(133)), Some(Point::new(20.0, 30.0)));
}

#[test]
fn stability_rejects_slow_motion_and_returns_no_expired_detection() {
    let mut w = StabilityWindow::default();
    // Each frame moves < 2 pt, but the full window moves 4 pt.
    for seq in 0..80 {
        let now = Duration::from_millis(seq * 33);
        w.observe(now, seq, true, Some(Point::new(seq as f64, 30.0)));
        assert_eq!(w.stable(now), None, "moving at frame {seq}");
    }
    // Failure is different from an unchanged frame, even after a previous successful detection.
    for seq in 80..100 {
        let now = Duration::from_millis(seq * 33);
        w.observe(now, seq, true, None);
        assert_eq!(w.stable(now), None);
    }
    assert_eq!(w.stable(Duration::from_secs(5)), None);
}

#[test]
fn stability_checks_all_motion_within_window() {
    let mut w = StabilityWindow::default();
    for (seq, x) in [0.0, 0.0, 8.0, 0.0, 0.0].into_iter().enumerate() {
        w.observe(Duration::from_millis(seq as u64 * 33), seq as u64, true, Some(Point::new(x, 30.0)));
    }
    assert_eq!(w.stable(Duration::from_millis(132)), None);
}

#[test]
fn unchanged_frames_have_explicit_quiet_periods() {
    let p = Point::new(20.0, 30.0);
    let mut w = StabilityWindow::default();
    w.observe(Duration::ZERO, 1, true, Some(p));
    w.observe(Duration::from_millis(249), 1, true, Some(p));
    assert_eq!(w.stable(Duration::from_millis(249)), None);
    assert_eq!(w.stable(Duration::from_millis(250)), Some(p));
    w.observe(Duration::from_millis(251), 2, true, None);
    assert_eq!(w.stable(Duration::from_secs(2)), None);

    let mut stale = StabilityWindow::default();
    stale.observe(Duration::ZERO, 1, false, Some(p));
    for ms in [250, 600, 2500, 10000] {
        stale.observe(Duration::from_millis(ms), 1, false, Some(p));
        assert_eq!(stale.stable(Duration::from_millis(ms)), None);
    }
}

#[test]
fn source_error_invalidates_stability() {
    let mut w = StabilityWindow::default();
    w.observe(Duration::ZERO, 1, true, Some(Point::new(20.0, 30.0)));
    w.invalidate();
    // Re-reading the same old frame after a source error cannot restore its validity.
    w.observe(Duration::from_secs(1), 1, true, Some(Point::new(20.0, 30.0)));
    assert_eq!(w.stable(Duration::from_secs(1)), None);
}

#[test]
fn swipe_releases_after_drag_or_press_failure() {
    for fail_press in [false, true] {
        let rig = Rig::new(1.0, 0.0);
        *rig.fail_drag.lock().unwrap() = !fail_press;
        *rig.fail_press.lock().unwrap() = fail_press;
        let mut a = actions(&rig, false, matched_motion(&rig));
        assert!(a.swipe(215.0, 800.0, 215.0, 200.0, 0).is_err());
        assert!(!rig.sim.lock().unwrap().pressed);
        assert_eq!(rig.sent().last().unwrap(), "release left");
    }
}


/// Models mirroring stuck on a frame captured before the requested move.
struct FrozenFrames(Frame);
impl FrameSource for FrozenFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> { Ok(self.0.clone()) }
    fn describe(&self) -> String { "frozen pre-move image".into() }
}
fn frozen_pointer_frame() -> Frame {
    let mut image = synth::background(860, 1864, 5);
    synth::draw_pointer(&mut image, 430.0, 932.0, 22.0);
    Frame { image: image.into(), captured: SystemTime::now() - Duration::from_secs(1), seq: 1 }
}

#[test]
fn pre_move_frame_never_confirms_post_move_stability() {
    let mut source = FrozenFrames(frozen_pointer_frame());
    let mut detector = CursorDetector::default();
    detector.diameter_pt = 22.0;
    let mut feedback = VisionFeedback::new(&mut source, &detector, (430.0, 932.0), Duration::ZERO, true, None, Default::default());
    let frame = feedback.src.latest().unwrap();
    let map = ScreenMap::detect(&frame.image, 430.0, 932.0);
    assert!(feedback.detect_frame(&frame, &map, Some(Point::new(215.0, 466.0))).0.is_some());
    let start = Instant::now();
    assert_eq!(feedback.locate_stable(Some(Point::new(215.0, 466.0)), Some(SystemTime::now())).unwrap(), None);
    assert!(start.elapsed() >= Duration::from_millis(2500));
}

#[test]
fn tap_refuses_frozen_pre_move_confirmation_even_at_target() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.frames = Some(Box::new(FrozenFrames(frozen_pointer_frame())));
    a.cfg.vision.source = SourceKind::Tcp;
    a.motion.fast = true;
    let error = a.tap(215.0, 466.0).unwrap_err().to_string();
    assert!(error.contains("not clicking"), "{error}");
    assert!(!rig.sent().iter().any(|line| line.starts_with("click")));
    assert_eq!(a.motion.position(), None);
    assert_eq!(rig.sent().iter().filter(|line| line.starts_with("move")).count(), 1, "frozen same-point refresh has one bounded departure only");
    assert!(!rig.sent().iter().any(|line| line == "home"));
}


#[derive(Clone, Copy)]
enum LiveScenario { MotionOnly, RingMotionOnly, DuringMove, LoseRing, Landscape }
struct MotionFrames {
    rig: Rig,
    last_pos: Point,
    frame: Frame,
    scenario: LiveScenario,
}
impl MotionFrames {
    fn new(rig: &Rig, scenario: LiveScenario) -> Self {
        let p = rig.pos();
        Self { rig: rig.clone(), last_pos: p,
            frame: Frame { image: Self::render(p, matches!(scenario, LiveScenario::LoseRing | LiveScenario::RingMotionOnly)).into(), captured: SystemTime::now() - Duration::from_secs(1), seq: 1 }, scenario }
    }
    fn render(p: Point, ring: bool) -> iphone_mcp_vision::image::RgbImage {
        let mut image = synth::background(860, 1864, 5);
        if ring {
            let (cx, cy) = (p.x * 2.0, p.y * 2.0);
            for y in ((cy - 43.0).max(0.0) as u32)..((cy + 43.0).min(1864.0) as u32) {
                for x in ((cx - 43.0).max(0.0) as u32)..((cx + 43.0).min(860.0) as u32) {
                    let r2 = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
                    if (36.0_f64.powi(2)..=42.0_f64.powi(2)).contains(&r2) {
                        image.put_pixel(x, y, iphone_mcp_vision::image::Rgb([210, 20, 20]));
                    }
                }
            }
        } else { synth::draw_pointer(&mut image, p.x * 2.0, p.y * 2.0, 22.0); }
        image
    }
}
impl FrameSource for MotionFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let p = self.rig.pos();
        if p.dist(&self.last_pos) > 0.01 {
            self.last_pos = p;
            let mut image = Self::render(p, matches!(self.scenario, LiveScenario::RingMotionOnly));
            if matches!(self.scenario, LiveScenario::LoseRing) {
                image = iphone_mcp_vision::image::RgbImage::from_pixel(860, 1864, iphone_mcp_vision::image::Rgb([80, 80, 80]));
            }
            if matches!(self.scenario, LiveScenario::Landscape) {
                image = iphone_mcp_vision::image::imageops::rotate90(&image);
            }
            self.frame = Frame { image: image.into(), captured: if matches!(self.scenario, LiveScenario::DuringMove) { *self.rig.last_move.lock().unwrap() } else { SystemTime::now() }, seq: self.frame.seq + 1 };
        }
        Ok(self.frame.clone())
    }
    fn describe(&self) -> String { "live image only when pointer changes".into() }
}
fn live_actions(rig: &Rig, fast: bool, source: Box<dyn FrameSource>) -> Actions {
    let mut a = actions(rig, false, matched_motion(rig));
    a.cfg.vision.source = SourceKind::Tcp;
    a.frames = Some(source);
    a.motion.fast = fast;
    a.motion.cfg.calib_frame = Some((860, 1864));
    a
}
fn assert_no_click(rig: &Rig, error: &str) {
    assert!(error.contains("not clicking"), "{error}");
    assert!(!rig.sent().iter().any(|line| line.starts_with("click")), "{:?}", rig.sent());
}

#[test]
fn live_grab_after_times_out_instead_of_returning_old_frame() {
    let mut source = FrozenFrames(frozen_pointer_frame());
    let detector = CursorDetector::default();
    let mut feedback = VisionFeedback::new(&mut source, &detector, (430.0, 932.0), Duration::ZERO, true, None, Default::default());
    assert!(feedback.grab_after(SystemTime::now()).err().unwrap().to_string().contains("fresh mirrored frame"));
    feedback.fresh = false;
    assert!(feedback.grab_after(SystemTime::now()).is_ok(), "offline snapshot compatibility");
}

#[test]
fn frozen_frame_cannot_authorize_slow_path_or_fast_fallback_click() {
    for fast in [false, true] {
        let rig = Rig::new(1.0, 0.0);
        let mut a = live_actions(&rig, fast, Box::new(FrozenFrames(frozen_pointer_frame())));
        // A different target exercises movement, then the fast-to-slow fallback when enabled.
        let error = a.tap(215.0, 600.0).unwrap_err().to_string();
        assert_no_click(&rig, &error);
        assert_eq!(rig.sent().iter().filter(|line| *line == "home").count(), 1);
        assert_eq!(a.motion.position(), None);
    }
}

#[test]
fn same_point_repeated_taps_refresh_once_and_verify_return() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(MotionFrames::new(&rig, LiveScenario::RingMotionOnly)));
    a.cfg.vision.detector.ring = Some(Default::default());
    for _ in 0..2 {
        let report = a.tap(215.0, 466.0).unwrap();
        assert!(report.motion.error_pt.unwrap() <= 3.0);
        assert!(rig.pos().dist(&Point::new(215.0, 466.0)) < 1.0);
    }
    let commands = rig.sent();
    assert_eq!(commands.iter().filter(|line| line.starts_with("move")).count(), 4);
    assert_eq!(commands.iter().filter(|line| line.starts_with("click")).count(), 2);
    assert!(!commands.iter().any(|line| line == "home" || line.starts_with("press") || line.starts_with("consumer")));
}

#[test]
fn fresh_grey_evidence_cannot_skip_identity_probe_on_cluttered_background() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(SimFrames { rig: rig.clone(), bg: synth::background(860, 1864, 5), seq: 0 }));
    // This historical grey-template fixture selects unrelated background after a move.
    // Freshness used to bypass the probe and click. Now that identity failure must reject.
    let error = a.tap(215.0, 466.0).unwrap_err().to_string();
    assert!(error.contains("departure was not verified"), "{error}");
    assert_no_click(&rig, &error);
    assert_eq!(rig.sent().iter().filter(|line| line.starts_with("move")).count(), 1);
    assert!(!rig.sent().iter().any(|line| line == "home"));
}

#[test]
fn frames_captured_during_motion_cannot_authorize_click() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, false, Box::new(MotionFrames::new(&rig, LiveScenario::DuringMove)));
    let error = a.tap(215.0, 600.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
}

#[test]
fn losing_red_ring_never_falls_back_to_grey_pointer_click() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(MotionFrames::new(&rig, LiveScenario::LoseRing)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let before = a.frames.as_mut().unwrap().latest().unwrap();
    let map = ScreenMap::detect(&before.image, 430.0, 932.0);
    assert!(a.cfg.vision.detector.detect(&before.image, &map, None, None).is_some(), "initial red ring is visible");
    let error = a.tap(215.0, 600.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    assert_eq!(a.motion.position(), None);
}

#[test]
fn landscape_during_positioning_and_link_move_failure_refuse_click() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(MotionFrames::new(&rig, LiveScenario::Landscape)));
    let error = a.tap(215.0, 600.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    assert!(error.contains("landscape"), "{error}");

    let rig = Rig::new(1.0, 0.0);
    *rig.fail_move.lock().unwrap() = true;
    let mut a = live_actions(&rig, true, Box::new(MotionFrames::new(&rig, LiveScenario::MotionOnly)));
    let error = a.tap(215.0, 600.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    assert!(error.contains("send_failed"), "{error}");
    assert_eq!(a.motion.position(), None);
}


#[test]
fn same_point_refresh_adapts_to_low_gain_within_four_reports() {
    let rig = Rig::new(0.28, 0.0);
    let mut a = live_actions(&rig, true, Box::new(MotionFrames::new(&rig, LiveScenario::RingMotionOnly)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let report = a.tap(215.0, 466.0).unwrap();
    assert!(report.motion.error_pt.unwrap() <= 3.0);
    let sent = rig.sent();
    let first_move = sent.iter().find(|line| line.starts_with("move")).unwrap();
    assert_eq!(first_move, "move 20 0", "20 counts at gain .28 cover a visible 5.6-point departure");
    assert_eq!(sent.iter().filter(|line| line.starts_with("click")).count(), 1);
}


#[test]
fn frozen_small_epsilon_target_cannot_skip_fresh_confirmation() {
    let rig = Rig::new(1.0, 0.0);
    let frame = MotionFrames::new(&rig, LiveScenario::RingMotionOnly).frame;
    let mut a = live_actions(&rig, true, Box::new(FrozenFrames(frame)));
    a.cfg.vision.detector.ring = Some(Default::default());
    a.motion.cfg.eps_pt = 0.1;
    let error = a.tap(215.5, 466.5).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    assert!(error.contains("below report resolution"), "{error}");
    assert_eq!(a.motion.position(), None);
}

/// Red-ring fixture that is initially hidden and refreshes on HID activity, even when the
/// two wake moves cancel spatially. Edge clamp is represented by the simulated phone itself.
struct WakeRingFrames {
    rig: Rig,
    frame: Frame,
    move_count: usize,
    reveal: bool,
}
impl WakeRingFrames {
    fn new(rig: &Rig, reveal: bool) -> Self {
        Self { rig: rig.clone(), frame: Frame {
            image: iphone_mcp_vision::image::RgbImage::from_pixel(860, 1864, iphone_mcp_vision::image::Rgb([80, 80, 80])).into(),
            captured: SystemTime::now() - Duration::from_secs(1), seq: 1,
        }, move_count: 0, reveal }
    }
}
impl FrameSource for WakeRingFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let moves = self.rig.sent().iter().filter(|line| line.starts_with("move")).count();
        if moves != self.move_count {
            self.move_count = moves;
            self.frame.image = (if self.reveal { MotionFrames::render(self.rig.pos(), true) }
                else { iphone_mcp_vision::image::RgbImage::from_pixel(860, 1864, iphone_mcp_vision::image::Rgb([80, 80, 80])) }).into();
            self.frame.captured = SystemTime::now();
            self.frame.seq += 1;
        }
        Ok(self.frame.clone())
    }
    fn describe(&self) -> String { "red ring hidden until HID wake activity".into() }
}

#[test]
fn hidden_red_ring_wakes_once_and_keeps_fast_path() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(WakeRingFrames::new(&rig, true)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let report = a.tap(215.0, 466.0).unwrap();
    assert!(report.motion.error_pt.unwrap() <= 3.0);
    let moves: Vec<_> = rig.sent().into_iter().filter(|line| line.starts_with("move")).collect();
    // A net-zero wake makes the ring visible but is not directional identity evidence.
    assert_eq!(moves, ["move 5 0", "move -5 0", "move 12 0", "move -12 0"]);
    assert!(!rig.sent().iter().any(|line| line == "home" || line.starts_with("press")));
    assert_eq!(rig.sent().iter().filter(|line| line.starts_with("click")).count(), 1);
}

#[test]
fn hidden_red_ring_at_edge_uses_observed_position_after_clamp() {
    let rig = Rig::new(1.0, 0.0);
    rig.sim.lock().unwrap().pos = Point::new(430.0, 466.0);
    let mut a = live_actions(&rig, true, Box::new(WakeRingFrames::new(&rig, true)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let report = a.tap(215.0, 466.0).unwrap();
    assert!(report.motion.error_pt.unwrap() <= 3.0);
    assert!(rig.pos().dist(&Point::new(215.0, 466.0)) <= 3.0);
    let moves: Vec<_> = rig.sent().into_iter().filter(|line| line.starts_with("move")).collect();
    assert_eq!(&moves[..2], ["move 5 0", "move -5 0"]);
}

#[test]
fn hidden_red_ring_that_never_reappears_refuses_click_after_one_wake() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = live_actions(&rig, true, Box::new(WakeRingFrames::new(&rig, false)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let error = a.tap(215.0, 466.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    let sent = rig.sent();
    assert_eq!(sent.iter().filter(|line| *line == "move 5 0").count(), 1);
    assert_eq!(sent.iter().filter(|line| *line == "move -5 0").count(), 1);
    assert_eq!(sent.iter().filter(|line| *line == "home").count(), 1);
    assert_eq!(a.motion.position(), None);
}

#[test]
fn hidden_red_ring_wake_link_error_is_not_retried_or_swallowed() {
    let rig = Rig::new(1.0, 0.0);
    *rig.fail_move.lock().unwrap() = true;
    let mut a = live_actions(&rig, true, Box::new(WakeRingFrames::new(&rig, true)));
    a.cfg.vision.detector.ring = Some(Default::default());
    let error = a.tap(215.0, 466.0).unwrap_err().to_string();
    assert_no_click(&rig, &error);
    assert!(error.contains("send_failed"), "{error}");
    let sent = rig.sent();
    assert_eq!(sent.iter().filter(|line| line.starts_with("move")).count(), 1);
    assert!(!sent.iter().any(|line| line == "home"));
    assert_eq!(a.motion.position(), None);
}

// ---- stage timing, stability parameters, humanize ----------------------------------------

#[test]
fn tap_and_swipe_results_carry_stage_timing_into_the_json() {
    let rig = Rig::new(0.9, 0.04);
    let mut a = actions(&rig, true, MotionConfig::default());
    let t = a.tap(215.0, 466.0).unwrap();
    assert_eq!(t.action.kind, "tap");
    assert!(!t.action.humanized);
    assert!(t.action.pre_click_ms >= 30.0 && t.action.click_ms >= 0.0);
    assert!(t.action.total_ms >= t.action.pre_click_ms);
    assert!(t.motion.timing.route_ms > 0.0 || t.motion.timing.total_ms > 0.0);
    assert!(!t.motion.timing.stages.is_empty(), "{:?}", t.motion.timing);
    assert!(t.motion.timing.stages.iter().any(|s| s.kind == "move"));
    let json = serde_json::to_value(&t).unwrap();
    // Flattened: the MCP result has the stages at the top level next to the action timing.
    for key in ["stages", "totals", "route_ms", "prepare_ms", "probe", "action"] {
        assert!(json.to_string().contains(&format!("\"{key}\"")), "missing {key} in {json}");
    }
    assert!(json["action"]["click_ms"].is_number());
    let text = t.render_timing();
    assert!(text.contains("pre-click pause") && text.contains("click command") && text.contains("move total"), "{text}");

    let sw = a.swipe(215.0, 700.0, 215.0, 300.0, 200).unwrap();
    assert_eq!(sw.action.kind, "swipe");
    assert!(sw.action.drag_ms >= 100.0, "{:?}", sw.action);
    assert!(sw.action.total_ms >= sw.action.drag_ms);
    assert!(sw.render_timing().contains("swipe: status"));
}

#[test]
fn stability_window_parameters_change_the_evidence_required() {
    let p = Point::new(20.0, 30.0);
    let feed = |w: &mut StabilityWindow, times: &[u64]| {
        for (i, ms) in times.iter().enumerate() {
            w.observe(Duration::from_millis(*ms), i as u64, true, Some(p));
        }
    };
    // Defaults: three frames over 120 ms.
    let mut d = StabilityWindow::default();
    feed(&mut d, &[0, 33, 67]);
    assert_eq!(d.stable(Duration::from_millis(67)), None);
    // A tighter configuration (two frames over 60 ms) accepts the same stream earlier,
    // and reports that it was frame agreement rather than the idle rule.
    let mut fast = StabilityWindow::with_config(config::StabilityConfig { window_ms: 60, min_samples: 2, ..Default::default() });
    feed(&mut fast, &[0, 33, 67]);
    assert_eq!(fast.evaluate(Duration::from_millis(67)), Some((p, true)));
    // The idle rule is reported as such, and its length is configurable.
    let mut idle = StabilityWindow::with_config(config::StabilityConfig { idle_ms: 100, ..Default::default() });
    feed(&mut idle, &[0]);
    assert_eq!(idle.evaluate(Duration::from_millis(99)), None);
    assert_eq!(idle.evaluate(Duration::from_millis(100)), Some((p, false)));
    // The agreement tolerance applies to every pair in the window.
    let mut tight = StabilityWindow::with_config(config::StabilityConfig { agree_pt: 0.5, ..Default::default() });
    for (i, ms) in [0u64, 40, 80, 120, 160].iter().enumerate() {
        tight.observe(Duration::from_millis(*ms), i as u64, true, Some(Point::new(20.0 + (i % 2) as f64, 30.0)));
    }
    assert_eq!(tight.stable(Duration::from_millis(160)), None);
}

#[test]
fn stability_parameters_are_clamped_to_safe_ranges() {
    let wild = config::StabilityConfig { window_ms: 0, min_samples: 0, agree_pt: f64::NAN, idle_ms: 0, timeout_ms: 1, absent_ms: 0, poll_ms: 0 }.sanitized();
    assert!(wild.window_ms >= 40 && wild.min_samples >= 2 && wild.agree_pt.is_finite() && wild.idle_ms >= 100 && wild.timeout_ms >= 500 && wild.absent_ms >= 200 && wild.poll_ms >= 5);
    let big = config::StabilityConfig { window_ms: u64::MAX, min_samples: 99, agree_pt: 1e9, idle_ms: u64::MAX, timeout_ms: u64::MAX, absent_ms: u64::MAX, poll_ms: u64::MAX }.sanitized();
    assert!(big.window_ms <= 1000 && big.min_samples <= 10 && big.agree_pt <= 6.0 && big.idle_ms <= 2000 && big.timeout_ms <= 10_000 && big.absent_ms <= 10_000 && big.poll_ms <= 100);
    assert_eq!(config::StabilityConfig::default(), config::StabilityConfig::default().sanitized(), "defaults are inside the ranges");
    // Same story for the tap tuning.
    let mut t = config::TapConfig::default();
    t.probe_min_confidence = 7.0;
    t.probe_max_frame_age_ms = -1.0;
    let tuned = t.tuning();
    assert!(tuned.probe_min_confidence <= 1.0 && tuned.probe_max_frame_age_ms >= 0.0);
}

#[test]
fn tap_config_defaults_reproduce_the_original_behaviour() {
    let t = config::TapConfig::default().tuning();
    assert_eq!(t, iphone_mcp_motion::LoopTuning::default());
    assert_eq!(t.probe, iphone_mcp_motion::ProbePolicy::Always);
    assert_eq!(t.reuse_pointer_ms, 0);
    assert_eq!(config::TapConfig::default().reuse_pointer_ms, None, "unset, not 0: the server fills in its own default");
    assert!(!Config::default().humanize.enabled);
}

#[test]
fn config_file_parses_the_new_sections() {
    let cfg: Config = toml::from_str(
        "[tap]\nprobe = \"on_doubt\"\nreuse_pointer_ms = 1500\n[vision.stability]\nwindow_ms = 90\n[humanize]\nenabled = true\nseed = 42\n[humanize.typing]\nmin_interval_ms = 70\n",
    )
    .unwrap();
    assert_eq!(cfg.tap.tuning().probe, iphone_mcp_motion::ProbePolicy::OnDoubt);
    assert_eq!(cfg.tap.tuning().reuse_pointer_ms, 1500);
    assert_eq!(cfg.vision.stability.window_ms, 90);
    assert_eq!(cfg.vision.stability.min_samples, 3);
    assert!(cfg.humanize.enabled && cfg.humanize.seed == Some(42) && cfg.humanize.typing.min_interval_ms == 70.0);
}

fn gaps_ms(rig: &Rig, prefix: &str) -> Vec<f64> {
    let lines = rig.sent();
    let times = rig.times.lock().unwrap().clone();
    let at: Vec<_> = lines.iter().zip(times.iter()).filter(|(l, _)| l.starts_with(prefix)).map(|(_, t)| *t).collect();
    at.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect()
}

#[test]
fn typing_is_one_command_unless_humanize_is_on() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let r = a.type_text("Hello World").unwrap();
    assert!(!r.humanized && r.commands == 1);
    assert_eq!(rig.sent().iter().filter(|l| l.starts_with("type")).count(), 1);
}

#[test]
fn humanized_typing_keeps_the_firmware_minimum_gap_and_the_text() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| {
        c.humanize.enabled = true;
        c.humanize.seed = Some(5);
        // Ask for impossibly fast typing: the firmware gap (60 ms in the rig's status) must win.
        c.humanize.typing.min_interval_ms = 5.0;
        c.humanize.typing.key_median_ms = 10.0;
        c.humanize.typing.word_pause_median_ms = 5.0;
        c.humanize.typing.capital_pause_median_ms = 5.0;
    });
    let text = "Hi you\tA";
    let r = a.type_text(text).unwrap();
    assert!(r.humanized && r.min_gap_ms >= 60, "{r:?}");
    let sent: Vec<String> = rig.sent().into_iter().filter(|l| l.starts_with("type ")).collect();
    assert!(sent.len() >= text.chars().count() - 1, "units are single keystrokes: {sent:?}");
    let rebuilt: String = sent.iter().map(|l| &l["type ".len()..]).collect::<String>().replace("\\t", "\t");
    assert_eq!(rebuilt, text);
    let gaps = gaps_ms(&rig, "type ");
    assert_eq!(gaps.len(), sent.len() - 1);
    // Scheduling jitter can only add time; no pair of commands is closer than the firmware gap.
    assert!(gaps.iter().all(|g| *g >= 59.0), "{gaps:?}");
}

#[test]
fn humanized_taps_sample_pause_and_hold_inside_their_bounds() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |c| {
        c.humanize.enabled = true;
        c.humanize.seed = Some(9);
        c.humanize.click.pre_click_median_ms = 35.0;
        c.humanize.click.pre_click_min_ms = 30.0;
        c.humanize.click.pre_click_max_ms = 45.0;
    });
    let mut holds = Vec::new();
    for i in 0..12 {
        let t = a.tap(100.0 + i as f64 * 10.0, 300.0).unwrap();
        assert!(t.action.humanized);
        assert!(t.action.pre_click_ms >= 29.0 && t.action.pre_click_ms < 80.0, "{:?}", t.action);
        assert!((40..=160).contains(&t.hold_ms), "{}", t.hold_ms);
        holds.push(t.hold_ms);
    }
    assert!(holds.iter().any(|h| *h != holds[0]), "holds must vary: {holds:?}");
    // Long presses keep the requested duration.
    let lp = a.long_press(200.0, 300.0, 700).unwrap();
    assert_eq!(lp.hold_ms, 700);
    assert_eq!(lp.action.kind, "long_press");
}

#[test]
fn humanize_off_keeps_the_configured_pause_and_hold() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    let t = a.tap(200.0, 300.0).unwrap();
    assert_eq!(t.hold_ms, 60);
    assert!(!t.action.humanized);
    assert_eq!(rig.sent().last().unwrap(), "click left 60");
}

// ---- benchmark: safe positions, never clicks -----------------------------------------------

#[test]
fn bench_grid_stays_inside_the_margin_and_orders_the_visits() {
    let spec = bench_spec(3, 4, 0.12, bench::BenchOrder::Serpentine);
    let pts = bench::bench_points(430.0, 932.0, &spec).unwrap();
    assert_eq!(pts.len(), 12);
    for p in &pts {
        assert!(p.x >= 430.0 * 0.12 - 1.0 && p.x <= 430.0 * 0.88 + 1.0 && p.y >= 932.0 * 0.12 - 1.0 && p.y <= 932.0 * 0.88 + 1.0, "{p:?}");
    }
    // Serpentine: the second row runs right to left; consecutive points are neighbours.
    assert!(pts[3].x > pts[4].x && pts[4].x > pts[5].x);
    assert!(pts.windows(2).all(|w| w[0].dist(&w[1]) < 300.0));
    // Far: alternates between opposite ends of the grid and covers every cell once.
    let far = bench::bench_points(430.0, 932.0, &bench_spec(3, 4, 0.12, bench::BenchOrder::Far)).unwrap();
    assert_eq!(far.len(), 12);
    let mut a: Vec<_> = pts.iter().map(|p| (p.x as i64, p.y as i64)).collect();
    let mut b: Vec<_> = far.iter().map(|p| (p.x as i64, p.y as i64)).collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert!(far[0].dist(&far[1]) > 500.0, "far hops are long");
    // A hostile margin is clamped; a single cell is the screen centre; an empty grid is refused.
    let wild = bench::bench_points(430.0, 932.0, &bench_spec(2, 2, -5.0, bench::BenchOrder::Serpentine)).unwrap();
    assert!(wild.iter().all(|p| p.x >= 430.0 * 0.05 - 1.0 && p.y >= 932.0 * 0.05 - 1.0));
    assert_eq!(bench::bench_points(430.0, 932.0, &bench_spec(1, 1, 0.12, bench::BenchOrder::Far)).unwrap(), vec![Point::new(215.0, 466.0)]);
    assert!(bench::bench_points(430.0, 932.0, &bench_spec(0, 3, 0.12, bench::BenchOrder::Far)).is_err());
}

fn bench_spec(cols: usize, rows: usize, margin: f64, order: bench::BenchOrder) -> bench::BenchSpec {
    bench::BenchSpec { cols, rows, margin, rounds: 1, order, detail: false }
}

#[test]
fn bench_stats_use_nearest_rank_percentiles() {
    let v: Vec<f64> = (1..=100).map(f64::from).collect();
    let s = bench::stats(&v);
    assert_eq!((s.n, s.min, s.p50, s.p90, s.p95, s.p99, s.max), (100, 1.0, 50.0, 90.0, 95.0, 99.0, 100.0));
    assert!((s.mean - 50.5).abs() < 1e-9);
    assert_eq!(bench::stats(&[]), bench::Stats::default());
    assert_eq!(bench::stats(&[f64::NAN, 4.0]).n, 1);
}

#[test]
fn bench_moves_never_press_or_click_and_report_every_stage() {
    let rig = Rig::new(0.9, 0.04);
    let mut a = actions(&rig, true, MotionConfig::default());
    let spec = bench::BenchSpec { cols: 2, rows: 2, margin: 0.2, rounds: 2, order: bench::BenchOrder::Far, detail: true };
    let rep = a.bench_moves(&spec).unwrap();
    assert!(!rep.clicked);
    assert_eq!((rep.attempted, rep.ok, rep.failed), (8, 8, 0), "{:?}", rep.aborted);
    assert_eq!(rep.moves.len(), 8);
    assert_eq!(rep.wall_ms.n, 8);
    assert!(rep.error_pt.p99 <= 6.0, "{:?}", rep.error_pt);
    assert!(rep.wall_ms.p50 > 0.0 && rep.loop_ms.n == 8 && rep.route_ms.n == 8);
    let sent = rig.sent();
    assert!(sent.iter().any(|l| l.starts_with("move")));
    assert!(!sent.iter().any(|l| l.starts_with("click") || l.starts_with("press") || l.starts_with("release") || l.starts_with("type") || l.starts_with("key")), "{sent:?}");
    let json = serde_json::to_value(&rep).unwrap();
    assert_eq!(json["clicked"], false);
    assert!(json["wall_ms"]["p99"].is_number() && json["settings"]["probe"] == "always");
    let table = rep.render();
    assert!(table.contains("p99") && table.contains("probes run"), "{table}");
    // Without --detail the per-move records are omitted from the report.
    let brief = a.bench_moves(&bench::BenchSpec { detail: false, rounds: 1, ..spec }).unwrap();
    assert!(brief.moves.is_empty() && brief.ok == 4);
}

#[test]
fn bench_aborts_after_three_failures_in_a_row() {
    let rig = Rig::new(1.0, 0.0);
    *rig.fail_move.lock().unwrap() = true;
    let mut a = actions(&rig, false, matched_motion(&rig));
    let rep = a.bench_moves(&bench::BenchSpec { cols: 3, rows: 3, rounds: 1, ..Default::default() }).unwrap();
    assert_eq!(rep.attempted, 3);
    assert_eq!(rep.ok, 0);
    assert!(rep.aborted.as_deref().unwrap_or("").contains("3 failed moves"));
}

#[test]
fn bench_move_count_is_capped() {
    let rig = Rig::new(1.0, 0.0);
    *rig.fail_move.lock().unwrap() = true;
    let mut a = actions(&rig, false, matched_motion(&rig));
    // Even an absurd request cannot schedule more than the cap (it aborts early here anyway).
    let rep = a.bench_moves(&bench::BenchSpec { rounds: usize::MAX, ..Default::default() }).unwrap();
    assert!(rep.attempted <= bench::MAX_BENCH_MOVES);
}

#[test]
fn mcp_server_defaults_reuse_to_3000_unless_the_config_says_otherwise() {
    let server = |toml: &str| config::parse_config(toml).unwrap().tap.tuning_for_server().reuse_pointer_ms;
    let cli = |toml: &str| config::parse_config(toml).unwrap().tap.tuning().reuse_pointer_ms;
    // Unset: CLI stays 0, the server gets 3000.
    assert_eq!((cli(""), server("")), (0, config::SERVER_REUSE_POINTER_MS));
    assert_eq!(config::SERVER_REUSE_POINTER_MS, 3000);
    // Explicit values win in both modes, including an explicit 0.
    assert_eq!((cli("[tap]\nreuse_pointer_ms = 0"), server("[tap]\nreuse_pointer_ms = 0")), (0, 0));
    assert_eq!((cli("[tap]\nreuse_pointer_ms = 1500"), server("[tap]\nreuse_pointer_ms = 1500")), (1500, 1500));
    // The other tuning knobs are untouched by the server defaults.
    let t = config::parse_config("[tap]\nprobe = \"on_doubt\"").unwrap().tap.tuning_for_server();
    assert_eq!(t.probe, iphone_mcp_motion::ProbePolicy::OnDoubt);
}

#[test]
fn actions_use_the_server_default_only_after_use_server_defaults() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    assert_eq!(a.motion().tuning.reuse_pointer_ms, 0);
    a.use_server_defaults();
    assert_eq!(a.motion().tuning.reuse_pointer_ms, 3000);
}

// ---- anchor + blind nudge tap, recovery config ----------------------------------------------

#[test]
fn tap_via_anchors_then_nudges_and_clicks_within_the_hit_radius() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let ap = Approach { via: Some((300.0, 700.0)), max_blind_pt: 60.0, hit_radius_pt: 20.0 };
    let r = a.tap_via(318.0, 712.0, &ap).unwrap();
    assert_eq!(r.motion.mode, "blind_nudge");
    assert!(r.motion.error_pt.is_none(), "nothing was seen at the target");
    assert!(rig.pos().dist(&Point::new(318.0, 712.0)) <= 8.0, "{:?}", rig.pos());
    assert_eq!(rig.sent().last().unwrap(), "click left 60");
}

#[test]
fn tap_via_refuses_when_the_hit_radius_is_smaller_than_the_nudge_error() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let ap = Approach { via: Some((300.0, 700.0)), max_blind_pt: 60.0, hit_radius_pt: 1.0 };
    let e = a.tap_via(318.0, 712.0, &ap).unwrap_err();
    assert!(e.to_string().contains("blind_nudge_unsafe"), "{e}");
    assert!(!rig.sent().iter().any(|l| l.starts_with("click")));
}

#[test]
fn tap_via_refuses_a_nudge_that_is_too_long_before_moving() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let ap = Approach { via: Some((100.0, 100.0)), max_blind_pt: 30.0, hit_radius_pt: 50.0 };
    let e = a.tap_via(100.0, 300.0, &ap).unwrap_err();
    assert!(e.to_string().contains("blind_nudge_too_long"), "{e}");
    assert!(!rig.sent().iter().any(|l| l.starts_with("move") || l.starts_with("click") || l == "home"));
}

#[test]
fn tap_via_without_an_anchor_is_a_plain_tap() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let ap = Approach { via: None, max_blind_pt: 0.0, hit_radius_pt: 0.0 };
    let r = a.tap_via(215.0, 466.0, &ap).unwrap();
    assert_eq!(r.motion.mode, "closed_loop");
}

#[test]
fn recovery_and_budget_come_from_the_config_and_default_to_legacy() {
    let d = crate::config::TapConfig::default().tuning();
    assert_eq!(d.recovery, iphone_mcp_motion::RecoveryPolicy::Home);
    assert_eq!(d.move_budget_ms, 0);
    let c: crate::config::TapConfig = toml::from_str("recovery = \"local\"\nmove_budget_ms = 4000").unwrap();
    let t = c.tuning();
    assert_eq!(t.recovery, iphone_mcp_motion::RecoveryPolicy::Local);
    assert_eq!(t.move_budget_ms, 4000);
}

// ---- taps in the band where the pointer is not visible ---------------------------------------

#[test]
fn a_tap_in_the_invisible_top_band_goes_through_an_anchor_and_nudges_blind() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let r = a.tap(215.0, 20.0).unwrap();
    assert_eq!(r.motion.mode, "blind_nudge");
    let bound = r.blind_bound_pt.expect("the blind bound is reported");
    assert!(bound > 0.0 && bound <= a.cfg.tap.edge_hit_radius_pt, "{bound}");
    assert!(rig.pos().dist(&Point::new(215.0, 20.0)) <= bound, "{:?}", rig.pos());
    assert_eq!(rig.sent().last().unwrap(), "click left 60");
}

#[test]
fn a_tap_in_the_invisible_bottom_band_does_the_same() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let r = a.tap(120.0, 930.0).unwrap();
    assert_eq!(r.motion.mode, "blind_nudge");
    assert!(rig.pos().dist(&Point::new(120.0, 930.0)) <= r.blind_bound_pt.unwrap(), "{:?}", rig.pos());
}

#[test]
fn visible_targets_and_a_disabled_edge_approach_stay_plain_closed_loop() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    let r = a.tap(215.0, 466.0).unwrap();
    assert_eq!(r.motion.mode, "closed_loop");
    assert!(r.blind_bound_pt.is_none());
    // Just inside the visible area (the measured limits are y=65 and y=920).
    let r = a.tap(215.0, 70.0).unwrap();
    assert_eq!(r.motion.mode, "closed_loop");
    let r = a.tap(215.0, 905.0).unwrap();
    assert_eq!(r.motion.mode, "closed_loop");
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    a.cfg.tap.edge_approach = false;
    assert_eq!(a.tap(215.0, 20.0).unwrap().motion.mode, "closed_loop");
}

#[test]
fn an_edge_tap_is_refused_when_the_accepted_error_is_smaller_than_the_nudge_error() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    a.cfg.tap.edge_hit_radius_pt = 1.0;
    let e = a.tap(215.0, 5.0).unwrap_err();
    assert!(e.to_string().contains("blind_nudge_unsafe"), "{e}");
    assert!(!rig.sent().iter().any(|l| l.starts_with("click")));
}

#[test]
fn edge_band_limits_come_from_the_config_and_default_to_the_measured_ones() {
    let d = crate::config::TapConfig::default();
    assert!(d.edge_approach);
    assert_eq!((d.edge_top_pt, d.edge_bottom_pt), (68.0, 912.0));
    let c: crate::config::TapConfig = toml::from_str("edge_top_pt = 90\nedge_bottom_pt = 900\nedge_hit_radius_pt = 6").unwrap();
    assert_eq!((c.edge_top_pt, c.edge_bottom_pt, c.edge_hit_radius_pt), (90.0, 900.0, 6.0));
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, true, matched_motion(&rig));
    a.cfg.tap = c;
    let ap = a.edge_approach(215.0, 85.0).expect("85 < 90 is now in the band");
    assert_eq!(ap.via, Some((215.0, 106.0)));
    assert!(a.edge_approach(215.0, 466.0).is_none());
}

/// Live frames that keep arriving but never show a pointer (iOS hid it).
struct NoPointerLive(u64);
impl FrameSource for NoPointerLive {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        self.0 += 1;
        std::thread::sleep(Duration::from_millis(40));
        Ok(Frame { image: synth::background(860, 1864, 5).into(), captured: SystemTime::now(), seq: self.0 })
    }
    fn describe(&self) -> String { "live, pointer hidden".into() }
}

#[test]
fn blind_locate_gives_up_early_when_fresh_frames_show_no_pointer() {
    let detector = CursorDetector::default();
    let params = config::StabilityConfig { timeout_ms: 2500, absent_ms: 300, ..Default::default() };
    let mut source = NoPointerLive(0);
    let mut feedback = VisionFeedback::new(&mut source, &detector, (430.0, 932.0), Duration::ZERO, true, None, params);
    let t = Instant::now();
    assert_eq!(feedback.locate_stable(None, None).unwrap(), None);
    let took = t.elapsed();
    assert!(took >= Duration::from_millis(300) && took < Duration::from_millis(1200), "{took:?}");
}

#[test]
fn disabled_absent_still_waits_for_the_timeout() {
    let detector = CursorDetector::default();
    for (hint, absent) in [(None, 10_000)] {
        let params = config::StabilityConfig { timeout_ms: 700, absent_ms: absent, ..Default::default() };
        let mut source = NoPointerLive(0);
        let mut feedback = VisionFeedback::new(&mut source, &detector, (430.0, 932.0), Duration::ZERO, true, None, params);
        let t = Instant::now();
        assert_eq!(feedback.locate_stable(hint, None).unwrap(), None);
        assert!(t.elapsed() >= Duration::from_millis(700), "{:?}", t.elapsed());
    }
}

/// A real colour mask with a fixed red background stem attached only at the starting
/// pointer position. Moving the actual simulated pointer separates it from the scenery.
struct ContaminatedRingFrames {
    rig: Rig,
    seq: u64,
    static_logo: bool,
    fail_return: bool,
    generation_fault: u8,
    atomic_reads: u64,
    origin: Point,
}

impl FrameSource for ContaminatedRingFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        use iphone_mcp_vision::image::{Rgb, RgbImage};
        let moved = self.rig.sent().iter().filter(|l| l.starts_with("move ")).count();
        if self.fail_return && self.atomic_reads > 0 && moved >= 4 { anyhow::bail!("injected stream loss on return"); }
        let p = if self.static_logo { self.origin } else { self.rig.pos() };
        let mut image = RgbImage::from_pixel(430, 932, Rgb([235, 235, 240]));
        for y in 482..516 {
            for x in 213..217 { image.put_pixel(x, y, Rgb([210, 25, 40])); }
        }
        for y in (p.y as u32).saturating_sub(18)..(p.y as u32 + 19).min(932) {
            for x in (p.x as u32).saturating_sub(18)..(p.x as u32 + 19).min(430) {
                let r = (x as f64 + 0.5 - p.x).hypot(y as f64 + 0.5 - p.y);
                if (11.5..=17.0).contains(&r) { image.put_pixel(x, y, Rgb([210, 25, 40])); }
            }
        }
        self.seq += 1;
        Ok(Frame { image: image.into(), captured: SystemTime::now(), seq: self.seq })
    }
    fn latest_with_generation(&mut self) -> anyhow::Result<(Frame, Option<u64>)> {
        let mut frame = self.latest()?;
        self.atomic_reads += 1;
        let mut epoch = Some(1);
        if self.atomic_reads > 1 {
            match self.generation_fault {
                1 => epoch = Some(2),
                2 => epoch = None,
                3 => frame.seq = 0,
                4 => frame.captured = SystemTime::now() - Duration::from_secs(5),
                _ => {},
            }
        }
        Ok((frame, epoch))
    }
    fn describe(&self) -> String { "contaminated-ring-test".into() }
}

fn contaminated_actions(static_logo: bool, fail_return: bool) -> (Actions, Rig) {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions(&rig, false, matched_motion(&rig));
    a.frames = Some(Box::new(ContaminatedRingFrames { rig: rig.clone(), seq: 0, static_logo, fail_return, generation_fault: 0, atomic_reads: 0, origin: rig.pos() }));
    a.cfg.vision.detector.ring = Some(iphone_mcp_vision::RingColor::default());
    a.cfg.vision.source = SourceKind::Tcp;
    a.cfg.vision.stability = config::StabilityConfig { window_ms: 40, min_samples: 2, poll_ms: 5, timeout_ms: 500, ..Default::default() };
    a.cfg.tap.pre_click_ms = 0;
    a.motion.fast = true;
    a.motion.tuning.recovery = iphone_mcp_motion::RecoveryPolicy::Local;
    (a, rig)
}

#[test]
fn weak_ring_press_paths_require_a_real_button_free_round_trip() {
    for scenario in 0..6 {
        let action = scenario % 3;
        let (mut a, rig) = contaminated_actions(false, false);
        a.motion.fast = scenario < 3;
        let report = match action {
            0 => a.tap(215.0, 466.0).map(|r| r.motion),
            1 => a.long_press(215.0, 466.0, 100).map(|r| r.motion),
            _ => a.swipe(215.0, 466.0, 215.0, 500.0, 10).map(|r| r.motion),
        }.unwrap_or_else(|e| panic!("action {action}: {e:#}"));
        assert!(report.requires_motion_verification);
        let sent = rig.sent();
        let press = sent.iter().position(|l| l.starts_with("click ") || l.starts_with("press ")).unwrap();
        let moves: Vec<_> = sent[..press].iter().filter(|l| l.starts_with("move ")).collect();
        assert!(moves.len() >= 2, "{sent:?}");
        assert_eq!(&moves[moves.len()-2..], &[&"move 12 0".to_string(), &"move -12 0".to_string()], "{sent:?}");
    }
}

#[test]
fn static_logo_and_missing_return_never_receive_a_pointer_press() {
    for (static_logo, fail_return) in [(true, false), (false, true)] {
        for action in 0..3 {
            let (mut a, rig) = contaminated_actions(static_logo, fail_return);
            let result = match action {
                0 => a.tap(215.0, 466.0).map(|_| ()),
                1 => a.long_press(215.0, 466.0, 100).map(|_| ()),
                _ => a.swipe(215.0, 466.0, 215.0, 500.0, 10).map(|_| ()),
            };
            assert!(result.is_err(), "static={static_logo}, return={fail_return}, action={action}");
            assert!(!rig.sent().iter().any(|l| l.starts_with("click ") || l.starts_with("press ")));
            assert!(a.motion.position().is_none());
        }
    }
}

#[test]
fn weak_motion_proof_rejects_reconnection_disconnect_sequence_regression_and_stale_capture() {
    for generation_fault in 1..=4 {
        let (mut a, rig) = contaminated_actions(false, false);
        a.frames = Some(Box::new(ContaminatedRingFrames { rig: rig.clone(), seq: 0, static_logo: false,
            fail_return: false, generation_fault, atomic_reads: 0, origin: rig.pos() }));
        assert!(a.tap(215.0, 466.0).is_err(), "fault {generation_fault}");
        assert!(!rig.sent().iter().any(|l| l.starts_with("click ") || l.starts_with("press ")));
        assert!(a.motion.position().is_none());
    }
}

/// A 30 pt pointer over a 120 x 40 pt red button. Even the tinted button
/// passes the red HSV mask, so colour membership alone cannot prove motion.
struct RedButtonFrames { seq: u64, rig: Option<Rig> }

impl FrameSource for RedButtonFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        use iphone_mcp_vision::image::{Rgb, RgbImage};
        let mut image = RgbImage::from_pixel(430, 932, Rgb([245; 3]));
        let p = self.rig.as_ref().map_or(Point::new(215., 466.), Rig::pos);
        for y in 446..486 {
            for x in 155..275 {
                let text = (460..472).contains(&y) && matches!(x, 198..=199 | 218..=219 | 234..=235);
                let bg = if text { [255; 3] } else { [255, 0, 60] };
                let r = (x as f64 + 0.5 - p.x).hypot(y as f64 + 0.5 - p.y);
                let rgb = if r < 10. { bg.map(|c| c / 2 + 48) }
                    else if r <= 15. { [245, 28, 48] } else { bg };
                image.put_pixel(x, y, Rgb(rgb));
            }
        }
        self.seq += 1;
        Ok(Frame { image: image.into(), captured: SystemTime::now(), seq: self.seq })
    }
    fn latest_with_generation(&mut self) -> anyhow::Result<(Frame, Option<u64>)> {
        Ok((self.latest()?, Some(1)))
    }
    fn session_bound(&self) -> bool { true }
    fn describe(&self) -> String { "red-button".into() }
}

#[test]
fn red_button_requires_a_moving_pointer_before_tap() {
    for moving in [false, true] {
        let (mut a, rig) = contaminated_actions(false, false);
        a.cfg.vision.detector.ring = Some(iphone_mcp_vision::RingColor {
            outer_diameter_pt: 36., size_tol: 0.5, ..Default::default()
        });
        a.frames = Some(Box::new(RedButtonFrames { seq: 0, rig: moving.then(|| rig.clone()) }));
        let result = a.tap(215., 466.);
        let sent = rig.sent();
        let presses = sent.iter().filter(|l| l.starts_with("click ") || l.starts_with("press ")).count();
        if moving {
            let report = result.unwrap_or_else(|e| panic!("{e:#}; {sent:?}"));
            assert!(report.motion.requires_motion_verification);
            assert_eq!(presses, 1);
            let moves = sent.iter().take_while(|l| !l.starts_with("click "))
                .filter(|l| l.starts_with("move ")).count();
            assert!(moves >= 2, "expected a round trip before pressing: {sent:?}");
            assert!(rig.pos().dist(&Point::new(215., 466.)) <= 1.);
        } else {
            assert!(result.is_err(), "a static logo must not pass verification");
            assert_eq!(presses, 0);
        }
    }
}

struct StrongStaticLogoFrames { seq: u64, rig: Option<Rig> }
impl FrameSource for StrongStaticLogoFrames {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        use iphone_mcp_vision::image::{Rgb, RgbImage};
        let mut image = RgbImage::from_pixel(430, 932, Rgb([235, 235, 240]));
        let p = self.rig.as_ref().map_or(Point::new(215.0, 466.0), Rig::pos);
        for y in (p.y as u32).saturating_sub(22)..(p.y as u32 + 22).min(932) {
            for x in (p.x as u32).saturating_sub(22)..(p.x as u32 + 22).min(430) {
                let r = (x as f64 + 0.5 - p.x).hypot(y as f64 + 0.5 - p.y);
                if (18.0..=21.0).contains(&r) { image.put_pixel(x, y, Rgb([210, 25, 40])); }
            }
        }
        self.seq += 1;
        Ok(Frame { image: image.into(), captured: SystemTime::now(), seq: self.seq })
    }
    fn describe(&self) -> String { "strong-static-logo-test".into() }
}

#[test]
fn fresh_strong_static_logo_cannot_bypass_always_probe_at_target() {
    for policy in [iphone_mcp_motion::ProbePolicy::Always, iphone_mcp_motion::ProbePolicy::OnDoubt] {
        let (mut a, rig) = contaminated_actions(false, false);
        a.frames = Some(Box::new(StrongStaticLogoFrames { seq: 0, rig: None }));
        a.motion.tuning.probe = policy;
        let result = a.tap(215.0, 466.0);
        let pressed = rig.sent().iter().any(|l| l.starts_with("click ") || l.starts_with("press "));
        if policy == iphone_mcp_motion::ProbePolicy::Always {
            assert!(result.is_err(), "a fresh static logo must not count as post-command motion");
            assert!(!pressed);
            assert_eq!(rig.sent().iter().filter(|l| l.starts_with("move ")).count(), 1);
        } else {
            // Explicit OnDoubt retains the existing high-confidence shortcut; this test
            // documents policy compatibility, not visual identity of arbitrary clean rings.
            let report = result.unwrap();
            assert!(!report.motion.requires_motion_verification);
            assert_eq!(report.motion.timing.probe, "skipped_confident");
            assert!(pressed);
            assert!(!rig.sent().iter().any(|l| l.starts_with("move ")));
        }
    }
}

#[test]
fn fresh_same_point_evidence_still_needs_the_always_probe() {
    let (mut a, rig) = contaminated_actions(false, false);
    a.frames = Some(Box::new(StrongStaticLogoFrames { seq: 0, rig: Some(rig.clone()) }));
    let report = a.tap(215.0, 466.0).unwrap();
    assert_eq!(report.motion.timing.probe, "run");
    assert!(rig.sent().iter().filter(|line| line.starts_with("move")).count() >= 2);
    assert!(!rig.sent().iter().any(|line| line == "home"));
}
