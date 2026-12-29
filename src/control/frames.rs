use crate::i18n::msg;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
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

/// A tap can move the cursor for many frames before the click. Pin the
/// observation to the last frame just before the actual command write.
pub(super) struct Observation {
    pub video: crate::Video,
    pub frame: Arc<crate::video::Frame>,
}

pub(super) struct Guard {
    latest: FrameReader,
    epoch: Arc<AtomicU64>,
    admitted: AtomicU64,
    dragging: AtomicBool,
    verifying: AtomicBool,
    composing: AtomicBool,
    stream: Mutex<Option<Stream>>,
    gesture: Mutex<Option<Arc<super::Gesture>>>,
    observation: Mutex<Option<Observation>>,
}

impl Guard {
    pub fn new(latest: FrameReader, epoch: Arc<AtomicU64>) -> Arc<Self> {
        Arc::new(Self {
            latest,
            epoch,
            admitted: AtomicU64::new(0),
            dragging: AtomicBool::new(false),
            verifying: AtomicBool::new(false),
            composing: AtomicBool::new(false),
            stream: Mutex::new(None),
            gesture: Mutex::new(None),
            observation: Mutex::new(None),
        })
    }

    pub fn admit(&self, epoch: u64) -> bool {
        self.admitted.swap(epoch, SeqCst) != epoch
    }

    pub(super) fn verifying(&self, active: bool) {
        self.verifying.store(active, SeqCst);
    }

    pub(super) fn composing(&self, active: bool) {
        self.composing.store(active, SeqCst);
    }

    pub(super) fn verification_frame(&self) -> Result<Frame> {
        Ok(self.read()?.0)
    }

    pub(super) fn observe(&self, value: Option<Observation>) -> Option<Observation> {
        std::mem::replace(&mut *self.observation.lock().unwrap(), value)
    }

    pub(super) fn set_gesture(&self, gesture: Option<Arc<super::Gesture>>) {
        *self.gesture.lock().unwrap() = gesture;
    }

    pub(super) fn check(&self) -> Result<()> {
        let current = self.epoch.load(SeqCst);
        ensure!(
            current & 1 == 0 && current == self.admitted.load(SeqCst),
            "safety_hold: 操作已被中断"
        );
        if let Some(gesture) = self.gesture.lock().unwrap().as_ref() {
            gesture.check(&self.latest)?;
        }
        Ok(())
    }

    // Called *after* a possible reconnect and immediately before writing a line.
    // Always let a swipe release its button, even while paused.
    pub fn before_send(&self, line: &str) -> Result<()> {
        let verb = line.split_ascii_whitespace().next();
        if matches!(verb, Some("release" | "releaseall")) {
            self.dragging.store(false, SeqCst);
            return Ok(());
        }
        if verb == Some("status") {
            return Ok(());
        }
        let pressing = matches!(verb, Some("press" | "click"));
        let composing = self.composing.load(SeqCst);
        if composing {
            // The link passes bare "move" for a cancellation poll while it
            // waits for a type acknowledgement. A real move has arguments.
            ensure!(
                line == "move"
                    || line.starts_with("type ")
                    || matches!(line.as_bytes(), [b'k', b'e', b'y', b' ', b'1'..=b'9']),
                msg::HAN_STOPPED
            );
        }
        let verifying = self.verifying.load(SeqCst);
        if verifying {
            ensure!(matches!(verb, Some("move" | "pace")), msg::VERIFY_ONLY);
        }
        // The timed drag also calls this hook with "move" between segments.
        // Check the same stream throughout, including a rotate-and-return.
        if pressing || self.dragging.load(SeqCst) || verifying || composing {
            let stream = *self.stream.lock().map_err(|_| anyhow!(msg::FRAME_ERROR))?;
            if let Some(s) = stream {
                let (frame, _) = self.read()?;
                if composing {
                    ensure!(frame.age() <= Duration::from_millis(1500), msg::HAN_STREAM);
                }
                if pressing {
                    let max_age = Duration::from_millis(if s.visual { 800 } else { 1500 });
                    ensure!(frame.age() <= max_age, msg::FRAME_EXPIRED);
                }
                ensure!(
                    !ScreenMap::detect(&frame.image, s.screen.w, s.screen.h).landscape(),
                    msg::ORIENTATION_CHANGED
                );
            }
        }
        if let Some(obs) = self.observation.lock().unwrap().as_mut() {
            let latest = obs.video.latest()?;
            ensure!(
                latest.epoch == obs.frame.epoch
                    && latest.rgb.dimensions() == obs.frame.rgb.dimensions(),
                msg::MIRROR_CHANGED
            );
            if line.starts_with("click ") {
                obs.frame = latest;
            }
        }
        self.check()?;
        if verb == Some("press") {
            self.dragging.store(true, SeqCst);
        }
        Ok(())
    }

    /// Reconnection or geometry changes invalidate the cached pointer. During
    /// an action they invalidate the evidence for pressing on that screen.
    pub fn begin_frames(&self, visual: bool, screen: Screen) -> Result<bool> {
        let stream = match (self.latest)() {
            Ok((image, _, seq, generation)) => {
                ensure!(
                    !ScreenMap::detect(&image, screen.w, screen.h).landscape(),
                    msg::PORTRAIT_ONLY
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
            Err(e) => return Err(e.context(msg::MIRROR_FIRST)),
        };
        let mut previous = self.stream.lock().map_err(|_| anyhow!(msg::FRAME_ERROR))?;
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
        let mut state = self.stream.lock().map_err(|_| anyhow!(msg::FRAME_ERROR))?;
        let stream = state.as_mut().context(msg::NO_MIRROR)?;
        ensure!(
            generation == stream.generation
                && seq >= stream.seq
                && image.dimensions() == stream.dimensions,
            msg::STREAM_CHANGED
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

struct SharedFrames(Arc<Guard>, Option<crate::Video>);

pub(super) fn source(guard: Arc<Guard>) -> Box<dyn FrameSource> {
    Box::new(SharedFrames(guard, None))
}

pub(super) fn live_source(guard: Arc<Guard>, video: crate::Video) -> Box<dyn FrameSource> {
    Box::new(SharedFrames(guard, Some(video)))
}

impl FrameSource for SharedFrames {
    fn latest(&mut self) -> Result<Frame> {
        Ok(self.0.read()?.0)
    }

    fn latest_with_generation(&mut self) -> Result<(Frame, Option<u64>)> {
        self.0.read()
    }

    fn wait_for_newer(&self, seq: Option<u64>, budget: Duration) {
        if let Some(video) = &self.1 {
            video.wait_for_newer(seq, budget);
        } else {
            std::thread::sleep(budget);
        }
    }

    fn session_bound(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        "LumaPort".into()
    }
}
