//! Single latest-frame slot shared by the renderer, control loop and MCP clients.
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use fast_image_resize::{
    images::{TypedImage, TypedImageRef},
    pixels::U8x3,
    FilterType, ResizeAlg, ResizeOptions, Resizer,
};
use image::RgbImage;
use iphone_mcp_vision::ScreenMap;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

struct EncodeScratch {
    resizer: Resizer,
    pixels: Vec<u8>,
    jpeg: Option<turbojpeg::Compressor>,
}

thread_local! {
    static ENCODE_SCRATCH: RefCell<EncodeScratch> = RefCell::new(EncodeScratch {
        resizer: Resizer::new(),
        pixels: Vec::new(),
        jpeg: None,
    });
}
use tokio::sync::watch;

pub type Size = (u32, u32);
type Packet = Option<Arc<Frame>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum NetworkHealth {
    #[default]
    Good,
    Fair,
    Poor,
}

impl NetworkHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Fair => "fair",
            Self::Poor => "poor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Good => "网络良好",
            Self::Fair => "网络一般",
            Self::Poor => "网络较弱",
        }
    }
}

#[derive(Clone)]
pub struct Video {
    tx: watch::Sender<Packet>,
    clock: Arc<Mutex<Clock>>,
    changed: Arc<Condvar>,
}
#[derive(Default)]
struct Clock {
    stopped: bool,
    dimensions: Option<Size>,
    confirm_each: bool,
    waiting: bool,
    preview: Packet,
    epoch: u64,
    seq: u64,
    samples: u32,
    bytes: usize,
    min_gap_ms: u32,
    max_gap_ms: u32,
    stall_gaps: u32,
    last_at: Option<Instant>,
    since: Option<Instant>,
    fps: f32,
    bitrate_mbps: f32,
    health: NetworkHealth,
    window_gap_ms: u32,
}

pub struct Frame {
    pub rgb: Arc<RgbImage>,
    pub seq: u64,
    pub epoch: u64,
    pub time: SystemTime,
    pub at: Instant,
    pub fps: f32,
    pub bitrate_mbps: f32,
    pub health: NetworkHealth,
    pub decode: Duration,
    pub max_gap_ms: u32,
    mapping: OnceLock<(Size, ScreenMap)>,
    common: OnceLock<Result<Shot, String>>,
    alternate: OnceLock<(u32, Result<Shot, String>)>,
}

/// Capture time, sequence and network measurements belong to the receiver.
/// An old, static AirPlay picture must not become fresh on desktop restart.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct FrameInfo {
    pub size: Size,
    pub seq: u64,
    pub epoch: u64,
    time: SystemTime,
    age: Duration,
    fps: f32,
    bitrate_mbps: f32,
    health: NetworkHealth,
    decode: Duration,
    max_gap_ms: u32,
}

impl From<&Frame> for FrameInfo {
    fn from(frame: &Frame) -> Self {
        Self {
            size: frame.rgb.dimensions(),
            seq: frame.seq,
            epoch: frame.epoch,
            time: frame.time,
            age: frame.at.elapsed(),
            fps: frame.fps,
            bitrate_mbps: frame.bitrate_mbps,
            health: frame.health,
            decode: frame.decode,
            max_gap_ms: frame.max_gap_ms,
        }
    }
}

#[derive(Clone)]
pub struct Shot {
    pub data: String,
    pub meta: Value,
}

/// Sampling grid in the phone content, capped at 160 × 160 samples.
pub struct Region {
    x: std::ops::Range<u32>,
    y: std::ops::Range<u32>,
}

impl Region {
    pub fn new(frame: &Frame, size: Size, [x, y, w, h]: [f64; 4]) -> Result<Self> {
        let map = frame.map(size);
        ensure!(
            !map.landscape()
                && x >= 0.
                && y >= 0.
                && w >= 2.
                && h >= 2.
                && x + w <= map.screen_w_pt
                && y + h <= map.screen_h_pt,
            "observe_region must be [x,y,width,height] within portrait coordinates (min 2 × 2)"
        );
        let (left, top) = map.pt_to_px(x, y);
        let (right, bottom) = map.pt_to_px(x + w, y + h);
        let x = left.floor() as u32..(right.ceil() as u32).min(frame.rgb.width());
        let y = top.floor() as u32..(bottom.ceil() as u32).min(frame.rgb.height());
        ensure!(
            x.len() >= 2 && y.len() >= 2,
            "observe_region too small in mirror"
        );
        Ok(Self { x, y })
    }

