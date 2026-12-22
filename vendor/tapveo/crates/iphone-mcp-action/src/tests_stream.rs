// Modified by LumaPort: share frame pixels in tests.
//! Stream state, pointer-nudge probe, `screenshot(fresh)` and `wait_change` against a scripted
//! frame source (controllable age/liveness) and the fake firmware.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use iphone_mcp_vision::image::{Rgb, RgbImage};
use iphone_mcp_vision::{Frame, FrameSource, RingColor, StreamStats};

use crate::stream::*;
use crate::tests::{actions_cfg, matched_motion, Rig};
use crate::{Actions, SourceKind};

struct Script {
    /// A nudge produces a new frame.
    alive: bool,
    /// Ignore small nudges, modelling a mirror that only updates after the fallback.
    min_nudge: i32,
    stale_response: bool,
    connected: bool,
    seq: u64,
    captured: SystemTime,
    seen_moves: usize,
    /// 0 = plain, 1 = a dark panel in the middle, 2 = a dark panel at the bottom.
    scene: u8,
    drawn_scene: u8,
    ring: bool,
    drawn_pos: (i64, i64),
}

#[derive(Clone)]
struct Handle(Arc<Mutex<Script>>);

struct Scripted {
    rig: Rig,
    h: Handle,
}

const PPP: f64 = 2.0;

fn render(scene: u8, ring_at: Option<(f64, f64)>) -> RgbImage {
    let mut img = RgbImage::from_pixel(860, 1864, Rgb([240, 240, 240]));
    let panel = match scene {
        1 => Some((200u32, 700u32, 400u32, 300u32)),
        2 => Some((100, 1600, 600, 200)),
        _ => None,
    };
    if let Some((x0, y0, w, h)) = panel {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                img.put_pixel(x, y, Rgb([30, 30, 40]));
            }
        }
    }
    if let Some((x, y)) = ring_at {
        let (cx, cy, ro) = (x * PPP, y * PPP, 21.0 * PPP);
        for py in 0..img.height() {
            for px in 0..img.width() {
                let d = ((px as f64 + 0.5 - cx).powi(2) + (py as f64 + 0.5 - cy).powi(2)).sqrt();
                if d <= ro && d >= ro - 4.0 {
                    img.put_pixel(px, py, Rgb([220, 30, 40]));
                }
            }
        }
    }
    img
}

impl FrameSource for Scripted {
    fn latest(&mut self) -> anyhow::Result<Frame> {
        let sent = self.rig.sent();
        let nudges: Vec<i32> = sent.iter().filter_map(|l| l.strip_prefix("move "))
            .filter_map(|l| l.split_whitespace().next()?.parse().ok()).collect();
        let moves = nudges.len();
        let pos = self.rig.pos();
        let mut s = self.h.0.lock().unwrap();
        let pos_i = ((pos.x * 4.0) as i64, (pos.y * 4.0) as i64);
        let moved = s.ring && pos_i != s.drawn_pos;
        let nudged = s.alive && nudges[s.seen_moves..].iter().any(|dx| dx.abs() >= s.min_nudge);
        s.seen_moves = moves;
        if nudged || moved || s.scene != s.drawn_scene {
            if s.alive || s.scene != s.drawn_scene {
                s.seq += 1;
                if !s.stale_response { s.captured = SystemTime::now(); }
            }
            s.drawn_scene = s.scene;
            s.drawn_pos = pos_i;
        }
        if s.seq == 0 { anyhow::bail!("no first frame yet"); }
        let img = render(s.scene, s.ring.then_some((pos.x, pos.y)));
        Ok(Frame { image: img.into(), captured: s.captured, seq: s.seq })
    }
    fn describe(&self) -> String {
        "scripted".into()
    }
    fn stats(&self) -> Option<StreamStats> {
        let s = self.h.0.lock().unwrap();
        let age = SystemTime::now().duration_since(s.captured).unwrap_or_default().as_millis() as u64;
        Some(StreamStats { connected: s.connected, frames_total: s.seq, fps_2s: 0.0, last_frame_age_ms: (s.seq > 0).then_some(age), last_error: None })
    }
}

