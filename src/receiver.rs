//! AirPlay screen mirroring. The socket tasks and the H.264 decoder live outside
//! the MCP runtime. No video window, local video socket or JPEG re-encode.

use anyhow::{ensure, Context, Result};
use openh264::{decoder::Decoder, formats::YUVSource};
use shairplay::{
    AudioFormat, AudioHandler, AudioSession, PacketKind, RaopServer, VideoHandler, VideoPacket,
    VideoSession,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::sync::oneshot;

#[cfg(windows)]
mod mf;
#[cfg(target_os = "macos")]
mod vt;

enum VideoDecoder {
    #[cfg(windows)]
    Windows(mf::Decoder),
    #[cfg(target_os = "macos")]
    Mac(vt::Decoder),
    Software(Decoder),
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
        diagnostic("OpenH264");
        let mut decoder = Decoder::new()?;
        decoder.decode(config)?;
        Ok(Self::Software(decoder))
    }

    fn picture(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        match self {
            #[cfg(windows)]
            Self::Windows(decoder) => Ok(decoder.decode(data)?.map(|frame| frame.into_rgb())),
            #[cfg(target_os = "macos")]
            Self::Mac(decoder) => Ok(decoder.decode(data)?.map(|frame| frame.into_rgb())),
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
                frame.write_rgb8(&mut rgb);
                Ok(Some((w as u32, h as u32, rgb)))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Ready,
    Negotiating,
    WaitingVideo,
    Connected,
    Disconnected,
    Error(String),
}

// Diagnostics accept only fixed messages. Never pass addresses, pairing
// codes, request/packet contents or errors from the sender to stderr.
fn diagnostic(stage: &'static str) {
    use std::io::Write;
    if std::env::var("LUMAPORT_DIAGNOSTICS").as_deref() == Ok("1") {
        let _ = writeln!(std::io::stderr().lock(), "[airplay] {stage}");
    }
}

#[derive(Clone)]
struct Output {
    frame: Arc<FrameSink>,
    status: Arc<dyn Fn(Event) + Send + Sync>,
    active: Arc<AtomicBool>,
}

type FrameSink = dyn Fn(u32, u32, Vec<u8>) + Send + Sync;

pub async fn run(
    name: String,
    pin: Option<String>,
    on_frame: impl Fn(u32, u32, Vec<u8>) + Send + Sync + 'static,
    on_status: impl Fn(Event) + Send + Sync + 'static,
    stop: oneshot::Receiver<()>,
) -> Result<()> {
    // Dropping this private runtime also closes in-flight video and ancillary
    // sockets. RaopServer::stop alone only signals the RTSP listeners.
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async move {
            let output = Arc::new(Output {
                frame: Arc::new(on_frame),
                status: Arc::new(on_status),
                active: Arc::default(),
            });
            let mut server = make_server(name, pin, output.clone())?;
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

fn make_server(name: String, pin: Option<String>, output: Arc<Output>) -> Result<RaopServer> {
    ensure!(
        !name.trim().is_empty() && name.len() <= 50 && !name.contains(char::is_control),
        "投屏名称应为 1–50 字节"
    );
    let mut builder = RaopServer::builder().name(name).port(47100);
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
        diagnostic("video session requested");
        if !self.active.load(Ordering::Acquire) {
            (self.status)(Event::WaitingVideo);
        }
        Box::new(Stream {
            output: self.clone(),
            decoder: None,
            nal_width: 4,
            annex_b: Vec::new(),
            connected: false,
            reported: false,
            ignored: false,
            received_payload: false,
        })
    }
}

struct Stream {
    output: Output,
    decoder: Option<VideoDecoder>,
    nal_width: usize,
    annex_b: Vec<u8>,
    connected: bool,
    reported: bool,
    ignored: bool,
    received_payload: bool,
}

impl Stream {
    fn disconnect(&mut self) {
        if self.connected {
            self.connected = false;
            diagnostic("video disconnected");
            (self.output.status)(Event::Disconnected);
            self.output.active.store(false, Ordering::Release);
        }
    }

    fn packet(&mut self, kind: PacketKind, data: &[u8]) -> Result<()> {
        self.annex_b.clear();
        match kind {
            PacketKind::AvcC => {
                diagnostic("H.264 configuration");
                self.decoder = None;
                self.nal_width = config(data, &mut self.annex_b).context("H.264 参数无效")?;
                self.decoder = Some(VideoDecoder::start(&self.annex_b)?);
            }
            PacketKind::Payload => {
                if !self.received_payload {
                    diagnostic("first video payload");
                    self.received_payload = true;
                }
                let Some(decoder) = &mut self.decoder else {
                    return Ok(());
                };
                payload(data, self.nal_width, &mut self.annex_b).context("H.264 数据不完整")?;
                let Some((w, h, rgb)) = decoder.picture(&self.annex_b)? else {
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
                    (self.output.status)(Event::Connected);
                }
                (self.output.frame)(w, h, rgb);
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

fn payload(mut data: &[u8], width: usize, out: &mut Vec<u8>) -> Option<()> {
    if data.is_empty() || data.len() > 8 * 1024 * 1024 {
        return None;
    }
    while !data.is_empty() {
        data = nal(data, width, out)?;
    }
    Some(())
}

fn nal<'a>(data: &'a [u8], width: usize, out: &mut Vec<u8>) -> Option<&'a [u8]> {
    let (prefix, data) = data.split_at_checked(width)?;
    let size = prefix.iter().fold(0usize, |n, &b| n * 256 + b as usize);
    if size == 0 {
        return None;
    }
    let (unit, rest) = data.split_at_checked(size)?;
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(unit);
    Some(rest)
}

#[cfg(test)]
#[path = "receiver/tests.rs"]
mod tests;