    fn changed(&self, a: &RgbImage, b: &RgbImage) -> bool {
        let xs = self.x.clone().step_by(self.x.len().div_ceil(160));
        let ys = self.y.clone().step_by(self.y.len().div_ceil(160));
        let mut remaining = (xs.len() * ys.len()).div_ceil(100).max(4);
        let (raw_a, raw_b) = (a.as_raw(), b.as_raw());
        let stride = a.width() as usize * 3;
        for y in ys {
            let row = y as usize * stride;
            for x in xs.clone() {
                let i = row + x as usize * 3;
                if raw_a[i].abs_diff(raw_b[i]) > 40
                    || raw_a[i + 1].abs_diff(raw_b[i + 1]) > 40
                    || raw_a[i + 2].abs_diff(raw_b[i + 2]) > 40
                {
                    remaining -= 1;
                    if remaining == 0 {
                        return true;
                    }
                }
            }
        }
        false
    }
}

impl Video {
    pub fn for_receiver() -> Self {
        let video = Self::new();
        // Keep epochs stable across consumer restarts, distinct across
        // receiver launches, and exactly representable by JSON clients.
        video.clock.lock().unwrap().epoch = rand::random_range(1..(1u64 << 48));
        video
    }

    pub fn new() -> Self {
        Self {
            tx: watch::channel(None).0,
            clock: Default::default(),
            changed: Default::default(),
        }
    }

    // All visible slot changes happen under the clock lock. The blocking
    // vision worker checks that same watch slot before releasing the lock.
    fn replace_visible(&self, frame: Packet) {
        self.tx.send_replace(frame);
        self.changed.notify_all();
    }

    pub(crate) fn wait_for_newer(&self, seq: Option<u64>, budget: Duration) {
        let start = Instant::now();
        // If a publisher is already in flight, just recheck the source.
        let Ok(clock) = self.clock.try_lock() else {
            return;
        };
        let _ = self
            .changed
            .wait_timeout_while(clock, budget.saturating_sub(start.elapsed()), |_| {
                self.tx.borrow().as_ref().map(|f| f.seq) == seq
            })
            .unwrap();
    }

    pub fn reset(&self, confirm_each: bool) {
        let mut c = self.clock.lock().unwrap();
        self.reset_locked(&mut c, confirm_each);
    }

    pub fn clear(&self) {
        let mut c = self.clock.lock().unwrap();
        if !c.stopped {
            let confirm_each = c.confirm_each;
            self.reset_locked(&mut c, confirm_each);
        }
    }

    /// Stop accepting frames synchronously, including an in-flight native
    /// decode. Only reset() after the receiver has finished can reopen it.
    pub fn stop(&self) {
        let mut c = self.clock.lock().unwrap();
        let confirm_each = c.confirm_each;
        self.reset_locked(&mut c, confirm_each);
        c.stopped = true;
    }

    fn reset_locked(&self, c: &mut Clock, confirm_each: bool) {
        *c = Clock {
            confirm_each,
            waiting: confirm_each,
            epoch: c.epoch + 1,
            seq: c.seq,
            ..Default::default()
        };
        self.replace_visible(None);
    }

    // In compatibility mode unconfirmed pixels never enter the watch channel.
    // A pending frame can only be viewed by the local desktop.
    pub fn preview(&self) -> (Packet, bool) {
        let c = self.clock.lock().unwrap();
        if c.waiting {
            (c.preview.clone(), true)
        } else {
            (self.tx.borrow().clone(), false)
        }
    }

    pub fn input_allowed(&self) -> bool {
        let c = self.clock.lock().unwrap();
        !c.stopped && !c.waiting
    }

    /// Initial policy comes from the live receiver, which may predate this UI.
    /// A late handshake cannot undo an explicit stop.
    pub fn attached(&self, compatibility: bool) {
        let mut c = self.clock.lock().unwrap();
        if !c.stopped {
            self.reset_locked(&mut c, compatibility);
        }
    }