fn setup(ring: bool) -> (Rig, Actions, Handle) {
    let rig = Rig::new(1.0, 0.0);
    let motion = matched_motion(&rig);
    let h = Handle(Arc::new(Mutex::new(Script {
        alive: true,
        min_nudge: 0,
        stale_response: false,
        connected: true,
        seq: 5, // a stream that has already delivered several frames (a lone first frame is only the connect-time replay)
        captured: SystemTime::now(),
        seen_moves: 0,
        scene: 0,
        drawn_scene: 0,
        ring,
        drawn_pos: (0, 0),
    })));
    let src = Scripted { rig: rig.clone(), h: h.clone() };
    let mut a = actions_cfg(&rig, false, motion, |c| {
        c.vision.source = SourceKind::Tcp;
        if ring {
            c.vision.detector.ring = Some(RingColor::default());
        }
    });
    a.frames = Some(Box::new(src));
    (rig, a, h)
}

fn age(h: &Handle, ms: u64) {
    h.0.lock().unwrap().captured = SystemTime::now() - Duration::from_millis(ms);
}

fn moves(rig: &Rig) -> Vec<String> {
    rig.sent().into_iter().filter(|l| l.starts_with("move")).collect()
}

#[test]
fn live_stream_needs_no_probe_and_sends_nothing() {
    let (rig, mut a, _h) = setup(false);
    let st = a.stream_status(true);
    assert_eq!(st.state, StreamState::Live);
    assert!(st.probe.is_none());
    assert!(moves(&rig).is_empty());
}

#[test]
fn old_frame_is_idle_until_probed_then_static_if_the_mirror_answers() {
    let (rig, mut a, h) = setup(false);
    age(&h, 40_000);
    let st = a.stream_status(false);
    assert_eq!(st.state, StreamState::Idle);
    assert!(moves(&rig).is_empty(), "no probe without probe=true");
    let st = a.stream_status(true);
    assert_eq!(st.state, StreamState::Static);
    assert!(st.probe.unwrap().responded);
    assert_eq!(moves(&rig), vec!["move 6 0", "move -6 0"]);
    // After the nudge the frame is fresh: live from now on.
    assert_eq!(a.stream_status(false).state, StreamState::Live);
}

#[test]
fn dead_mirror_is_reported_stalled_and_fresh_screenshots_are_refused() {
    let (rig, mut a, h) = setup(false);
    {
        let mut s = h.0.lock().unwrap();
        s.alive = false;
    }
    age(&h, 40_000);
    let t = Instant::now();
    let st = a.stream_status(true);
    assert_eq!(st.state, StreamState::Stalled);
    assert!(!st.probe.unwrap().responded);
    assert!(t.elapsed() >= Duration::from_millis(PROBE_TIMEOUT_MS), "the probe must wait out its timeout");
    assert!(t.elapsed() < Duration::from_millis(PROBE_TIMEOUT_MS + 500), "both stages share one timeout");
    assert_eq!(moves(&rig), ["move 6 0", "move -6 0", "move 20 0", "move -20 0"]);
    let before = rig.sent().len();
    let err = a.screenshot_opts(&ScreenshotOpts { max_side: Some(256), jpeg_quality: None, fresh: true }).unwrap_err();
    assert!(format!("{err:#}").contains("stalled"), "{err:#}");
    assert!(rig.sent().len() > before, "the refusal came after a probe");
    // Without the guarantee the (stale) picture is still returned, with its age and the state.
    let (shot, st) = a.screenshot_opts(&ScreenshotOpts { max_side: Some(256), jpeg_quality: None, fresh: false }).unwrap();
    assert!(shot.age_ms >= 39_000);
    assert_eq!(st.state, StreamState::Idle);
}

#[test]
fn disconnected_stream_fails_fast_without_nudging_the_pointer() {
    let (rig, mut a, h) = setup(false);
    h.0.lock().unwrap().connected = false;
    age(&h, 60_000);
    let err = a.screenshot_opts(&ScreenshotOpts { max_side: None, jpeg_quality: None, fresh: true }).unwrap_err();
    assert!(format!("{err:#}").contains("disconnected"), "{err:#}");
    assert!(moves(&rig).is_empty());
}

