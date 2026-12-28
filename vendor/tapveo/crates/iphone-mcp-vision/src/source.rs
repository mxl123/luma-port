// Modified by LumaPort: share immutable pixel buffers with the renderer and MCP.
//! Frame sources.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context, Result};
use image::RgbImage;

#[derive(Clone)]
pub struct Frame {
    pub image: Arc<RgbImage>,
    /// When the frame was produced (file mtime / arrival time).
    pub captured: SystemTime,
    pub seq: u64,
}

impl Frame {
    pub fn age(&self) -> Duration {
        SystemTime::now().duration_since(self.captured).unwrap_or_default()
    }
}

/// Anything that can hand out "the newest frame".
pub trait FrameSource: Send {
    fn latest(&mut self) -> Result<Frame>;
    /// Blocking vision workers can wake early on a change. Always call
    /// `latest` again to validate the session and read the actual frame.
    fn wait_for_newer(&self, _seq: Option<u64>, budget: Duration) {
        std::thread::sleep(budget);
    }
    /// Return a frame and its exact connection generation from one acquisition.
    /// Sources without connection identity conservatively return no generation.
    fn latest_with_generation(&mut self) -> Result<(Frame, Option<u64>)> {
        Ok((self.latest()?, None))
    }
    fn describe(&self) -> String;
    /// The in-process receiver timestamps complete frames on arrival. A read
    /// error on this source means the session was invalidated or cancelled.
    fn session_bound(&self) -> bool { false }
    /// Stream health (live sources only).
    fn stats(&self) -> Option<StreamStats> {
        None
    }
    /// Independent, read-only access to a live source, if supported.
    fn observer(&self) -> Option<LiveObserver> { None }
}

fn decode(bytes: &[u8]) -> Result<RgbImage> {
    Ok(image::load_from_memory(bytes)?.to_rgb8())
}

/// One image file, re-read on every call. Works with writers that overwrite the file per frame
/// (GStreamer `multifilesink location=frame.jpg`): a half-written file fails to decode and is
/// retried a few times.
pub struct ImageFileSource {
    path: PathBuf,
    seq: u64,
    pub max_age: Option<Duration>,
}

impl ImageFileSource {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), seq: 0, max_age: None }
    }
}

impl FrameSource for ImageFileSource {
    fn latest(&mut self) -> Result<Frame> {
        let mut last_err = anyhow!("unreadable");
        for _ in 0..5 {
            let meta = std::fs::metadata(&self.path).with_context(|| format!("frame file {}", self.path.display()))?;
            let captured = meta.modified().unwrap_or_else(|_| SystemTime::now());
            match std::fs::read(&self.path).map_err(anyhow::Error::from).and_then(|b| decode(&b)) {
                Ok(image) => {
                    let age = SystemTime::now().duration_since(captured).unwrap_or_default();
                    if let Some(max) = self.max_age {
                        if age > max {
                            bail!("frame file {} is stale ({:.1}s old): is the mirroring running?", self.path.display(), age.as_secs_f64());
                        }
                    }
                    self.seq += 1;
                    return Ok(Frame { image: image.into(), captured, seq: self.seq });
                }
                Err(e) => last_err = e,
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(last_err.context(format!("decode {}", self.path.display())))
    }
    fn describe(&self) -> String {
        format!("file:{}", self.path.display())
    }
}

fn is_image(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("png" | "jpg" | "jpeg")
    )
}

/// A directory of images. `replay = false`: newest by mtime each call. `replay = true`: files in
/// name order, one per call, sticking at the last (for tests and offline runs).
pub struct DirSource {
    dir: PathBuf,
    replay: bool,
    idx: usize,
    seq: u64,
}

impl DirSource {
    pub fn new(dir: impl Into<PathBuf>, replay: bool) -> Self {
        Self { dir: dir.into(), replay, idx: 0, seq: 0 }
    }
    fn files(&self) -> Result<Vec<(PathBuf, SystemTime)>> {
        let mut v: Vec<_> = std::fs::read_dir(&self.dir)
            .with_context(|| format!("frame dir {}", self.dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_image(p))
            .map(|p| {
                let t = std::fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
                (p, t)
            })
            .collect();
        v.sort();
        Ok(v)
    }
}

impl FrameSource for DirSource {
    fn latest(&mut self) -> Result<Frame> {
        let files = self.files()?;
        if files.is_empty() {
            bail!("no PNG/JPEG files in {}", self.dir.display());
        }
        let (path, t) = if self.replay {
            let i = self.idx.min(files.len() - 1);
            self.idx += 1;
            files[i].clone()
        } else {
            files.iter().max_by_key(|(_, t)| *t).cloned().expect("non-empty")
        };
        let image = decode(&std::fs::read(&path)?).with_context(|| format!("decode {}", path.display()))?;
        self.seq += 1;
        Ok(Frame { image: image.into(), captured: t, seq: self.seq })
    }
    fn describe(&self) -> String {
        format!("dir:{}{}", self.dir.display(), if self.replay { " (replay)" } else { "" })
    }
}

/// Splits a byte stream of concatenated JPEG images (SOI `FFD8` … EOI `FFD9`).
#[derive(Default)]
pub struct JpegSplitter {
    buf: Vec<u8>,
}

impl JpegSplitter {
    /// Feed bytes; returns complete JPEG images found so far.
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            let Some(start) = find(&self.buf, &[0xFF, 0xD8, 0xFF], 0) else {
                // keep a possible partial marker
                let keep = self.buf.len().min(2);
                self.buf.drain(..self.buf.len() - keep);
                break;
            };
            let Some(end) = find(&self.buf, &[0xFF, 0xD9], start + 2) else {
                self.buf.drain(..start);
                break;
            };
            out.push(self.buf[start..end + 2].to_vec());
            self.buf.drain(..end + 2);
        }
        out
    }
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if h.len() < n.len() {
        return None;
    }
    (from..=h.len() - n.len()).find(|&i| &h[i..i + n.len()] == n)
}