    pub fn receive(&self, info: FrameInfo, pixels: Vec<u8>) -> Result<()> {
        let (w, h) = info.size;
        let rgb = RgbImage::from_raw(w, h, pixels).ok_or_else(|| anyhow!("invalid RGB frame"))?;
        let now = Instant::now();
        let age = info.age.max(info.time.elapsed().unwrap_or_default());
        let at = now
            .checked_sub(age)
            .ok_or_else(|| anyhow!("invalid frame time"))?;
        let mut c = self.clock.lock().unwrap();
        if c.stopped {
            return Ok(());
        }
        // Also covers a rotation and rotation back between client reads.
        c.epoch = info.epoch;
        c.seq = info.seq.max(c.seq + 1);
        let frame = Arc::new(Frame {
            rgb: Arc::new(rgb),
            seq: c.seq,
            epoch: c.epoch,
            at,
            time: info.time,
            fps: info.fps,
            bitrate_mbps: info.bitrate_mbps,
            health: info.health,
            decode: info.decode,
            max_gap_ms: info.max_gap_ms,
            mapping: OnceLock::new(),
            common: OnceLock::new(),
            alternate: OnceLock::new(),
        });
        if c.waiting {
            c.preview = Some(frame);
        } else {
            self.replace_visible(Some(frame));
        }
        Ok(())
    }

    pub fn confirm(&self, epoch: u64) -> bool {
        let mut c = self.clock.lock().unwrap();
        if !c.waiting || c.epoch != epoch || c.preview.is_none() {
            return false;
        }
        c.waiting = false;
        self.replace_visible(c.preview.take());
        true
    }

    #[cfg(test)]
    pub fn publish(&self, w: u32, h: u32, pixels: Vec<u8>) {
        let _ = self.publish_with_bytes(w, h, pixels, 0, Duration::ZERO);
    }

    /// Publish a decoded frame along with its compressed payload byte count.
    /// Returns `Some((health, active_motion))` at the end of each ~1 s measurement window.
    pub fn publish_with_bytes(
        &self,
        w: u32,
        h: u32,
        pixels: Vec<u8>,
        encoded_bytes: usize,
        decode: Duration,
    ) -> Option<(NetworkHealth, bool)> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 || pixels.len() != w as usize * h as usize * 3 {
            return None;
        }
        let rgb = RgbImage::from_raw(w, h, pixels)?;
        let mut c = self.clock.lock().unwrap();
        if c.stopped {
            return None;
        }
        if c.dimensions.is_some_and(|previous| previous != (w, h)) {
            // Even a rotation that has already reverted must invalidate the
            // coordinate proof, outstanding screenshots and fast-tap grant.
            // The confirmed sender itself hasn't changed.
            c.epoch += 1;
        }
        c.dimensions = Some((w, h));
        let at = Instant::now();
        if let Some(prev) = c.last_at {
            let gap_ms = at.duration_since(prev).as_millis().min(u32::MAX as u128) as u32;
            // Gaps > 900 ms mean the iPhone screen was static/idle, not network jitter.
            if gap_ms < 900 {
                if c.min_gap_ms == 0 || gap_ms < c.min_gap_ms {
                    c.min_gap_ms = gap_ms;
                }
                c.max_gap_ms = c.max_gap_ms.max(gap_ms);
                if gap_ms >= 100 {
                    c.stall_gaps += 1;
                }
            } else {
                // Discard an unfinished measurement window after screen idle.
                c.samples = 0;
                c.bytes = 0;
                c.since = None;
                c.min_gap_ms = 0;
                c.max_gap_ms = 0;
                c.stall_gaps = 0;
                c.window_gap_ms = 0;
                c.fps = 0.;
                c.bitrate_mbps = 0.;
                c.health = NetworkHealth::Good;
            }
        }
        c.last_at = Some(at);
        c.seq += 1;
        c.samples += 1;
        c.bytes = c.bytes.saturating_add(encoded_bytes);

