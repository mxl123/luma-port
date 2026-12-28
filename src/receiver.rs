//! AirPlay screen mirroring. The receiver process owns the connection and
//! H.264 decoder across desktop restarts. Only decoded pixels go to the UI.

use crate::video::NetworkHealth;
use anyhow::{ensure, Context, Result};
use openh264::{decoder::Decoder, formats::YUVSource};
use shairplay::{
    AudioFormat, AudioHandler, AudioSession, DisplayConfig, PacketKind, RaopServer, VideoHandler,
    VideoPacket, VideoSession,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMode {
    #[default]
    Auto,
    High,
    Balanced,
    Smooth,
}

impl QualityMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::High => "高清",
            Self::Balanced => "均衡",
            Self::Smooth => "低延迟",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QualityTier {
    /// 1920x1920 @ 60fps: portrait iPhones stream at ~886x1920, landscape at 1920x886.
    High,
    /// Limit both orientations to 1440 px while preserving a 60 Hz target.
    Balanced,
    /// Reduce pixel count before sacrificing pointer feedback rate.
    Smooth,
}

impl QualityTier {
    pub const fn spec(self) -> (u32, u32, u32) {
        match self {
            Self::High => (1920, 1920, 60),
            Self::Balanced => (1440, 1440, 60),
            Self::Smooth => (1080, 1080, 60),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::High => "高清",
            Self::Balanced => "均衡",
            Self::Smooth => "低延迟",
        }
    }

    const fn step_down(self) -> Self {
        match self {
            Self::High => Self::Balanced,
            Self::Balanced | Self::Smooth => Self::Smooth,
        }
    }

    const fn step_up(self) -> Self {
        match self {
            Self::Smooth => Self::Balanced,
            Self::Balanced | Self::High => Self::High,
        }
    }
}

struct AdaptiveState {
    mode: QualityMode,
    tier: QualityTier,
    poor_streak: u8,
    good_streak: u8,
}

/// Manages AirPlay advertised display resolution and adapts to measured network health.
pub struct AdaptiveDisplay {
    config: Arc<DisplayConfig>,
    state: Mutex<AdaptiveState>,
}

impl AdaptiveDisplay {
    pub fn new(mode: QualityMode) -> Self {
        let tier = match mode {
            QualityMode::High => QualityTier::High,
            QualityMode::Auto | QualityMode::Balanced => QualityTier::Balanced,
            QualityMode::Smooth => QualityTier::Smooth,
        };
        let (w, h, fps) = tier.spec();
        Self {
            config: Arc::new(DisplayConfig::new(w, h, fps)),
            state: Mutex::new(AdaptiveState {
                mode,
                tier,
                poor_streak: 0,
                good_streak: 0,
            }),
        }
    }

    pub fn display_config(&self) -> Arc<DisplayConfig> {
        self.config.clone()
    }

    pub fn mode(&self) -> QualityMode {
        self.state.lock().unwrap().mode
    }

    pub fn tier(&self) -> QualityTier {
        self.state.lock().unwrap().tier
    }

    pub fn sync_tier(&self, mode: QualityMode, tier: QualityTier) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.mode != mode || state.tier == tier {
            return false;
        }
        state.tier = tier;
        true
    }

    pub fn set_mode(&self, mode: QualityMode) {
        let mut s = self.state.lock().unwrap();
        s.mode = mode;
        s.poor_streak = 0;
        s.good_streak = 0;
        s.tier = match mode {
            QualityMode::High => QualityTier::High,
            QualityMode::Auto | QualityMode::Balanced => QualityTier::Balanced,
            QualityMode::Smooth => QualityTier::Smooth,
        };
        let (w, h, fps) = s.tier.spec();
        self.config.set(w, h, fps);
    }

    /// Feed a 1-second network health observation. Returns `Some(new_tier)` when the
    /// advertised target resolution tier changes under `QualityMode::Auto`.
    pub fn observe_network(
        &self,
        health: NetworkHealth,
        active_motion: bool,
    ) -> Option<QualityTier> {
        let mut s = self.state.lock().unwrap();
        if s.mode != QualityMode::Auto || !active_motion {
            return None;
        }
        let next = match health {
            NetworkHealth::Poor => {
                s.good_streak = 0;
                s.poor_streak = s.poor_streak.saturating_add(1);
                if s.poor_streak >= 4 {
                    s.poor_streak = 0;
                    s.tier.step_down()
                } else {
                    s.tier
                }
            }
            NetworkHealth::Good => {
                s.poor_streak = 0;
                s.good_streak = s.good_streak.saturating_add(1);
                if s.good_streak >= 12 {
                    s.good_streak = 0;
                    s.tier.step_up()
                } else {
                    s.tier
                }
            }
            NetworkHealth::Fair => {
                s.poor_streak = s.poor_streak.saturating_sub(1);
                s.good_streak = s.good_streak.saturating_sub(1);
                s.tier
            }
        };
        if next != s.tier {
            s.tier = next;
            let (w, h, fps) = next.spec();
            self.config.set(w, h, fps);
            Some(next)
        } else {
            None
        }
    }
}

