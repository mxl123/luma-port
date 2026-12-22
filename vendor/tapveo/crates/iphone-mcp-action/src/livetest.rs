//! Measurements on the live mirror: frame rate, command→picture latency, pointer placement
//! accuracy. These talk to real hardware and are exposed as `iphone-mcp frames|latency|accuracy`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use iphone_mcp_vision::image::RgbImage;
use iphone_mcp_motion::Point;
use iphone_mcp_vision::ScreenMap;
use serde::Serialize;

use crate::Actions;

#[derive(Debug, Clone, Serialize, Default)]
pub struct Dist {
    pub n: usize,
    pub min: f64,
    pub median: f64,
    pub mean: f64,
    pub p95: f64,
    pub max: f64,
}

pub fn dist(v: &[f64]) -> Dist {
    if v.is_empty() {
        return Dist::default();
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
    Dist { n: s.len(), min: s[0], median: q(0.5), mean: s.iter().sum::<f64>() / s.len() as f64, p95: q(0.95), max: s[s.len() - 1] }
}

#[derive(Debug, Clone, Serialize)]
pub struct FramesReport {
    pub seconds: f64,
    pub frames: u64,
    pub fps: f64,
    pub interval_ms: Dist,
    pub sizes: Vec<(u32, u32)>,
    pub size_changes: usize,
    pub connected: bool,
    pub saved: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LatencyReport {
    pub runs: usize,
    pub timeouts: usize,
    /// Command sent → first frame in which the picture changed.
    pub latency_ms: Dist,
    /// Same, one value per run.
    pub samples_ms: Vec<f64>,
    pub ack_ms: Dist,
    /// Changed pixels in the first mismatching frame, per run (sanity check of the detector).
    pub changed_px: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccuracyPoint {
    pub target: Point,
    pub loop_observed: Option<Point>,
    pub loop_error_pt: Option<f64>,
    pub corrections: u32,
    /// Independent re-detection after the move settled (fresh frame, global search).
    pub verified: Option<Point>,
    pub verified_error_pt: Option<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccuracyReport {
    pub mode: &'static str,
    pub points: Vec<AccuracyPoint>,
    pub verified_error_pt: Dist,
    pub lost: usize,
    pub within_3pt: usize,
    pub within_6pt: usize,
    pub within_11pt: usize,
}

/// Number of pixels whose channel difference exceeds `thr` (sampled on every 2nd pixel).
pub fn changed_pixels(a: &RgbImage, b: &RgbImage, thr: i32) -> u64 {
    if a.dimensions() != b.dimensions() {
        return u64::MAX;
    }
    let (w, h) = a.dimensions();
    let mut n = 0u64;
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let (p, q) = (a.get_pixel(x, y), b.get_pixel(x, y));
            if (0..3).any(|c| (p[c] as i32 - q[c] as i32).abs() > thr) {
                n += 1;
            }
        }
    }
    n * 4
}

impl Actions {
    fn frames_total(&self) -> Result<u64> {
        let st = self.frames.as_ref().and_then(|f| f.stats());
        match st {
            Some(s) => Ok(s.frames_total),
            None => bail!("this frame source has no live statistics (use source = \"tcp\")"),
        }
    }

    /// Watch the stream for `secs`: frame rate, inter-frame gaps, frame sizes (resolution and
    /// orientation changes show up as extra entries).
    pub fn probe_frames(&mut self, secs: f64, save: Option<PathBuf>) -> Result<FramesReport> {
        if self.frames.is_none() {
            bail!(crate::NO_FRAMES);
        }
        let start = Instant::now();
        let first = self.frames_total()?;
        let mut last_total = first;
        let mut last_t = start;
        let mut gaps = vec![];
        let mut sizes: Vec<(u32, u32)> = vec![];
        let mut changes = 0usize;
        let mut last_sample = start - Duration::from_secs(1);
        while start.elapsed().as_secs_f64() < secs {
            let t = self.frames_total()?;
            let now = Instant::now();
            if t != last_total {
                let n = (t - last_total) as f64;
                gaps.push(now.duration_since(last_t).as_secs_f64() * 1000.0 / n);
                last_total = t;
                last_t = now;
                if now.duration_since(last_sample) > Duration::from_millis(250) {
                    if let Ok(f) = self.frames.as_deref_mut().unwrap().latest() {
                        let d = f.image.dimensions();
                        if sizes.last() != Some(&d) {
                            if !sizes.is_empty() {
                                changes += 1;
                            }
                            sizes.push(d);
                        }
                    }
                    last_sample = Instant::now();
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let el = start.elapsed().as_secs_f64();
        let frames = last_total - first;
        let mut saved = None;
        if let Some(p) = save {
            let f = self.frames.as_deref_mut().unwrap().latest()?;
            f.image.save(&p)?;
            saved = Some(p);
        }
        Ok(FramesReport {
            seconds: el,
            frames,
            fps: frames as f64 / el,
            interval_ms: dist(&gaps),
            sizes,
            size_changes: changes,
            connected: self.frames.as_ref().and_then(|f| f.stats()).is_some_and(|s| s.connected),
            saved,
        })
    }

    /// Command → picture latency: nudge the pointer by one HID report and time how long until a
    /// frame that differs from the one before arrives. Needs the pointer visible (AssistiveTouch on).
    pub fn measure_latency(&mut self, runs: usize) -> Result<LatencyReport> {
        if self.frames.is_none() {
            bail!(crate::NO_FRAMES);
        }
        self.require_route()?;
        self.wake_frames();
        let s = self.motion.cfg.screen;
        // Park the pointer mid-screen (open loop) so ±10 count nudges stay on screen.
        self.motion.move_to(&mut crate::ClientMouse(&mut self.client), Point::new(s.w / 2.0, s.h / 2.0))?;
        self.client.command("pace 10 auto").ok();
        std::thread::sleep(Duration::from_millis(800));
        // A larger nudge and threshold than before: 10 counts moved the pointer only a few points and
        // 40-52 changed pixels were also reachable by hover/fade noise.
        const LAT_DX: i32 = 40;
        const LAT_MIN_PX: u64 = 150;
        let (mut lat, mut acks, mut changed) = (vec![], vec![], vec![]);
        let mut timeouts = 0;
        for i in 0..runs {
            // Wait for a quiet stream (no new frame for 500 ms, at most 5 s) so the baseline
            // is the settled picture.
            let give_up = Instant::now() + Duration::from_secs(5);
            let mut seen = self.frames_total()?;
            let mut quiet_since = Instant::now();
            while quiet_since.elapsed() < Duration::from_millis(500) && Instant::now() < give_up {
                std::thread::sleep(Duration::from_millis(20));
                let t = self.frames_total()?;
                if t != seen {
                    seen = t;
                    quiet_since = Instant::now();
                }
            }
            let base = self.frames.as_deref_mut().unwrap().latest()?;
            let base_total = self.frames_total()?;
            let dx = if i % 2 == 0 { LAT_DX } else { -LAT_DX };
            let t0 = Instant::now();
            self.client.command(&format!("move {dx} 0"))?;
            let ack = t0.elapsed();
            let mut got = None;
            let mut cur = base_total;
            while t0.elapsed() < Duration::from_millis(3000) {
                let t = self.frames_total()?;
                if t != cur {
                    cur = t;
                    let f = self.frames.as_deref_mut().unwrap().latest()?;
                    let n = changed_pixels(&base.image, &f.image, 30);
                    if n >= LAT_MIN_PX {
                        got = Some((t0.elapsed(), n));
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            match got {
                Some((d, n)) => {
                    lat.push(d.as_secs_f64() * 1000.0);
                    acks.push(ack.as_secs_f64() * 1000.0);
                    changed.push(n);
                }
                None => timeouts += 1,
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        self.motion.forget();
        Ok(LatencyReport { runs, timeouts, latency_ms: dist(&lat), samples_ms: lat, ack_ms: dist(&acks), changed_px: changed })
    }

    /// Pointer placement accuracy: move to each target (closed loop if configured), wait for the
    /// picture to settle, then locate the pointer again in a fresh frame (global search, no
    /// hint from the loop) and compare with the target. Never clicks.
    pub fn measure_accuracy(&mut self, targets: &[Point], save_dir: Option<PathBuf>) -> Result<AccuracyReport> {
        if self.frames.is_none() {
            bail!(crate::NO_FRAMES);
        }
        self.wake_frames();
        let mode = if self.closed_loop_enabled() { "closed_loop" } else { "open_loop" };
        let s = self.motion.cfg.screen;
        let live = self.live_frames();
        let mut pts = vec![];
        for (i, &t) in targets.iter().enumerate() {
            let mut p = AccuracyPoint { target: t, loop_observed: None, loop_error_pt: None, corrections: 0, verified: None, verified_error_pt: None, error: None };
            match self.move_to(t.x, t.y) {
                Ok(rep) => {
                    p.loop_observed = rep.observed;
                    p.loop_error_pt = rep.error_pt;
                    p.corrections = rep.corrections;
                    // Let the picture catch up, then take a frame newer than the settle time.
                    let t_move = std::time::SystemTime::now();
                    std::thread::sleep(Duration::from_millis(self.cfg.vision.settle_ms.max(300)));
                    let deadline = Instant::now() + Duration::from_millis(1500);
                    let src = self.frames.as_deref_mut().unwrap();
                    let f = loop {
                        let f = src.latest()?;
                        if !live || f.captured >= t_move || Instant::now() > deadline {
                            break f;
                        }
                        std::thread::sleep(Duration::from_millis(30));
                    };
                    let map = ScreenMap::detect(&f.image, s.w, s.h);
                    let d = self
                        .cfg
                        .vision
                        .detector
                        .detect_opts(&f.image, &map, Some((t.x, t.y)), None, true);
                    if let Some(d) = d {
                        let q = Point::new(d.x_pt, d.y_pt);
                        p.verified = Some(q);
                        p.verified_error_pt = Some(q.dist(&t));
                    }
                    if let Some(dir) = &save_dir {
                        std::fs::create_dir_all(dir)?;
                        f.image.save(dir.join(format!("acc-{i:02}.png")))?;
                    }
                }
                Err(e) => p.error = Some(format!("{e:#}")),
            }
            pts.push(p);
        }
        let errs: Vec<f64> = pts.iter().filter_map(|p| p.verified_error_pt).collect();
        let within = |r: f64| errs.iter().filter(|e| **e <= r).count();
        Ok(AccuracyReport {
            mode,
            lost: pts.len() - errs.len(),
            within_3pt: within(3.0),
            within_6pt: within(6.0),
            within_11pt: within(11.0),
            verified_error_pt: dist(&errs),
            points: pts,
        })
    }
}
