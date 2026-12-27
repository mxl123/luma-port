//! One in-flight desktop gesture. Coalesce moves, never enqueue clicks.
//! Blocking I/O and positioning live on a worker, not the egui thread.
use super::*;
use iphone_mcp_motion::Point;
use std::sync::Condvar;

const HOLD_LIMIT: Duration = Duration::from_secs(10);
const RELEASE_LIMIT: Duration = Duration::from_millis(900);
const TAP_GRACE: Duration = Duration::from_millis(85);

struct Sample {
    at: Point,
    changed: bool,
    moved: bool,
    released: Option<Instant>,
    cancelled: bool,
}

pub struct Gesture {
    from: Point,
    started: Instant,
    pause_epoch: u64,
    stream: u64,
    fast: bool,
    pixels: (u32, u32),
    size: (u32, u32),
    latest: Mutex<Sample>,
    wake: Condvar,
}

impl Gesture {
    pub fn update(&self, at: Point, released: bool) {
        let mut sample = self.latest.lock().unwrap();
        if sample.released.is_some() || sample.cancelled {
            return;
        }
        if sample.at != at || released {
            sample.moved |= at != self.from;
            sample.at = at;
            sample.changed = true;
            if released {
                sample.released = Some(Instant::now());
            }
            self.wake.notify_one();
        }
    }

    pub fn cancel(&self) {
        self.latest.lock().unwrap().cancelled = true;
        self.wake.notify_one();
    }

    fn validate(&self, sample: &Sample) -> Result<()> {
        ensure!(!sample.cancelled, "已取消手势");
        ensure!(
            self.started.elapsed() < HOLD_LIMIT,
            "已超过长按上限，请松开鼠标"
        );
        ensure!(
            sample.released.is_none_or(|t| t.elapsed() < RELEASE_LIMIT),
            "定位时间过长，已取消过期手势"
        );
        Ok(())
    }

    pub(super) fn check(&self, latest: &FrameReader) -> Result<()> {
        self.validate(&self.latest.lock().unwrap())?;
        let (image, _, _, stream) = latest()?;
        ensure!(
            stream == self.stream && image.dimensions() == self.pixels,
            "投屏已变化，已取消手势"
        );
        Ok(())
    }

    fn next(&self, guard: &Guard, first: bool) -> Result<(Point, bool)> {
        loop {
            guard.check()?;
            let mut sample = self.latest.lock().unwrap();
            self.validate(&sample)?;
            let elapsed = self.started.elapsed();
            if sample.changed || (first && elapsed >= TAP_GRACE) {
                ensure!(
                    !(first && sample.moved && sample.released.is_some() && sample.at == self.from),
                    "拖动已回到起点，未发送点击"
                );
                sample.changed = false;
                return Ok((sample.at, sample.released.is_some()));
            }
            let tick = Duration::from_millis(16);
            let wait = if first {
                tick.min(TAP_GRACE.saturating_sub(elapsed))
            } else {
                tick
            };
            let _ = self.wake.wait_timeout(sample, wait).unwrap();
        }
    }
}

impl Control {
    pub fn begin_gesture(
        &self,
        from: Point,
        stream: u64,
        pixels: (u32, u32),
        size: (u32, u32),
        fast: bool,
    ) -> Arc<Gesture> {
        Arc::new(Gesture {
            from,
            started: Instant::now(),
            pause_epoch: self.epoch.load(SeqCst),
            stream,
            fast,
            pixels,
            size,
            latest: Mutex::new(Sample {
                at: from,
                changed: false,
                moved: false,
                released: None,
                cancelled: false,
            }),
            wake: Condvar::new(),
        })
    }

    pub fn run_gesture(&self, gesture: Arc<Gesture>) -> Result<()> {
        let mut state = self.try_lock()?;
        // The opt-in estimate is local to preview gestures. An MCP request
        // always uses its own (visual) mode and a new pointer proof.
        let fast = state.fast || gesture.fast;
        let session = self.admit(&mut state, gesture.pause_epoch, fast)?;
        ensure!(
            !gesture.fast || session.actions.motion().cfg.calibrated,
            "当前设备尚未校准，请使用视觉校正"
        );
        let screen = session.actions.motion().cfg.screen;
        ensure!(
            gesture.size == (screen.w as u32, screen.h as u32),
            "坐标已变化，已取消手势"
        );
        gesture.check(&self.latest)?;
        if session.guard.begin_frames(!fast, screen)? {
            session.reset_pointer(fast);
        }
        let guard = session.guard.clone();
        guard.set_gesture(Some(gesture.clone()));
        let mut first = true;
        let result = session.actions.desktop_pointer(gesture.from, || {
            gesture.next(&guard, std::mem::take(&mut first))
        });
        guard.set_gesture(None);
        if result.is_ok() {
            session.last_pointer = Some(Instant::now());
        } else {
            session.reset_pointer(fast);
        }
        self.checked(&mut state, result)
    }
}