#[cfg(windows)]
mod mf;
#[cfg(any(target_os = "macos", windows))]
mod nv12;
#[cfg(target_os = "macos")]
mod vt;

enum VideoDecoder {
    #[cfg(windows)]
    Windows(mf::Decoder),
    #[cfg(target_os = "macos")]
    Mac(vt::Decoder),
    Software(Decoder),
    #[cfg(test)]
    BrokenNative,
    #[cfg(all(test, windows))]
    BufferingNative,
}

type Picture = (u32, u32, Vec<u8>);
impl VideoDecoder {
    fn start(config: &[u8]) -> Result<Self> {
        #[cfg(windows)]
        if let Ok(mut decoder) = mf::Decoder::new() {
            decoder.decode(config)?;
            diagnostic("Windows Media Foundation");
            return Ok(Self::Windows(decoder));
        }
        #[cfg(target_os = "macos")]
        if let Ok(decoder) = vt::Decoder::new(config) {
            diagnostic("Apple VideoToolbox");
            return Ok(Self::Mac(decoder));
        }
        Self::software(config)
    }

    fn software(config: &[u8]) -> Result<Self> {
        diagnostic("OpenH264");
        let mut decoder = Decoder::new()?;
        decoder.decode(config)?;
        Ok(Self::Software(decoder))
    }