#[derive(Default)]
struct Inner {
    newest: Option<LiveFrame>,
    seq: u64,
    epoch: u64,
    err: Option<String>,
    connected: bool,
    /// Arrival times of recent frames (for the frame-rate estimate).
    arrivals: VecDeque<Instant>,
    subscribers: Vec<MeasurementSender>,
}

struct MeasurementSender {
    tx: SyncSender<LiveFrame>,
    overflow: Arc<AtomicBool>,
}

type Shared = Arc<Mutex<Inner>>;

/// A complete JPEG and the host read-return time for the chunk completing it.
/// Frames completed in the same read share a timestamp; neither individual arrival
/// times nor phone capture times can be recovered from this stream.
#[derive(Clone, Debug)]
pub struct LiveFrame {
    pub jpeg: Arc<[u8]>,
    pub epoch: u64,
    pub seq: u64,
    pub received_at: SystemTime,
    pub received_instant: Instant,
}

impl LiveFrame {
    pub fn age(&self) -> Duration { self.received_instant.elapsed() }
    /// Parse JPEG dimensions on demand, without decoding pixels.
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        image::ImageReader::with_format(std::io::Cursor::new(&self.jpeg), image::ImageFormat::Jpeg).into_dimensions().ok()
    }
}

/// A coherent connection/frame snapshot. An old frame can remain after disconnect;
/// compare its epoch with the connection epoch before using it.
#[derive(Clone, Debug)]
pub struct LiveSnapshot {
    pub connected: bool,
    pub epoch: u64,
    pub frame: Option<LiveFrame>,
    pub last_error: Option<String>,
}

impl LiveSnapshot {
    pub fn fresh_frame(&self, max_age: Duration) -> Option<&LiveFrame> {
        self.frame.as_ref().filter(|f| self.connected && f.epoch == self.epoch && f.age() <= max_age)
    }
}

/// Cloneable latest-only observer; it never performs device or input operations.
#[derive(Clone)]
pub struct LiveObserver { shared: Shared }

impl LiveObserver {
    pub fn snapshot(&self) -> LiveSnapshot {
        let g = self.shared.lock().unwrap();
        LiveSnapshot { connected: g.connected, epoch: g.epoch, frame: g.newest.clone(), last_error: g.err.clone() }
    }

    /// Subscribe from this point onward. A full queue invalidates the measurement;
    /// the reader thread never waits for the consumer.
    pub fn subscribe(&self, capacity: usize) -> MeasurementSubscription {
        let (tx, rx) = mpsc::sync_channel(capacity);
        let overflow = Arc::new(AtomicBool::new(false));
        let mut g = self.shared.lock().unwrap();
        let epoch = g.epoch;
        let next_seq = g.seq.saturating_add(1);
        g.subscribers.push(MeasurementSender { tx, overflow: overflow.clone() });
        MeasurementSubscription { rx, overflow, shared: self.shared.clone(), epoch, next_seq }
    }
}