#[test]
fn fresh_screenshot_on_a_static_but_alive_mirror_succeeds_after_a_nudge() {
    let (rig, mut a, h) = setup(false);
    age(&h, 20_000);
    let (shot, st) = a.screenshot_opts(&ScreenshotOpts { max_side: Some(256), jpeg_quality: None, fresh: true }).unwrap();
    assert_eq!(st.state, StreamState::Static);
    assert!(shot.age_ms < 2_000, "the returned frame is the one the nudge produced");
    assert_eq!(moves(&rig).len(), 2);
}

#[test]
fn wait_change_reports_change_without_claiming_a_silent_stream_is_settled() {
    let (_rig, mut a, h) = setup(false);
    a.screenshot(Some(128), None).unwrap();
    let h2 = h.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        h2.0.lock().unwrap().scene = 1;
    });
    let r = a.wait_change(&WaitChangeOpts { timeout_ms: 800, settle_ms: 200, ..Default::default() }).unwrap();
    t.join().unwrap();
    assert!(r.changed && !r.settled, "{r:?}");
    assert_eq!(r.baseline, "last_screenshot");
    assert!(r.waited_ms >= 300.0 && r.waited_ms < 2500.0, "{r:?}");
    let bb = r.bbox_pt.unwrap(); // panel is 100..300 × 350..500 pt
    assert!(bb[0] <= 100.0 && bb[2] >= 300.0 && bb[1] <= 350.0 && bb[3] >= 500.0, "{bb:?}");
    assert!(r.changed_frac > 0.01);
}

#[test]
fn wait_change_times_out_when_nothing_changes_and_says_what_the_stream_looks_like() {
    let (_rig, mut a, _h) = setup(false);
    a.screenshot(Some(128), None).unwrap();
    let r = a.wait_change(&WaitChangeOpts { timeout_ms: 400, ..Default::default() }).unwrap();
    assert!(!r.changed);
    assert!(r.waited_ms >= 400.0);
    assert_eq!(r.state, Some(StreamState::Live));
    assert!(r.hint.is_some());
}

#[test]
fn pointer_motion_alone_is_not_a_screen_change() {
    let (rig, mut a, _h) = setup(true);
    a.screenshot(Some(128), None).unwrap();
    // Move the pointer far; every move yields a new frame with the ring elsewhere.
    {
        let mut sim = rig.sim.lock().unwrap();
        use iphone_mcp_motion::MouseIo;
        sim.move_rel(150, 200).unwrap();
    }
    let r = a.wait_change(&WaitChangeOpts { timeout_ms: 500, settle_ms: 100, ..Default::default() }).unwrap();
    assert!(!r.changed, "{r:?}");
    assert!(r.frames_seen >= 1, "a frame with the moved ring did arrive: {r:?}");
}

#[test]
fn a_change_that_reverts_is_not_reported_and_a_change_outside_the_region_is_ignored() {
    let (_rig, mut a, h) = setup(false);
    a.screenshot(Some(128), None).unwrap();
    // Panel at the bottom only; watch the top half.
    h.0.lock().unwrap().scene = 2;
    let r = a.wait_change(&WaitChangeOpts { timeout_ms: 500, settle_ms: 100, region_pt: Some([0.0, 0.0, 430.0, 400.0]), ..Default::default() }).unwrap();
    assert!(!r.changed, "{r:?}");
    // Whole screen: seen. Then it reverts before the settle time: not a lasting change.
    let h2 = h.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        h2.0.lock().unwrap().scene = 0; // back to the screenshot's picture
    });
    let r = a.wait_change(&WaitChangeOpts { timeout_ms: 600, settle_ms: 400, ..Default::default() }).unwrap();
    t.join().unwrap();
    assert!(!r.changed, "{r:?}");
}

#[test]
fn wait_change_without_a_frame_source_is_an_error() {
    let rig = Rig::new(1.0, 0.0);
    let mut a = actions_cfg(&rig, false, matched_motion(&rig), |_| {});
    assert!(a.wait_change(&WaitChangeOpts::default()).is_err());
    assert_eq!(a.stream_status(true).state, StreamState::NoSource);
}