    fn picture(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        match self {
            #[cfg(test)]
            Self::BrokenNative => anyhow::bail!("native decoder failed"),
            #[cfg(all(test, windows))]
            Self::BufferingNative => Ok(None),
            #[cfg(windows)]
            Self::Windows(decoder) => Ok(decoder.decode(data)?),
            #[cfg(target_os = "macos")]
            Self::Mac(decoder) => Ok(decoder.decode(data)?),
            Self::Software(decoder) => {
                let Some(frame) = decoder.decode(data)? else {
                    return Ok(None);
                };
                let (w, h) = frame.dimensions();
                ensure!(
                    (2..=4096).contains(&w)
                        && (2..=4096).contains(&h)
                        && w.is_multiple_of(2)
                        && h.is_multiple_of(2)
                        && w * h <= 4096 * 2160,
                    "不支持的画面尺寸 {w} × {h}"
                );
                let mut rgb = vec![0; w * h * 3];
                // The camera may choose widths such as 664 or 886. Use the
                // same integer SIMD colour matrix for the whole row, including
                // non-multiples of eight and padded software decoder surfaces.
                let (sy, su, sv) = frame.strides();
                yuv::yuv420_to_rgb(
                    &yuv::YuvPlanarImage {
                        y_plane: frame.y(),
                        u_plane: frame.u(),
                        v_plane: frame.v(),
                        y_stride: sy as u32,
                        u_stride: su as u32,
                        v_stride: sv as u32,
                        width: w as u32,
                        height: h as u32,
                    },
                    &mut rgb,
                    (w * 3) as u32,
                    yuv::YuvRange::Limited,
                    yuv::YuvStandardMatrix::Bt601,
                )?;
                Ok(Some((w as u32, h as u32, rgb)))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
    Ready,
    PinPrompt,
    ClientInfo { model: String },
    Negotiating,
    WaitingVideo,
    Connected,
    Disconnected,
    Error(String),
}

// Diagnostics accept only fixed messages. Never pass addresses, pairing
// codes, request/packet contents or errors from the sender to the log.
fn diagnostic(stage: &'static str) {
    use std::io::Write;
    if std::env::var("LUMAPORT_DIAGNOSTICS").as_deref() == Ok("1") {
        if let Ok(dir) = crate::settings::Settings::dir() {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("receiver.log"))
            {
                let _ = writeln!(file, "[airplay] {stage}");
            }
        }
    }
}

#[derive(Clone)]
struct Output {
    frame: Arc<FrameSink>,
    status: Arc<dyn Fn(Event) + Send + Sync>,
    active: Arc<AtomicBool>,
}

type FrameSink = dyn Fn(u32, u32, Vec<u8>, usize, std::time::Duration) + Send + Sync;

pub async fn run(
    name: String,
    pin: Option<String>,
    display: Arc<AdaptiveDisplay>,
    on_frame: impl Fn(u32, u32, Vec<u8>, usize, std::time::Duration) + Send + Sync + 'static,
    on_status: impl Fn(Event) + Send + Sync + 'static,
    stop: oneshot::Receiver<()>,
) -> Result<()> {
    // Dropping this private runtime also closes in-flight video and ancillary
    // sockets. RaopServer::stop alone only signals the RTSP listeners.
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            // Keep connection/control traffic responsive while the ordered
            // video session is inside the platform decoder.
            .worker_threads(2)
            .thread_name("lumaport-airplay")
            .enable_all()
            .build()?;
        runtime.block_on(async move {
            let output = Arc::new(Output {
                frame: Arc::new(on_frame),
                status: Arc::new(on_status),
                active: Arc::default(),
            });
            let mut server = make_server(name, pin, display.display_config(), output.clone())?;
            server.start().await.context("无法启动 AirPlay 接收器")?;
            diagnostic("receiver ready");
            (output.status)(Event::Ready);
            let _ = stop.await;
            server.stop().await;
            diagnostic("receiver stopped");
            Ok(())
        })
    })
    .await?
}

fn make_server(
    name: String,
    pin: Option<String>,
    display: Arc<DisplayConfig>,
    output: Arc<Output>,
) -> Result<RaopServer> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 50 && !name.contains(char::is_control),
        "投屏名称应为 1–50 字节"
    );
    let mut bind = shairplay::BindConfig::new().port(47100);
    if std::env::var("CI").is_ok() {
        // Suppressing discovery alone still leaves a network-facing listener
        // per test profile, and Windows prompts for every new binary path.
        bind = bind.addrs([std::net::Ipv4Addr::LOCALHOST.into()]);
    }
    let mut builder = RaopServer::builder()
        .name(name)
        .bind(bind)
        .display_config(display);
    if let Some(code) = pin {
        ensure!(
            code.len() == 4 && code.bytes().all(|b| b.is_ascii_digit()),
            "AirPlay 配对码应为四位数字"
        );
        builder = builder.pin(code);
    }
    Ok(builder.video_handler(output.clone()).build(output)?)
}

struct Silent;
impl AudioSession for Silent {
    fn audio_process(&mut self, _: &[f32]) {}
}

impl AudioHandler for Output {
    fn audio_init(&self, _: AudioFormat) -> Box<dyn AudioSession> {
        Box::new(Silent)
    }

    fn on_client_connected(&self, _: &str) {
        diagnostic("control connection opened");
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::Negotiating);
        }
    }

    fn on_client_disconnected(&self, _: &str) {
        diagnostic("control connection closed");
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::Ready);
        }
    }

    fn on_error(&self, err: &shairplay::ShairplayError) {
        diagnostic("connection error");
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::Error(format!("AirPlay 连接失败 · {err}")));
        }
    }
}

impl VideoHandler for Output {
    fn video_init(&self) -> Box<dyn VideoSession> {
        self.video_init_with_model(None)
    }

