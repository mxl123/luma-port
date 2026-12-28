// Modified by LumaPort: shared images, live ring tracking, desktop pointer modes and cancellable typing.
// Frame-dump environment hooks are removed so a parent process cannot enable capture to disk.
//! The action API: one place that turns intents (`tap(x, y)`, `type("…")`, `screenshot`) into
//! device commands. CLI, MCP server and tests all call this, so they behave the same.
//!
//! Coordinates are iPhone logical points (16 Plus portrait 430 × 932), independent of the
//! mirrored frame's resolution.

pub mod bench;
pub mod config;
mod device;
mod desktop;
pub mod livetest;
pub mod replay;
pub mod stream;
pub mod text;
pub mod trace;

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use iphone_mcp_link::{Client, Status};
use iphone_mcp_motion::{CursorFeedback, Evidence, LocateTiming, Motion, MotionConfig, MoveReport, Point};
use iphone_mcp_motion::humanize::Humanizer;
use iphone_mcp_vision::{CursorDetector, Frame, FrameSource, ScreenMap};
use serde::Serialize;

use crate::config::StabilityConfig;

pub mod control;
mod estimate;
pub mod focus;
pub mod foreground;
pub mod gate;

pub use config::{Config, SourceKind};
pub use device::ClientMouse;

/// The board may still be holding a button. Keep this context and the original
/// link error downcastable so the host can revoke input even on a device NACK.
#[derive(Debug)]
pub struct ReleaseFailed;

impl std::fmt::Display for ReleaseFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("无法确认按键已松开，请检查控制板")
    }
}

fn failed_with_release(stage: &str, cause: &anyhow::Error, release: anyhow::Error) -> anyhow::Error {
    let detail = format!("{stage} failed: {cause:#}; release failed: {release:#}; button state unknown");
    release.context(detail)
}

const POST_CLICK_PARK_SETTLE_MS: u64 = 80;