#[test]
fn connected_no_first_frame_can_be_woken_without_buttons() {
    let (rig, mut a, h) = setup(false);
    h.0.lock().unwrap().seq = 0;
    assert_eq!(a.stream_status(false).state, StreamState::NoFrameYet);
    assert!(rig.sent().is_empty());
    let st = a.stream_status(true);
    assert!(st.probe.unwrap().responded);
    assert_eq!(st.state, StreamState::Static);
    assert_eq!(moves(&rig), vec!["move 6 0", "move -6 0"]);
    assert!(rig.sent().iter().all(|l| l.starts_with("move ") || l == "status"), "{:?}", rig.sent());
}

#[test]
fn connected_no_first_frame_dead_stream_stays_unusable() {
    let (rig, mut a, h) = setup(false);
    { let mut s = h.0.lock().unwrap(); s.seq = 0; s.alive = false; }
    let st = a.stream_status(true);
    assert!(!st.probe.unwrap().responded);
    assert_eq!(st.state, StreamState::NoFrameYet);
    assert_eq!(moves(&rig), ["move 6 0", "move -6 0", "move 20 0", "move -20 0"]);
    assert!(rig.sent().iter().all(|line| line == "status" || line.starts_with("move ")));
}

#[test]
fn reviewed_reference_survives_page_switch_and_refuses_action() {
    let (rig, mut a, h) = setup(false);
    assert!(a.store_reference_from_last_screenshot("reviewed").is_err());
    assert!(!a.fg.refs.contains_key("reviewed"));
    a.screenshot(Some(128), None).unwrap();
    let reviewed = a.last_shot.clone().unwrap();
    h.0.lock().unwrap().scene = 1;
    let r = a.store_reference_from_last_screenshot("reviewed").unwrap();
    assert_eq!(r.compare(&reviewed.image).ncc, 1.0);
    assert!(r.compare(&render(1, None)).ncc < crate::foreground::DEFAULT_MIN_SIM);
    let e = a.resolve_expect("reviewed", None).unwrap();
    a.expect_next(Some(e));
    let before = rig.sent().len();
    let err = a.key("down").unwrap_err();
    assert!(format!("{err:#}").contains("foreground_mismatch"), "{err:#}");
    assert!(!rig.sent()[before..].iter().any(|x| x.starts_with("key")));
    assert_eq!(a.fg.refs["reviewed"].compare(&reviewed.image).ncc, 1.0);
}

#[test]
fn probe_retries_once_with_larger_button_free_nudge_within_shared_budget() {
    let (rig, mut a, h) = setup(false);
    h.0.lock().unwrap().min_nudge = 20;
    age(&h, 40_000);
    let result = a.probe_stream(800).unwrap();
    assert!(result.responded, "{result:?}");
    assert!(result.waited_ms >= 400.0 && result.waited_ms < 1100.0, "{result:?}");
    assert_eq!(moves(&rig), ["move 6 0", "move -6 0", "move 20 0", "move -20 0"]);
    assert!(rig.sent().iter().all(|line| line == "status" || line.starts_with("move ")));
}

#[test]
fn probe_does_not_accept_new_sequence_with_old_capture_time() {
    let (rig, mut a, h) = setup(false);
    h.0.lock().unwrap().stale_response = true;
    age(&h, 40_000);
    let result = a.probe_stream(800).unwrap();
    assert!(!result.responded, "{result:?}");
    assert!(result.waited_ms >= 800.0 && result.waited_ms < 1100.0, "{result:?}");
    assert_eq!(moves(&rig).len(), 4);
    assert!(rig.sent().iter().all(|line| line == "status" || line.starts_with("move ")));
}

