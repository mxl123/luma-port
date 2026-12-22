use std::{
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::{Duration, SystemTime},
};

use anyhow::{anyhow, ensure, Context, Result};
use image::RgbImage;
use iphone_mcp_motion::Screen;
use iphone_mcp_vision::{Frame, FrameSource, ScreenMap};

/// Frame pixels, capture timestamp, sequence number, connection generation.
/// Both MCP and vision see the same immutable buffer without a JPEG round trip.
pub type Snapshot = (Arc<RgbImage>, SystemTime, u64, u64);
pub(super) type FrameReader = Arc<dyn Fn() -> Result<Snapshot> + Send + Sync>;

#[derive(Clone, Copy)]
struct Stream {
    generation: u64,
    seq: u64,
    dimensions: (u32, u32),
    screen: Screen,
    visual: bool,
}

pub(super) struct Guard {
    latest: FrameReader,
    epoch: Arc<AtomicU64>,
    admitted: AtomicU64,
    stream: Mutex<Option<Stream>>,
}

impl Guard {
    pub fn new(latest: FrameReader, epoch: Arc<AtomicU64>) -> Arc<Self> {
        Arc::new(Self {
            latest,
            epoch,
            admitted: AtomicU64::new(0),
            stream: Mutex::new(None),
        })
    }

    pub fn admit(&self, epoch: u64) -> bool {
        self.admitted.swap(epoch, SeqCst) != epoch
    }

    fn check(&self) -> Result<()> {
        let current = self.epoch.load(SeqCst);
        ensure!(
            current & 1 == 0 && current == self.admitted.load(SeqCst),
            "safety_hold: 操作已被中断"
        );
        Ok(())
    }

    // Called *after* a possible reconnect and immediately before writing a line.
    // Always let a swipe release its button, even while paused.
    pub fn before_send(&self, line: &str) -> Result<()> {
        match line.split_ascii_whitespace().next() {
            Some("status" | "release" | "releaseall") => return Ok(()),
            Some("press" | "click") => {
                let stream = *self.stream.lock().map_err(|_| anyhow!("画面状态异常"))?;
                if let Some(s) = stream.filter(|s| s.visual) {
                    let (frame, _) = self.read()?;
                    ensure!(
                        frame.age() <= Duration::from_millis(800),
                        "投屏画面过期，已取消按下操作"
                    );
                    ensure!(
                        !ScreenMap::detect(&frame.image, s.screen.w, s.screen.h).landscape(),
                        "屏幕方向已变化，已取消按下操作"
                    );
                }
            }
            _ => {}
        }
        self.check()
    }

    /// Reconnection or geometry changes invalidate the cached pointer. During
    /// an action they invalidate the evidence for pressing on that screen.
    pub fn begin_frames(&self, visual: bool, screen: Screen) -> Result<bool> {
        let stream = match (self.latest)() {
            Ok((image, _, seq, generation)) => {
                ensure!(
                    !ScreenMap::detect(&image, screen.w, screen.h).landscape(),
                    "坐标控制仅支持手机竖屏"
                );
                Some(Stream {
                    seq,
                    generation,
                    dimensions: image.dimensions(),
                    screen,
                    visual,
                })
            }
            Err(_) if !visual => None,
            Err(e) => return Err(e.context("请先连接屏幕镜像，再使用视觉定位")),
        };
        let mut previous = self.stream.lock().map_err(|_| anyhow!("画面状态异常"))?;
        let changed = match (*previous, stream) {
            (Some(a), Some(b)) => {
                a.generation != b.generation || a.dimensions != b.dimensions || a.seq > b.seq
            }
            (None, None) => false,
            _ => true,
        };
        *previous = stream;
        Ok(changed)
    }

    fn read(&self) -> Result<(Frame, Option<u64>)> {
        self.check()?;
        let (image, captured, seq, generation) = (self.latest)()?;
        let mut state = self.stream.lock().map_err(|_| anyhow!("画面状态异常"))?;
        let stream = state.as_mut().context("未连接投屏")?;
        ensure!(
            generation == stream.generation
                && seq >= stream.seq
                && image.dimensions() == stream.dimensions,
            "镜像连接或画面尺寸已变化，已取消动作，请重新截图"
        );
        stream.seq = seq;
        Ok((
            Frame {
                image,
                captured,
                seq,
            },
            Some(generation),
        ))
    }
}

struct SharedFrames(Arc<Guard>);

pub(super) fn source(guard: Arc<Guard>) -> Box<dyn FrameSource> {
    Box::new(SharedFrames(guard))
}

impl FrameSource for SharedFrames {
    fn latest(&mut self) -> Result<Frame> {
        Ok(self.0.read()?.0)
    }

    fn latest_with_generation(&mut self) -> Result<(Frame, Option<u64>)> {
        self.0.read()
    }

    fn describe(&self) -> String {
        "LumaPort".into()
    }
}
