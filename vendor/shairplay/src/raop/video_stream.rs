//! Video stream receiver for AirPlay 2 screen mirroring (stream type 110).
//!
//! Accepts a TCP connection, reads 128-byte headers + variable-length payloads,
//! classifies packets, decrypts Payload types, and delivers to VideoSession.

use std::time::Duration;

use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpListener;
use tracing::{debug, info, trace, warn};

use crate::crypto::video_cipher::VideoCipher;
use crate::raop::video::{PacketKind, VideoPacket, VideoSession};

const VIDEO_HEADER_LEN: usize = 128;
const MAX_VIDEO_PAYLOAD_LEN: usize = 32 * 1024 * 1024;
/// Drop a video connection whose peer stalls mid-read, freeing the task and port.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A static iPhone screen can go quiet while the desktop is being rebuilt.
/// Give only the gap between packets this longer, still bounded deadline.
const IDLE_TIMEOUT: Duration = Duration::from_mins(10);

#[derive(Clone, Copy)]
struct VideoHeader {
    payload_len: usize,
    packet_type: u16,
    timestamp: u64,
}

fn parse_header(header: &[u8; VIDEO_HEADER_LEN]) -> VideoHeader {
    VideoHeader {
        payload_len: u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize,
        packet_type: u16::from_le_bytes([header[4], header[5]]),
        timestamp: u64::from_le_bytes([
            header[8], header[9], header[10], header[11], header[12], header[13], header[14],
            header[15],
        ]),
    }
}

fn classify_packet(packet_type: u16, payload: &[u8]) -> PacketKind {
    match packet_type {
        1 if payload.len() >= 8 && &payload[4..8] == b"hvc1" => PacketKind::HvcC,
        1 => PacketKind::AvcC,
        0 | 4096 => PacketKind::Payload,
        5 => PacketKind::Plist,
        other => PacketKind::Other(other),
    }
}

async fn read_with_timeout(
    stream: &mut (impl AsyncRead + Unpin),
    buffer: &mut [u8],
    part: &str,
) -> bool {
    match tokio::time::timeout(READ_TIMEOUT, stream.read_exact(buffer)).await {
        Ok(Ok(_)) => true,
        Ok(Err(_)) => {
            debug!(part, "Video stream ended during read");
            false
        }
        Err(_) => {
            debug!(part, "Video stream read timed out");
            false
        }
    }
}

/// Run the video stream receiver. Accepts one TCP connection and processes packets.
pub(crate) async fn run(
    listener: TcpListener,
    cipher: VideoCipher,
    session: Box<dyn VideoSession>,
) {
    let (stream, addr) = match listener.accept().await {
        Ok(s) => s,
        Err(e) => {
            warn!("Video stream accept failed: {e}");
            return;
        }
    };
    info!(%addr, "Video stream client connected");
    process(stream, cipher, session).await;
}