        let mut window_sample = None;
        let dt = at.duration_since(*c.since.get_or_insert(at)).as_secs_f32();
        if dt >= 1. {
            let fps = (c.samples - 1) as f32 / dt;
            let bitrate_mbps = (c.bytes as f32 * 8.0) / (dt * 1_000_000.0);
            // AirPlay naturally drops to 1–12 fps on static or slow-changing UI screens.
            // Treat a window as active high-rate motion only when the sender is actively
            // pushing frames quickly (min gap <= 55 ms and >= 16 frames/s).
            let active_motion = fps >= 16. && c.min_gap_ms <= 55;
            let health = if !active_motion {
                NetworkHealth::Good
            } else if c.max_gap_ms >= 250 || c.stall_gaps >= 2 {
                NetworkHealth::Poor
            } else if c.stall_gaps >= 1 {
                NetworkHealth::Fair
            } else {
                NetworkHealth::Good
            };
            c.fps = fps;
            c.bitrate_mbps = bitrate_mbps;
            c.health = health;
            c.window_gap_ms = c.max_gap_ms;
            c.samples = 1;
            c.bytes = 0;
            c.min_gap_ms = 0;
            c.max_gap_ms = 0;
            c.stall_gaps = 0;
            c.since = Some(at);
            window_sample = Some((health, active_motion));
        }
        let frame = Some(Arc::new(Frame {
            rgb: Arc::new(rgb),
            seq: c.seq,
            epoch: c.epoch,
            at,
            time: SystemTime::now(),
            fps: c.fps,
            bitrate_mbps: c.bitrate_mbps,
            health: c.health,
            decode,
            max_gap_ms: c.window_gap_ms,
            mapping: OnceLock::new(),
            common: OnceLock::new(),
            alternate: OnceLock::new(),
        }));
        if c.waiting {
            c.preview = frame;
        } else {
            self.replace_visible(frame);
        }
        window_sample
    }

    pub fn latest(&self) -> Result<Arc<Frame>> {
        let frame = self.tx.borrow().clone();
        frame.ok_or_else(|| {
            if self.input_allowed() {
                anyhow!("请在 iPhone 控制中心通过屏幕镜像连接 LumaPort")
            } else {
                anyhow!("请在 LumaPort 窗口确认本次兼容投屏")
            }
        })
    }

    pub fn info(&self) -> Value {
        match self.latest() {
            Ok(f) => json!({"connected":true, "seq":f.seq, "epoch":f.epoch,
                "width": f.rgb.width(), "height": f.rgb.height(), "age_ms": f.at.elapsed().as_millis(),
                "fps": if f.at.elapsed().as_secs() > 1 {0.} else {f.fps},
                "bitrate_mbps": if f.at.elapsed().as_secs() > 1 {0.} else {f.bitrate_mbps},
                "decode_ms": f.decode.as_secs_f64() * 1000.,
                "max_frame_gap_ms": f.max_gap_ms,
                "network_health": f.health.as_str()}),
            Err(_) => json!({"connected":false}),
        }
    }

    /// A result may arrive during the button hold. Recheck the latest slot
    /// before waiting for another packet, even when the phone has gone idle.
    pub async fn region_change(
        &self,
        before: Arc<Frame>,
        region: Region,
    ) -> Result<(bool, Arc<Frame>)> {
        let mut rx = self.tx.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(850);
        loop {
            let f = rx
                .borrow_and_update()
                .clone()
                .ok_or_else(|| anyhow!("mirror disconnected"))?;
            ensure!(
                f.epoch == before.epoch && f.rgb.dimensions() == before.rgb.dimensions(),
                "mirror session or dimensions changed"
            );
            if f.seq > before.seq && region.changed(&before.rgb, &f.rgb) {
                return Ok((true, f));
            }
            if tokio::time::Instant::now() >= deadline
                || tokio::time::timeout_at(deadline, rx.changed())
                    .await
                    .is_err()
            {
                ensure!(f.seq > before.seq, "no new mirror frame");
                return Ok((false, f));
            }
        }
    }

    /// No polling or sleeping on the HID thread. Count visible changes, not just new video packets.
    pub async fn change(
        &self,
        timeout: u64,
        settle: u64,
        prior: Option<Arc<Frame>>,
    ) -> Result<(bool, Arc<Frame>)> {
        ensure!(
            (1..=15000).contains(&timeout) && settle <= timeout,
            "invalid timeout_ms or settle_ms"
        );
        let mut rx = self.tx.subscribe();
        let mut frame = rx
            .borrow_and_update()
            .clone()
            .ok_or_else(|| anyhow!("no mirror connected"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout);
        // Compare the subscribed slot itself. A complete result can arrive
        // between the board's button-down and its acknowledgement. An idle
        // phone may never send a second copy of that result.
        let base = prior.as_ref().unwrap_or(&frame);
        let (initial, epoch, dimensions) = (base.seq, base.epoch, base.rgb.dimensions());
        let mut baseline = sample(&base.rgb);
        let mut changed = false;
        let mut last_change = tokio::time::Instant::now();
        let mut earliest = if prior.is_some() {
            last_change + Duration::from_millis(220)
        } else {
            last_change
        };
        loop {
            ensure!(
                frame.epoch == epoch && frame.rgb.dimensions() == dimensions,
                "mirror session or dimensions changed"
            );
            if frame.seq > initial {
                let current = sample(&frame.rgb);
                let mut strong = 0;
                let mut fading = 0;
                for (a, b) in current.iter().zip(&baseline) {
                    let delta = a.abs_diff(*b);
                    strong += usize::from(delta > 18);
                    fading += usize::from(delta > 5);
                }
                // Keep the original six-channel threshold for the first
                // reaction. Afterward, allow a low-contrast fade to extend
                // settling without letting isolated JPEG noise keep it open.
                if strong >= 6 || (changed && fading >= current.len() / 20) {
                    changed = true;
                    last_change = tokio::time::Instant::now();
                    baseline = current;
                    // A small change may be the pointer arriving ahead of
                    // the actual click. A full scene change can settle now.
                    if strong >= current.len() / 6 {
                        earliest = last_change;
                    }
                }
            }
            let next = if changed {
                deadline.min(earliest.max(last_change + Duration::from_millis(settle)))
            } else {
                deadline
            };
            if next <= tokio::time::Instant::now()
                || tokio::time::timeout_at(next, rx.changed()).await.is_err()
            {
                ensure!(
                    prior.is_none() || frame.seq > initial,
                    "no new frame after action"
                );
                return Ok((changed, frame));
            }
            frame = rx
                .borrow_and_update()
                .clone()
                .ok_or_else(|| anyhow!("mirror disconnected"))?;
        }
    }
}

