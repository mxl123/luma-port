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
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

struct EncodeScratch {
    resizer: Resizer,
    pixels: Vec<u8>,
    jpeg: Vec<u8>,
}

thread_local! {
    static ENCODE_SCRATCH: RefCell<EncodeScratch> = RefCell::new(EncodeScratch {
        resizer: Resizer::new(),
        pixels: Vec::new(),
        jpeg: Vec::new(),
    });
}
use tokio::sync::watch;

pub type Size = (u32, u32);
type Packet = Option<Arc<Frame>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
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
}
#[derive(Default)]
struct Clock {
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
    common: OnceLock<Shot>,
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
    pub fn new() -> Self {
        Self {
            tx: watch::channel(None).0,
            clock: Default::default(),
        }
    }

    pub fn reset(&self, confirm_each: bool) {
        let mut c = self.clock.lock().unwrap();
        self.reset_locked(&mut c, confirm_each);
    }

    pub fn clear(&self) {
        let mut c = self.clock.lock().unwrap();
        let confirm_each = c.confirm_each;
        self.reset_locked(&mut c, confirm_each);
    }

    fn reset_locked(&self, c: &mut Clock, confirm_each: bool) {
        *c = Clock {
            confirm_each,
            waiting: confirm_each,
            epoch: c.epoch + 1,
            seq: c.seq,
            ..Default::default()
        };
        self.tx.send_replace(None);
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
        !self.clock.lock().unwrap().waiting
    }

    pub fn confirm(&self, epoch: u64) -> bool {
        let mut c = self.clock.lock().unwrap();
        if !c.waiting || c.epoch != epoch || c.preview.is_none() {
            return false;
        }
        c.waiting = false;
        self.tx.send_replace(c.preview.take());
        true
    }

    #[cfg(test)]
    pub fn publish(&self, w: u32, h: u32, pixels: Vec<u8>) {
        let _ = self.publish_with_bytes(w, h, pixels, 0);
    }

    /// Publish a decoded frame along with its compressed payload byte count.
    /// Returns `Some((health, active_motion))` at the end of each ~1 s measurement window.
    pub fn publish_with_bytes(
        &self,
        w: u32,
        h: u32,
        pixels: Vec<u8>,
        encoded_bytes: usize,
    ) -> Option<(NetworkHealth, bool)> {
        if w == 0 || h == 0 || w > 8192 || h > 8192 || pixels.len() != w as usize * h as usize * 3 {
            return None;
        }
        let rgb = RgbImage::from_raw(w, h, pixels)?;
        let mut c = self.clock.lock().unwrap();
        let at = Instant::now();
        if let Some(prev) = c.last_at {
            let gap_ms = at.duration_since(prev).as_millis().min(u32::MAX as u128) as u32;
            // Gaps > 900 ms mean the iPhone screen was static/idle, not network jitter.
            if gap_ms < 900 {
                if c.min_gap_ms == 0 || gap_ms < c.min_gap_ms {
                    c.min_gap_ms = gap_ms;
                }
                c.max_gap_ms = c.max_gap_ms.max(gap_ms);
                if gap_ms >= 350 {
                    c.stall_gaps += 1;
                }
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
            let active_motion = c.samples >= 16 && c.min_gap_ms > 0 && c.min_gap_ms <= 55;
            let health = if !active_motion {
                NetworkHealth::Good
            } else if c.max_gap_ms >= 450 && c.stall_gaps >= 2 {
                NetworkHealth::Poor
            } else if c.max_gap_ms >= 220 || c.stall_gaps >= 1 {
                NetworkHealth::Fair
            } else {
                NetworkHealth::Good
            };
            c.fps = fps;
            c.bitrate_mbps = bitrate_mbps;
            c.health = health;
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
            common: OnceLock::new(),
        }));
        if c.waiting {
            c.preview = frame;
        } else {
            self.tx.send_replace(frame);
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
        if let Some(f) = &prior {
            ensure!(frame.epoch == f.epoch, "mirror session changed");
        }
        let initial = frame.seq;
        let mut changed = false;
        let mut last_change = tokio::time::Instant::now();
        // AirPlay can deliver an entire stable cursor movement before the
        // button-up reaches the display. Keep the full-screen observer open
        // through that gap. Explicit result regions have no minimum delay.
        let earliest = if prior.is_some() {
            last_change + Duration::from_millis(220)
        } else {
            last_change
        };
        let mut baseline = sample(&prior.as_ref().unwrap_or(&frame).rgb);
        loop {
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
            let new = rx
                .borrow_and_update()
                .clone()
                .ok_or_else(|| anyhow!("mirror disconnected"))?;
            ensure!(new.epoch == frame.epoch, "mirror session changed");
            let cur = sample(&new.rgb);
            if cur
                .iter()
                .zip(&baseline)
                .filter(|(a, b)| a.abs_diff(**b) > 18)
                .take(6)
                .count()
                >= 6
            {
                changed = true;
                last_change = tokio::time::Instant::now();
                baseline = cur;
            }
            frame = new;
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
        ScreenMap::detect(&self.rgb, size.0 as f64, size.1 as f64)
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
        if side != 1024 {
            return None;
        }
        self.common
            .get()
            .cloned()
            .map(|shot| self.attach_meta(shot, size))
    }

    pub fn screenshot(&self, size: Size, side: u32) -> Result<Shot> {
        ensure!((128..=2160).contains(&side), "max_side must be 128..2160");
        let shot = if side == 1024 {
            if self.common.get().is_none() {
                let _ = self.common.set(self.encode(side)?);
            }
            self.common.get().unwrap().clone()
        } else {
            self.encode(side)?
        };
        Ok(self.attach_meta(shot, size))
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
            jpeg.clear();
            jpeg_encoder::Encoder::new(&mut *jpeg, 87).encode(
                raw_rgb,
                out_w as u16,
                out_h as u16,
                jpeg_encoder::ColorType::Rgb,
            )?;
            Ok(Shot {
                data: STANDARD.encode(&*jpeg),
                meta: json!({
                    "seq":self.seq,"epoch":self.epoch,"width":out_w,"height":out_h
                }),
            })
        })
    }
}
