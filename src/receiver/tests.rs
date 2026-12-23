use super::*;
use openh264::{encoder::Encoder, formats::YUVBuffer};
use std::sync::mpsc;

type Image = (u32, u32, Vec<u8>);

fn output() -> (Arc<Output>, mpsc::Receiver<Event>, mpsc::Receiver<Image>) {
    let (events, rx) = mpsc::channel();
    let (frames, images) = mpsc::channel();
    (
        Arc::new(Output {
            status: Arc::new(move |event| events.send(event).unwrap()),
            frame: Arc::new(move |w, h, bytes, _| frames.send((w, h, bytes)).unwrap()),
            active: Arc::default(),
        }),
        rx,
        images,
    )
}

#[test]
fn advertises_mirroring_and_pin_prompt() {
    let (output, _, _) = output();
    let display = Arc::new(DisplayConfig::default());
    let info = make_server(
        "LumaPort".into(),
        Some("5837".into()),
        display.clone(),
        output.clone(),
    )
    .unwrap()
    .service_info();
    assert_eq!(info.airplay_name, "LumaPort");
    assert!(info.raop_txt.contains(&("sf".into(), "0x8C".into())));
    assert!(info.raop_txt.contains(&("pw".into(), "true".into())));
    assert!(info.airplay_txt.contains(&("pw".into(), "true".into())));
    assert!(info.airplay_txt.contains(&("flags".into(), "0x4".into())));
    let features = info.airplay_txt.iter().find(|t| t.0 == "features").unwrap();
    let low = features
        .1
        .split(',')
        .next()
        .unwrap()
        .trim_start_matches("0x");
    let low_bits = u32::from_str_radix(low, 16).unwrap();
    assert_ne!(low_bits & (1 << 7), 0, "SupportsAirPlayScreen must be set");
    assert_ne!(
        low_bits & (1 << 27),
        0,
        "SupportsLegacyPairing must be set in PIN mode"
    );

    let compatible = make_server("LumaPort".into(), None, display.clone(), output.clone())
        .unwrap()
        .service_info();
    assert!(compatible
        .airplay_txt
        .contains(&("flags".into(), "0x4".into())));
    assert!(compatible
        .airplay_txt
        .contains(&("pw".into(), "false".into())));
    assert!(compatible.raop_txt.contains(&("sf".into(), "0x4".into())));
    let compat_features = compatible
        .airplay_txt
        .iter()
        .find(|t| t.0 == "features")
        .unwrap();
    let compat_low = u32::from_str_radix(
        compat_features
            .1
            .split(',')
            .next()
            .unwrap()
            .trim_start_matches("0x"),
        16,
    )
    .unwrap();
    assert_ne!(compat_low & (1 << 7), 0);
    assert_eq!(
        compat_low & (1 << 27),
        0,
        "SupportsLegacyPairing must stay off in compatibility mode"
    );
    assert!(make_server("LumaPort".into(), Some("bad".into()), display, output).is_err());
}

#[test]
fn adaptive_display_steps_down_and_recovers_with_hysteresis() {
    let adaptive = AdaptiveDisplay::new(QualityMode::Auto);
    assert_eq!(adaptive.tier(), QualityTier::High);
    assert_eq!(adaptive.display_config().get(), (1920, 1920, 60));

    // Idle poor observations never step down.
    for _ in 0..10 {
        assert_eq!(adaptive.observe_network(NetworkHealth::Poor, false), None);
    }
    assert_eq!(adaptive.tier(), QualityTier::High);

    // 4 consecutive active poor windows step High -> Balanced.
    for _ in 0..3 {
        assert_eq!(adaptive.observe_network(NetworkHealth::Poor, true), None);
    }
    assert_eq!(
        adaptive.observe_network(NetworkHealth::Poor, true),
        Some(QualityTier::Balanced)
    );
    assert_eq!(adaptive.display_config().get(), (1920, 1440, 45));

    // 4 more step Balanced -> Smooth.
    for _ in 0..3 {
        assert_eq!(adaptive.observe_network(NetworkHealth::Poor, true), None);
    }
    assert_eq!(
        adaptive.observe_network(NetworkHealth::Poor, true),
        Some(QualityTier::Smooth)
    );
    assert_eq!(adaptive.display_config().get(), (1280, 1080, 30));

    // 12 consecutive active good windows recover Smooth -> Balanced.
    for _ in 0..11 {
        assert_eq!(adaptive.observe_network(NetworkHealth::Good, true), None);
    }
    assert_eq!(
        adaptive.observe_network(NetworkHealth::Good, true),
        Some(QualityTier::Balanced)
    );
    assert_eq!(adaptive.display_config().get(), (1920, 1440, 45));

    // Manual override pins the tier and ignores auto observations.
    adaptive.set_mode(QualityMode::High);
    assert_eq!(adaptive.display_config().get(), (1920, 1920, 60));
    for _ in 0..10 {
        assert_eq!(adaptive.observe_network(NetworkHealth::Poor, true), None);
    }
    assert_eq!(adaptive.tier(), QualityTier::High);
}