pub struct Actions {
    desktop: bool,
    estimate: Option<estimate::Estimate>,
    route_verified_at: Option<Instant>,
    pub cfg: Config,
    pub config_dir: PathBuf,
    client: Client,
    motion: Motion,
    frames: Option<Box<dyn FrameSource>>,
    /// The frame the last `screenshot` returned: the default baseline of `wait_change`.
    last_shot: Option<Frame>,
    last_shot_generation: Option<u64>,
    /// App-specific safety gate (page-aware zones); `None` = legacy, nothing armed.
    gate: Option<Box<dyn gate::Gate>>,
    /// One-shot permission minted by `guard` for the press-class line about to be sent.
    permit: Option<gate::Permit>,
    /// Runtime state (hold flag, audit log); never the user's config dir unless that is the dir given.
    state_dir: PathBuf,
    /// Error bound (pt) of a blind-nudged pointer, only while its click/press is being gated.
    gate_pointer_err: Option<f64>,
    /// Foreground expectation (is the phone showing what the action assumes?); off until enabled.
    pub fg: foreground::ForegroundState,
    /// Keyboard focus danger policy for activating keys; `None` = off.
    focus_policy: Option<focus::FocusPolicy>,
    focus_detector: Box<dyn focus::FocusDetector>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TapOptions {
    /// Maximum distance in logical points from the requested target when humanization is enabled.
    pub hit_radius: Option<f64>,
    /// Where to move the cursor after clicking.
    pub park: Option<Point>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TapReport {
    #[serde(flatten)]
    pub motion: MoveReport,
    /// Estimated error bound of a blind (open-loop) final approach, pt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blind_bound_pt: Option<f64>,
    /// What the screen did after the click (only with [`Actions::tap_confirm`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm: Option<stream::WaitChangeReport>,
    /// Predicted cursor position after parking, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parked_at: Option<Point>,
    pub hold_ms: u64,
    /// Click-level timing (pause before the press, the click command) on top of `timing`.
    pub action: ActionTiming,
}

/// Wall-clock cost of the parts of an action that are not the pointer positioning loop.
/// Positioning has its own breakdown in `MoveReport::timing`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ActionTiming {
    /// `tap`, `long_press` or `swipe`.
    pub kind: &'static str,
    /// Human-like pause/hold/path were used (`[humanize]`).
    pub humanized: bool,
    /// Pause between arriving and pressing.
    pub pre_click_ms: f64,
    /// The `click` command round trip (includes the hold time).
    pub click_ms: f64,
    /// Cursor movement after the click, when parking is requested.
    pub park_ms: f64,
    /// Swipe: `status` round trip for the report pacing.
    pub status_ms: f64,
    /// Swipe: `press left` round trip.
    pub press_ms: f64,
    /// Swipe: the timed drag, including firmware pacing.
    pub drag_ms: f64,
    /// Swipe: `release left` round trip.
    pub release_ms: f64,
    /// Everything: positioning included.
    pub total_ms: f64,
}

impl ActionTiming {
    pub fn render(&self, m: &iphone_mcp_motion::MoveTiming) -> String {
        let mut out = m.render();
        match self.kind {
            "swipe" => out.push_str(&format!(
                "swipe: status {:.1} ms, press {:.1} ms, drag {:.1} ms, release {:.1} ms\n",
                self.status_ms, self.press_ms, self.drag_ms, self.release_ms
            )),
            _ => out.push_str(&format!("{}: pre-click pause {:.1} ms, click command {:.1} ms\n", self.kind, self.pre_click_ms, self.click_ms)),
        }
        if self.park_ms > 0.0 {
            out.push_str(&format!("cursor parking {:.1} ms\n", self.park_ms));
        }
        out.push_str(&format!("total {:.1} ms{}\n", self.total_ms, if self.humanized { " (humanized)" } else { "" }));
        out
    }
}

impl TapReport {
    pub fn render_timing(&self) -> String {
        self.action.render(&self.motion.timing)
    }
}

impl SwipeReport {
    pub fn render_timing(&self) -> String {
        self.action.render(&self.motion.timing)
    }
}

/// Swipe timing includes firmware pacing; transport overhead may extend the schedule.
#[derive(Debug, Clone, Serialize)]
pub struct SwipeReport {
    #[serde(flatten)]
    pub motion: MoveReport,
    pub requested_ms: u64,
    pub scheduled_ms: u64,
    pub actual_ms: u64,
    /// Timing of the swipe gesture (the start positioning is in `timing`).
    pub action: ActionTiming,
}

#[derive(Debug, Clone, Serialize)]
pub struct TypeReport {
    pub chars: usize,
    pub commands: usize,
    /// Keystroke rhythm came from `[humanize]`.
    pub humanized: bool,
    /// Smallest gap between two `type` commands when humanized (ms), 0 otherwise.
    pub min_gap_ms: u64,
    pub elapsed_ms: u64,
    pub note: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Screenshot {
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub width: u32,
    pub height: u32,
    pub frame_width: u32,
    pub frame_height: u32,
    pub age_ms: u64,
    pub captured_unix_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenInfo {
    pub screen_pt: (f64, f64),
    pub orientation: &'static str,
    pub link: String,
    pub route: Option<String>,
    pub ble: Option<String>,
    pub ble_interval_ms: Option<f64>,
    pub calibrated: bool,
    pub gain_at_step: (f64, f64),
    pub step: u8,
    pub frame_source: Option<String>,
    pub frame: Option<FrameInfo>,
    pub frame_error: Option<String>,
    pub stream: Option<iphone_mcp_vision::StreamStats>,
    pub closed_loop: bool,
    pub pointer_estimate: Option<Point>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub age_ms: u64,
    pub px_per_pt: f64,
    pub landscape: bool,
    pub content: iphone_mcp_vision::PxRect,
}

pub const NO_FRAMES: &str = "no frame source configured: screen mirroring is not set up. Start UxPlay with a frame sink and set [vision] in ~/.config/iphone-mcp/config.toml (see host/README.md 'Live frames'). Actions still work open-loop.";

/// Open a frame source described by the config.
pub fn open_frames(v: &config::VisionConfig) -> Result<Option<Box<dyn FrameSource>>> {
    let need_path = || v.path.clone().ok_or_else(|| anyhow!("[vision] path is required for source = {:?}", v.source));
    let max_age = Duration::from_secs_f64(v.max_age_s.max(0.1));
    Ok(match v.source {
        SourceKind::None => None,
        SourceKind::InMemory => bail!("a desktop reader must be provided to Actions::new"),
        SourceKind::File => {
            let mut s = iphone_mcp_vision::ImageFileSource::new(need_path()?);
            s.max_age = Some(max_age);
            Some(Box::new(s))
        }
        SourceKind::Dir => Some(Box::new(iphone_mcp_vision::DirSource::new(need_path()?, false))),
        SourceKind::Replay => Some(Box::new(iphone_mcp_vision::DirSource::new(need_path()?, true))),
        SourceKind::Mjpeg => {
            let mut s = iphone_mcp_vision::MjpegStreamSource::open_path(need_path()?)?;
            s.max_age = max_age;
            Some(Box::new(s))
        }
        SourceKind::Tcp => {
            let mut s = iphone_mcp_vision::MjpegStreamSource::connect_tcp(v.addr.clone());
            s.max_age = max_age;
            Some(Box::new(s))
        }
        SourceKind::Command => {
            let cmd = v.command.clone().ok_or_else(|| anyhow!("[vision] command is required for source = command"))?;
            let mut s = iphone_mcp_vision::MjpegStreamSource::spawn(&cmd)?;
            s.max_age = max_age;
            Some(Box::new(s))
        }
    })
}

/// Evidence for a stable cursor. Times are supplied by the caller so stream timing is testable.
#[derive(Default)]
struct StabilityWindow {
    cfg: StabilityConfig,
    seq: Option<u64>,
    last_frame: Duration,
    latest: Option<(Point, bool)>,
    samples: std::collections::VecDeque<(Point, Duration)>,
}

impl StabilityWindow {
    fn with_config(cfg: StabilityConfig) -> Self {
        Self { cfg: cfg.sanitized(), ..Self::default() }
    }

    fn window(&self) -> Duration {
        Duration::from_millis(self.cfg.window_ms)
    }

    fn invalidate(&mut self) {
        self.latest = None;
        self.samples.clear();
    }

    fn observe(&mut self, now: Duration, seq: u64, fresh: bool, point: Option<Point>) {
        if self.seq == Some(seq) {
            return;
        }
        self.seq = Some(seq);
        self.last_frame = now;
        self.latest = point.map(|p| (p, fresh));
        let Some(p) = point.filter(|_| fresh) else {
            self.samples.clear();
            return;
        };
        self.samples.push_back((p, now));
        // Retain the sample immediately before the window boundary, not just the last few frames.
        let window = self.window();
        while self.samples.len() > 1 && now.saturating_sub(self.samples[1].1) >= window {
            self.samples.pop_front();
        }
    }

    #[cfg(test)]
    fn stable(&self, now: Duration) -> Option<Point> {
        self.evaluate(now).map(|(p, _)| p)
    }

    /// The stable point and whether it came from agreeing fresh frames (`true`) or from the
    /// "no newer frame for `idle_ms`" rule (`false`).
    fn evaluate(&self, now: Duration) -> Option<(Point, bool)> {
        let (latest, fresh) = self.latest?;
        // A pre-move image may seed the detector hint, but cannot confirm a post-move position.
        if !fresh { return None; }
        let agree = self.cfg.agree_pt;
        if self.samples.len() >= self.cfg.min_samples as usize
            && self.samples.back()?.1.saturating_sub(self.samples.front()?.1) >= self.window()
            && self.samples.iter().all(|(p, _)| self.samples.iter().all(|(q, _)| p.dist(q) <= agree))
        {
            return Some((latest, true));
        }
        // iOS may stop sending unchanged pictures. Only the newest frame may establish this;
        // a new frame with a failed detection invalidates the previous successful position.
        (now.saturating_sub(self.last_frame) >= Duration::from_millis(self.cfg.idle_ms)).then_some((latest, false))
    }
}

/// A thick border lowers circularity even on an intact ring. Only use this
/// threshold with unique, complete, non-clipped rings on a bound stream.
const COMPLETE_RING_SCORE: f64 = 0.86;

/// Two distinct receiver timestamps, never two polls of the same image.
#[derive(Default)]
struct Arrival(Option<(Point, SystemTime)>);

impl Arrival {
    fn observe(&mut self, expected: Option<Point>, detected: Option<(Point, f64)>,
        captured: SystemTime, eligible: bool) -> Option<(Point, bool)> {
        let previous = self.0.take();
        let (p, _) = detected.filter(|(p, score)| {
            eligible && *score >= COMPLETE_RING_SCORE && expected.is_none_or(|q| p.dist(&q) <= 2.0)
        })?;
        self.0 = Some((p, captured));
        let (last, at) = previous?;
        let gap = captured.duration_since(at).ok()?;
        if last.dist(&p) > 1.0 { return None; }
        if gap < Duration::from_millis(12) {
            // Preserve the first agreeing sample across short bursts. Otherwise
            // an 8 ms stream would never accumulate 12 ms of evidence.
            self.0 = previous;
            return None;
        }
        (gap <= Duration::from_millis(70)).then_some((p, true))
    }
}

/// What the last `locate_stable` saw, for the timing report and the probe policy.
#[derive(Default)]
struct Diag {
    timing: LocateTiming,
    evidence: Evidence,
    ring_pair: bool,
    hidden: bool,
}

/// How to reach a tap target through a visible anchor (see [`Actions::tap_via`]).
#[derive(Debug, Clone, Copy)]
pub struct Approach {
    /// Anchor in pt, visible enough for the closed loop (None = plain closed loop).
    pub via: Option<(f64, f64)>,
    /// Longest allowed open-loop nudge from the anchor to the target, pt.
    pub max_blind_pt: f64,
    /// Half-size of the target's tappable area, pt. The estimated nudge error must not exceed it.
    pub hit_radius_pt: f64,
}

/// Vision-backed cursor feedback used by the closed loop.
struct VisionFeedback<'a> {
    src: &'a mut dyn FrameSource,
    det: &'a CursorDetector,
    screen: (f64, f64),
    settle: Duration,
    fresh: bool,
    prev: Option<Frame>,
    last_stable: Option<SystemTime>,
    params: StabilityConfig,
    diag: Diag,
    /// Why the most recent detection found no ring (ring mode only): `rejected:size_out_of_range`, …
    last_miss: Option<String>,
    requires_motion_verification: bool,
    verification_frame: Option<(Frame, u64)>,
}

impl<'a> VisionFeedback<'a> {
    fn new(src: &'a mut dyn FrameSource, det: &'a CursorDetector, screen: (f64, f64), settle: Duration, fresh: bool, prev: Option<Frame>, params: StabilityConfig) -> Self {
        Self { src, det, screen, settle, fresh, prev, last_stable: None, params: params.sanitized(), diag: Diag::default(), last_miss: None, requires_motion_verification: false, verification_frame: None }
    }
}

impl VisionFeedback<'_> {
    fn grab_verification_after(&mut self, since: SystemTime, epoch: Option<u64>, previous_seq: Option<u64>) -> Result<(Frame, u64)> {
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let (frame, generation) = self.src.latest_with_generation()?;
            let generation = generation.ok_or_else(|| anyhow!("weak pointer verification lacks a connected frame generation"))?;
            if epoch.is_some_and(|e| e != generation) || previous_seq.is_some_and(|s| frame.seq < s) {
                bail!("weak pointer verification stream reconnected or sequence regressed");
            }
            if let Some(observer) = self.src.observer() {
                let current = observer.snapshot();
                if !current.connected || current.epoch != generation { bail!("weak pointer connection changed during frame acquisition"); }
            }
            if frame.captured >= since { return Ok((frame, generation)); }
            if Instant::now() >= deadline { bail!("no fresh frame for weak pointer verification"); }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn grab_after(&mut self, t0: SystemTime) -> Result<Frame> {
        std::thread::sleep(self.settle);
        let need = t0 + self.settle / 2;
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            let f = self.src.latest()?;
            if !self.fresh || f.captured >= need {
                return Ok(f);
            }
            if Instant::now() >= deadline {
                bail!("timed out waiting for a fresh mirrored frame after movement");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

impl VisionFeedback<'_> {
    /// Offline sources (files, replays): one grab; the whole call counts as waiting for a frame.
    fn locate_offline_timed(&mut self, hint: Option<Point>) -> Result<Option<Point>> {
        self.diag = Diag::default();
        let t = Instant::now();
        let r = self.locate(hint);
        self.diag.timing = LocateTiming { wait_frame_ms: iphone_mcp_motion::timing::ms(t.elapsed()), stable_ms: 0.0, frames: 1 };
        r
    }

    fn detect_frame(&mut self, f: &Frame, map: &ScreenMap, hint: Option<Point>) -> (Option<(Point, f64)>, bool) {
        let (d, complete, diag) = self.det.detect_live(&f.image, map, hint.map(|p| (p.x, p.y)));
        self.requires_motion_verification |= d.is_some_and(|d| d.requires_motion_verification);
        self.last_miss = diag.filter(|_| d.is_none()).map(|d| d.verdict());
        (d.map(|d| (Point::new(d.x_pt, d.y_pt), d.score as f64)), complete)
    }
}

impl CursorFeedback for VisionFeedback<'_> {
    fn requires_fresh(&self) -> bool { self.fresh }
    fn idle_pointer_hidden(&self) -> bool { self.diag.hidden }
    fn observed_since(&self, since: SystemTime) -> bool {
        self.last_stable.map_or(false, |captured| captured >= since)
    }

    fn evidence(&self) -> Evidence { Evidence { requires_motion_verification: self.requires_motion_verification, ..self.diag.evidence } }
    fn repeat_confirmed(&self) -> bool {
        if self.src.session_bound() { self.diag.ring_pair }
        else { self.diag.evidence.confidence.is_some_and(|c| c >= 0.91) }
    }
    fn begin_motion_verification(&mut self, at: Point, since: SystemTime) -> Result<bool> {
        self.verification_frame = None;
        if !self.fresh { return Ok(false); }
        let Some(ring) = &self.det.ring else { return Ok(false); };
        let (frame, epoch) = self.grab_verification_after(since, None, None)?;
        let map = ScreenMap::detect(&frame.image, self.screen.0, self.screen.1);
        let hits = ring.find_all(&frame.image, &map, &[]);
        let [hit] = hits.as_slice() else { return Ok(false); };
        let (x, y) = map.px_to_pt(hit.x_px, hit.y_px);
        if map.landscape() || Point::new(x, y).dist(&at) > 2.0 || frame.age() > Duration::from_millis(600) { return Ok(false); }
        self.verification_frame = Some((frame, epoch));
        Ok(true)
    }

    fn verify_motion_transition(&mut self, from: Point, to: Point, since: SystemTime) -> Result<bool> {
        let Some((before, epoch)) = self.verification_frame.take() else { return Ok(false); };
        if !self.fresh { return Ok(false); }
        let Some(ring) = &self.det.ring else { return Ok(false); };
        let (after, _) = self.grab_verification_after(since, Some(epoch), Some(before.seq))?;
        if after.seq <= before.seq || after.captured <= before.captured || after.age() > Duration::from_millis(600) { return Ok(false); }
        let map = ScreenMap::detect(&before.image, self.screen.0, self.screen.1);
        let next_map = ScreenMap::detect(&after.image, self.screen.0, self.screen.1);
        if map != next_map || map.landscape()
            || !ring.verifies_displacement(&before.image, &after.image, &map, (from.x, from.y), (to.x, to.y)) { return Ok(false); }
        self.verification_frame = Some((after, epoch));
        Ok(true)
    }

    fn take_timing(&mut self) -> LocateTiming { std::mem::take(&mut self.diag.timing) }
    fn miss_reason(&self) -> Option<String> { self.last_miss.clone() }

    /// Relaxed detection around `hint` on the newest frame captured at or after `since` (waits at
    /// most ~600 ms for one). A hit is a weak observation: no confidence is reported.
    fn locate_near(&mut self, hint: Point, radius_pt: f64, since: SystemTime) -> Result<Option<Point>> {
        let deadline = Instant::now() + Duration::from_millis(600);
        loop {
            let f = self.src.latest()?;
            if !self.fresh || f.captured >= since {
                let map = ScreenMap::detect(&f.image, self.screen.0, self.screen.1);
                if map.landscape() {
                    bail!("mirrored frame changed to landscape; not clicking");
                }
                return Ok(match self.det.detect_relaxed_near(&f.image, &map, (hint.x, hint.y), radius_pt) {
                    Some(d) => {
                        self.requires_motion_verification = true;
                        log::info!("relaxed local detection at ({:.1},{:.1}) score {:.2}", d.x_pt, d.y_pt, d.score);
                        self.last_stable = Some(f.captured);
                        self.diag.evidence = Evidence { requires_motion_verification: self.requires_motion_verification, confidence: None, frame_age_ms: f.captured.elapsed().ok().map(|a| a.as_secs_f64() * 1000.0), live_agreement: false };
                        self.last_miss = None;
                        Some(Point::new(d.x_pt, d.y_pt))
                    }
                    None => {
                        self.last_miss = Some(format!("{}; relaxed_local_miss", self.last_miss.as_deref().unwrap_or("no_candidate")));
                        None
                    }
                });
            }
            if Instant::now() >= deadline {
                self.last_miss = Some("no_fresh_frame_after_move".into());
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn locate_stable(&mut self, hint: Option<Point>, since: Option<SystemTime>) -> Result<Option<Point>> {
        self.track(hint, since, None)
    }

    fn locate_after_move(&mut self, from: Point, expected: Point, since: SystemTime) -> Result<Option<Point>> {
        self.track(Some(expected), Some(since), Some(from))
    }

    fn locate(&mut self, hint: Option<Point>) -> Result<Option<Point>> {
        let f = self.grab_after(SystemTime::now())?;
        let map = ScreenMap::detect(&f.image, self.screen.0, self.screen.1);
        if map.landscape() { bail!("mirrored frame is landscape; not clicking"); }
        let prev = self.prev.as_ref().filter(|p| p.seq != f.seq).map(|p| p.image.as_ref());
        // With a hint, stay in its window: a blind search on a home screen finds hover highlights
        // and static icons (measured), which is worse than "not found".
        let mut d = self.det.detect_opts(&f.image, &map, hint.map(|p| (p.x, p.y)), prev, hint.is_none());
        if d.is_none() && prev.is_some() && hint.is_some() {
            // The pointer may not have moved since the previous grab: look near the prediction
            // only (a global search without the motion prior invites false matches).
            d = self.det.detect_opts(&f.image, &map, hint.map(|p| (p.x, p.y)), None, false);
        }
        self.requires_motion_verification |= d.is_some_and(|d| d.requires_motion_verification);
        self.prev = Some(f);
        Ok(d.map(|d| Point::new(d.x_pt, d.y_pt)))
    }
}

impl VisionFeedback<'_> {
    /// Require fresh, agreeing frames or a stable idle picture. Once a move
    /// was sent, the old location is not evidence for sending it a second time.
    fn track(&mut self, hint: Option<Point>, since: Option<SystemTime>, origin: Option<Point>) -> Result<Option<Point>> {
        // Replays and synthetic snapshots are explicitly offline: capture timestamps cannot
        // establish real movement timing. Live sources always use the evidence window below.
        if !self.fresh { return self.locate_offline_timed(hint); }
        self.last_stable = None;
        self.diag = Diag::default();
        let t_start = Instant::now();
        let min_t = since;
        // A stable image of the *previous* position can still be in flight
        // after HID acknowledgement. Keep observing if the requested motion
        // has not appeared. Never use the prediction as the detected point.
        let expected = since.and(hint);
        let timeout = Duration::from_millis(self.params.timeout_ms);
        let poll = Duration::from_millis(self.params.poll_ms);
        let mut evidence = StabilityWindow::with_config(self.params);
        let blind = hint.is_none();
        // After a wake the pointer may still be fading in. Give the original
        // two reports time to appear without sending any additional input.
        let absent = if blind && since.is_some() && self.src.session_bound() {
            Duration::from_millis(self.params.absent_ms.max(500)).min(timeout)
        } else { Duration::from_millis(self.params.absent_ms) };
        let mut ever_seen = false;
        let mut hint = hint;
        let mut frames = 0u32;
        let mut first_fresh: Option<Duration> = None;
        let mut score: Option<f64> = None;
        let bound = self.src.session_bound();
        let mut arrival = Arrival::default();
        loop {
            let mut hidden = false;
            match self.src.latest() {
                Ok(f) => {
                    let mut matched = None;
                    if evidence.seq != Some(f.seq) {
                        let map = ScreenMap::detect(&f.image, self.screen.0, self.screen.1);
                        if map.landscape() {
                            bail!("mirrored frame changed to landscape; not clicking");
                        }
                        frames += 1;
                        let (det, complete) = self.detect_frame(&f, &map, hint);
                        let fresh_frame = min_t.map_or(true, |t| f.captured >= t);
                        if fresh_frame && first_fresh.is_none() {
                            first_fresh = Some(t_start.elapsed());
                        }
                        score = det.map(|d| d.1);
                        let p = det.map(|d| d.0);
                        evidence.observe(t_start.elapsed(), f.seq, fresh_frame, p);
                        if bound && self.det.ring.is_some() && (expected.is_some() || blind) {
                            let age = f.age();
                            matched = arrival.observe(expected, det, f.captured, complete && fresh_frame
                                && !self.requires_motion_verification && age <= Duration::from_millis(50));
                            self.diag.ring_pair = matched.is_some();
                            // A stationary picture can seed a move or trigger the existing
                            // one-shot wake. It cannot confirm a move, probe or repeat.
                            if blind && since.is_none() && !ever_seen {
                                if complete && score.is_some_and(|v| v >= COMPLETE_RING_SCORE)
                                    && age >= Duration::from_millis(self.params.idle_ms)
                                {
                                    matched = p.map(|point| (point, false));
                                } else if p.is_none() {
                                    hidden = age >= absent ||
                                        (frames >= 3 && t_start.elapsed() >= Duration::from_millis(50));
                                }
                            }
                        }
                        if p.is_some() {
                            hint = p;
                            ever_seen = true;
                        }
                    }
                    if let Some((p, live)) = matched.or_else(|| evidence.evaluate(t_start.elapsed())) {
                        if bound && origin.zip(expected).is_some_and(|(from, to)|
                            from.dist(&to) >= 4.0 && from.dist(&p) <= 1.5)
                        {
                            if t_start.elapsed() >= timeout {
                                bail!("pointer_lost: no visible departure from the original position; not clicking");
                            }
                            self.src.wait_for_newer(evidence.seq, poll.min(timeout.saturating_sub(t_start.elapsed())));
                            continue;
                        }
                        if expected.is_some_and(|target| p.dist(&target) > 3.0)
                            && t_start.elapsed() < Duration::from_millis(220).min(timeout)
                        {
                            self.src.wait_for_newer(evidence.seq, poll.min(timeout.saturating_sub(t_start.elapsed())));
                            continue;
                        }
                        self.last_stable = Some(f.captured);
                        let total = t_start.elapsed();
                        let wait = first_fresh.unwrap_or(total).min(total);
                        self.diag.timing = LocateTiming { wait_frame_ms: iphone_mcp_motion::timing::ms(wait), stable_ms: iphone_mcp_motion::timing::ms(total - wait), frames };
                        self.diag.evidence = Evidence { requires_motion_verification: self.requires_motion_verification, confidence: score, frame_age_ms: Some(iphone_mcp_motion::timing::ms(f.age())), live_agreement: live };
                        return Ok(Some(p));
                    }
                }
                Err(e) => {
                    evidence.invalidate();
                    if bound || t_start.elapsed() >= timeout {
                        return Err(e);
                    }
                }
            }
            // A blind locate whose fresh frames show no pointer at all: stop waiting, the caller wakes it.
            let absent_now = blind && !ever_seen && first_fresh.map_or(false, |f| t_start.elapsed().saturating_sub(f) >= absent);
            if hidden || absent_now || t_start.elapsed() >= timeout {
                self.diag.hidden = hidden && !ever_seen && !self.requires_motion_verification;
                self.diag.timing = LocateTiming { wait_frame_ms: iphone_mcp_motion::timing::ms(first_fresh.unwrap_or(t_start.elapsed())), stable_ms: iphone_mcp_motion::timing::ms(t_start.elapsed().saturating_sub(first_fresh.unwrap_or_default())), frames };
                return Ok(None);
            }
            self.src.wait_for_newer(evidence.seq, poll.min(timeout.saturating_sub(t_start.elapsed())));
        }
    }
}

/// Closed-loop clicks are refused when the observed pointer is further than this from the target.
const MAX_CLICK_ERROR_PT: f64 = 15.0;

impl Actions {
    pub fn new(cfg: Config, motion: MotionConfig, client: Client, frames: Option<Box<dyn FrameSource>>, config_dir: PathBuf) -> Self {
        let mut motion = Motion::new(motion);
        motion.tuning = cfg.tap.tuning();
        if cfg.humanize.enabled {
            motion.human = Some(Humanizer::new(cfg.humanize.clone()));
        }
        if frames.is_some() && cfg.vision.source.is_live() {
            motion.report_ms = 32; // wait for the queued HID reports before the closed loop looks
            motion.fast = cfg.vision.detector.ring.is_some();
            motion.adapt_online = motion.fast;
        }
        let state_dir = config::state_dir_for(&config_dir);
        Self { desktop: false, estimate: None, route_verified_at: None, cfg, config_dir, client, motion, frames, last_shot: None, last_shot_generation: None, gate: None, permit: None, state_dir, gate_pointer_err: None, fg: Default::default(), focus_policy: None, focus_detector: Box::new(focus::NoFocusDetector) }
    }

    /// Load `config.toml` + `motion.toml` from the config dir, open link lazily and frames now.
    pub fn from_config_dir(dir: Option<PathBuf>) -> Result<Self> {
        Self::from_config_dir_with_link_override(dir, |_| {})
    }

    /// Apply CLI overrides before resolving credentials or constructing the lazy link.
    pub fn from_config_dir_with_link_override(
        dir: Option<PathBuf>,
        override_link: impl FnOnce(&mut config::LinkConfig),
    ) -> Result<Self> {
        let dir = dir.unwrap_or_else(config::config_dir);
        let mut cfg = config::load_config(&dir)?;
        override_link(&mut cfg.link);
        let motion = config::load_motion(&dir)?;
        let client = config::client_from_config(&cfg.link)?;
        let frames = open_frames(&cfg.vision).context("open frame source")?;
        Ok(Self::new(cfg, motion, client, frames, dir))
    }

    /// Replace the link (e.g. a `--port` override from the command line).
    pub fn set_client(&mut self, c: Client) {
        self.client = c;
        self.motion.forget();
    }

    /// The link endpoint (for display). The client itself is deliberately not exposed: every
    /// protocol line must go through the gated `send`.
    pub fn endpoint(&self) -> String {
        self.client.endpoint()
    }

    pub fn state_dir(&self) -> &std::path::Path {
        &self.state_dir
    }

    pub fn set_state_dir(&mut self, dir: PathBuf) {
        self.state_dir = dir;
    }

    /// Install (or replace) the app gate. Armed gates are consulted for every action.
    pub fn set_gate(&mut self, g: Box<dyn gate::Gate>) {
        self.gate = Some(g);
        self.permit = None;
    }

    pub fn clear_gate(&mut self) {
        self.gate = None;
        self.permit = None;
    }

    pub fn gate_armed(&self) -> bool {
        self.gate.as_ref().is_some_and(|g| g.armed())
    }

    pub fn gate_mut(&mut self) -> Option<&mut (dyn gate::Gate + 'static)> {
        self.gate.as_deref_mut()
    }

    /// Dry check: what would the gate say, without sending anything or minting a permit.
    pub fn guard_check(&mut self, action: &gate::GateAction) -> gate::Decision {
        let pointer = self.motion.position();
        self.decide(action, gate::Phase::Pre, pointer).0
    }

    // ---- foreground expectation and keyboard focus ---------------------------------------

    /// The safe defaults of the MCP server and of a loaded skill: a forced foreground check needs a
    /// declared expectation, and activating keys follow the default focus policy.
    pub fn enable_foreground_guard(&mut self) {
        self.fg.cfg.enabled = true;
        if self.focus_policy.is_none() {
            self.focus_policy = Some(focus::FocusPolicy::with_defaults());
            self.focus_detector = Box::new(focus::RingFocusDetector::default());
        }
    }

    pub fn set_focus_policy(&mut self, p: Option<focus::FocusPolicy>) {
        self.focus_policy = p;
    }

    pub fn set_focus_detector(&mut self, d: Box<dyn focus::FocusDetector>) {
        self.focus_detector = d;
    }

    /// A reference frame from an image file (a temp file the person made; it is decoded into memory
    /// and retained as features only unless foreground raw-pair diagnostics are explicitly enabled).
    pub fn load_reference_file(&mut self, name: &str, path: &std::path::Path) -> Result<foreground::Reference> {
        let img = iphone_mcp_vision::image::open(path).with_context(|| format!("reference frame {}", path.display()))?.to_rgb8();
        let r = foreground::Reference::from_image(name, &img);
        self.fg.refs.insert(name.to_string(), r.clone());
        Ok(r)
    }

    /// Store the newest frame as the named in-memory reference.
    pub fn store_reference(&mut self, name: &str) -> Result<foreground::Reference> {
        let r = self.capture_reference(name)?;
        self.fg.refs.insert(name.to_string(), r.clone());
        Ok(r)
    }

    /// Bind a reference to the exact frame returned by the last screenshot, without sampling
    /// the source again. Callers must serialize screenshot/review/capture on this connection.
    pub fn store_reference_from_last_screenshot(&mut self, name: &str) -> Result<foreground::Reference> {
        let f = self.last_shot.as_ref().context("no last screenshot: take and review a screenshot before foreground_capture(from_last_screenshot=true)")?;
        let r = foreground::Reference::from_frame(name, f);
        self.fg.refs.insert(name.to_string(), r.clone());
        Ok(r)
    }

    /// `page:<pattern>[,<pattern>…]` (the armed gate's page names) or the name of a stored reference.
    pub fn resolve_expect(&self, spec: &str, min_sim: Option<f64>) -> Result<foreground::Expect> {
        if let Some(p) = spec.strip_prefix("page:") {
            let pages: Vec<String> = p.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            if pages.is_empty() {
                bail!("`page:` needs at least one page pattern");
            }
            return Ok(foreground::Expect::Page(pages));
        }
        match self.fg.refs.get(spec) {
            Some(r) => Ok(foreground::Expect::reference(r.clone(), min_sim.unwrap_or(foreground::DEFAULT_MIN_SIM))),
            None => {
                let known: Vec<&str> = self.fg.refs.keys().map(String::as_str).collect();
                bail!("no stored reference `{spec}` (known: {known:?}); capture one with foreground_capture while the right app is in front, or use `page:<name>`")
            }
        }
    }

    /// Expectation for the next action only (always verified).
    pub fn expect_next(&mut self, e: Option<foreground::Expect>) {
        self.fg.set_next(e);
    }

    /// Reduce the newest frame to features (raw evidence is written only with explicit diagnostics).
    pub fn capture_reference(&mut self, name: &str) -> Result<foreground::Reference> {
        let f = self.frame()?;
        Ok(foreground::Reference::from_frame(name, &f))
    }

    /// Check the foreground now, outside any action (a batch script calls this once per batch).
    /// Same rules as before an action: a mismatch engages the hold.
    pub fn verify_foreground(&mut self) -> Result<()> {
        if self.fg.session().is_none() && !self.fg.next_declared() {
            bail!("nothing to verify against: give a reference frame (--expect-ref) or declare an expectation first");
        }
        self.fg.force_next_check(); // a batch check is a forced point
        self.foreground_gate("verify")
    }

    fn deny_error(&self, kind: &str, d: gate::Denial, hold: bool) -> anyhow::Error {
        gate::audit(&self.state_dir, &serde_json::json!({ "ts_ms": gate::unix_ms(), "action": kind, "decision": "deny", "code": d.code, "zone": d.zone, "page": d.page, "why": d.why, "hold": hold }));
        anyhow::Error::new(gate::GuardDenied(d))
    }

    fn foreground_gate(&mut self, kind: &str) -> Result<()> {
        if gate::hold_reason(&self.state_dir).is_some() {
            return Ok(()); // the hold refuses the action itself; keep the declared expectation
        }
        let now = Instant::now();
        let expect = match self.fg.plan(now) {
            foreground::Need::Skip => {
                self.fg.proceed(now, None);
                return Ok(());
            }
            foreground::Need::Unverified => {
                self.fg.invalidate();
                let d = gate::Denial::new("foreground_unverified", "foreground", "?", "first action, or more than the re-check interval since the last one: declare what should be in the foreground (page names or a reference frame) so it can be verified; not acting");
                return Err(self.deny_error(kind, d, false));
            }
            foreground::Need::Check(e) => e,
        };
        let Some(frame) = self.fresh_frame_probing() else {
            self.fg.invalidate();
            let d = gate::Denial::new("foreground_unverified", "foreground", "?", &format!("no fresh mirrored frame to verify {} against; not acting", expect.describe()));
            return Err(self.deny_error(kind, d, false));
        };
        let page = if matches!(expect, foreground::Expect::Page(_)) { self.gate.as_mut().and_then(|g| g.page_of(&frame.image)) } else { None };
        match foreground::evaluate(&expect, &frame, page.as_deref()) {
            Ok(v) => {
                self.fg.proceed(now, Some(v));
                Ok(())
            }
            Err(m) => {
                self.fg.invalidate();
                let why = format!("foreground mismatch: expected {}, found {}; emergency hold engaged (a person must run `iphone-mcp release`), not acting", m.expected, m.found);
                let _ = gate::engage_hold(&self.state_dir, &format!("foreground mismatch before {kind}: expected {}, found {}", m.expected, m.found));
                let d = gate::Denial::new("foreground_mismatch", "foreground", &m.found, &why);
                Err(self.deny_error(kind, d, true))
            }
        }
    }

    fn focus_gate(&mut self, combo: &str) -> Result<()> {
        let Some(policy) = self.focus_policy.clone() else { return Ok(()) };
        if !focus::is_activating(combo) {
            return Ok(());
        }
        let now = Instant::now();
        let frame = self.fresh_frame_for_gate();
        let gate_page = match (&frame, self.gate_armed()) {
            (Some(f), true) => self.gate.as_mut().and_then(|g| g.page_of(&f.image)),
            _ => None,
        };
        let page = gate_page.or_else(|| self.fg.known_page(now));
        let state = match &frame {
            Some(f) => self.focus_detector.focus(f, page.as_deref()),
            None => focus::FocusState::Unknown,
        };
        match policy.decide(combo, page.as_deref(), &state) {
            gate::Decision::Allow { .. } => Ok(()),
            gate::Decision::Deny(d) | gate::Decision::NeedConfirm(d) => Err(self.deny_error("key", d, false)),
        }
    }

    /// A frame that is proof of the current screen, for the foreground check. On a live source an
    /// age below 800 ms is not enough: iOS mirrors only send a frame when the picture changes
    /// (measured on hardware: 18 of 20 consecutive checks on a static home screen found no frame
    /// that young), and a frame replayed to a freshly connected client says nothing about the phone
    /// now (a stalled session replays too). So a live source is always nudged (pointer ±6 counts,
    /// never clicks) and the check uses the frame that answers the nudge; no answer ⇒ no proof.
    fn fresh_frame_probing(&mut self) -> Option<Frame> {
        if !self.cfg.vision.source.is_live() {
            return self.fresh_frame_for_gate();
        }
        self.frames.as_ref()?;
        self.settle_stream_for_gate();
        match self.probe_stream(stream::PROBE_TIMEOUT_MS) {
            Ok(p) if p.responded => self.fresh_frame_for_gate(),
            _ => None,
        }
    }

    fn fresh_frame_for_gate(&mut self) -> Option<Frame> {
        let live = self.cfg.vision.source.is_live();
        let f = self.frames.as_deref_mut()?.latest().ok()?;
        if live && f.captured.elapsed().map_or(true, |a| a > Duration::from_millis(800)) {
            return None;
        }
        Some(f)
    }

    /// Core decision: hold → raw rule → app gate. Returns the decision and the page it saw.
    fn decide(&mut self, action: &gate::GateAction, phase: gate::Phase, pointer: Option<Point>) -> (gate::Decision, Option<String>) {
        use gate::{Decision, Denial};
        let page_unknown = "?";
        if let Some(reason) = gate::hold_reason(&self.state_dir) {
            let d = Denial::new("safety_hold", "hold", page_unknown, &format!("emergency hold is set ({reason}); release it with `iphone-mcp release`"));
            return (Decision::Deny(d), None);
        }
        let armed = self.gate_armed();
        if let gate::GateAction::Raw { line } = action {
            if armed {
                let d = Denial::new("raw_blocked", "raw", page_unknown, &format!("raw line `{}` is not diagnostic and a skill gate is armed; use the gated tools", line.split_whitespace().next().unwrap_or("")));
                return (Decision::Deny(d), None);
            }
        }
        if !armed {
            return (Decision::Allow { page: None }, None);
        }
        let ctx = gate::GateCtx {
            phase,
            pointer,
            pointer_err: if phase == gate::Phase::Final { self.gate_pointer_err } else { None },
            frame: self.fresh_frame_for_gate(),
            screen: (self.motion.cfg.screen.w, self.motion.cfg.screen.h),
        };
        let dec = self.gate.as_mut().expect("armed").check(action, &ctx);
        let page = match &dec {
            Decision::Allow { page } => page.clone(),
            Decision::Deny(d) | Decision::NeedConfirm(d) => Some(d.page.clone()),
        };
        (dec, page)
    }

    /// Ask for permission to act. Clears any previous permit; on `Allow` in the `Final` phase mints
    /// the one-shot permit `send` will require. Every refusal is an `anyhow` error carrying a
    /// [`gate::GuardDenied`].
    fn guard(&mut self, action: gate::GateAction, phase: gate::Phase, pointer: Option<Point>) -> Result<()> {
        self.permit = None;
        let armed = self.gate_armed();
        let (dec, page) = self.decide(&action, phase, pointer);
        let app = self.gate.as_ref().and_then(|g| g.app());
        let rec = |decision: &str, d: Option<&gate::Denial>| {
            serde_json::json!({
                "ts_ms": gate::unix_ms(), "app": app, "action": action.kind(), "phase": phase,
                "target": action.kind(), "pointer": pointer.map(|p| [p.x, p.y]),
                "page": page, "decision": decision,
                "code": d.map(|d| d.code.clone()), "zone": d.map(|d| d.zone.clone()),
            })
        };
        match dec {
            gate::Decision::Allow { .. } => {
                if phase == gate::Phase::Final {
                    if armed {
                        gate::audit(&self.state_dir, &rec("allow", None));
                    }
                    let (kind, repeat) = match &action {
                        gate::GateAction::Tap { .. } | gate::GateAction::LongPress { .. } => (gate::PermitKind::Click, false),
                        gate::GateAction::Swipe { .. } => (gate::PermitKind::Press, false),
                        gate::GateAction::TypeText { .. } => (gate::PermitKind::Typing, true),
                        gate::GateAction::Key { .. } => (gate::PermitKind::Key, false),
                        gate::GateAction::Scroll { .. } => (gate::PermitKind::Scroll, false),
                        gate::GateAction::HomeScreen => (gate::PermitKind::Consumer, false),
                        gate::GateAction::Raw { line } => (gate::PermitKind::Raw(line.clone()), false),
                    };
                    self.permit = Some(gate::Permit::new(kind, repeat));
                }
                Ok(())
            }
            gate::Decision::Deny(d) | gate::Decision::NeedConfirm(d) => {
                let mut d = d;
                gate::audit(&self.state_dir, &rec(if d.code == "needs_confirm" { "needs_confirm" } else { "deny" }, Some(&d)));
                if d.code.is_empty() {
                    d.code = "guard_denied".into();
                }
                Err(anyhow::Error::new(gate::GuardDenied(d)))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn send_for_test(&mut self, line: &str) -> Result<String> {
        self.send(line)
    }

    #[cfg(test)]
    pub(crate) fn guard_for_test_mint_click(&mut self) {
        self.permit = Some(gate::Permit::new(gate::PermitKind::Click, false));
    }

    /// The single chokepoint to the board. Press-class lines (press/click/type/key/consumer/scroll)
    /// need a fresh permit minted by `guard` and are refused under a hold; `release` always goes
    /// through; everything else (pointer motion, status) is unrestricted here.
    fn send(&mut self, line: &str) -> Result<String> {
        let class = gate::classify_line(line);
        match class {
            gate::LineClass::Press(verb) => {
                if let Some(reason) = gate::hold_reason(&self.state_dir) {
                    return Err(anyhow::Error::new(gate::GuardDenied(gate::Denial::new("safety_hold", "hold", "?", &format!("emergency hold is set ({reason})")))));
                }
                let ok = self.permit.as_ref().is_some_and(|p| p.allows(verb, line));
                if !ok {
                    return Err(anyhow::Error::new(gate::GuardDenied(gate::Denial::new("no_permit", "link", "?", &format!("`{}` was sent without a gate permit", line.split_whitespace().next().unwrap_or(""))))));
                }
                if self.permit.as_ref().is_some_and(|p| !p.repeat) {
                    self.permit = None;
                }
            }
            gate::LineClass::Unknown | gate::LineClass::Diagnostic | gate::LineClass::Release => {}
        }
        let res = self.client.command(line);
        if res.is_err() {
            self.route_verified_at = None;
        }
        if class == gate::LineClass::Release {
            return res.context(ReleaseFailed);
        }
        Ok(res?)
    }

    /// The board acknowledges motion after the last HID report. Avoid a second
    /// report-duration sleep and discard pointer/pace estimates on mode changes.
    pub fn configure_desktop_pointer(&mut self, open_loop: bool) {
        self.motion.forget();
        self.estimate = None;
        self.desktop = true;
        self.motion.desktop_vectors = true;
        self.route_verified_at = None;
        self.motion.report_ms = 0;
        self.motion.cfg.rehome_every_move = !open_loop;
        self.cfg.tap.closed_loop = !open_loop;
    }

    pub fn replace_motion_profile(&mut self, cfg: Config, motion: MotionConfig, open_loop: bool) {
        let mut next = Motion::new(motion);
        next.tuning = cfg.tap.tuning_for_server();
        if cfg.humanize.enabled {
            next.human = Some(Humanizer::new(cfg.humanize.clone()));
        }
        if self.frames.is_some() && cfg.vision.source.is_live() {
            next.fast = cfg.vision.detector.ring.is_some();
            next.adapt_online = next.fast;
        }
        self.cfg = cfg;
        self.motion = next;
        self.configure_desktop_pointer(open_loop);
    }

    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    pub fn has_frames(&self) -> bool {
        self.frames.is_some()
    }

    // ---- link ---------------------------------------------------------------------------

    /// Long-lived server mode: an unset `[tap] reuse_pointer_ms` becomes 3000 (consecutive actions
    /// skip re-locating the pointer). An explicit config value, including 0, is kept.
    pub fn use_server_defaults(&mut self) {
        self.motion.tuning = self.cfg.tap.tuning_for_server();
    }

    pub fn status(&mut self) -> Result<Status> {
        let s = self.client.status()?;
        self.route_verified_at = s.has_route().then(Instant::now);
        Ok(s)
    }

    pub fn version(&mut self) -> Result<String> {
        Ok(self.client.version()?)
    }

    /// Send a raw protocol line (debugging). The pointer estimate is dropped afterwards.
    ///
    /// Diagnostic and pointer-motion lines (`status`, `move`, `home`, `pace`, `release`, …) pass
    /// straight through. Everything else (button/keyboard commands and any unknown firmware
    /// command) needs a gate decision first and is refused outright while a skill gate is armed or
    /// the emergency hold is set.
    pub fn raw(&mut self, line: &str) -> Result<String> {
        if !matches!(gate::classify_line(line), gate::LineClass::Diagnostic | gate::LineClass::Release) {
            self.foreground_gate("raw")?;
            self.guard(gate::GateAction::Raw { line: line.to_string() }, gate::Phase::Final, None)?;
        }
        let r = self.send(line);
        self.permit = None;
        self.motion.forget();
        Ok(r?)
    }

    /// Fail early with a clear message if no output route exists.
    fn require_route(&mut self) -> Result<()> {
        if self.desktop
            && self
                .route_verified_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return Ok(());
        }
        let s = self.client.status()?;
        if !s.has_route() {
            self.route_verified_at = None;
            bail!(
                "no output route to the iPhone (ble={} usb_out={}): pair/reconnect the board over Bluetooth first",
                s.get("ble").unwrap_or("?"),
                s.get("usb_out").unwrap_or("?")
            );
        }
        self.route_verified_at = Some(Instant::now());
        Ok(())
    }

    // ---- pointer ------------------------------------------------------------------------

    pub fn pointer_home(&mut self) -> Result<Point> {
        self.require_route()?;
        let mut io = ClientMouse(&mut self.client);
        self.motion.home(&mut io)
    }

    /// Frames come from a live stream (as opposed to files/replays used in tests).
    fn live_frames(&self) -> bool {
        self.cfg.vision.source.is_live()
    }

    /// Calibrate by itself (live frames + ring detector) when there is no calibration yet, when
    /// the frame size differs from the one calibrated with (rotation, another phone or mirroring
    /// size), or when the closed loop kept missing its gain model. Failures are only logged: the
    /// closed loop still works with the old gains.
    fn auto_calibrate(&mut self) {
        if !self.motion.fast || self.cfg.vision.detector.ring.is_none() {
            return;
        }
        let dims = self.frames.as_deref_mut().and_then(|s| s.latest().ok()).map(|f| f.image.dimensions());
        let stale = !self.motion.cfg.calibrated
            || self.motion.needs_recalibration
            || (dims.is_some() && self.motion.cfg.calib_frame.is_some() && self.motion.cfg.calib_frame != dims);
        if !stale {
            return;
        }
        log::warn!("auto-calibrating (first use, frame size changed or gain model off)");
        match self.calibrate_vision(&[2, 5, 10, 20, 40], 0) {
            Ok(_) => {
                self.motion.cfg.calib_frame = dims;
                let _ = config::save_motion(&self.config_dir, &self.motion.cfg);
            }
            Err(e) => {
                log::warn!("auto-calibration failed: {e:#}");
                self.motion.needs_recalibration = false; // do not retry on every move
                if !self.motion.cfg.calibrated {
                    self.motion.cfg.calib_frame = dims;
                }
            }
        }
    }

    fn closed_loop_enabled(&self) -> bool {
        self.cfg.tap.closed_loop && self.frames.is_some()
    }

    /// Move the pointer to (x, y) points without clicking.
    pub fn move_to(&mut self, x: f64, y: f64) -> Result<MoveReport> {
        self.foreground_gate("move")?;
        self.move_to_inner(x, y, None)
    }

    /// The anchor approach for a target in the band where the pointer is invisible, if enabled.
    pub(crate) fn edge_approach(&self, x: f64, y: f64) -> Option<Approach> {
        let t = &self.cfg.tap;
        if !t.edge_approach || !self.closed_loop_enabled() {
            return None;
        }
        let h = self.motion.cfg.screen.h;
        let top = t.edge_top_pt.clamp(0.0, h / 2.0);
        let bottom = t.edge_bottom_pt.clamp(h / 2.0, h);
        let gap = t.edge_anchor_gap_pt.max(0.0);
        let anchor_y = if y < top {
            top + gap
        } else if y > bottom {
            bottom - gap
        } else {
            return None;
        };
        Some(Approach { via: Some((x, anchor_y)), max_blind_pt: (anchor_y - y).abs() + 1.0, hit_radius_pt: t.edge_hit_radius_pt.max(0.0) })
    }

    fn move_to_inner(&mut self, x: f64, y: f64, via: Option<&Approach>) -> Result<MoveReport> {
        let auto = if via.is_none() { self.edge_approach(x, y) } else { None };
        let via = via.or(auto.as_ref());
        let target = Point::new(x, y);
        self.motion.check_on_screen(target)?;
        let t_route = Instant::now();
        self.require_route()?;
        let route_ms = iphone_mcp_motion::timing::ms(t_route.elapsed());
        let t_prepare = Instant::now();
        let estimate = if self.desktop && self.motion.cfg.calibrated && !self.closed_loop_enabled() {
            Some(self.estimate_start()?)
        } else { None };
        let closed = self.closed_loop_enabled() || matches!(estimate, Some(estimate::Start::Visual));
        if closed {
            self.wake_frames();
            if !self.desktop { self.auto_calibrate(); } // LumaPort calibration runs explicitly.
        }
        let prepare_ms = iphone_mcp_motion::timing::ms(t_prepare.elapsed());
        let mut io = ClientMouse(&mut self.client);
        if closed {
            let src = self.frames.as_deref_mut().expect("frames");
            let fresh = self.cfg.vision.source.is_live();
            let s = self.motion.cfg.screen;
            // Frame before the move: the difference to the next frame shows where the pointer went.
            let before = if src.session_bound() { Some(src.latest()?) } else { src.latest().ok() };
            if let Some(f) = &before {
                if ScreenMap::detect(&f.image, s.w, s.h).landscape() {
                    bail!("the iPhone is in landscape ({}×{} frame): pointer mapping only supports portrait. Rotate it back (or turn on the orientation lock) and retry", f.image.width(), f.image.height());
                }
            }
            let mut fb = VisionFeedback::new(
                src,
                &self.cfg.vision.detector,
                (s.w, s.h),
                Duration::from_millis(self.cfg.vision.settle_ms),
                fresh,
                before,
                self.cfg.vision.stability,
            );
            let moved = match via.and_then(|a| a.via.map(|v| (v, a.max_blind_pt))) {
                Some((v, max)) => self.motion.move_to_via(&mut io, &mut fb, Point::new(v.0, v.1), target, max),
                None => self.motion.move_to_closed(&mut io, &mut fb, target),
            };
            let mut rep = moved.map_err(|e| anyhow!("closed loop failed: {e}; not clicking"))?;
            rep.requires_motion_verification |= fb.evidence().requires_motion_verification;
            if rep.requires_motion_verification { self.motion.forget(); }
            rep.timing.route_ms = route_ms;
            rep.timing.prepare_ms = prepare_ms;
            if self.motion.take_dirty() {
                let _ = config::save_motion(&self.config_dir, &self.motion.cfg); // online gain adaptation
            }
            if rep.mode == "closed_loop_lost" {
                self.motion.forget();
                let why = fb.miss_reason().map(|r| format!(" [detector: {r}]")).unwrap_or_default();
                bail!(
                    "pointer_lost: closed loop: pointer not found in the mirrored frame after the last move (predicted {:.0},{:.0}){why}; not clicking. Check AssistiveTouch is on and the frame source is live, run `iphone-mcp calibrate`, or set [tap] closed_loop = false",
                    rep.predicted.x,
                    rep.predicted.y
                );
            }
            Ok(rep)
        } else {
            let mut rep = if let Some(start) = estimate {
                use estimate::{Estimate, Start};
                use iphone_mcp_motion::{MoveTiming, Stage, timing::ms};
                let mut timing = MoveTiming::new();
                let t_move = Instant::now();
                let (from, moves) = match start {
                    Start::Remembered(p, n) => { timing.reused_pointer = true; (p, n) }
                    Start::Seen(p) => (p, 0),
                    Start::Home => {
                        let home = self.motion.home(&mut io)?;
                        let mut stage = Stage::new("home");
                        stage.send_ms = ms(t_move.elapsed());
                        timing.push(stage);
                        (home, 0)
                    }
                    Start::Visual => unreachable!("handled by the visual loop"),
                };
                let t_send = Instant::now();
                let predicted = self.motion.estimate_from(&mut io, from, target)?;
                self.estimate = Some(Estimate { from, to: predicted, ack: SystemTime::now(),
                    moves: moves.saturating_add(u8::from(predicted != from)) });
                let mut stage = Stage::new("move");
                stage.send_ms = ms(t_send.elapsed());
                timing.push(stage);
                timing.finish(t_move.elapsed());
                MoveReport { target, predicted, mode: "open_loop", observed: None, error_pt: None,
                    requires_motion_verification: false, corrections: 0, timing }
            } else {
                self.motion.move_to(&mut io, target)?
            };
            rep.timing.route_ms = route_ms;
            rep.timing.prepare_ms = prepare_ms;
            Ok(rep)
        }
    }

    /// Tap `(x, y)` approaching through a visible anchor: closed loop to `approach.via`, then a short
    /// open-loop nudge to the target. Refuses when the nudge's estimated error exceeds
    /// `approach.hit_radius_pt` (the target is smaller than the dead-reckoning allows).
    pub fn tap_via(&mut self, x: f64, y: f64, approach: &Approach) -> Result<TapReport> {
        self.foreground_gate("tap")?;
        self.guard(gate::GateAction::Tap { x, y, hit_radius: 0.0 }, gate::Phase::Pre, None)?;
        let hold = self.cfg.tap.hold_ms;
        self.press_at_with(x, y, hold, "tap", Some(approach))
    }

    pub fn tap(&mut self, x: f64, y: f64) -> Result<TapReport> {
        self.tap_with(x, y, TapOptions::default())
    }

    /// Tap at an optionally sampled target and optionally move the cursor afterward.
    pub fn tap_with(&mut self, x: f64, y: f64, options: TapOptions) -> Result<TapReport> {
        self.foreground_gate("tap")?;
        let radius = options.hit_radius.unwrap_or(0.0);
        if !radius.is_finite() || radius < 0.0 {
            bail!("hit radius must be finite and non-negative");
        }
        if let Some(park) = options.park {
            self.motion.check_on_screen(park)?;
        }
        let mut target = Point::new(x, y);
        if radius > 0.0 {
            self.motion.check_on_screen(target)?;
            let screen = self.motion.cfg.screen;
            if let Some(human) = self.motion.human.as_mut().filter(|h| h.active()) {
                let sampled = human.sample_tap_target(x, y, radius);
                target = Point::new(sampled.x.clamp(0.0, screen.w), sampled.y.clamp(0.0, screen.h));
            }
        }
        let Point { x, y } = target;
        // An edge target is approached blind: before moving, treat it as big as the error we accept there.
        let pre_radius = self.edge_approach(x, y).map_or(0.0, |a| a.hit_radius_pt);
        self.guard(gate::GateAction::Tap { x, y, hit_radius: pre_radius }, gate::Phase::Pre, None)?;
        let hold = self.cfg.tap.hold_ms;
        // A human tap is not exactly the same length every time (long presses keep their value).
        let hold = self.motion.human.as_mut().filter(|h| h.active()).map_or(hold, |h| h.hold_ms(hold));
        self.press_at_with_park(x, y, hold, "tap", None, options.park)
    }

    /// `tap`, then wait up to `timeout_ms` for the screen to change (the pointer ring does not count),
    /// judged against a baseline taken just before the tap. The verdict is in `TapReport::confirm`;
    /// `changed == false` means the tap had no visible effect (or the target does nothing).
    pub fn tap_confirm(&mut self, x: f64, y: f64, timeout_ms: u64) -> Result<TapReport> {
        if self.frames.is_none() {
            bail!(NO_FRAMES);
        }
        self.screenshot(Some(96), None)?; // baseline for wait_change
        let mut r = self.tap(x, y)?;
        let o = stream::WaitChangeOpts { timeout_ms, ..Default::default() };
        r.confirm = Some(self.wait_change(&o)?);
        Ok(r)
    }

    pub fn long_press(&mut self, x: f64, y: f64, ms: u64) -> Result<TapReport> {
        self.foreground_gate("long_press")?;
        self.guard(gate::GateAction::LongPress { x, y, hold_ms: ms }, gate::Phase::Pre, None)?;
        // The desktop validates against the firmware's 1..=2000 ms range.
        let hold = if self.desktop { ms.clamp(1, 2_000) } else { ms.clamp(100, 10_000) };
        self.press_at(x, y, hold, "long_press")
    }

    /// All pointer press paths share this final weak-candidate identity gate, independent of
    /// which fast/local/home/blind positioning path produced the report.
    fn verify_weak_pointer_before_press(&mut self, report: &mut MoveReport) -> Result<Option<(u64, u64, SystemTime)>> {
        if !report.requires_motion_verification { return Ok(None); }
        let src = self.frames.as_deref_mut().ok_or_else(|| anyhow!("weak pointer requires live frames; not pressing"))?;
        let s = self.motion.cfg.screen;
        let mut fb = VisionFeedback::new(src, &self.cfg.vision.detector, (s.w, s.h),
            Duration::from_millis(self.cfg.vision.settle_ms), self.cfg.vision.source.is_live(), None, self.cfg.vision.stability);
        let at = self.motion.verify_pointer_identity(&mut ClientMouse(&mut self.client), &mut fb, report.target)?;
        report.observed = Some(at);
        report.predicted = at;
        report.error_pt = Some(at.dist(&report.target));
        // Keep the provenance in the report even after the one-shot gate succeeded.
        let (frame, epoch) = fb.verification_frame.as_ref().ok_or_else(|| anyhow!("missing completed motion proof"))?;
        Ok(Some((*epoch, frame.seq, frame.captured)))
    }

    fn recheck_pointer_proof(&mut self, report: &MoveReport, proof: Option<(u64, u64, SystemTime)>) -> Result<()> {
        let Some((epoch, seq, captured)) = proof else { return Ok(()); };
        let result = (|| {
            let src = self.frames.as_deref_mut().ok_or_else(|| anyhow!("weak pointer frame source disappeared"))?;
            let (frame, generation) = src.latest_with_generation()?;
            if generation != Some(epoch) || frame.seq < seq || frame.captured < captured || frame.age() > Duration::from_millis(600) {
                bail!("weak pointer proof expired or stream changed before press");
            }
            let s = self.motion.cfg.screen;
            let map = ScreenMap::detect(&frame.image, s.w, s.h);
            let ring = self.cfg.vision.detector.ring.as_ref().ok_or_else(|| anyhow!("weak pointer ring detector disappeared"))?;
            let hits = ring.find_all(&frame.image, &map, &[]);
            let [hit] = hits.as_slice() else { bail!("weak pointer no longer unique before press"); };
            let (x, y) = map.px_to_pt(hit.x_px, hit.y_px);
            if map.landscape() || Point::new(x, y).dist(&report.target) > self.motion.cfg.eps_pt.min(3.0) {
                bail!("weak pointer moved after identity verification");
            }
            if let Some(observer) = src.observer() {
                let current = observer.snapshot();
                if !current.connected || current.epoch != epoch { bail!("weak pointer connection changed before press"); }
            }
            Ok(())
        })();
        if result.is_err() { self.permit = None; self.motion.forget(); }
        result
    }

    fn press_at(&mut self, x: f64, y: f64, hold_ms: u64, kind: &'static str) -> Result<TapReport> {
        self.press_at_with(x, y, hold_ms, kind, None)
    }

    fn press_at_with(&mut self, x: f64, y: f64, hold_ms: u64, kind: &'static str, approach: Option<&Approach>) -> Result<TapReport> {
        self.press_at_with_park(x, y, hold_ms, kind, approach, None)
    }

    fn press_at_with_park(&mut self, x: f64, y: f64, hold_ms: u64, kind: &'static str, approach: Option<&Approach>, park: Option<Point>) -> Result<TapReport> {
        let t_all = Instant::now();
        let auto = if approach.is_none() { self.edge_approach(x, y) } else { None };
        let approach = approach.or(auto.as_ref());
        let motion = self.move_to_inner(x, y, approach)?;
        self.click_positioned(motion, hold_ms, kind, approach, park, t_all)
    }

    // The desktop can start positioning on mouse-down and commit a tap on
    // mouse-up. Reuse exactly the same convergence, identity and permit checks.
    fn click_positioned(&mut self, mut motion: MoveReport, hold_ms: u64, kind: &'static str,
        approach: Option<&Approach>, park: Option<Point>, t_all: Instant) -> Result<TapReport> {
        let Point { x, y } = motion.target;
        let blind_bound_pt = if motion.mode == "blind_nudge" { self.motion.last_blind_bound() } else { None };
        if motion.mode == "blind_nudge" {
            let bound = self.motion.last_blind_bound().unwrap_or(f64::INFINITY);
            let radius = approach.map_or(0.0, |a| a.hit_radius_pt);
            if bound > radius {
                bail!("blind_nudge_unsafe: the open-loop nudge to ({x:.0},{y:.0}) is only accurate to ±{bound:.1} pt but the target's hit radius is {radius:.1} pt; not clicking");
            }
        }
        if let Some(e) = motion.error_pt.filter(|e| *e > MAX_CLICK_ERROR_PT) {
            bail!(
                "closed loop did not converge: the pointer is {e:.0} pt from the target ({x:.0},{y:.0}) after {} corrections; not clicking. Run `iphone-mcp calibrate vision` or check AssistiveTouch",
                motion.corrections
            );
        }
        let humanized = self.motion.human.as_ref().is_some_and(|h| h.active());
        let pre_click = self.cfg.tap.pre_click_ms;
        let pre_click = self.motion.human.as_mut().filter(|h| h.active()).map_or(pre_click, |h| h.pre_click_ms(pre_click));
        let t_pre = Instant::now();
        if pre_click > 0 {
            std::thread::sleep(Duration::from_millis(pre_click));
        }
        let pre_click_ms = iphone_mcp_motion::timing::ms(t_pre.elapsed());
        // Last-moment check with what was actually observed (the page may have changed and the
        // pointer may not be where we aimed). A blind nudge has no observation: the gate gets the
        // nudge's error bound as the target's uncertainty instead.
        let gate_action = if kind == "long_press" {
            gate::GateAction::LongPress { x, y, hold_ms }
        } else {
            let hit_radius = if motion.mode == "blind_nudge" { self.motion.last_blind_bound().unwrap_or(0.0) } else { 0.0 };
            gate::GateAction::Tap { x, y, hit_radius }
        };
        // A blind approach has no observation: the gate gets the prediction and its error radius, and
        // refuses on any overlap with a forbidden zone (the target disc and the pointer disc both grow).
        let pointer_proof = self.verify_weak_pointer_before_press(&mut motion)?;
        self.gate_pointer_err = blind_bound_pt;
        let verdict = self.guard(gate_action, gate::Phase::Final, motion.observed.or(Some(motion.predicted)));
        self.gate_pointer_err = None;
        verdict?;
        self.recheck_pointer_proof(&motion, pointer_proof)?;
        let t_click = Instant::now();
        self.send(&format!("click left {hold_ms}"))?;
        let click_ms = iphone_mcp_motion::timing::ms(t_click.elapsed());
        let (parked_at, park_ms) = if let Some(park) = park {
            let t_park = Instant::now();
            // Let the button-up BLE report clear its connection event before parking moves begin.
            std::thread::sleep(Duration::from_millis(POST_CLICK_PARK_SETTLE_MS));
            let from = motion.observed.unwrap_or(motion.predicted);
            let at = self.motion.park_from(&mut ClientMouse(&mut self.client), from, park)
                .context("tap clicked, but cursor parking failed")?;
            (Some(at), iphone_mcp_motion::timing::ms(t_park.elapsed()))
        } else {
            (None, 0.0)
        };
        let action = ActionTiming { kind, humanized, pre_click_ms, click_ms, park_ms, total_ms: iphone_mcp_motion::timing::ms(t_all.elapsed()), ..ActionTiming::default() };
        Ok(TapReport { motion, blind_bound_pt, confirm: None, parked_at, hold_ms, action })
    }

    /// Press, follow an eased timed drag, then release. Firmware pacing and link round trips
    /// can extend the requested duration; the report records scheduled and measured time.
    /// `duration_ms` is capped at 5,000 ms.
    pub fn swipe(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, duration_ms: u64) -> Result<SwipeReport> {
        let to = Point::new(x2, y2);
        self.motion.check_on_screen(to)?;
        if x1 == x2 && y1 == y2 { bail!("swipe start and end must differ"); }
        self.foreground_gate("swipe")?;
        let swipe = gate::GateAction::Swipe { x1, y1, x2, y2, duration_ms };
        self.guard(swipe.clone(), gate::Phase::Pre, None)?;
        let duration_ms = duration_ms.min(5_000);
        let t_all = Instant::now();
        let mut start = self.move_to(x1, y1)?;
        if let Some(e) = start.error_pt.filter(|e| *e > MAX_CLICK_ERROR_PT) {
            bail!("closed loop did not converge: the pointer is {e:.0} pt from the swipe start; not pressing");
        }
        let t_status = Instant::now();
        let status = self.client.status()?;
        let status_ms = iphone_mcp_motion::timing::ms(t_status.elapsed());
        if !status.has_route() {
            bail!("no output route to the iPhone before swipe");
        }
        // Match the firmware's effective pacing without changing it or the calibrated step.
        let report_ms = status.number("interval_ms")
            .or_else(|| self.motion.cfg.interval_ms.map(f64::from))
            .or_else(|| match status.route() {
                "ble" => status.ble_interval_ms().map(|v| v.ceil().clamp(8.0, 50.0)),
                "usb" => Some(8.0),
                _ => None,
            })
            .filter(|v| v.is_finite() && *v >= 1.0)
            .map(|v| v.ceil() as u64)
            .unwrap_or(self.motion.report_ms.max(32));
        let pointer_proof = self.verify_weak_pointer_before_press(&mut start)?;
        if self.motion.drag_counts(to)? == 0 {
            bail!("swipe displacement is below motion resolution; not pressing");
        }
        self.gate_pointer_err = if start.mode == "blind_nudge" { self.motion.last_blind_bound() } else { None };
        let verdict = self.guard(swipe, gate::Phase::Final, start.observed.or(Some(start.predicted)));
        self.gate_pointer_err = None;
        verdict?;
        let t0 = Instant::now();
        self.recheck_pointer_proof(&start, pointer_proof)?;
        let t_press = Instant::now();
        if let Err(e) = self.send("press left") {
            // A lost reply does not prove the press failed on the device.
            let rel = self.send("release left");
            self.motion.forget();
            return match rel {
                Ok(_) => Err(e.into()),
                Err(release) => Err(failed_with_release("press", &e, release)),
            };
        }
        let press_ms = iphone_mcp_motion::timing::ms(t_press.elapsed());
        let t_drag = Instant::now();
        let res = (|| -> Result<u64> {
            let mut io = ClientMouse(&mut self.client);
            self.motion.drag_timed(&mut io, to, Duration::from_millis(duration_ms), report_ms)
        })();
        let drag_ms = iphone_mcp_motion::timing::ms(t_drag.elapsed());
        // Always lift the finger, even if the drag failed half-way.
        let t_release = Instant::now();
        let rel = self.send("release left");
        let release_ms = iphone_mcp_motion::timing::ms(t_release.elapsed());
        if res.is_err() || rel.is_err() { self.motion.forget(); }
        let scheduled_ms = match (res, rel) {
            (Err(drag), Err(release)) => return Err(failed_with_release("drag", &drag, release)),
            (Err(drag), _) => return Err(drag),
            (Ok(_), Err(release)) => return Err(release),
            (Ok(scheduled), Ok(_)) => scheduled,
        };
        Ok(SwipeReport {
            motion: MoveReport { target: to, predicted: self.motion.position().unwrap_or(to), observed: None, error_pt: None, mode: "drag_open_loop", ..start },
            requested_ms: duration_ms,
            scheduled_ms,
            actual_ms: t0.elapsed().as_millis() as u64,
            action: ActionTiming {
                kind: "swipe",
                humanized: self.motion.human.as_ref().is_some_and(|h| h.active()),
                status_ms,
                press_ms,
                drag_ms,
                release_ms,
                total_ms: iphone_mcp_motion::timing::ms(t_all.elapsed()),
                ..ActionTiming::default()
            },
        })
    }

    pub fn scroll(&mut self, dy: i32, dx: i32) -> Result<()> {
        let (dy, dx) = (dy.clamp(-100, 100), dx.clamp(-100, 100));
        self.foreground_gate("scroll")?;
        self.guard(gate::GateAction::Scroll { dy, dx }, gate::Phase::Final, None)?;
        self.require_route()?;
        self.send(&format!("scroll {dy} {dx}"))?;
        self.permit = None;
        Ok(())
    }

    // ---- keyboard -----------------------------------------------------------------------

    /// Type ASCII text (`\n` = Return, `\t` = Tab). See [`text`] for the input-method caveat.
    pub fn type_text(&mut self, s: &str) -> Result<TypeReport> {
        self.type_with_progress(s, |_| {})
    }

    /// LumaPort: report only the original byte offset acknowledged by the
    /// board. Never hand the content of a typed command to diagnostics.
    pub fn type_with_progress(&mut self, s: &str, confirmed: impl FnMut(usize)) -> Result<TypeReport> {
        text::validate(s)?;
        self.foreground_gate("type")?;
        self.guard(gate::GateAction::TypeText { text: s.to_string() }, gate::Phase::Final, None)?;
        let r = self.type_text_inner(s, confirmed);
        self.permit = None;
        r
    }

    fn type_text_inner(&mut self, s: &str, mut confirmed: impl FnMut(usize)) -> Result<TypeReport> {
        self.require_route()?;
        let before = self.cfg.typing.before_type.clone();
        for combo in &before {
            self.send(&format!("key {combo}"))?;
            std::thread::sleep(Duration::from_millis(150));
        }
        let t0 = Instant::now();
        if self.motion.human.as_ref().is_some_and(|h| h.active()) {
            // Never type faster than the firmware's own key gap, which would drop keys.
            let fw_gap = self.client.status().ok().and_then(|st| st.number("kpace")).map_or(0, |v| v.ceil() as u64);
            let units = self.motion.human.as_mut().expect("checked").plan_typing(s, fw_gap);
            let min_gap = units.iter().skip(1).map(|u| u.interval_ms).min().unwrap_or(0);
            let mut prev: Option<Instant> = None;
            let mut offset = 0;
            for u in &units {
                if let Some(p) = prev {
                    let due = p + Duration::from_millis(u.interval_ms);
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                }
                prev = Some(Instant::now());
                self.send(&format!("type {}", iphone_mcp_link::client::escape_type_text(&u.text)))?;
                offset += u.text.len();
                confirmed(offset);
            }
            return Ok(TypeReport {
                chars: s.chars().count(),
                commands: units.len() + before.len(),
                humanized: true,
                min_gap_ms: min_gap,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                note: text::IME_NOTE,
            });
        }
        let chunks = text::chunks_with_offsets(s, if self.desktop { 8 } else { 400 }); // Bound already-submitted typing after a pause.
        for (c, offset) in &chunks {
            self.send(&format!("type {c}"))?;
            confirmed(*offset);
        }
        Ok(TypeReport { chars: s.chars().count(), commands: chunks.len() + before.len(), humanized: false, min_gap_ms: 0, elapsed_ms: t0.elapsed().as_millis() as u64, note: text::IME_NOTE })
    }

    pub fn key(&mut self, combo: &str) -> Result<()> {
        if combo.trim().is_empty() || combo.contains(char::is_whitespace) {
            bail!("key combo must be one token like `cmd+space` or `enter`");
        }
        self.foreground_gate("key")?;
        self.focus_gate(combo)?;
        self.guard(gate::GateAction::Key { combo: combo.to_string() }, gate::Phase::Final, None)?;
        self.require_route()?;
        self.send(&format!("key {combo}"))?;
        self.permit = None;
        Ok(())
    }

    /// Go to the Home Screen (HID consumer "AC Home").
    pub fn home_screen(&mut self) -> Result<()> {
        self.foreground_gate("home_screen")?;
        self.guard(gate::GateAction::HomeScreen, gate::Phase::Final, None)?;
        self.require_route()?;
        self.send("consumer home")?;
        self.permit = None;
        Ok(())
    }

    // ---- screen -------------------------------------------------------------------------

    pub fn frame(&mut self) -> Result<Frame> {
        self.wake_frames();
        let src = self.frames.as_deref_mut().ok_or_else(|| anyhow!(NO_FRAMES))?;
        src.latest()
    }

    /// iOS only sends mirror frames when the picture changes, so a stream that was opened on a
    /// static screen has no frame yet. Wiggle the pointer by a few counts (never clicks) to make
    /// it send one; does nothing when a frame is already there or the board is not reachable.
    pub(crate) fn wake_frames(&mut self) {
        let Some(src) = self.frames.as_deref_mut() else { return };
        if !self.cfg.vision.source.is_live() || src.latest().is_ok() {
            return;
        }
        if self.require_route().is_err() {
            return;
        }
        for dx in [6, -6] {
            let _ = self.send(&format!("move {dx} 0"));
            std::thread::sleep(Duration::from_millis(120));
        }
        self.motion.forget();
        let deadline = Instant::now() + Duration::from_millis(1500);
        let src = self.frames.as_deref_mut().expect("frames");
        while src.latest().is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn screenshot(&mut self, max_side: Option<u32>, jpeg_quality: Option<u8>) -> Result<Screenshot> {
        self.wake_frames();
        let (f, generation) = self.frames.as_deref_mut().ok_or_else(|| anyhow!(NO_FRAMES))?.latest_with_generation()?;
        self.last_shot_generation = generation;
        self.last_shot = Some(f.clone());
        let (bytes, mime) = iphone_mcp_vision::encode_image(&f.image, max_side, jpeg_quality)?;
        let img = image_dims(&bytes).unwrap_or(f.image.dimensions());
        Ok(Screenshot {
            bytes,
            mime,
            width: img.0,
            height: img.1,
            frame_width: f.image.width(),
            frame_height: f.image.height(),
            age_ms: f.age().as_millis() as u64,
            captured_unix_ms: f.captured.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis(),
        })
    }

    /// Works without a device or frames; reports what is missing instead of failing.
    pub fn screen_info(&mut self) -> ScreenInfo {
        let s = self.motion.cfg.screen;
        let st = self.client.status().ok();
        let (frame, frame_error) = match self.frames.as_deref_mut() {
            None => (None, Some(NO_FRAMES.to_string())),
            Some(src) => match src.latest() {
                Ok(f) => {
                    let m = ScreenMap::detect(&f.image, s.w, s.h);
                    (
                        Some(FrameInfo {
                            width: f.image.width(),
                            height: f.image.height(),
                            age_ms: f.age().as_millis() as u64,
                            px_per_pt: m.px_per_pt(),
                            landscape: m.landscape(),
                            content: m.content,
                        }),
                        None,
                    )
                }
                Err(e) => (None, Some(format!("{e:#}"))),
            },
        };
        let step = self.motion.cfg.step as f64;
        ScreenInfo {
            screen_pt: (s.w, s.h),
            orientation: match &frame {
                Some(f) if f.landscape => "landscape (unsupported for pointer moves)",
                Some(_) => "portrait",
                None => "portrait (assumed)",
            },
            link: self.client.endpoint(),
            route: st.as_ref().map(|s| s.route().to_string()),
            ble: st.as_ref().and_then(|s| s.get("ble").map(String::from)),
            ble_interval_ms: st.as_ref().and_then(|s| s.ble_interval_ms()),
            calibrated: self.motion.cfg.calibrated,
            gain_at_step: (self.motion.cfg.gain_x.gain(step), self.motion.cfg.gain_y.gain(step)),
            step: self.motion.cfg.step,
            frame_source: self.frames.as_ref().map(|f| f.describe()),
            frame,
            frame_error,
            stream: self.frames.as_ref().and_then(|f| f.stats()),
            closed_loop: self.closed_loop_enabled(),
            pointer_estimate: self.motion.position(),
        }
    }

    // ---- calibration --------------------------------------------------------------------

    /// Manual calibration: user observed the pointer at `observed` after `move_to(commanded)`.
    pub fn calibrate_manual(&mut self, commanded: Point, observed: Point) -> Result<((f64, f64), PathBuf)> {
        let f = self.motion_mut().fit_manual(commanded, observed)?;
        let p = config::save_motion(&self.config_dir, &self.motion.cfg)?;
        Ok((f, p))
    }

    /// Vision calibration (needs frames): measures gain per report magnitude on both axes.
    pub fn calibrate_vision(&mut self, magnitudes: &[u8], counts: i32) -> Result<(Vec<iphone_mcp_motion::CalibSample>, PathBuf)> {
        if self.frames.is_none() {
            bail!(NO_FRAMES);
        }
        self.require_route()?;
        self.wake_frames();
        let s = self.motion.cfg.screen;
        let src = self.frames.as_deref_mut().expect("frames");
        let before = src.latest().ok();
        let before_dims = before.as_ref().map(|f| f.image.dimensions());
        let mut fb = VisionFeedback::new(
            src,
            &self.cfg.vision.detector,
            (s.w, s.h),
            Duration::from_millis(self.cfg.vision.settle_ms),
            self.cfg.vision.source.is_live(),
            before,
            self.cfg.vision.stability,
        );
        let mut io = ClientMouse(&mut self.client);
        self.motion.bootstrap = self.cfg.vision.source.is_live() && self.cfg.vision.detector.ring.is_some();
        let samples = self.motion.calibrate(&mut io, &mut fb, magnitudes, counts)?;
        self.motion.cfg.calib_frame = before_dims;
        let p = config::save_motion(&self.config_dir, &self.motion.cfg)?;
        Ok((samples, p))
    }

    fn motion_mut(&mut self) -> &mut Motion {
        &mut self.motion
    }

    pub fn save_motion(&self) -> Result<PathBuf> {
        config::save_motion(&self.config_dir, &self.motion.cfg)
    }
}

fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let r = image_reader(bytes)?;
    Some(r)
}

fn image_reader(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG IHDR at fixed offset; JPEG: not needed (we know the encoded size equals the resized image).
    if bytes.len() > 24 && &bytes[1..4] == b"PNG" {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((w, h));
    }
    None
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_stream;
#[cfg(test)]
mod tests_gate;
#[cfg(test)]
mod tests_foreground;