async fn process(
    mut stream: impl AsyncRead + Unpin,
    mut cipher: VideoCipher,
    mut session: Box<dyn VideoSession>,
) {
    let mut header = [0u8; VIDEO_HEADER_LEN];
    let mut playing = false;

    loop {
        // read() wakes on the first byte or EOF and can return a whole header
        // in one syscall. A partial header immediately resumes the short limit.
        let received = if playing {
            match tokio::time::timeout(IDLE_TIMEOUT, stream.read(&mut header)).await {
                Ok(Ok(n)) if n > 0 => n,
                Ok(_) => break,
                Err(_) => {
                    debug!("Video stream idle timeout");
                    break;
                }
            }
        } else {
            0
        };
        if received < VIDEO_HEADER_LEN
            && !read_with_timeout(&mut stream, &mut header[received..], "header").await
        {
            break;
        }
        let metadata = parse_header(&header);
        if metadata.payload_len == 0 {
            continue;
        }
        if metadata.payload_len > MAX_VIDEO_PAYLOAD_LEN {
            warn!(
                payload_len = metadata.payload_len,
                "Video payload exceeds maximum allowed size"
            );
            break;
        }

        let mut payload = BytesMut::zeroed(metadata.payload_len);
        if !read_with_timeout(&mut stream, &mut payload, "payload").await {
            break;
        }
        let kind = classify_packet(metadata.packet_type, &payload);
        if matches!(kind, PacketKind::Payload) {
            playing = true;
            cipher.decrypt(&mut payload);
        }

        trace!(
            ?kind,
            timestamp = metadata.timestamp,
            payload_len = metadata.payload_len,
            "Video packet"
        );
        session.on_video(VideoPacket {
            kind,
            timestamp: metadata.timestamp,
            payload: payload.freeze(),
        });
    }
    session.on_video_end();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, DuplexStream};
    use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
    use tokio::time::{Instant, sleep, timeout};

    struct Sink(UnboundedSender<Option<PacketKind>>);

    impl VideoSession for Sink {
        fn on_video(&mut self, packet: VideoPacket) {
            self.0.send(Some(packet.kind)).unwrap();
        }

        fn on_video_end(&mut self) {
            self.0.send(None).unwrap();
        }
    }

    fn playback() -> (DuplexStream, UnboundedReceiver<Option<PacketKind>>) {
        let (client, server) = tokio::io::duplex(1024);
        let (tx, rx) = mpsc::unbounded_channel();
        let cipher = VideoCipher::new(&[0; 16], &[0; 16]);
        tokio::spawn(process(server, cipher, Box::new(Sink(tx))));
        (client, rx)
    }

    fn packet(kind: u8) -> [u8; VIDEO_HEADER_LEN + 2] {
        let mut packet = [0; VIDEO_HEADER_LEN + 2];
        packet[0] = 2;
        packet[4] = kind;
        packet
    }

    #[tokio::test(start_paused = true)]
    async fn still_picture_resumes_after_two_minutes_and_eof_is_prompt() {
        let (mut client, mut packets) = playback();
        client.write_all(&packet(0)).await.unwrap();
        assert_eq!(packets.recv().await.unwrap(), Some(PacketKind::Payload));
        sleep(Duration::from_mins(2)).await;
        client.write_all(&packet(0)).await.unwrap();
        assert_eq!(packets.recv().await.unwrap(), Some(PacketKind::Payload));
        drop(client);
        assert_eq!(
            timeout(Duration::from_secs(1), packets.recv())
                .await
                .unwrap(),
            Some(None)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn only_idle_playback_gets_a_long_deadline() {
        for (prefix, bytes, seconds) in [
            (None, 0, 30),                       // no packets
            (Some(1), 0, 30),                    // decoder configuration only
            (Some(0), 0, 600),                   // idle after video
            (Some(0), 64, 30),                   // partial header
            (Some(0), VIDEO_HEADER_LEN + 1, 30), // partial payload
        ] {
            let (mut client, mut packets) = playback();
            if let Some(kind) = prefix {
                client.write_all(&packet(kind)).await.unwrap();
                assert!(packets.recv().await.unwrap().is_some());
            }
            let started = Instant::now();
            client.write_all(&packet(0)[..bytes]).await.unwrap();
            let limit = Duration::from_secs(seconds);
            let ended = timeout(limit + Duration::from_secs(1), packets.recv()).await;
            assert_eq!(ended.unwrap(), Some(None));
            assert!(started.elapsed() >= limit);
        }
    }

    #[test]
    fn parses_little_endian_header_fields() {
        let mut header = [0u8; VIDEO_HEADER_LEN];
        header[..4].copy_from_slice(&0x1234_u32.to_le_bytes());
        header[4..6].copy_from_slice(&0x5678_u16.to_le_bytes());
        header[8..16].copy_from_slice(&0x0102_0304_0506_0708_u64.to_le_bytes());

        let parsed = parse_header(&header);
        assert_eq!(parsed.payload_len, 0x1234);
        assert_eq!(parsed.packet_type, 0x5678);
        assert_eq!(parsed.timestamp, 0x0102_0304_0506_0708);
    }

    #[test]
    fn classifies_supported_packet_types() {
        assert_eq!(classify_packet(1, b"....hvc1"), PacketKind::HvcC);
        assert_eq!(classify_packet(1, b"short"), PacketKind::AvcC);
        assert_eq!(classify_packet(0, b""), PacketKind::Payload);
        assert_eq!(classify_packet(4096, b""), PacketKind::Payload);
        assert_eq!(classify_packet(5, b""), PacketKind::Plist);
        assert_eq!(classify_packet(42, b""), PacketKind::Other(42));
    }
}