/// A measurement becomes invalid on overflow, a sequence gap or connection change.
pub struct MeasurementSubscription {
    rx: Receiver<LiveFrame>,
    overflow: Arc<AtomicBool>,
    shared: Shared,
    epoch: u64,
    next_seq: u64,
}

impl MeasurementSubscription {
    /// Returns immediately. An error is terminal for this measurement.
    pub fn try_next(&mut self) -> Result<Option<LiveFrame>> {
        if self.overflow.load(Ordering::Acquire) { bail!("measurement frame queue overflow"); }
        self.check_valid()?;
        match self.rx.try_recv() {
            Ok(frame) => {
                if frame.epoch != self.epoch || frame.seq != self.next_seq {
                    bail!("measurement frame sequence discontinuity");
                }
                self.next_seq = frame.seq.saturating_add(1);
                self.check_valid()?;
                Ok(Some(frame))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => bail!("measurement frame stream closed"),
        }
    }

    /// Check again at measurement completion, including when no frame was read.
    pub fn check_valid(&self) -> Result<()> {
        let g = self.shared.lock().unwrap();
        if self.overflow.load(Ordering::Acquire) { bail!("measurement frame queue overflow"); }
        if !g.connected || g.epoch != self.epoch { bail!("measurement stream connection changed"); }
        Ok(())
    }
}

/// Health of a live stream, for `screen-info` / the `frames` command.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StreamStats {
    pub connected: bool,
    pub frames_total: u64,
    /// Frames per second over the last ~2 s (0 when the picture is static: iOS only sends
    /// frames when the screen changes).
    pub fps_2s: f64,
    /// Time since the newest frame arrived.
    pub last_frame_age_ms: Option<u64>,
    pub last_error: Option<String>,
}

fn record_frame(sh: &Shared, jpeg: Vec<u8>, received_at: SystemTime, now: Instant) {
    let mut g = sh.lock().unwrap();
    g.seq += 1;
    g.newest = Some(LiveFrame { jpeg: jpeg.into(), epoch: g.epoch, seq: g.seq, received_at, received_instant: now });
    let frame = g.newest.as_ref().unwrap().clone();
    g.subscribers.retain(|s| match s.tx.try_send(frame.clone()) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => { s.overflow.store(true, Ordering::Release); false }
        Err(TrySendError::Disconnected(_)) => false,
    });
    g.arrivals.push_back(now);
    while g.arrivals.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(10)) {
        g.arrivals.pop_front();
    }
}

/// Newest JPEG from a stream, read by a background thread (only the newest bytes are kept;
/// decoding happens on `latest()`).
pub struct MjpegStreamSource {
    desc: String,
    shared: Shared,
    child: Option<Child>,
    /// Frames older than this are an error (`None` = never stale). The mirrored picture only
    /// changes when the iPhone screen changes, so a live TCP stream defaults to `None`.
    pub max_age: Duration,
    /// Keep serving a frame older than `max_age` while the stream connection is up (static screen).
    pub static_ok: bool,
}

impl MjpegStreamSource {
    pub fn from_reader(desc: impl Into<String>, mut r: impl Read + Send + 'static) -> Self {
        let shared: Shared = Arc::new(Mutex::new(Inner::default()));
        let sh = shared.clone();
        { let mut g = sh.lock().unwrap(); g.connected = true; g.epoch += 1; }
        std::thread::spawn(move || {
            let mut sp = JpegSplitter::default();
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                match r.read(&mut chunk) {
                    Ok(0) => {
                        let mut g = sh.lock().unwrap();
                        g.err = Some("stream ended".into());
                        g.connected = false;
                        g.epoch += 1;
                        break;
                    }
                    Ok(n) => {
                        let received_at = SystemTime::now();
                        let received_instant = Instant::now();
                        for frame in sp.push(&chunk[..n]) { record_frame(&sh, frame, received_at, received_instant); }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => {
                        let mut g = sh.lock().unwrap();
                        g.err = Some(e.to_string());
                        g.connected = false;
                        g.epoch += 1;
                        break;
                    }
                }
            }
        });
        Self { desc: desc.into(), shared, child: None, max_age: Duration::from_secs(5), static_ok: false }
    }