fn sample(rgb: &RgbImage) -> [u8; 32 * 56 * 3] {
    let mut result = [0u8; 32 * 56 * 3];
    let raw = rgb.as_raw();
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let stride = w * 3;
    let mut out = 0;
    for y in 0..56 {
        let row = (y * h / 56) * stride;
        for x in 0..32 {
            let i = row + (x * w / 32) * 3;
            result[out..out + 3].copy_from_slice(&raw[i..i + 3]);
            out += 3;
        }
    }
    result
}

impl Frame {
    pub fn map(&self, size: Size) -> ScreenMap {
        let detect = || ScreenMap::detect(&self.rgb, size.0 as f64, size.1 as f64);
        let &(cached_size, map) = self.mapping.get_or_init(|| (size, detect()));
        if cached_size == size {
            map
        } else {
            detect()
        }
    }

    fn attach_meta(&self, mut shot: Shot, size: Size) -> Shot {
        shot.meta["age_ms"] = json!(self.at.elapsed().as_millis());
        let map = self.map(size);
        let c = map.content;
        let scale_x = shot.meta["width"].as_f64().unwrap() / self.rgb.width() as f64;
        let scale_y = shot.meta["height"].as_f64().unwrap() / self.rgb.height() as f64;
        shot.meta["image_content_xywh"] = json!([
            c.x as f64 * scale_x,
            c.y as f64 * scale_y,
            c.w as f64 * scale_x,
            c.h as f64 * scale_y
        ]);
        shot.meta["mapping_wh"] = json!([map.screen_w_pt, map.screen_h_pt]);
        shot
    }

    pub fn screenshot_cached(&self, size: Size, side: u32) -> Option<Shot> {
        let result = if side == 1024 {
            self.common.get()?
        } else {
            &self.alternate.get().filter(|(key, _)| *key == side)?.1
        };
        result
            .as_ref()
            .ok()
            .map(|shot| self.attach_meta(shot.clone(), size))
    }