// The real MJPEG reader supplies atomic epoch/receipt metadata; no device is involved.
fn observation_source() -> (Rig, Actions, std::sync::mpsc::Sender<u8>, std::thread::JoinHandle<()>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut writer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    writer.set_nodelay(true).unwrap();
    let (reader, _) = listener.accept().unwrap();
    let source = iphone_mcp_vision::MjpegStreamSource::from_reader("observation-test", reader);
    let observer = source.observer();
    let (tx, rx) = std::sync::mpsc::channel::<u8>();
    let thread = std::thread::spawn(move || {
        for value in rx {
            let image = RgbImage::from_pixel(64, 64, Rgb([value; 3]));
            let (bytes, _) = iphone_mcp_vision::encode_image(&image, None, Some(95)).unwrap();
            writer.write_all(&bytes).unwrap();
        }
    });
    tx.send(0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while observer.snapshot().frame.is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let (rig, mut a, _) = setup(false);
    a.frames = Some(Box::new(source));
    a.screenshot(None, None).unwrap();
    (rig, a, tx, thread)
}

#[test]
fn observe_change_returns_exact_settling_frame_and_binds_reviewed_reference() {
    let (rig, mut a, tx, reader) = observation_source();
    let before = a.last_shot.clone().unwrap();
    let producer_tx = tx.clone();
    let producer = std::thread::spawn(move || {
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(50));
            producer_tx.send(240).unwrap();
        }
    });
    let r = a.observe_change(&WaitChangeOpts { timeout_ms: 1000, settle_ms: 100, ..Default::default() }, Some(32)).unwrap();
    assert!(r.ready, "{r:?}");
    assert_eq!(r.reason, "ready");
    let selected = a.last_shot.clone().unwrap();
    let identity = r.frame.unwrap();
    assert_eq!(identity.seq, selected.seq);
    assert_eq!(r.baseline_frame.seq, before.seq);
    assert_eq!(identity.source_generation, r.baseline_frame.source_generation);
    assert_eq!(r.screenshot.as_ref().unwrap().captured_unix_ms, identity.host_received_unix_ms);
    assert_eq!(r.screenshot.as_ref().unwrap().width, 32);
    let output = iphone_mcp_vision::image::load_from_memory(&r.screenshot.unwrap().bytes).unwrap().to_rgb8();
    assert_eq!(output.get_pixel(0, 0), selected.image.get_pixel(0, 0));
    producer.join().unwrap();
    tx.send(100).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    a.store_reference_from_last_screenshot("atomic").unwrap();
    assert_eq!(a.fg.refs["atomic"].compare(&selected.image).ncc, 1.0);
    assert_eq!(a.last_shot.as_ref().unwrap().seq, identity.seq);
    assert!(rig.sent().is_empty(), "observation cannot send input: {:?}", rig.sent());
    drop(tx);
    reader.join().unwrap();
}

#[test]
fn observe_change_rejects_no_change_animation_silence_and_wrong_generation() {
    for mode in ["unchanged", "animation", "silence", "generation"] {
        let (rig, mut a, tx, reader) = observation_source();
        let original = a.last_shot.clone().unwrap();
        if mode == "generation" { a.last_shot_generation = Some(999); }
        let producer_tx = tx.clone();
        let producer = std::thread::spawn(move || {
            for tick in 0..8 {
                std::thread::sleep(Duration::from_millis(35));
                let value = match mode { "unchanged" => 0, "animation" => if tick % 2 == 0 { 240 } else { 100 }, _ => 240 };
                if mode != "silence" || tick == 0 { producer_tx.send(value).unwrap(); }
            }
        });
        let r = a.observe_change(&WaitChangeOpts { timeout_ms: 330, settle_ms: 100, ..Default::default() }, None).unwrap();
        producer.join().unwrap();
        assert!(!r.ready && r.screenshot.is_none(), "{mode}: {r:?}");
        assert_eq!(a.last_shot.as_ref().unwrap().seq, original.seq);
        assert!(rig.sent().is_empty());
        drop(tx);
        reader.join().unwrap();
    }
}

#[test]
fn observe_change_rejects_disconnection_with_a_cached_frame() {
    let (rig, mut a, tx, reader) = observation_source();
    let original = a.last_shot.clone().unwrap();
    drop(tx);
    reader.join().unwrap();
    std::thread::sleep(Duration::from_millis(30));
    let r = a.observe_change(&WaitChangeOpts { timeout_ms: 100, ..Default::default() }, None).unwrap();
    assert!(!r.ready && r.screenshot.is_none());
    assert_eq!(r.reason, "source_invalidated");
    assert_eq!(a.last_shot.as_ref().unwrap().seq, original.seq);
    assert!(rig.sent().is_empty());
}