    /// Connect to a TCP server that sends concatenated JPEGs (GStreamer `tcpserversink`).
    /// Reconnects forever (UxPlay may be restarted, the server only exists while it runs).
    pub fn connect_tcp(addr: impl Into<String>) -> Self {
        let addr: String = addr.into();
        let shared: Shared = Arc::new(Mutex::new(Inner::default()));
        let (sh, a) = (shared.clone(), addr.clone());
        std::thread::spawn(move || {
            let mut chunk = vec![0u8; 256 * 1024];
            loop {
                let mut stream = match std::net::TcpStream::connect(&a) {
                    Ok(s) => s,
                    Err(e) => {
                        let mut g = sh.lock().unwrap();
                        g.connected = false;
                        g.err = Some(format!("connect {a}: {e} (is UxPlay running with the live sink?)"));
                        drop(g);
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                {
                    let mut g = sh.lock().unwrap();
                    g.connected = true;
                    g.epoch += 1;
                    g.err = None;
                }
                let mut sp = JpegSplitter::default();
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            let received_at = SystemTime::now();
                            let received_instant = Instant::now();
                            for frame in sp.push(&chunk[..n]) { record_frame(&sh, frame, received_at, received_instant); }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let mut g = sh.lock().unwrap();
                g.connected = false;
                g.epoch += 1;
                g.err = Some(format!("stream from {a} closed"));
                drop(g);
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        Self { desc: format!("tcp:{addr}"), shared, child: None, max_age: Duration::from_secs(5), static_ok: true }
    }

    /// Read a FIFO / file (blocks the reader thread until a writer opens it).
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        let p = path.as_ref().to_path_buf();
        let desc = format!("mjpeg:{}", p.display());
        let (tx, rx) = std::sync::mpsc::channel();
        // Opening a FIFO blocks until a writer appears, so open in the thread.
        let reader = DeferredOpen { path: p, file: None, tx: Some(tx) };
        let s = Self::from_reader(desc, reader);
        let _ = rx.recv_timeout(Duration::from_millis(10));
        Ok(s)
    }

    /// Run a shell command whose stdout is an MJPEG byte stream.
    pub fn spawn(cmd: &str) -> Result<Self> {
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("spawn `{cmd}`"))?;
        let out = child.stdout.take().expect("piped");
        let mut s = Self::from_reader(format!("cmd:{cmd}"), out);
        s.child = Some(child);
        Ok(s)
    }

    pub fn frames_received(&self) -> u64 {
        self.shared.lock().unwrap().seq
    }

    pub fn observer(&self) -> LiveObserver { LiveObserver { shared: self.shared.clone() } }
}

struct DeferredOpen {
    path: PathBuf,
    file: Option<std::fs::File>,
    tx: Option<std::sync::mpsc::Sender<()>>,
}

impl Read for DeferredOpen {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.file.is_none() {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(());
            }
            self.file = Some(std::fs::File::open(&self.path)?);
        }
        self.file.as_mut().expect("opened").read(buf)
    }
}

impl Drop for MjpegStreamSource {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl FrameSource for MjpegStreamSource {
    fn latest(&mut self) -> Result<Frame> {
        Ok(self.latest_with_generation()?.0)
    }
    fn latest_with_generation(&mut self) -> Result<(Frame, Option<u64>)> {
        let (bytes, t, seq, generation, err, connected) = {
            let g = self.shared.lock().unwrap();
            match &g.newest {
                Some(f) => (f.jpeg.clone(), f.received_at, f.seq,
                    (g.connected && f.epoch == g.epoch).then_some(f.epoch), g.err.clone(), g.connected),
                None => bail!(
                    "no frame received yet from {}{}",
                    self.desc,
                    g.err.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
                ),
            }
        };
        let age = SystemTime::now().duration_since(t).unwrap_or_default();
        if age > self.max_age && !(self.static_ok && connected) {
            bail!("newest frame from {} is {:.1}s old{}", self.desc, age.as_secs_f64(), err.map(|e| format!(" ({e})")).unwrap_or_default());
        }
        Ok((Frame { image: decode(&bytes)?.into(), captured: t, seq }, generation))
    }
    fn describe(&self) -> String {
        self.desc.clone()
    }
    fn observer(&self) -> Option<LiveObserver> { Some(MjpegStreamSource::observer(self)) }
    fn stats(&self) -> Option<StreamStats> {
        let g = self.shared.lock().unwrap();
        let now = Instant::now();
        let n = g.arrivals.iter().filter(|t| now.duration_since(**t) <= Duration::from_secs(2)).count();
        Some(StreamStats {
            connected: g.connected,
            frames_total: g.seq,
            fps_2s: n as f64 / 2.0,
            last_frame_age_ms: g.arrivals.back().map(|t| now.duration_since(*t).as_millis() as u64),
            last_error: g.err.clone(),
        })
    }
}

/// Encode for transport (MCP screenshot): optional downscale so the longest side ≤ `max_side`.
/// Returns (bytes, mime type).
pub fn encode_image(img: &RgbImage, max_side: Option<u32>, jpeg_quality: Option<u8>) -> Result<(Vec<u8>, &'static str)> {
    let mut im = img.clone();
    if let Some(m) = max_side {
        let (w, h) = im.dimensions();
        let long = w.max(h);
        if m > 0 && long > m {
            let s = m as f64 / long as f64;
            let (nw, nh) = (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1));
            im = image::imageops::resize(&im, nw, nh, image::imageops::FilterType::Triangle);
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    match jpeg_quality {
        Some(q) => {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q.clamp(1, 100)).encode_image(&im)?;
            Ok((out.into_inner(), "image/jpeg"))
        }
        None => {
            im.write_to(&mut out, image::ImageFormat::Png)?;
            Ok((out.into_inner(), "image/png"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(c: u8) -> Vec<u8> {
        let img = RgbImage::from_pixel(16, 8, image::Rgb([c, c, c]));
        encode_image(&img, None, Some(90)).unwrap().0
    }

    fn scratch(name: &str) -> PathBuf {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-tmp").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn splitter_handles_junk_and_chunking() {
        let (a, b) = (jpeg(10), jpeg(200));
        let mut stream = b"log line\n".to_vec();
        stream.extend(&a);
        stream.extend(b"junk");
        stream.extend(&b);
        let mut sp = JpegSplitter::default();
        let mut got = vec![];
        for ch in stream.chunks(7) {
            got.extend(sp.push(ch));
        }
        assert_eq!(got, vec![a, b]);
    }

    #[test]
    fn mjpeg_source_keeps_newest() {
        let mut stream = jpeg(10);
        stream.extend(jpeg(250));
        let mut s = MjpegStreamSource::from_reader("test", std::io::Cursor::new(stream));
        let t0 = std::time::Instant::now();
        while s.frames_received() < 2 && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let f = s.latest().unwrap();
        assert!(f.image.get_pixel(3, 3)[0] > 200);
    }

    #[test]
    fn tcp_source_reconnects_and_reports_stats() {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let mut s = MjpegStreamSource::connect_tcp(addr);
        // The client may not be connected yet when we start; wait for it, send a frame, drop it.
        let (mut c, _) = l.accept().unwrap();
        c.write_all(&jpeg(10)).unwrap();
        let wait = |s: &MjpegStreamSource, n: u64| {
            let t0 = std::time::Instant::now();
            while s.frames_received() < n && t0.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&s, 1);
        assert_eq!(s.latest().unwrap().seq, 1);
        drop(c);
        // Server side closed: the source reconnects by itself and keeps the last frame.
        let (mut c2, _) = l.accept().unwrap();
        c2.write_all(&[b"junk".as_slice(), &jpeg(250)].concat()).unwrap();
        wait(&s, 2);
        let f = s.latest().unwrap();
        assert!(f.image.get_pixel(1, 1)[0] > 200);
        let st = s.stats().unwrap();
        assert!(st.connected && st.frames_total == 2);
    }

    #[test]
    fn observer_checks_age_and_connection_epoch() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let source = MjpegStreamSource::connect_tcp(listener.local_addr().unwrap().to_string());
        let observer = source.observer();
        let clone = observer.clone();
        let (mut first, _) = listener.accept().unwrap();
        first.write_all(&[jpeg(10), jpeg(250)].concat()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while observer.snapshot().frame.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let initial = clone.snapshot();
        let frame = initial.fresh_frame(Duration::from_secs(1)).unwrap();
        assert_eq!(frame.dimensions(), Some((16, 8)));
        assert!(image::load_from_memory(&frame.jpeg).unwrap().to_rgb8().get_pixel(1, 1)[0] > 200);
        assert!(initial.fresh_frame(Duration::ZERO).is_none());
        let epoch = initial.epoch;
        drop(first);
        while observer.snapshot().connected && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let disconnected = observer.snapshot();
        assert!(!disconnected.connected);
        assert_ne!(disconnected.epoch, epoch);
        assert!(disconnected.fresh_frame(Duration::from_secs(30)).is_none());
        let (mut second, _) = listener.accept().unwrap();
        while !observer.snapshot().connected && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let reconnected = observer.snapshot();
        assert!(reconnected.connected);
        assert_ne!(reconnected.epoch, disconnected.epoch);
        assert!(reconnected.fresh_frame(Duration::from_secs(30)).is_none());
        second.write_all(&jpeg(50)).unwrap();
        while observer.snapshot().fresh_frame(Duration::from_secs(1)).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let new = observer.snapshot();
        assert!(new.fresh_frame(Duration::from_secs(1)).unwrap().seq > frame.seq);
    }

    #[test]
    fn measurement_subscription_records_every_frame_and_detects_loss() {
        let shared: Shared = Arc::new(Mutex::new(Inner { connected: true, epoch: 1, ..Inner::default() }));
        let observer = LiveObserver { shared: shared.clone() };
        let mut measurement = observer.subscribe(2);
        let mut splitter = JpegSplitter::default();
        let received_at = SystemTime::now();
        let received_instant = Instant::now();
        for frame in splitter.push(&[jpeg(10), jpeg(250)].concat()) { record_frame(&shared, frame, received_at, received_instant); }
        let a = measurement.try_next().unwrap().unwrap();
        let b = measurement.try_next().unwrap().unwrap();
        assert_eq!((a.seq, b.seq), (1, 2));
        assert_eq!(a.received_instant, b.received_instant);
        assert_eq!(a.received_at, b.received_at);
        assert_eq!(observer.snapshot().frame.unwrap().seq, 2);
        assert!(measurement.try_next().unwrap().is_none());
        record_frame(&shared, jpeg(1), SystemTime::now(), Instant::now());
        record_frame(&shared, jpeg(2), SystemTime::now(), Instant::now());
        record_frame(&shared, jpeg(3), SystemTime::now(), Instant::now());
        assert!(measurement.try_next().unwrap_err().to_string().contains("overflow"));
        let mut reconnected = observer.subscribe(2);
        { let mut g = shared.lock().unwrap(); g.connected = false; g.epoch += 1; }
        assert!(reconnected.try_next().unwrap_err().to_string().contains("connection changed"));
        { let mut g = shared.lock().unwrap(); g.connected = true; g.epoch += 1; }
        assert!(reconnected.check_valid().is_err());
    }

    #[test]
    fn final_check_observes_overflow_set_under_shared_lock() {
        let shared: Shared = Arc::new(Mutex::new(Inner { connected: true, epoch: 1, ..Inner::default() }));
        let observer = LiveObserver { shared: shared.clone() };
        let subscription = observer.subscribe(1);
        let guard = shared.lock().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            subscription.check_valid()
        });
        started_rx.recv().unwrap();
        guard.subscribers[0].overflow.store(true, Ordering::Release);
        drop(guard);
        assert!(handle.join().unwrap().unwrap_err().to_string().contains("overflow"));
    }

    #[test]
    fn file_and_dir_sources() {
        let d = scratch("frames");
        let img = RgbImage::from_pixel(20, 40, image::Rgb([1, 2, 3]));
        img.save(d.join("a.png")).unwrap();
        RgbImage::from_pixel(20, 40, image::Rgb([90, 90, 90])).save(d.join("b.png")).unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let mut f = ImageFileSource::new(d.join("a.png"));
        assert_eq!(f.latest().unwrap().image.dimensions(), (20, 40));
        let mut r = DirSource::new(&d, true);
        assert_eq!(r.latest().unwrap().image.get_pixel(0, 0)[0], 1);
        assert_eq!(r.latest().unwrap().image.get_pixel(0, 0)[0], 90);
        assert_eq!(r.latest().unwrap().image.get_pixel(0, 0)[0], 90); // sticks at the end
        assert!(ImageFileSource::new(d.join("missing.png")).latest().is_err());
        std::fs::write(d.join("broken.jpg"), b"\xFF\xD8\xFFtruncated").unwrap();
        assert!(ImageFileSource::new(d.join("broken.jpg")).latest().is_err());
    }

    #[test]
    fn encode_downscales() {
        let img = RgbImage::new(430, 932);
        let (png, mime) = encode_image(&img, Some(466), None).unwrap();
        assert_eq!(mime, "image/png");
        let back = image::load_from_memory(&png).unwrap();
        assert_eq!((back.width(), back.height()), (215, 466));
    }
}