    fn video_init_with_model(&self, model: Option<&str>) -> Box<dyn VideoSession> {
        diagnostic("video session requested");
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::WaitingVideo);
        }
        let mut stream = Stream::new(self.clone());
        stream.model = model.map(str::to_owned);
        Box::new(stream)
    }

    fn on_pin_prompt(&self) {
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::PinPrompt);
        }
    }
}

struct Stream {
    output: Output,
    model: Option<String>,
    decoder: Option<VideoDecoder>,
    headers: Vec<u8>,
    await_idr: bool,
    nal_width: usize,
    annex_b: Vec<u8>,
    connected: bool,
    reported: bool,
    ignored: bool,
    received_payload: bool,
}

impl Stream {
    fn new(output: Output) -> Self {
        Self {
            output,
            model: None,
            headers: Vec::new(),
            await_idr: false,
            decoder: None,
            nal_width: 4,
            annex_b: Vec::new(),
            connected: false,
            reported: false,
            ignored: false,
            received_payload: false,
        }
    }

    fn disconnect(&mut self) {
        if self.connected {
            self.connected = false;
            diagnostic("video disconnected");
            (self.output.status)(Event::Disconnected);
            self.output.active.store(false, Ordering::Release);
        }
    }

    fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        let Some(decoder) = &mut self.decoder else {
            return Ok(None);
        };
        // The native decoders take Annex B by default. A plain 4-byte
        // length-prefixed picture is already in VideoToolbox's sample format.
        #[cfg(target_os = "macos")]
        if let VideoDecoder::Mac(native) = decoder {
            if self.nal_width == 4 && plain_avcc(data) {
                match native.decode_avcc(data) {
                    Ok(frame) => return Ok(frame),
                    Err(error) => {
                        payload(data, self.nal_width, &mut self.annex_b)
                            .context("H.264 数据不完整")?;
                        return self.switch_decoder(error.into());
                    }
                }
            }
        }
        payload(data, self.nal_width, &mut self.annex_b).context("H.264 数据不完整")?;
        if self.await_idr {
            if !has_idr(&self.annex_b) {
                return Ok(None);
            }
            self.await_idr = false;
        }
        match decoder.picture(&self.annex_b) {
            // Media Foundation may accept an IDR but request more input
            // without producing a picture. An IDR can restart the software
            // decoder immediately. Never replay a dependent frame on its own.
            #[cfg(windows)]
            Ok(None) if !matches!(decoder, VideoDecoder::Software(_)) && has_idr(&self.annex_b) => {
                self.switch_decoder(anyhow::anyhow!("buffered H.264 keyframe"))
            }
            Err(error) if !matches!(decoder, VideoDecoder::Software(_)) => {
                self.switch_decoder(error)
            }
            result => result,
        }
    }

    // A native decoder can open successfully and still reject the first
    // picture or lose its device. Never decode dependent frames with empty
    // references. Reuse the current stream headers and resume at a keyframe.
    fn switch_decoder(&mut self, cause: anyhow::Error) -> Result<Option<Picture>> {
        self.decoder = None;
        let mut backup = VideoDecoder::software(&self.headers).context("备用解码器启动失败")?;
        self.await_idr = !has_idr(&self.annex_b);
        if self.await_idr {
            self.decoder = Some(backup);
            return Err(cause.context("已切换备用解码器，等待关键帧"));
        }
        let picture = backup.picture(&self.annex_b);
        self.decoder = Some(backup);
        picture
    }

    fn packet(&mut self, kind: PacketKind, data: &[u8]) -> Result<()> {
        self.annex_b.clear();
        match kind {
            PacketKind::AvcC => {
                diagnostic("H.264 configuration");
                self.decoder = None;
                self.await_idr = false;
                self.headers.clear();
                ensure!(data.len() <= 1024 * 1024, "H.264 参数过长");
                self.nal_width = config(data, &mut self.headers).context("H.264 参数无效")?;
                self.decoder = Some(VideoDecoder::start(&self.headers)?);
            }
            PacketKind::Payload => {
                if !self.received_payload {
                    diagnostic("first video payload");
                    self.received_payload = true;
                }
                let started = std::time::Instant::now();
                let Some((w, h, rgb)) = self.decode(data)? else {
                    return Ok(());
                };
                // A SETUP is not a live phone. Claim the preview only after the
                // first decodable picture and never mix two senders' frames.
                if !self.connected {
                    if self.output.active.swap(true, Ordering::AcqRel) {
                        self.ignored = true;
                        return Ok(());
                    }
                    self.connected = true;
                    diagnostic("first frame decoded");
                    if let Some(model) = &self.model {
                        (self.output.status)(Event::ClientInfo {
                            model: model.clone(),
                        });
                    }
                    (self.output.status)(Event::Connected);
                }
                (self.output.frame)(w, h, rgb, data.len(), started.elapsed());
                self.reported = false;
            }
            PacketKind::HvcC => {
                diagnostic("HEVC configuration");
                self.decoder = None;
                anyhow::bail!("接收器仅支持 H.264 镜像，请重新连接");
            }
            _ => {}
        }
        Ok(())
    }
}