#[test]
fn negotiation_without_a_picture_returns_to_ready() {
    let (out, events, _images) = output();
    out.on_client_connected("test");
    assert_eq!(events.try_recv().unwrap(), Event::Negotiating);
    let session = out.video_init();
    assert_eq!(events.try_recv().unwrap(), Event::WaitingVideo);
    drop(session);
    out.on_client_disconnected("test");
    assert_eq!(events.try_recv().unwrap(), Event::Ready);
    assert!(events.try_recv().is_err());
}

#[test]
fn validates_all_nal_lengths_and_rejects_truncated_records() {
    let record = [1, 66, 0, 30, 253, 225, 0, 2, 103, 1, 1, 0, 1, 104];
    for n in 0..record.len() {
        assert_eq!(config(&record[..n], &mut Vec::new()), None);
    }
    let mut units = Vec::new();
    assert_eq!(config(&record, &mut units), Some(2));
    assert_eq!(units, [0, 0, 0, 1, 103, 1, 0, 0, 0, 1, 104]);
    assert!(payload(&[0, 0, 0, 0], 4, &mut units).is_none());
    assert!(payload(&[0, 2, 0x65], 2, &mut units).is_none());
    assert!(payload(&[0xff; 4], 4, &mut units).is_none());
}

// Produce an actual H.264 IDR with OpenH264 and package it as AvcC and
// length-prefixed units, as delivered by the receiver. No test phone needed.
fn picture(w: usize, h: usize) -> (Vec<u8>, Vec<u8>) {
    let mut pixels = vec![128; w * h * 3 / 2];
    pixels[..w * h / 2].fill(16);
    pixels[w * h / 2..w * h].fill(235);
    let yuv = YUVBuffer::from_vec(pixels, w, h);
    let mut encoder = Encoder::new().unwrap();
    let stream = encoder.encode(&yuv).unwrap();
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

fn send(session: &mut dyn VideoSession, w: usize, h: usize) {
    let (cfg, data) = picture(w, h);
    for (kind, bytes) in [(PacketKind::AvcC, cfg), (PacketKind::Payload, data)] {
        session.on_video(VideoPacket {
            kind,
            timestamp: 0,
            payload: bytes.into(),
        });
    }
}

#[test]
fn first_picture_rotation_single_sender_and_disconnect() {
    let (out, events, images) = output();
    let mut session = out.video_init();
    assert_eq!(events.try_recv().unwrap(), Event::WaitingVideo);
    for (w, h) in [(128, 224), (224, 128)] {
        send(&mut *session, w, h);
        if w == 128 {
            assert_eq!(events.try_recv().unwrap(), Event::Connected);
        }
        let (rw, rh, rgb) = images.try_recv().unwrap();
        assert_eq!((rw as usize, rh as usize, rgb.len()), (w, h, w * h * 3));
        assert!(rgb[0] < 24 && rgb[rgb.len() - 1] > 230);
    }
    out.on_client_connected("second");
    send(&mut *out.video_init(), 144, 144);
    out.on_client_disconnected("second");
    assert!(images.try_recv().is_err());
    assert!(events.try_recv().is_err());
    session.on_video_end();
    drop(session);
    assert_eq!(events.try_recv().unwrap(), Event::Disconnected);
    send(&mut *out.video_init(), 144, 144);
    assert_eq!(events.try_recv().unwrap(), Event::WaitingVideo);
    assert_eq!(events.try_recv().unwrap(), Event::Connected);
    assert_eq!(events.try_recv().unwrap(), Event::Disconnected);
}

#[test]
fn invalid_frame_clears_stale_image_and_allows_recovery() {
    let (out, events, _images) = output();
    let mut session = out.video_init();
    assert_eq!(events.try_recv().unwrap(), Event::WaitingVideo);
    send(&mut *session, 128, 144);
    assert_eq!(events.try_recv().unwrap(), Event::Connected);
    for _ in 0..2 {
        session.on_video(VideoPacket {
            kind: PacketKind::Payload,
            timestamp: 0,
            payload: vec![0, 0, 1, 0].into(),
        });
    }
    assert_eq!(events.try_recv().unwrap(), Event::Disconnected);
    assert!(matches!(events.try_recv().unwrap(), Event::Error(_)));
    assert!(events.try_recv().is_err());
    send(&mut *session, 128, 144);
    assert_eq!(events.try_recv().unwrap(), Event::Connected);
}

#[test]
#[ignore = "run with --release --ignored --nocapture on the target CPU"]
fn decode_benchmark() {
    // A synthetic all-intra picture with two flat colour planes. The timed
    // segment excludes the encoder, networking, UI, MCP transport and phone.
    let (out, _events, images) = output();
    let mut session = out.video_init();
    let (cfg, data) = picture(1920, 1080);
    session.on_video(VideoPacket {
        kind: PacketKind::AvcC,
        timestamp: 0,
        payload: cfg.into(),
    });
    let mut samples = vec![];
    for i in 0..110 {
        let packet = VideoPacket {
            kind: PacketKind::Payload,
            timestamp: i,
            payload: data.clone().into(),
        };
        let start = std::time::Instant::now();
        session.on_video(packet);
        let (w, h, pixels) = images.try_recv().unwrap();
        let elapsed = start.elapsed().as_micros();
        assert_eq!((w, h, pixels.len()), (1920, 1080, 1920 * 1080 * 3));
        if i >= 10 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    println!(
        "Synthetic 1080p IDR to RGB8 (100 samples): p50={} µs, p95={} µs",
        samples[49], samples[94]
    );
}

// The same decoder must retain reference frames without retaining stale pixels.
// Non-16-aligned dimensions also exercise coded padding and display cropping.
#[test]
fn moving_red_cursor_leaves_no_trails_across_predictive_frames() {
    use openh264::encoder::{EncoderConfig, RateControlMode};
    let config = EncoderConfig::new()
        .skip_frames(false)
        .rate_control_mode(RateControlMode::Off);
    let mut encoder =
        Encoder::with_api_config(openh264::OpenH264API::from_source(), config).unwrap();
    let mut decoder = None;
    let (w, h) = (322, 542);

    for i in 0..45 {
        let (x, y) = (32 + (i * 28) % (w - 74), 36 + (i * 24) % (h - 84));
        let mut pixels = vec![128; w * h * 3 / 2];
        for r in 0..24 {
            let a = (y + r) * w + x;
            pixels[a..a + 24].fill(81);
        }
        for r in 0..12 {
            let a = w * h + (y / 2 + r) * (w / 2) + x / 2;
            pixels[a..a + 12].fill(90);
            let b = a + w * h / 4;
            pixels[b..b + 12].fill(240);
        }
        let yuv = YUVBuffer::from_vec(pixels, w, h);
        let bytes = encoder.encode(&yuv).unwrap().to_vec();
        let first = bytes
            .windows(5)
            .position(|s| s[..4] == [0, 0, 0, 1] && matches!(s[4] & 31, 1 | 5))
            .unwrap();
        assert_eq!(bytes[first + 4] & 31, if i == 0 { 5 } else { 1 });
        if i == 0 {
            decoder = Some(VideoDecoder::start(&bytes[..first]).unwrap());
        }
        let (fw, fh, rgb) = decoder
            .as_mut()
            .unwrap()
            .picture(&bytes[first..])
            .unwrap()
            .expect("delayed frame");
        assert_eq!((fw as usize, fh as usize), (w, h));
        let red = |c: &[u8]| c[0] > 205 && c[1] < 60 && c[2] < 60;
        assert!(
            red(&rgb[((y + 8) * w + x + 8) * 3..]),
            "cursor missing at frame {i}"
        );
        let area = rgb.as_chunks::<3>().0.iter().filter(|p| red(*p)).count();
        assert!(
            (540..=610).contains(&area),
            "frame {i} has {area} red pixels instead of 24x24"
        );
    }
}
