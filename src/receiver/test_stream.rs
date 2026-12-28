//! Synthetic test patterns compiled only in debug builds and test runners.
use super::*;
use openh264::{encoder::Encoder, formats::YUVBuffer};

pub(super) fn avcc_picture(stream: &openh264::encoder::EncodedBitStream<'_>) -> (Vec<u8>, Vec<u8>) {
    let mut cfg = Vec::new();
    let mut data = Vec::new();
    for i in 0..stream.num_layers() {
        let layer = stream.layer(i).unwrap();
        for j in 0..layer.nal_count() {
            let unit = layer.nal_unit(j).unwrap();
            let nal = unit
                .strip_prefix(&[0, 0, 0, 1])
                .or_else(|| unit.strip_prefix(&[0, 0, 1]))
                .unwrap();
            match nal[0] & 31 {
                7 | 8 => {
                    if nal[0] & 31 == 7 {
                        cfg.extend([1, nal[1], nal[2], nal[3], 255, 225]);
                    } else {
                        cfg.push(1);
                    }
                    cfg.extend((nal.len() as u16).to_be_bytes());
                    cfg.extend(nal);
                }
                _ => {
                    data.extend((nal.len() as u32).to_be_bytes());
                    data.extend(nal);
                }
            }
        }
    }
    (cfg, data)
}

// Build a repeatable 2-second I/P sequence before starting the timer.
// Use production AirPlay packet framing, decoder, frame slot and UI wakeup.
pub(crate) fn moving_screen(
    video: crate::Video,
    wake: impl Fn() + Send + Sync + 'static,
) -> impl FnMut(usize) {
    use openh264::encoder::{EncoderConfig, RateControlMode};
    let config = EncoderConfig::new()
        .num_threads(1)
        .skip_frames(false)
        .rate_control_mode(RateControlMode::Off);
    let mut encoder =
        Encoder::with_api_config(openh264::OpenH264API::from_source(), config).unwrap();
    let (w, h) = (1080, 1920);
    let base: Vec<u8> = (0..w * h * 3 / 2)
        .map(|n| {
            if n >= w * h {
                128
            } else if (n % w) % 90 < 3 || n / w % 90 < 3 {
                140
            } else {
                45
            }
        })
        .collect();
    let output = Output {
        status: Arc::new(|event| {
            if let Event::Error(e) = event {
                panic!("{e}");
            }
        }),
        frame: Arc::new(move |w, h, pixels, bytes, decode| {
            assert_eq!((w, h), (1080, 1920));
            video.publish_with_bytes(w, h, pixels, bytes, decode);
            wake();
        }),
        active: Default::default(),
    };
    let mut session = output.video_init();
    let packets: Vec<_> = (0..120)
        .map(|i| {
            let x = 50 + i * 8;
            let y = 80 + ((i * 30) % 3300_i32 - 1650).unsigned_abs() as usize;
            let mut pixels = base.clone();
            for row in y..y + 48 {
                let start = row * w + x as usize;
                pixels[start..start + 48].fill(81);
            }
            for row in y / 2..y / 2 + 24 {
                let a = w * h + row * (w / 2) + x as usize / 2;
                pixels[a..a + 24].fill(90);
                let b = a + w * h / 4;
                pixels[b..b + 24].fill(240);
            }
            let input = YUVBuffer::from_vec(pixels, w, h);
            let (cfg, data) = avcc_picture(&encoder.encode(&input).unwrap());
            if i == 0 {
                session.on_video(VideoPacket {
                    kind: PacketKind::AvcC,
                    timestamp: 0,
                    payload: cfg.into(),
                });
            }
            data
        })
        .collect();
    move |i: usize| {
        session.on_video(VideoPacket {
            kind: PacketKind::Payload,
            timestamp: i as _,
            payload: packets[i % packets.len()].clone().into(),
        });
    }
}