    pub fn screenshot(&self, size: Size, side: u32) -> Result<Shot> {
        ensure!((128..=2160).contains(&side), "max_side must be 128..2160");
        // Bound memory to two images per retained frame. Concurrent requests
        // for the same side share the encode, even on the first request.
        let encode = || self.encode(side).map_err(|e| e.to_string());
        let result = if side == 1024 {
            self.common.get_or_init(encode)
        } else {
            let (key, result) = self.alternate.get_or_init(|| (side, encode()));
            if *key != side {
                return Ok(self.attach_meta(self.encode(side)?, size));
            }
            result
        };
        Ok(self.attach_meta(result.clone().map_err(anyhow::Error::msg)?, size))
    }

    fn encode(&self, side: u32) -> Result<Shot> {
        let (w, h) = self.rgb.dimensions();
        ENCODE_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            let EncodeScratch {
                resizer,
                pixels,
                jpeg,
            } = &mut *scratch;
            let (out_w, out_h, raw_rgb): (u32, u32, &[u8]) = if w.max(h) > side {
                let (dw, dh) = ((side * w / w.max(h)).max(1), (side * h / w.max(h)).max(1));
                let len = dw as usize * dh as usize * 3;
                pixels.resize(len, 0);
                let src = TypedImageRef::<U8x3>::from_buffer(w, h, self.rgb.as_raw())?;
                let mut dst = TypedImage::<U8x3>::from_buffer(dw, dh, pixels)?;
                let options =
                    ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
                resizer.resize_typed(&src, &mut dst, &options)?;
                (dw, dh, pixels.as_slice())
            } else {
                (w, h, self.rgb.as_raw().as_slice())
            };
            if jpeg.is_none() {
                let mut compressor = turbojpeg::Compressor::new()?;
                compressor.set_quality(87)?;
                compressor.set_subsamp(turbojpeg::Subsamp::Sub2x2)?;
                *jpeg = Some(compressor);
            }
            let encoded = jpeg.as_mut().unwrap().compress_to_owned(turbojpeg::Image {
                pixels: raw_rgb,
                width: out_w as usize,
                height: out_h as usize,
                pitch: out_w as usize * 3,
                format: turbojpeg::PixelFormat::RGB,
            })?;
            Ok(Shot {
                data: STANDARD.encode(&*encoded),
                meta: json!({
                    "seq":self.seq,"epoch":self.epoch,"width":out_w,"height":out_h
                }),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_wait_respects_the_visible_slot_and_poll_budget() {
        let video = Video::new();
        video.reset(true);
        video.publish(16, 32, vec![80; 16 * 32 * 3]);
        let preview = video.preview().0.unwrap();
        let start = Instant::now();
        video.wait_for_newer(None, Duration::from_millis(5));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(video.latest().is_err());

        // Approval can race the gap between the last read and the wait.
        assert!(video.confirm(preview.epoch));
        let start = Instant::now();
        video.wait_for_newer(None, Duration::from_secs(2));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(Arc::ptr_eq(&preview, &video.latest().unwrap()));
    }

    #[test]
    fn vision_wait_wakes_on_receiver_publish_and_disconnect() {
        use std::sync::mpsc::{channel, RecvTimeoutError};
        let video = Video::new();
        video.publish(16, 32, vec![80; 16 * 32 * 3]);
        for disconnect in [false, true] {
            let frame = video.latest().unwrap();
            let (ready, started) = channel();
            let (woke, done) = channel();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    ready.send(()).unwrap();
                    video.wait_for_newer(Some(frame.seq), Duration::from_secs(2));
                    woke.send(()).unwrap();
                });
                started.recv().unwrap();
                assert_eq!(
                    done.recv_timeout(Duration::from_millis(15)),
                    Err(RecvTimeoutError::Timeout)
                );
                if disconnect {
                    video.clear();
                } else {
                    video
                        .receive(FrameInfo::from(frame.as_ref()), vec![90; 16 * 32 * 3])
                        .unwrap();
                }
                done.recv_timeout(Duration::from_secs(1)).unwrap();
            });
        }
    }
}