#[test]
fn observe_change_zero_settle_still_requires_a_subsequent_frame() {
    let (rig, mut a, tx, reader) = observation_source();
    tx.send(240).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let r = a.observe_change(&WaitChangeOpts { timeout_ms: 120, settle_ms: 0, ..Default::default() }, None).unwrap();
    assert!(r.report.changed && !r.report.settled && !r.ready, "{r:?}");
    assert!(r.screenshot.is_none());
    assert!(rig.sent().is_empty());
    drop(tx);
    reader.join().unwrap();
}

#[test]
fn observe_change_does_not_relabel_an_old_cached_frame_as_ready() {
    let (rig, mut a, tx, reader) = observation_source();
    let original = a.last_shot.clone().unwrap();
    std::thread::sleep(Duration::from_millis(LIVE_MAX_AGE_MS + 20));
    let r = a.observe_change(&WaitChangeOpts { timeout_ms: 50, ..Default::default() }, None).unwrap();
    assert!(!r.ready && !r.report.changed && r.screenshot.is_none(), "{r:?}");
    assert_eq!(a.last_shot.as_ref().unwrap().seq, original.seq);
    assert!(a.observe_change(&WaitChangeOpts { baseline: Baseline::Now, timeout_ms: 50, ..Default::default() }, None).is_err());
    assert!(rig.sent().is_empty(), "the new observation must not probe stale frames");
    drop(tx);
    reader.join().unwrap();
}

#[test]
fn screenshot_keeps_the_captured_generation_when_a_newer_frame_arrives_before_return() {
    struct AdvanceDuringReturn {
        source: Box<dyn FrameSource>,
        tx: std::sync::mpsc::Sender<u8>,
        calls: usize,
    }
    impl AdvanceDuringReturn {
        fn acquire(&mut self) -> anyhow::Result<(Frame, Option<u64>)> {
            let pair = self.source.latest_with_generation()?;
            self.calls += 1;
            // screenshot first checks wake_frames, then acquires its returned image.
            // Publish N+1 after N has decoded but before N returns to screenshot.
            if self.calls == 2 {
                let observer = self.source.observer().unwrap();
                self.tx.send(240).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while observer.snapshot().frame.as_ref().unwrap().seq <= pair.0.seq {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            Ok(pair)
        }
    }
    impl FrameSource for AdvanceDuringReturn {
        fn latest(&mut self) -> anyhow::Result<Frame> { Ok(self.acquire()?.0) }
        fn latest_with_generation(&mut self) -> anyhow::Result<(Frame, Option<u64>)> { self.acquire() }
        fn describe(&self) -> String { self.source.describe() }
        fn observer(&self) -> Option<iphone_mcp_vision::LiveObserver> { self.source.observer() }
        fn stats(&self) -> Option<StreamStats> { self.source.stats() }
    }
    let (rig, mut a, tx, reader) = observation_source();
    let source = a.frames.take().unwrap();
    let observer = source.observer().unwrap();
    let original = observer.snapshot().frame.unwrap();
    a.frames = Some(Box::new(AdvanceDuringReturn { source, tx: tx.clone(), calls: 0 }));
    let shot = a.screenshot(None, None).unwrap();
    assert!(observer.snapshot().frame.as_ref().unwrap().seq > original.seq);
    assert_eq!(a.last_shot.as_ref().unwrap().seq, original.seq);
    assert_eq!(a.last_shot_generation, Some(original.epoch));
    assert_eq!(shot.captured_unix_ms, original.received_at.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis());
    assert_eq!(a.last_shot.as_ref().unwrap().image.get_pixel(0, 0), &Rgb([0; 3]));
    // A normal continuous stream must now accept this exact reviewed baseline.
    let producer_tx = tx.clone();
    let producer = std::thread::spawn(move || {
        for _ in 0..6 {
            std::thread::sleep(Duration::from_millis(40));
            producer_tx.send(240).unwrap();
        }
    });
    let observed = a.observe_change(&WaitChangeOpts { timeout_ms: 700, settle_ms: 80, ..Default::default() }, None).unwrap();
    assert!(observed.ready, "{observed:?}");
    assert!(rig.sent().is_empty());
    producer.join().unwrap();
    a.frames = None; // release the wrapper's sender so the synthetic reader can finish
    drop(tx);
    reader.join().unwrap();
}