impl VideoSession for Stream {
    fn on_video(&mut self, packet: VideoPacket) {
        if self.ignored || (!self.connected && self.output.active.load(Ordering::Acquire)) {
            self.ignored = true;
            return;
        }
        if let Err(err) = self.packet(packet.kind, &packet.payload) {
            // A failed frame must not leave a stale screen in MCP. The next
            // valid picture will announce a fresh connection.
            if self.connected {
                diagnostic("video decode error");
            } else if !self.reported {
                diagnostic("first frame decode failed");
            }
            self.disconnect();
            if !self.reported {
                self.reported = true;
                (self.output.status)(Event::Error(format!("视频解码失败 · {err}")));
            }
        }
    }

    fn on_video_end(&mut self) {
        self.disconnect();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.disconnect();
    }
}

// AVCDecoderConfigurationRecord has two lists of 16-bit sized NAL units
// (SPS, PPS). The width signalled at offset 4 applies to subsequent pictures.
fn config(data: &[u8], out: &mut Vec<u8>) -> Option<usize> {
    if data.first()? != &1 {
        return None;
    }
    let width = (data.get(4)? & 3) as usize + 1;
    if width == 3 {
        return None;
    }
    let mut rest = data.get(5..)?;
    for mask in [0x1f, 0xff] {
        let (&count, bytes) = rest.split_first()?;
        rest = bytes;
        let count = count & mask;
        if count == 0 {
            return None;
        }
        for _ in 0..count {
            rest = nal(rest, 2, out)?;
        }
    }
    Some(width)
}

fn has_idr(data: &[u8]) -> bool {
    data.windows(5)
        .any(|s| s[..4] == [0, 0, 0, 1] && s[4] & 31 == 5)
}

#[cfg(any(test, target_os = "macos"))]
fn plain_avcc(mut data: &[u8]) -> bool {
    if data.is_empty() || data.len() > 8 * 1024 * 1024 {
        return false;
    }
    while !data.is_empty() {
        let Some((unit, rest)) = take_nal(data, 4) else {
            return false;
        };
        if !matches!(unit[0] & 31, 1..=5) {
            return false;
        }
        data = rest;
    }
    true
}

fn payload(mut data: &[u8], width: usize, out: &mut Vec<u8>) -> Option<()> {
    if data.is_empty() || data.len() > 8 * 1024 * 1024 {
        return None;
    }
    while !data.is_empty() {
        data = nal(data, width, out)?;
    }
    Some(())
}

fn take_nal(data: &[u8], width: usize) -> Option<(&[u8], &[u8])> {
    let (prefix, data) = data.split_at_checked(width)?;
    let size = prefix.iter().fold(0usize, |n, &b| n * 256 + b as usize);
    if size == 0 {
        return None;
    }
    data.split_at_checked(size)
}

fn nal<'a>(data: &'a [u8], width: usize, out: &mut Vec<u8>) -> Option<&'a [u8]> {
    let (unit, rest) = take_nal(data, width)?;
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(unit);
    Some(rest)
}

#[cfg(any(test, debug_assertions))]
#[path = "receiver/test_stream.rs"]
pub(crate) mod test_stream;

#[cfg(test)]
#[path = "receiver/tests.rs"]
mod tests;
