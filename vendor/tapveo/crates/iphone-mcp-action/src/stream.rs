// Modified by LumaPort: share frame pixels.
//! P1: how much to trust the mirrored picture.
//!
//! iOS sends an AirPlay frame only when the screen changes, so "the newest frame is 40 s old" is
//! ambiguous: either the screen has been static, or the mirror session silently died while the
//! TCP socket to UxPlay stays open (`static_ok` keeps serving the old picture). The two are told
//! apart by a **pointer-nudge probe**: wiggle the pointer a few counts; a live session answers
//! with a new frame within about a second, a dead one does not.
//!
//! * [`classify`]: the state machine (pure, unit-tested).
//! * [`Actions::stream_status`] / [`Actions::screenshot_opts`]: report/guard with an optional probe.
//! * [`Actions::wait_change`]: block until the screen differs from what the agent last saw.

use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Result};
use iphone_mcp_vision::diff::{frame_change, ChangeOpts};
use iphone_mcp_vision::{image, Frame, ScreenMap, StreamStats};
use serde::Serialize;

use crate::{Actions, Screenshot, NO_FRAMES};

/// A frame younger than this is "live" (no probe needed).
pub const LIVE_MAX_AGE_MS: u64 = 3000;
/// How long the probe waits for a new frame after the nudge.
pub const PROBE_TIMEOUT_MS: u64 = 1500;
/// How long a cold `stream_status` waits for the connection and the first frame.
pub const SETTLE_CONNECT_MS: u64 = 1500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamState {
    /// No frame source configured.
    NoSource,
    /// File/dir/replay source: no liveness notion.
    Offline,
    /// The stream connection is down (UxPlay not running / not mirroring).
    Disconnected,
    /// Connected but no frame has ever arrived.
    NoFrameYet,
    /// A frame arrived within [`LIVE_MAX_AGE_MS`].
    Live,
    /// Old frame, not probed yet: either a static screen or a dead session.
    Idle,
    /// Old frame, but the probe got a new frame: the mirror is alive and the screen is static.
    Static,
    /// Old frame and the probe got nothing: the mirror session is most likely dead.
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ProbeOutcome {
    pub responded: bool,
    pub waited_ms: f64,
}

#[derive(Debug, Clone)]
pub struct StreamInputs {
    pub has_source: bool,
    pub live_source: bool,
    pub connected: Option<bool>,
    pub frames_total: u64,
    pub last_frame_age_ms: Option<u64>,
    pub probe: Option<ProbeOutcome>,
}

pub fn classify(i: &StreamInputs) -> StreamState {
    if !i.has_source {
        return StreamState::NoSource;
    }
    if !i.live_source {
        return StreamState::Offline;
    }
    if i.connected == Some(false) {
        return StreamState::Disconnected;
    }
    if i.frames_total == 0 && i.last_frame_age_ms.is_none() {
        return StreamState::NoFrameYet;
    }
    // The one frame a fresh connection gets is tcpserversink's replay of the *newest* frame, which
    // may be minutes old on a static screen (measured: a cold `stream-status` saw age 12 ms and
    // `live` while the real last change was long ago). Its age says nothing about the session, so a
    // lone first frame is never taken as proof of life; only the probe can decide.
    if i.frames_total > 1 && i.last_frame_age_ms.is_some_and(|a| a <= LIVE_MAX_AGE_MS) {
        return StreamState::Live;
    }
    match i.probe {
        Some(p) if p.responded => StreamState::Static,
        Some(_) => StreamState::Stalled,
        None => StreamState::Idle,
    }
}

pub fn advice(s: StreamState) -> &'static str {
    match s {
        StreamState::NoSource => "no frame source configured ([vision] source in config.toml)",
        StreamState::Offline => "offline frame source (file/dir/replay): no liveness check possible",
        StreamState::Disconnected => "the frame stream is not connected: start UxPlay (scripts/uxplay-live.sh) and begin Screen Mirroring on the iPhone",
        StreamState::NoFrameYet => "connected but no frame yet: start Screen Mirroring on the iPhone, or nudge the pointer",
        StreamState::Live => "ok",
        StreamState::Idle => "newest frame is old; call with probe=true to tell a static screen from a dead mirror",
        StreamState::Static => "ok: the mirror is alive, the screen has just not changed",
        StreamState::Stalled => "the mirror session looks dead (no new frame after a pointer nudge): stop and re-start Screen Mirroring on the iPhone (Control Center → Screen Mirroring → the UxPlay entry); pictures from before are stale",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamStatus {
    pub state: StreamState,
    pub advice: &'static str,
    pub source: Option<String>,
    pub last_frame_age_ms: Option<u64>,
    pub stats: Option<StreamStats>,
    pub probe: Option<ProbeOutcome>,
}

#[derive(Debug, Clone)]
pub struct ScreenshotOpts {
    pub max_side: Option<u32>,
    pub jpeg_quality: Option<u8>,
    /// Refuse a picture that may be stale: an old frame is probed with a pointer nudge and the call
    /// fails with the reason when the mirror is dead. `false` = whatever the newest frame is.
    pub fresh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    /// The frame returned by the last `screenshot` (what the agent last saw); `Now` if none.
    LastScreenshot,
    Now,
}

#[derive(Debug, Clone)]
pub struct WaitChangeOpts {
    pub timeout_ms: u64,
    /// After a change, require visually stable subsequent frames spanning this long.
    pub settle_ms: u64,
    /// Fraction of compared 16-px blocks that must differ.
    pub min_frac: f64,
    /// Only compare this rectangle, in points.
    pub region_pt: Option<[f64; 4]>,
    pub baseline: Baseline,
}

impl Default for WaitChangeOpts {
    fn default() -> Self {
        Self { timeout_ms: 3000, settle_ms: 300, min_frac: 0.004, region_pt: None, baseline: Baseline::LastScreenshot }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WaitChangeReport {
    pub changed: bool,
    /// Subsequent frames confirmed no visual change for `settle_ms`; silence is not proof.
    pub settled: bool,
    pub waited_ms: f64,
    pub frames_seen: u32,
    pub changed_frac: f64,
    pub bbox_pt: Option<[f64; 4]>,
    pub baseline: &'static str,
    /// When nothing changed: the stream state, to tell "page did not react" from "mirror dead".
    pub state: Option<StreamState>,
    pub hint: Option<&'static str>,
}

/// Identity refers to host receipt, never to a phone capture timestamp.
#[derive(Debug, Clone, Serialize)]
pub struct ObservationFrame {
    pub seq: u64,
    pub host_received_unix_ms: u128,
    pub source_generation: Option<u64>,
}

impl ObservationFrame {
    fn new(f: &Frame, generation: Option<u64>) -> Self {
        Self { seq: f.seq, host_received_unix_ms: f.captured.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis(), source_generation: generation }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ObserveChangeReport {
    pub ready: bool,
    pub reason: &'static str,
    pub report: WaitChangeReport,
    pub baseline_frame: ObservationFrame,
    pub frame: Option<ObservationFrame>,
    pub screenshot: Option<Screenshot>,
}

impl Actions {
    fn stream_inputs(&mut self, probe: Option<ProbeOutcome>) -> (StreamInputs, Option<StreamStats>, Option<String>) {
        let live = self.cfg.vision.source.is_live();
        let Some(src) = self.frames.as_deref_mut() else {
            return (StreamInputs { has_source: false, live_source: live, connected: None, frames_total: 0, last_frame_age_ms: None, probe }, None, None);
        };
        let desc = src.describe();
        let stats = src.stats();
        let latest_age = src.latest().ok().map(|f| f.age().as_millis() as u64);
        let age = stats.as_ref().and_then(|s| s.last_frame_age_ms).or(latest_age);
        let frames_total = stats.as_ref().map(|s| s.frames_total).unwrap_or(u64::from(latest_age.is_some()));
        let inputs = StreamInputs { has_source: true, live_source: live, connected: stats.as_ref().map(|s| s.connected), frames_total, last_frame_age_ms: age, probe };
        (inputs, stats, Some(desc))
    }

    /// Bounded, button-free probe: try ±6 counts first, then at most one ±20-count
    /// nudge if the first half of the budget produces no fresh frame. Both stages share
    /// `timeout_ms`, including their holds. Invalidate position even though moves net to zero.
    pub fn probe_stream(&mut self, timeout_ms: u64) -> Result<ProbeOutcome> {
        if self.frames.is_none() {
            bail!(NO_FRAMES);
        }
        self.require_route()?;
        let base_seq = self.frames.as_deref_mut().and_then(|s| s.latest().ok()).map(|f| f.seq);
        let started = SystemTime::now();
        let t0 = Instant::now();
        let budget = Duration::from_millis(timeout_ms);
        let deadline = t0 + budget;
        for (counts, hold_ms, stage_deadline) in [
            (6, 40, t0 + budget / 2),
            (20, 110, deadline),
        ] {
            let hold = Duration::from_millis(hold_ms);
            // Do not start a pair that cannot fit; every started pair gets its return move.
            if stage_deadline.saturating_duration_since(Instant::now()) >= hold * 2 {
                self.motion.forget();
                for dx in [counts, -counts] {
                    let _ = self.client.command(&format!("move {dx} 0"));
                    std::thread::sleep(hold.min(deadline.saturating_duration_since(Instant::now())));
                }
            }
            loop {
                let fresh = self.frames.as_deref_mut().and_then(|s| s.latest().ok())
                    .is_some_and(|f| base_seq.is_none_or(|seq| f.seq > seq)
                        && f.captured >= started && f.age() <= Duration::from_millis(LIVE_MAX_AGE_MS));
                if fresh && Instant::now() <= deadline {
                    return Ok(ProbeOutcome { responded: true, waited_ms: t0.elapsed().as_secs_f64() * 1000.0 });
                }
                let remaining = stage_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30).min(remaining));
            }
        }
        Ok(ProbeOutcome { responded: false, waited_ms: t0.elapsed().as_secs_f64() * 1000.0 })
    }

    /// A freshly started process (one-shot CLI, first MCP call) has not connected to the stream yet,
    /// so `connected=false` / `frames_total=0` would be reported as `disconnected` (measured on
    /// hardware: every cold `stream-status` said so while the mirror was fine, and the probe never
    /// ran). Wait briefly for the connection and the first frame before judging.
    pub(crate) fn settle_stream_for_gate(&mut self) {
        self.settle_stream(Duration::from_millis(SETTLE_CONNECT_MS));
    }

    fn settle_stream(&mut self, max_wait: Duration) {
        if !self.cfg.vision.source.is_live() {
            return;
        }
        let t0 = Instant::now();
        let mut connected_since: Option<Instant> = None;
        loop {
            let Some(st) = self.frames.as_deref_mut().and_then(|s| s.stats()) else { return };
            if st.connected {
                if st.frames_total > 0 {
                    return;
                }
                if connected_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(200) {
                    return;
                }
            }
            if t0.elapsed() >= max_wait {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Current state of the mirror. `probe = true` nudges the pointer when the newest frame is
    /// old or a connected stream has no first frame, to separate a static screen from a dead session.
    pub fn stream_status(&mut self, probe: bool) -> StreamStatus {
        self.settle_stream(Duration::from_millis(SETTLE_CONNECT_MS));
        let (mut inputs, mut stats, mut desc) = self.stream_inputs(None);
        let mut state = classify(&inputs);
        let mut outcome = None;
        if probe && (state == StreamState::Idle || (state == StreamState::NoFrameYet && inputs.connected == Some(true))) {
            if let Ok(p) = self.probe_stream(PROBE_TIMEOUT_MS) {
                outcome = Some(p);
                // For an old frame retain the pre-nudge age verdict (static/stalled).
                // A cold stream needs the post-probe inputs: it may now have its first frame.
                let before = StreamInputs { probe: outcome, ..inputs.clone() };
                let previous_state = state;
                let (i2, s2, d2) = self.stream_inputs(outcome);
                state = if previous_state == StreamState::NoFrameYet { classify(&i2) }
                    else if i2.connected == Some(false) { StreamState::Disconnected }
                    else { classify(&before) };
                inputs = i2;
                stats = s2;
                desc = d2;
            }
        }
        StreamStatus { state, advice: advice(state), source: desc, last_frame_age_ms: inputs.last_frame_age_ms, stats, probe: outcome }
    }

    /// `screenshot` with an optional freshness guarantee, see [`ScreenshotOpts::fresh`].
    pub fn screenshot_opts(&mut self, o: &ScreenshotOpts) -> Result<(Screenshot, StreamStatus)> {
        if o.fresh {
            let st = self.stream_status(true);
            match st.state {
                StreamState::Stalled | StreamState::Disconnected => bail!("mirror {}: {}", if st.state == StreamState::Stalled { "stalled" } else { "disconnected" }, st.advice),
                _ => {}
            }
            let s = self.screenshot(o.max_side, o.jpeg_quality)?;
            return Ok((s, st));
        }
        let s = self.screenshot(o.max_side, o.jpeg_quality)?;
        let st = self.stream_status(false);
        Ok((s, st))
    }

    fn pointer_exclusions(&self, f: &Frame) -> Vec<[f64; 4]> {
        let Some(ring) = &self.cfg.vision.detector.ring else { return vec![] };
        let s = self.motion.cfg.screen;
        let map = ScreenMap::detect(&f.image, s.w, s.h);
        let r = (ring.outer_diameter_pt / 2.0 + 6.0) * map.px_per_pt();
        ring.find_all(&f.image, &map, &[]).iter().map(|h| [h.x_px - r, h.y_px - r, h.x_px + r, h.y_px + r]).collect()
    }

    /// Block until the screen differs from the baseline (default: what the last `screenshot`
    /// returned), then until it comes to rest. The pointer ring itself does not count as a change.
    pub fn wait_change(&mut self, o: &WaitChangeOpts) -> Result<WaitChangeReport> {
        Ok(self.wait_change_frame(o, false)?.0)
    }

    /// Wait and encode the exact settling frame, without fetching a second image or probing input.
    pub fn observe_change(&mut self, o: &WaitChangeOpts, max_side: Option<u32>) -> Result<ObserveChangeReport> {
        let (report, base, frame, generation, valid) = self.wait_change_frame(o, true)?;
        let ready = report.changed && report.settled && valid && frame.is_some();
        let reason = if !valid { "source_invalidated" } else if !report.changed { "no_change" }
            else if !report.settled { "not_settled" } else { "ready" };
        let identity = frame.as_ref().map(|f| ObservationFrame::new(f, generation));
        let screenshot = if ready {
            let f = frame.as_ref().expect("ready frame");
            let (bytes, mime) = iphone_mcp_vision::encode_image(&f.image, max_side, None)?;
            let dims = crate::image_dims(&bytes).unwrap_or(f.image.dimensions());
            let shot = Screenshot { bytes, mime, width: dims.0, height: dims.1,
                frame_width: f.image.width(), frame_height: f.image.height(), age_ms: f.age().as_millis() as u64,
                captured_unix_ms: identity.as_ref().expect("frame identity").host_received_unix_ms };
            let still_valid = self.frames.as_deref().and_then(|s| s.observer()).is_some_and(|o| {
                let snap = o.snapshot();
                snap.connected && Some(snap.epoch) == generation && f.age() <= Duration::from_millis(LIVE_MAX_AGE_MS)
            });
            if !still_valid {
                return Ok(ObserveChangeReport { ready: false, reason: "source_invalidated", report,
                    baseline_frame: base, frame: identity, screenshot: None });
            }
            self.last_shot = Some(f.clone());
            self.last_shot_generation = generation;
            Some(shot)
        } else { None };
        Ok(ObserveChangeReport { ready, reason, report, baseline_frame: base, frame: identity, screenshot })
    }

    fn wait_change_frame(&mut self, o: &WaitChangeOpts, strict: bool) -> Result<(WaitChangeReport, ObservationFrame, Option<Frame>, Option<u64>, bool)> {
        if self.frames.is_none() { bail!(NO_FRAMES); }
        let observer = if strict { self.frames.as_deref().and_then(|s| s.observer()) } else { None };
        let initial = observer.as_ref().map(|s| s.snapshot());
        let generation = initial.as_ref().map(|s| s.epoch);
        let s = self.motion.cfg.screen;
        let (base, base_name) = match (o.baseline, self.last_shot.clone()) {
            (Baseline::LastScreenshot, Some(f)) => (f, "last_screenshot"),
            _ => {
                let f = if let Some(snapshot) = &initial {
                    let live = snapshot.fresh_frame(Duration::from_millis(LIVE_MAX_AGE_MS)).ok_or_else(|| anyhow!("observe_change: no fresh connected baseline"))?;
                    Frame { image: image::load_from_memory(&live.jpeg)?.to_rgb8().into(), captured: live.received_at, seq: live.seq }
                } else { self.frames.as_deref_mut().ok_or_else(|| anyhow!(NO_FRAMES))?.latest()? };
                (f, "now")
            },
        };
        let baseline_generation = if base_name == "last_screenshot" { self.last_shot_generation } else { generation };
        let base_identity = ObservationFrame::new(&base, baseline_generation);
        let mut valid = !strict || (generation.is_some() && baseline_generation == generation
            && initial.as_ref().is_some_and(|s| s.connected && s.frame.as_ref().is_some_and(|f| f.epoch == s.epoch)));
        let mut selected = None;
        let base_excl = self.pointer_exclusions(&base);
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_millis(o.timeout_ms);
        let settle = Duration::from_millis(o.settle_ms);
        let mut last_seq = None::<u64>;
        let mut frames_seen = 0u32;
        // Keep a visual anchor until a meaningful difference accumulates; comparing
        // only adjacent frames would miss a gradual fade below the per-frame threshold.
        let mut previous = base.clone();
        let mut previous_excl = base_excl.clone();
        let mut last_visual_change = t0;
        let mut first_change: Option<Instant> = None;
        let mut best: Option<(iphone_mcp_vision::diff::Change, ScreenMap)> = None;
        let mut settled = false;
        loop {
            let polled_at = Instant::now();
            let mut observed_at = polled_at;
            let next = if let Some(observer) = &observer {
                let snapshot = observer.snapshot();
                if !snapshot.connected || Some(snapshot.epoch) != generation {
                    valid = false;
                    break;
                }
                snapshot.fresh_frame(Duration::from_millis(LIVE_MAX_AGE_MS))
                    .filter(|f| last_seq != Some(f.seq) && f.seq != base.seq).map(|f| {
                    observed_at = f.received_instant;
                    Ok(Frame { image: image::load_from_memory(&f.jpeg)?.to_rgb8().into(), captured: f.received_at, seq: f.seq })
                }).unwrap_or_else(|| Err(anyhow!("no fresh frame")))
            } else { self.frames.as_deref_mut().ok_or_else(|| anyhow!(NO_FRAMES))?.latest() };
            let now = observed_at;
            if let Ok(f) = next {
                if last_seq != Some(f.seq) && f.seq != base.seq && (!strict || (valid && f.seq > base.seq && f.captured >= base.captured && f.age() <= Duration::from_millis(LIVE_MAX_AGE_MS))) {
                    last_seq = Some(f.seq);
                    frames_seen += 1;
                    let map = ScreenMap::detect(&f.image, s.w, s.h);
                    let current_excl = self.pointer_exclusions(&f);
                    let mut excl = base_excl.clone();
                    excl.extend(current_excl.clone());
                    let region_px = o.region_pt.map(|r| {
                        let (a, b) = map.pt_to_px(r[0], r[1]);
                        let (c, d) = map.pt_to_px(r[2], r[3]);
                        [a.min(c), b.min(d), a.max(c), b.max(d)]
                    });
                    let mut adjacent_excl = excl.clone();
                    adjacent_excl.extend(previous_excl.iter().copied());
                    // Keep the initial reaction threshold, but a small continuing
                    // fade must restart the quiet window even at low frame rates.
                    let adjacent = frame_change(&previous.image, &f.image, &ChangeOpts { block_threshold: 6.0, exclude_px: adjacent_excl, region_px, ..Default::default() });
                    if adjacent.changed_blocks > 0 {
                        last_visual_change = now;
                        previous = f.clone();
                        previous_excl = current_excl;
                    }
                    let ch = frame_change(&base.image, &f.image, &ChangeOpts { exclude_px: excl, region_px, ..Default::default() });
                    if ch.frac >= o.min_frac && ch.changed_blocks > 0 {
                        if first_change.is_none() {
                            first_change = Some(now);
                            last_visual_change = now;
                        }
                        best = Some((ch, map));
                        selected = Some(f.clone());
                        // Decide only on receipt of a subsequent frame: a stopped stream must
                        // never acquire a successful settlement merely through elapsed time.
                        if now.saturating_duration_since(last_visual_change) >= settle
                            && (!strict || (first_change.is_some_and(|t| now > t) && Instant::now() <= deadline)) {
                            settled = true;
                            break;
                        }
                    } else if first_change.is_some() {
                        // It changed and then went back (a transient): forget the change.
                        best = None;
                        selected = None;
                        first_change = None;
                    }
                }
            }
            if polled_at >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let waited_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let report = match best {
            Some((ch, map)) => {
                let bbox_pt = ch.bbox_px.map(|b| {
                    let (x0, y0) = map.px_to_pt(b[0] as f64, b[1] as f64);
                    let (x1, y1) = map.px_to_pt(b[2] as f64, b[3] as f64);
                    [x0, y0, x1, y1]
                });
                WaitChangeReport { changed: true, settled, waited_ms, frames_seen, changed_frac: ch.frac, bbox_pt, baseline: base_name, state: None, hint: None }
            }
            None => {
                let st = self.stream_status(false);
                let hint = match st.state {
                    StreamState::Idle | StreamState::Stalled => Some("no change and the newest frame is old: the page may not have reacted, or the mirror is dead; call stream_status with probe=true"),
                    StreamState::Disconnected | StreamState::NoFrameYet => Some("the stream is not delivering frames; see stream_status"),
                    _ => Some("no change within the timeout: the action probably had no visible effect"),
                };
                WaitChangeReport { changed: false, settled: false, waited_ms, frames_seen, changed_frac: 0.0, bbox_pt: None, baseline: base_name, state: Some(st.state), hint }
            }
        };
        if strict {
            valid &= observer.as_ref().is_some_and(|s| {
                let snap = s.snapshot();
                snap.connected && Some(snap.epoch) == generation
            }) && selected.as_ref().is_none_or(|f| f.age() <= Duration::from_millis(LIVE_MAX_AGE_MS));
        }
        Ok((report, base_identity, selected, generation, valid))
    }
}

#[cfg(test)]
mod classify_tests {
    use super::*;

    fn inp(connected: Option<bool>, total: u64, age: Option<u64>, probe: Option<ProbeOutcome>) -> StreamInputs {
        StreamInputs { has_source: true, live_source: true, connected, frames_total: total, last_frame_age_ms: age, probe }
    }
    const YES: ProbeOutcome = ProbeOutcome { responded: true, waited_ms: 200.0 };
    const NO: ProbeOutcome = ProbeOutcome { responded: false, waited_ms: 1500.0 };

    #[test]
    fn every_state_is_reachable_and_exact() {
        let none = StreamInputs { has_source: false, ..inp(None, 0, None, None) };
        assert_eq!(classify(&none), StreamState::NoSource);
        let off = StreamInputs { live_source: false, ..inp(None, 1, Some(10), None) };
        assert_eq!(classify(&off), StreamState::Offline);
        assert_eq!(classify(&inp(Some(false), 100, Some(10), None)), StreamState::Disconnected);
        assert_eq!(classify(&inp(Some(true), 0, None, None)), StreamState::NoFrameYet);
        assert_eq!(classify(&inp(Some(true), 50, Some(120), None)), StreamState::Live);
        assert_eq!(classify(&inp(Some(true), 50, Some(LIVE_MAX_AGE_MS), None)), StreamState::Live);
        assert_eq!(classify(&inp(Some(true), 50, Some(LIVE_MAX_AGE_MS + 1), None)), StreamState::Idle);
        assert_eq!(classify(&inp(Some(true), 50, Some(40_000), Some(YES))), StreamState::Static);
        assert_eq!(classify(&inp(Some(true), 50, Some(40_000), Some(NO))), StreamState::Stalled);
    }

    #[test]
    fn the_replayed_first_frame_of_a_fresh_connection_is_not_proof_of_life() {
        // age 12 ms because it was just handed to this process, not because the screen changed
        assert_eq!(classify(&inp(Some(true), 1, Some(12), None)), StreamState::Idle);
        assert_eq!(classify(&inp(Some(true), 1, Some(12), Some(YES))), StreamState::Static);
        assert_eq!(classify(&inp(Some(true), 1, Some(12), Some(NO))), StreamState::Stalled);
        assert_eq!(classify(&inp(Some(true), 2, Some(12), None)), StreamState::Live);
    }

    #[test]
    fn a_probe_never_overrides_a_young_frame_or_a_dropped_connection() {
        assert_eq!(classify(&inp(Some(true), 5, Some(100), Some(NO))), StreamState::Live);
        assert_eq!(classify(&inp(Some(false), 5, Some(40_000), Some(YES))), StreamState::Disconnected);
    }

    #[test]
    fn stalled_advice_tells_the_user_to_restart_mirroring() {
        assert!(advice(StreamState::Stalled).contains("Screen Mirroring"));
        assert!(advice(StreamState::Static).starts_with("ok"));
        for s in [StreamState::NoSource, StreamState::Offline, StreamState::Disconnected, StreamState::NoFrameYet, StreamState::Live, StreamState::Idle, StreamState::Static, StreamState::Stalled] {
            assert!(!advice(s).is_empty());
        }
    }
}

#[cfg(test)]
mod wait_change_tests {
    use super::*;
    use iphone_mcp_vision::{image::{Rgb, RgbImage}, FrameSource};
    use std::time::SystemTime;

    struct TimedFrames { started: Instant, animate: bool, stop_after_first: bool, slow: bool }
    fn frame(seq: u64, value: u8) -> Frame {
        Frame { image: RgbImage::from_pixel(64, 64, Rgb([value; 3])).into(), captured: SystemTime::now(), seq }
    }
    impl FrameSource for TimedFrames {
        fn latest(&mut self) -> Result<Frame> {
            // Real-time 20 fps, with repeated polls of the same sequence between arrivals.
            let tick = if self.stop_after_first { 0 } else { self.started.elapsed().as_millis() / 50 };
            let value = if self.slow { 120 + (tick * 4).min(120) as u8 } else if self.animate && tick % 2 == 1 { 120 } else { 240 };
            Ok(frame(tick as u64 + 1, value))
        }
        fn describe(&self) -> String { "synthetic 20 fps".into() }
    }
    fn run_opts(animate: bool, stop_after_first: bool, slow: bool, timeout_ms: u64, settle_ms: u64) -> WaitChangeReport {
        let rig = crate::tests::Rig::new(1.0, 0.0);
        let mut actions = crate::tests::actions(&rig, false, Default::default());
        actions.last_shot = Some(frame(0, 0));
        actions.frames = Some(Box::new(TimedFrames { started: Instant::now(), animate, stop_after_first, slow }));
        actions.wait_change(&WaitChangeOpts { timeout_ms, settle_ms, ..Default::default() }).unwrap()
    }
    fn run(animate: bool, stop_after_first: bool) -> WaitChangeReport {
        run_opts(animate, stop_after_first, false, 280, 120)
    }
    #[test]
    fn slow_cumulative_visual_changes_do_not_settle() {
        let report = run_opts(false, false, true, 280, 120);
        assert!(report.changed && !report.settled, "{report:?}");
        assert!(report.waited_ms >= 280.0, "{report:?}");
    }
    #[test]
    fn a_requested_settle_window_longer_than_1500ms_is_honored() {
        let report = run_opts(false, false, false, 2300, 1700);
        assert!(report.changed && report.settled, "{report:?}");
        assert!(report.waited_ms >= 1700.0, "{report:?}");
    }
    #[test]
    fn continuous_duplicate_frames_confirm_visual_settlement() {
        let report = run(false, false);
        assert!(report.changed && report.settled, "{report:?}");
        assert!(report.frames_seen >= 3);
        assert!(report.waited_ms < 280.0, "{report:?}");
    }
    #[test]
    fn continuous_visual_changes_reach_timeout_without_settlement() {
        let report = run(true, false);
        assert!(report.changed && !report.settled, "{report:?}");
        assert!(report.frames_seen >= 3);
        assert!(report.waited_ms >= 280.0, "{report:?}");
    }
    #[test]
    fn a_stopped_stream_cannot_confirm_settlement() {
        let report = run(false, true);
        assert!(report.changed && !report.settled, "{report:?}");
        assert_eq!(report.frames_seen, 1);
        assert!(report.waited_ms >= 280.0, "{report:?}");
    }
}
